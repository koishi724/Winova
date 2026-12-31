//! The on-disk snapshot, and the memory mapping that reads it back.
//!
//! Building the catalogue from the MFT takes seconds; a process that starts
//! with every logon cannot spend them before answering its first query, and
//! the USN journal can only be trusted from the moment the snapshot ends. So
//! the catalogue is written out as one flat file and mapped back read-only on
//! the next start.
//!
//! Mapped, not read: the file is forty-odd megabytes for a machine with a
//! million files, and a copy of it would be forty megabytes of anonymous
//! private memory that Windows can never take back. Mapped, those pages are
//! page cache — shared, trimmable, and free to re-read from a file the
//! operating system has probably kept warm.
//!
//! # Format, version 1
//!
//! ```text
//! 0    magic      "WINOVAID"                   8
//! 8    version    u32 = 1                      4
//! 12   volumes    u32                          4
//! 16   entries    u64                          8
//! 24   names      u64  bytes                   8
//! 32   fids       u64                          8
//! 40   reserved   u64                          8
//! 48   reserved   u64                          8
//! 56   hash       u64  FNV-1a of bytes 0..56   8
//! 64   entries    Entry × entries             16 each
//!      names      utf-8 arena
//!      fids       u64 × fids                  padded to 8
//!      indices    u32 × fids
//!      volumes    VolumeRecord × volumes      32 each, padded to 8
//! ```
//!
//! Little-endian throughout, which is the only byte order Windows runs on.
//! There is no checksum over the payload: the file is written to a temporary
//! name and renamed into place, so a reader sees either the previous snapshot
//! or the new one, and the counts in the header are cross-checked against the
//! file length. A torn write is caught by the length, a corrupt field by the
//! header hash and by the range checks in [`crate::catalog`].

use std::fs::File;
use std::io::{self, Write};
use std::mem::{align_of, size_of};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
};

/// Identifies the file as an index snapshot rather than anything else.
pub const MAGIC: [u8; 8] = *b"WINOVAID";

/// Bumped whenever the layout below changes. A reader that does not recognise
/// the version rebuilds from the MFT instead of guessing.
pub const VERSION: u32 = 1;

/// Bytes before the first section.
pub const HEADER_BYTES: usize = 64;

/// One entry of the volume table.
///
/// Per volume, because the journal is per volume: the bookkeeping that lets a
/// restart resume from the right record cannot be stored once for the machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct VolumeRecord {
    /// Drive letter, `b'C'` for `C:`.
    pub letter: u8,
    _pad: [u8; 3],
    /// Index of the volume root in the catalogue.
    pub root: u32,
    /// Which journal instance the position below belongs to. A recreated
    /// journal invalidates the position even when the number looks plausible.
    pub journal_id: u64,
    /// The first USN this snapshot does not include.
    pub next_usn: u64,
    _reserved: u64,
}

impl VolumeRecord {
    /// A record for `letter` whose root sits at `root`, with no journal
    /// position yet.
    #[must_use]
    pub const fn new(letter: u8, root: u32) -> Self {
        Self {
            letter,
            _pad: [0; 3],
            root,
            journal_id: 0,
            next_usn: 0,
            _reserved: 0,
        }
    }

    fn write_to(self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&[self.letter, 0, 0, 0])?;
        out.write_all(&self.root.to_le_bytes())?;
        out.write_all(&self.journal_id.to_le_bytes())?;
        out.write_all(&self.next_usn.to_le_bytes())?;
        out.write_all(&0_u64.to_le_bytes())
    }

    fn read_from(bytes: &[u8]) -> Self {
        Self {
            letter: bytes[0],
            _pad: [0; 3],
            root: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            journal_id: u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()),
            next_usn: u64::from_le_bytes(bytes[16..24].try_into().unwrap_or_default()),
            _reserved: 0,
        }
    }
}

/// Where every section starts, derived from four counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Number of entries.
    pub entries: usize,
    /// Bytes of name arena.
    pub names: usize,
    /// Number of `(key, index)` pairs, which is never more than `entries`.
    pub fids: usize,
    /// Number of volumes.
    pub volumes: usize,
    /// Byte offset of the entry array.
    pub entries_at: usize,
    /// Byte offset of the name arena.
    pub names_at: usize,
    /// Byte offset of the sorted file-record-number array.
    pub fids_at: usize,
    /// Byte offset of the parallel index array.
    pub indices_at: usize,
    /// Byte offset of the volume table.
    pub volumes_at: usize,
    /// Total file length.
    pub total: usize,
}

/// Round `value` up to the next multiple of eight, returning `None` on overflow.
const fn checked_align8(value: usize) -> Option<usize> {
    match value.checked_add(7) {
        Some(v) => Some(v & !7),
        None => None,
    }
}

impl Layout {
    /// The offsets these four counts imply.
    ///
    /// Counts that do not fit the address space yield a `total` of
    /// [`usize::MAX`], which no real file length equals — so a corrupt header
    /// is rejected by the length check rather than by an overflow panic.
    #[must_use]
    pub fn new(entries: usize, names: usize, fids: usize, volumes: usize) -> Self {
        let checked = || -> Option<Self> {
            let entries_at = HEADER_BYTES;
            let entries_bytes = entries.checked_mul(size_of_entry())?;
            let names_at = entries_at.checked_add(entries_bytes)?;
            let fids_at = checked_align8(names_at.checked_add(names)?)?;
            let fids_bytes = fids.checked_mul(size_of::<u64>())?;
            let indices_at = fids_at.checked_add(fids_bytes)?;
            let indices_bytes = fids.checked_mul(size_of::<u32>())?;
            let volumes_at = checked_align8(indices_at.checked_add(indices_bytes)?)?;
            let volumes_bytes = volumes.checked_mul(size_of::<VolumeRecord>())?;
            let total = volumes_at.checked_add(volumes_bytes)?;
            Some(Self {
                entries,
                names,
                fids,
                volumes,
                entries_at,
                names_at,
                fids_at,
                indices_at,
                volumes_at,
                total,
            })
        };
        checked().unwrap_or(Self {
            entries,
            names,
            fids,
            volumes,
            entries_at: HEADER_BYTES,
            names_at: HEADER_BYTES,
            fids_at: HEADER_BYTES,
            indices_at: HEADER_BYTES,
            volumes_at: HEADER_BYTES,
            total: usize::MAX,
        })
    }

    /// Parse and validate a header, checking the counts against `file_len`.
    ///
    /// # Errors
    ///
    /// If the magic, the version, the header hash or the length disagree with
    /// what the offsets imply — every one of which means "rebuild from the
    /// MFT", not "fail".
    pub fn parse(header: &[u8], file_len: usize) -> io::Result<Self> {
        if header.len() < HEADER_BYTES {
            return Err(invalid("snapshot is shorter than its header"));
        }
        if header[..8] != MAGIC {
            return Err(invalid("snapshot magic does not match"));
        }
        let version = u32::from_le_bytes(header[8..12].try_into().unwrap_or_default());
        if version != VERSION {
            return Err(invalid("snapshot version is not 1"));
        }
        let stored = u64::from_le_bytes(header[56..64].try_into().unwrap_or_default());
        if stored != hash(&header[..56]) {
            return Err(invalid("snapshot header hash does not match"));
        }

        let volumes = u32::from_le_bytes(header[12..16].try_into().unwrap_or_default());
        let entries = u64::from_le_bytes(header[16..24].try_into().unwrap_or_default());
        let names = u64::from_le_bytes(header[24..32].try_into().unwrap_or_default());
        let fids = u64::from_le_bytes(header[32..40].try_into().unwrap_or_default());
        let (Ok(entries), Ok(names), Ok(fids)) = (
            usize::try_from(entries),
            usize::try_from(names),
            usize::try_from(fids),
        ) else {
            return Err(invalid("snapshot counts do not fit a usize"));
        };
        if fids > entries {
            return Err(invalid("snapshot has more file records than entries"));
        }

        let layout = Self::new(entries, names, fids, volumes as usize);
        if layout.total != file_len {
            return Err(invalid("snapshot length disagrees with its header"));
        }
        Ok(layout)
    }

    /// Serialise the header for [`Self`].
    ///
    /// # Panics
    ///
    /// If a count does not fit the 64-bit field, which cannot happen on a
    /// machine that could hold the catalogue in the first place.
    #[must_use]
    pub fn header(&self) -> [u8; HEADER_BYTES] {
        let mut out = [0_u8; HEADER_BYTES];
        out[..8].copy_from_slice(&MAGIC);
        out[8..12].copy_from_slice(&VERSION.to_le_bytes());
        out[12..16].copy_from_slice(
            &u32::try_from(self.volumes)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        out[16..24].copy_from_slice(&(self.entries as u64).to_le_bytes());
        out[24..32].copy_from_slice(&(self.names as u64).to_le_bytes());
        out[32..40].copy_from_slice(&(self.fids as u64).to_le_bytes());
        let digest = hash(&out[..56]);
        out[56..64].copy_from_slice(&digest.to_le_bytes());
        out
    }
}

/// Bytes one catalogue entry occupies on disk.
#[must_use]
pub const fn size_of_entry() -> usize {
    size_of::<crate::catalog::Entry>()
}

/// FNV-1a over `bytes`, used only to catch a header that was never written.
///
/// Not a security property and not a payload checksum: it costs one pass over
/// 56 bytes and rejects the case that actually happens — a file left behind by
/// a half-finished write.
fn hash(bytes: &[u8]) -> u64 {
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        digest ^= u64::from(*byte);
        digest = digest.wrapping_mul(0x0000_0100_0000_01b3);
    }
    digest
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

/// A read-only view of a file held open by the system.
///
/// Dropping it unmaps the view and releases both handles. Every section cut
/// from it shares the same [`Arc`].
pub struct Mapping {
    base: NonNull<u8>,
    view: *mut core::ffi::c_void,
    mapping: HANDLE,
    bytes: usize,
    /// Kept open so the mapping has a file behind it; released after the view.
    _file: File,
}

// SAFETY: the mapping is immutable for its whole life and its handles are only
// used to release it, once, in `Drop`. Sharing it across threads is exactly as
// safe as sharing `&[u8]`.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    /// Map `path` read-only.
    ///
    /// # Errors
    ///
    /// If the file cannot be opened or mapped, or it is empty — an empty
    /// mapping has no address, and no snapshot is ever empty.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let bytes = usize::try_from(file.metadata()?.len())
            .map_err(|_| io::Error::other("snapshot is larger than the address space"))?;
        if bytes == 0 {
            return Err(io::Error::other("snapshot is empty"));
        }
        // SAFETY: the handle belongs to `file`, which this value keeps alive;
        // a zero size maps the file as it is; `PAGE_READONLY` matches
        // `FILE_MAP_READ`.
        let mapping = unsafe {
            CreateFileMappingW(
                HANDLE(file.as_raw_handle() as isize as *mut core::ffi::c_void),
                None,
                PAGE_READONLY,
                0,
                0,
                None,
            )
        }?;
        // SAFETY: as above, mapping the whole file from offset zero.
        let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
        let Some(base) = NonNull::new(view.Value.cast::<u8>()) else {
            let error = io::Error::last_os_error();
            // SAFETY: the mapping was created above and is released once here.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(mapping);
            }
            return Err(error);
        };
        Ok(Self {
            base,
            view: view.Value,
            mapping,
            bytes,
            _file: file,
        })
    }

    /// Length of the mapped region, in bytes.
    #[must_use]
    pub const fn byte_len(&self) -> usize {
        self.bytes
    }

    /// The mapped bytes from `offset` for `len`.
    ///
    /// # Panics
    ///
    /// If the range leaves the mapping. Callers cut sections from a header
    /// already validated against this same length, so the range is an
    /// invariant rather than input.
    #[must_use]
    pub fn slice(&self, offset: usize, len: usize) -> &[u8] {
        assert!(
            offset.checked_add(len).is_some_and(|end| end <= self.bytes),
            "section {offset}+{len} leaves a {}-byte snapshot",
            self.bytes
        );
        // SAFETY: the range was just checked and the region is immutable for
        // as long as any `Arc` to this mapping exists.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(offset), len) }
    }

    /// A pointer to `offset`, for casting a section to its element type.
    ///
    /// # Panics
    ///
    /// If `offset` leaves the mapping.
    fn pointer_at(&self, offset: usize) -> *const u8 {
        assert!(
            offset <= self.bytes,
            "offset {offset} leaves a {}-byte snapshot",
            self.bytes
        );
        // SAFETY: one byte past the last is a valid pointer to form, and the
        // caller only dereferences inside a section it has bounds-checked.
        unsafe { self.base.as_ptr().add(offset) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: `view` and `mapping` were created by `open` and are released
        // exactly once, here. The `File` closes itself afterwards.
        unsafe {
            let _ = UnmapViewOfFile(windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view,
            });
            let _ = windows::Win32::Foundation::CloseHandle(self.mapping);
        }
    }
}

/// A slice of the catalogue that is either owned or mapped.
///
/// The two are the same thing to every reader — that is the point of the type.
/// Only the build path ever needs owned storage, and only it can grow.
pub enum Section<T> {
    /// Built in this process, and therefore growable.
    Owned(Vec<T>),
    /// A window into a mapped snapshot.
    Mapped(Arc<Mapping>, usize, usize),
}

impl<T> Default for Section<T> {
    fn default() -> Self {
        Self::Owned(Vec::new())
    }
}

impl<T> std::fmt::Debug for Section<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Deliberately not the elements: a catalogue has millions of them and
        // the only thing a debug print is ever asked is how many.
        write!(formatter, "Section({} items)", self.as_slice().len())
    }
}

impl<T> Clone for Section<T>
where
    T: Clone,
{
    fn clone(&self) -> Self {
        Self::Owned(self.as_slice().to_vec())
    }
}

impl<T> Section<T> {
    /// The elements, however they are stored.
    ///
    /// # Safety contract
    ///
    /// Sound for the mapped case only because `T` is plain old data whose every
    /// bit pattern is valid: [`crate::catalog::Entry`] is five integers, and
    /// `u8`/`u64`/`u32` need no argument. A type with padding invariants or a
    /// niche must never be put in a snapshot.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Owned(items) => items,
            Self::Mapped(map, offset, len) => {
                assert!(
                    *offset % align_of::<T>().max(1) == 0,
                    "section offset {offset} is not aligned for its type"
                );
                // SAFETY: `offset`/`len` come from a `Layout` built on a
                // header validated against this mapping's length, `offset` is
                // aligned for `T`, and `T` is plain old data.
                unsafe { std::slice::from_raw_parts(map.pointer_at(*offset).cast::<T>(), *len) }
            }
        }
    }

    /// Whether this section is mapped rather than owned.
    #[must_use]
    pub const fn is_mapped(&self) -> bool {
        matches!(self, Self::Mapped(..))
    }

    /// Bytes this section occupies, for reporting.
    #[must_use]
    pub fn bytes(&self) -> usize {
        std::mem::size_of_val(self.as_slice())
    }

    /// Bytes this section costs the process, which is nothing when it is a
    /// window into a mapped snapshot.
    ///
    /// The distinction is the whole reason the snapshot is mapped: those pages
    /// belong to the file and the system can take them back, so charging them
    /// to this process would make a mapped index look worse than a copied one.
    #[must_use]
    pub fn private_bytes(&self) -> usize {
        match self {
            Self::Owned(items) => std::mem::size_of_val(items.as_slice()),
            Self::Mapped(..) => 0,
        }
    }
}

impl<T: Copy> Section<T> {
    /// Take the elements out as an owned vector, copying the mapped case.
    ///
    /// Called when a mapped catalogue has to change: appending to a mapping is
    /// not possible, so the section becomes owned once and stays that way.
    #[must_use]
    pub fn to_owned(&self) -> Vec<T> {
        self.as_slice().to_vec()
    }
}

/// Reinterpret a slice of plain old data as bytes, for writing out.
///
/// Only ever called with [`crate::catalog::Entry`], `u64`, `u32` and
/// [`VolumeRecord`] — types made of integers with no padding and no invalid bit
/// patterns, which is what makes both this direction and the cast back in
/// [`Section::as_slice`] sound.
fn as_bytes<T>(items: &[T]) -> &[u8] {
    // SAFETY: see above; the size is the count of elements times their size,
    // which is exactly the borrowed range.
    unsafe { std::slice::from_raw_parts(items.as_ptr().cast::<u8>(), size_of_val(items)) }
}

/// Write `catalog` to `path`, replacing whatever was there.
///
/// Goes through a temporary name and an atomic rename: a process that is killed
/// mid-write must not leave a half snapshot for the next start to map. The
/// returned count is the bytes written, for the log line.
///
/// # Errors
///
/// If the file cannot be created, written, flushed or renamed into place.
pub fn save(catalog: &crate::catalog::Catalog, path: &Path) -> io::Result<usize> {
    let parts = catalog.save_parts();
    let layout = Layout::new(
        parts.entries(),
        parts.names(),
        parts.keys.len(),
        parts.volumes.len(),
    );
    if layout.fids > layout.entries {
        return Err(invalid("catalogue has more file records than entries"));
    }

    let temporary = path.with_extension("partial");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    {
        let file = File::create(&temporary)?;
        let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
        out.write_all(&layout.header())?;
        out.write_all(as_bytes(parts.base_entries))?;
        out.write_all(as_bytes(parts.extra_entries))?;
        out.write_all(parts.base_names)?;
        out.write_all(parts.extra_names)?;
        out.write_all(&[0; 8][..pad_to_eight(layout.names_at + layout.names)])?;
        out.write_all(as_bytes(parts.keys))?;
        out.write_all(as_bytes(parts.indices))?;
        out.write_all(&[0; 8][..pad_to_eight(layout.indices_at + layout.fids * size_of::<u32>())])?;
        for volume in parts.volumes {
            volume.write_to(&mut out)?;
        }
        out.flush()?;
        // The rename is atomic against a reader but not against a power cut:
        // without this the file can reach its new name with its tail still in
        // the page cache.
        out.into_inner()
            .map_err(|error| error.into_error())?
            .sync_all()?;
    }

    replace(&temporary, path)?;
    Ok(layout.total)
}

/// Bytes of padding needed to reach the next eight-byte boundary.
const fn pad_to_eight(at: usize) -> usize {
    // `[0; 8]` is sliced to this length, so it can never exceed eight.
    (8 - at % 8) % 8
}

/// Move `from` onto `to`, replacing it.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    use windows::core::HSTRING;

    let from = HSTRING::from(from.as_os_str());
    let to = HSTRING::from(to.as_os_str());
    // SAFETY: both strings are valid and live for the call; the flags ask for a
    // replace rather than a fail-if-exists.
    unsafe { MoveFileExW(&from, &to, MOVEFILE_REPLACE_EXISTING) }.map_err(io::Error::other)
}

/// Map and validate a snapshot.
///
/// # Errors
///
/// If the file cannot be mapped, its header does not describe it, or the arrays
/// it describes are not what the query and the journal assume: sorted keys and
/// in-range indices. Any of those means "build from the MFT instead".
pub fn load(path: &Path) -> io::Result<crate::catalog::Catalog> {
    let map = Arc::new(Mapping::open(path)?);
    let head = map.slice(0, map.byte_len().min(HEADER_BYTES));
    let layout = Layout::parse(head, map.byte_len())?;

    let volume_bytes = map.slice(
        layout.volumes_at,
        layout.volumes * size_of::<VolumeRecord>(),
    );
    let mut volumes = Vec::with_capacity(layout.volumes);
    for chunk in volume_bytes.as_chunks::<{ size_of::<VolumeRecord>() }>().0 {
        let volume = VolumeRecord::read_from(chunk);
        if volume.root as usize >= layout.entries {
            return Err(invalid("snapshot names a volume root that is not there"));
        }
        if !volume.letter.is_ascii_uppercase() {
            return Err(invalid(
                "snapshot has a volume record without a drive letter",
            ));
        }
        volumes.push(volume);
    }

    // The query binary-searches the keys and the journal dereferences the
    // indices; a file that fails either check would answer wrongly rather than
    // fail, so it is rejected here and rebuilt.
    let keys = map.slice(layout.fids_at, layout.fids * size_of::<u64>());
    let indices = map.slice(layout.indices_at, layout.fids * size_of::<u32>());
    let mut previous = 0_u64;
    for (position, key) in keys
        .as_chunks::<{ size_of::<u64>() }>()
        .0
        .iter()
        .map(|chunk| u64::from_le_bytes(*chunk))
        .enumerate()
    {
        if key <= previous {
            return Err(invalid("snapshot file keys are not sorted"));
        }
        previous = key;
        let index = indices
            .get(position * size_of::<u32>()..position * size_of::<u32>() + size_of::<u32>())
            .and_then(|c| <[u8; 4]>::try_from(c).ok())
            .map(u32::from_le_bytes)
            .unwrap_or(u32::MAX);
        if index as usize >= layout.entries {
            return Err(invalid("snapshot points at an entry that is not there"));
        }
    }

    // Validate every mapped entry's parent index and name slice bounds once at
    // load time so a corrupt on-disk snapshot can never panic queries later.
    let entry_bytes = map.slice(layout.entries_at, layout.entries * size_of_entry());
    for chunk in entry_bytes.as_chunks::<{ size_of_entry() }>().0 {
        let parent = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let name_off = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as usize;
        let name_len = u16::from_le_bytes([chunk[8], chunk[9]]) as usize;
        if parent != crate::catalog::NO_PARENT && (parent as usize) >= layout.entries {
            return Err(invalid("snapshot entry points at an out-of-range parent"));
        }
        if name_off
            .checked_add(name_len)
            .is_none_or(|end| end > layout.names)
        {
            return Err(invalid("snapshot entry name leaves the name arena"));
        }
    }

    let catalog = crate::catalog::Catalog::from_mapped(&map, &layout, volumes);
    if let Err(reason) = catalog.validate_volumes() {
        return Err(invalid(reason));
    }
    Ok(catalog)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trips() {
        let layout = Layout::new(3, 17, 2, 1);
        let header = layout.header();
        assert_eq!(Layout::parse(&header, layout.total).unwrap(), layout);
    }

    #[test]
    fn a_truncated_snapshot_is_rejected_by_length() {
        let layout = Layout::new(3, 17, 2, 1);
        let header = layout.header();
        assert!(Layout::parse(&header, layout.total - 1).is_err());
    }

    #[test]
    fn a_damaged_header_is_rejected_by_hash() {
        let layout = Layout::new(3, 17, 2, 1);
        let mut header = layout.header();
        header[20] ^= 0xFF;
        assert!(Layout::parse(&header, layout.total).is_err());
    }

    #[test]
    fn a_foreign_file_is_rejected_by_magic() {
        let layout = Layout::new(1, 1, 1, 1);
        let mut header = layout.header();
        header[..8].copy_from_slice(b"NOTWINOV");
        assert!(Layout::parse(&header, layout.total).is_err());
    }

    #[test]
    fn sections_are_eight_byte_aligned() {
        // `fids` holds u64s and `volumes` holds u32s: both sections must start
        // on an eight-byte boundary or the mapped reads are unaligned.
        for names in [0, 1, 7, 8, 9, 100] {
            let layout = Layout::new(5, names, 5, 2);
            assert_eq!(layout.fids_at % 8, 0, "names {names}");
            assert_eq!(layout.volumes_at % 8, 0, "names {names}");
        }
    }

    #[test]
    fn volume_records_are_thirty_two_bytes() {
        assert_eq!(size_of::<VolumeRecord>(), 32);
    }

    /// A scratch path no other test or process is using.
    fn scratch(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("winova-snapshot-{}-{tag}.bin", std::process::id()))
    }

    #[test]
    fn a_saved_catalogue_comes_back_whole() {
        let path = scratch("round-trip");
        let mut catalog = crate::catalog::Catalog::new();
        let root = catalog.add_root("C:");
        let windows = catalog.push(root, "Windows", crate::catalog::DIR, 0);
        let key = crate::catalog::fid_key(0, 4242);
        let exe = catalog.push_with_fid(key, windows, "cmd.exe", 0, 289_792);
        catalog.push(root, "页面文件.sys", crate::catalog::HIDDEN, 0);
        catalog.seal();

        let written = save(&catalog, &path).expect("write");
        assert_eq!(
            written,
            std::fs::metadata(&path).expect("stat").len() as usize
        );

        let loaded = load(&path).expect("read");
        assert!(loaded.is_mapped(), "a snapshot must be mapped, not copied");
        assert_eq!(loaded.len(), catalog.len());
        assert_eq!(loaded.path(exe), r"C:\Windows\cmd.exe");
        assert_eq!(loaded.name(exe), "cmd.exe");
        assert_eq!(loaded.entry(exe).size(), 289_792);
        assert_eq!(loaded.find_fid(key), Some(exe));
        assert_eq!(loaded.volume_root(b'C'), Some(0));
        assert_eq!(loaded.volumes()[0].letter, b'C');
        // Multi-byte names have to survive the arena unchanged.
        assert_eq!(loaded.name(3), "页面文件.sys");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_journal_position_survives_a_round_trip() {
        let path = scratch("position");
        let mut catalog = crate::catalog::Catalog::new();
        catalog.add_root("D:");
        if let Some(volume) = catalog.volumes_mut().first_mut() {
            volume.journal_id = 0x51ab_cdef;
            volume.next_usn = 0x1_2345_6789;
        }
        catalog.seal();
        save(&catalog, &path).expect("write");
        let loaded = load(&path).expect("read");
        let volume = loaded.volumes().first().expect("one volume");
        assert_eq!(volume.journal_id, 0x51ab_cdef);
        assert_eq!(volume.next_usn, 0x1_2345_6789);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_loaded_catalogue_can_still_be_appended_to_and_resaved() {
        let path = scratch("resave");
        let mut catalog = crate::catalog::Catalog::new();
        let root = catalog.add_root("C:");
        let key = crate::catalog::fid_key(0, 7);
        catalog.push_with_fid(key, root, "before.txt", 0, 0);
        catalog.seal();
        save(&catalog, &path).expect("write");

        // The loaded catalogue keeps its mapping and appends beside it, which
        // is exactly what the journal driver does on the first change.
        let mut loaded = load(&path).expect("read");
        let fresh = crate::catalog::fid_key(0, 8);
        let index = loaded.push_with_fid(fresh, root, "after.txt", 0, 0);
        assert_eq!(loaded.find_fid(fresh), Some(index));
        assert_eq!(loaded.find_fid(key), Some(1));
        assert_eq!(loaded.path(index), r"C:\after.txt");

        // And sealing folds the two halves back into one run that can be
        // written out again.
        loaded.seal();
        assert!(!loaded.is_mapped());
        save(&loaded, &path).expect("rewrite");
        let again = load(&path).expect("re-read");
        assert_eq!(again.len(), 3);
        assert_eq!(again.find_fid(fresh), Some(2));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unsorted_key_array_is_rejected() {
        // `Catalog::seal` sorts the keys; a snapshot with an unsorted array
        // would answer the journal with the wrong entry, so the loader has to
        // refuse it rather than trust it.
        let path = scratch("unsorted");
        let mut catalog = crate::catalog::Catalog::new();
        let root = catalog.add_root("C:");
        for record in [9_u64, 3, 7] {
            catalog.push_with_fid(crate::catalog::fid_key(0, record), root, "x", 0, 0);
        }
        catalog.seal();
        save(&catalog, &path).expect("write");

        // Damage the first key so the array is no longer increasing.
        // Three entries called "x", one volume, one root.
        let layout = Layout::new(4, 3, 3, 1);
        let mut damaged = std::fs::read(&path).expect("read back");
        for byte in &mut damaged[layout.fids_at..layout.fids_at + size_of::<u64>()] {
            *byte = 0xFF;
        }
        std::fs::write(&path, &damaged).expect("damage");
        assert!(load(&path).is_err());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn aliased_volume_roots_are_rejected_on_load() {
        // Reproduces the real-world corruption where D:/G: collapsed onto
        // root 0 (`C:`): `load` must reject the file so the service rebuilds.
        let path = scratch("aliased-roots");
        let mut catalog = crate::catalog::Catalog::new();
        let c_root = catalog.add_root("C:");
        let _d_root = catalog.add_root("D:");
        catalog.push_with_fid(crate::catalog::fid_key(0, 10), c_root, "c.txt", 0, 1);
        catalog.seal();
        catalog.volumes_mut()[1].root = 0;
        save(&catalog, &path).expect("write");

        let err = load(&path).expect_err("aliased volume roots must fail validation");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let _ = std::fs::remove_file(&path);
    }
}
