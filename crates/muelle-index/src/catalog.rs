//! The file-name catalogue.
//!
//! Layout matters more than anything else in this file. A catalogue of three
//! million files has to fit in roughly the memory Windows Search spends on a
//! tenth as many, so an entry is exactly 16 bytes and every path component is
//! stored once, back to back, in a single arena:
//!
//! ```text
//! Entry   parent  name_off  len  flags  size     16 B
//! Arena   "Windows\System32\cmd.exe..."          ~20 B per name
//! ```
//!
//! Full paths are never stored. They are rebuilt by walking `parent` upward,
//! which is the same trick Everything uses and the reason it can hold a whole
//! machine in a few hundred megabytes.
//!
//! # Two halves
//!
//! A catalogue starts in one of two states:
//!
//! * **Built** — `base` is empty and everything arrives through [`push`].
//!   This is the MFT scan, and it ends with a [`seal`](Catalog::seal) that
//!   sorts the file-record index and writes a snapshot.
//! * **Loaded** — `base` is a memory-mapped snapshot and everything the USN
//!   journal reports is appended to `extra`. A mapping cannot grow, so the
//!   snapshot is immutable for the life of the process and changes accumulate
//!   beside it. [`seal`](Catalog::seal) folds the two back together.
//!
//! Deleting is not an operation here: a record that stops existing is marked in
//! a one-bit-per-entry set rather than removed, so no index moves, no parent
//! chain is rewritten, and a query that is already running still sees a
//! coherent catalogue. [`seal`](Catalog::seal) is what actually drops them.

use std::collections::HashMap;
use std::mem::size_of;

use crate::store::{Layout, Mapping, Section, VolumeRecord};

/// Marks a volume root: it has no parent.
pub const NO_PARENT: u32 = u32::MAX;

/// No file record number: a synthetic entry, such as a volume root.
///
/// Zero is safe as the marker because real keys are built by
/// [`fid_key`], which offsets the volume number by one and therefore never
/// produces zero.
pub const NO_FID: u64 = 0;

/// The entry is a directory.
pub const DIR: u16 = 1 << 0;
/// The entry carries the hidden attribute.
pub const HIDDEN: u16 = 1 << 1;
/// The entry carries the system attribute.
pub const SYSTEM: u16 = 1 << 2;
/// The entry was created by this process and does not exist on disk.
pub const SYNTHETIC: u16 = 1 << 3;

/// Stands in for any size of 4 GiB or more, which needs a wider field than the
/// one an entry can afford.
pub const SIZE_LARGE: u32 = u32::MAX;

/// Low 48 bits of an NTFS file reference: the record number into `$MFT`.
const RECORD_MASK: u64 = (1 << 48) - 1;

/// Deepest parent chain we will walk before assuming the catalogue is corrupt.
///
/// Windows allows paths far longer than this in practice; a chain this deep in
/// a real tree means a cycle, not a directory.
const MAX_DEPTH: usize = 256;

/// One file or folder, packed to 16 bytes.
///
/// Plain old data: every bit pattern of these five integers is a valid value,
/// which is what lets a whole array of them be cast straight out of a memory
/// mapping.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    parent: u32,
    name_off: u32,
    name_len: u16,
    flags: u16,
    size: u32,
}

impl Entry {
    /// The index of the containing directory, or [`NO_PARENT`] for a volume
    /// root.
    #[must_use]
    pub const fn parent(&self) -> u32 {
        self.parent
    }

    /// Length of the name inside the arena, in bytes.
    #[must_use]
    pub const fn name_len(&self) -> u16 {
        self.name_len
    }

    /// Offset of the name inside the arena, in bytes.
    #[must_use]
    pub const fn name_off(&self) -> u32 {
        self.name_off
    }

    /// Attribute bits.
    #[must_use]
    pub const fn flags(&self) -> u16 {
        self.flags
    }

    /// Whether this entry is a directory.
    #[must_use]
    pub const fn is_dir(&self) -> bool {
        self.flags & DIR != 0
    }

    /// File size, saturated at [`SIZE_LARGE`]. Always zero for directories.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// The entry with its parent remapped and its name allocated at `name_off`.
    const fn reparented(&self, parent: u32, name_off: u32) -> Self {
        Self {
            parent,
            name_off,
            name_len: self.name_len,
            flags: self.flags,
            size: self.size,
        }
    }
}

/// Compose the key a file is found by: volume number and record number.
///
/// The record number alone is not unique on a machine with several volumes —
/// every one of them has a record 5 and a record 12345 — so the volume has to
/// take part. Four bits of volume above forty-eight of record fits in a `u64`
/// with room to spare, and one sorted `u64` array then answers "which entry is
/// this file" for the whole machine at once.
#[must_use]
pub const fn fid_key(volume: u8, record: u64) -> u64 {
    // `+ 1` so that volume 0, record 0 — never a real file — cannot produce
    // the [`NO_FID`] sentinel.
    ((volume as u64 + 1) << 48) | (record & RECORD_MASK)
}

/// The volume number inside a key made by [`fid_key`].
#[must_use]
pub const fn fid_volume(key: u64) -> u8 {
    ((key >> 48) as u8).wrapping_sub(1)
}

/// The record number inside a key made by [`fid_key`].
#[must_use]
pub const fn fid_record(key: u64) -> u64 {
    key & RECORD_MASK
}

/// Every file and folder the index knows about.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    /// The immutable half: a mapping, or nothing when the catalogue was just
    /// built.
    base: Section<Entry>,
    base_names: Section<u8>,
    /// Everything added since `base`: journal creates and renames.
    extra: Vec<Entry>,
    extra_names: Vec<u8>,
    /// Sorted file keys, parallel to `indices`. Covers exactly the entries
    /// that existed at the last [`seal`](Catalog::seal).
    keys: Section<u64>,
    indices: Section<u32>,
    /// Keys of entries added after the last seal, looked up by hash because
    /// there are thousands of them, not millions.
    delta: HashMap<u64, u32>,
    /// One bit per entry, set once the file or folder is gone from disk.
    dead: Vec<u64>,
    dead_count: u32,
    /// Redirects from a renamed/moved directory's old index to its new index
    /// until the next [`seal`](Catalog::seal) folds everything back together.
    /// Keeps children pointing at the old immutable `base` index reachable
    /// under the directory's new name/parent without cloning the mmap.
    moved: HashMap<u32, u32>,
    /// Per-volume journal bookkeeping, saved and restored with the catalogue.
    volumes: Vec<VolumeRecord>,
}

impl Catalog {
    /// An empty catalogue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A catalogue sized for `entries` files with `name_bytes` of names.
    ///
    /// Reserving up front matters here: growing a three-million-entry vector by
    /// doubling leaves a copy of half the catalogue stranded in the allocator
    /// for the duration of the build.
    #[must_use]
    pub fn with_capacity(entries: usize, name_bytes: usize) -> Self {
        Self {
            extra: Vec::with_capacity(entries),
            extra_names: Vec::with_capacity(name_bytes),
            ..Self::default()
        }
    }

    /// Number of entries, including ones marked deleted but not yet dropped.
    #[must_use]
    pub fn len(&self) -> usize {
        self.base_len() + self.extra.len()
    }

    /// Whether the catalogue holds nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of entries that still exist on disk.
    #[must_use]
    pub fn live_len(&self) -> usize {
        self.len() - self.dead_count as usize
    }

    /// Bytes held as private memory, arena included.
    ///
    /// A mapped snapshot is deliberately not counted: those pages belong to the
    /// file, the system can take them back at any moment, and charging them to
    /// this process is the accounting mistake that makes a mapped index look
    /// worse than a copied one.
    #[must_use]
    pub fn memory_bytes(&self) -> usize {
        self.extra.capacity() * size_of::<Entry>()
            + self.extra_names.capacity()
            + self.keys.private_bytes()
            + self.indices.private_bytes()
            + self.delta.capacity() * (size_of::<u64>() + size_of::<u32>())
            + self.dead.capacity() * size_of::<u64>()
    }

    /// Bytes the snapshot occupies, mapped or owned.
    #[must_use]
    pub fn snapshot_bytes(&self) -> usize {
        self.len() * size_of::<Entry>()
            + self.base_names.as_slice().len()
            + self.extra_names.len()
            + self.keys.private_bytes()
            + self.indices.private_bytes()
    }

    /// `(entries used, entries reserved, name bytes used, name bytes reserved)`.
    ///
    /// The gap between used and reserved is what the doubling growth left
    /// behind. It is reported separately because a cache of three million names
    /// is judged on its reservation too: twenty wasted bytes per entry is sixty
    /// megabytes nobody can spend on anything else.
    #[must_use]
    pub fn layout(&self) -> (usize, usize, usize, usize) {
        (
            self.len(),
            self.base_len() + self.extra.capacity(),
            self.name_bytes_used(),
            self.base_names.as_slice().len() + self.extra_names.capacity(),
        )
    }

    /// Bytes of names actually in use, either half.
    fn name_bytes_used(&self) -> usize {
        self.base_names.as_slice().len() + self.extra_names.len()
    }

    fn base_len(&self) -> usize {
        self.base.as_slice().len()
    }

    /// The entry at `index`, wherever it lives.
    ///
    /// # Panics
    ///
    /// If `index` is out of range. Callers hold indices obtained from this same
    /// catalogue, so an out-of-range one is a bug rather than bad input.
    #[must_use]
    pub fn entry(&self, index: u32) -> &Entry {
        let index = index as usize;
        let base = self.base.as_slice();
        if index < base.len() {
            &base[index]
        } else {
            &self.extra[index - base.len()]
        }
    }

    /// `index` as a `usize` offset into whichever array holds it.
    fn parts(&self, index: u32) -> (&Entry, &[u8]) {
        let index = index as usize;
        let base = self.base.as_slice();
        let (entry, arena) = if index < base.len() {
            (&base[index], self.base_names.as_slice())
        } else {
            (&self.extra[index - base.len()], self.extra_names.as_slice())
        };
        let start = entry.name_off as usize;
        let end = start + entry.name_len as usize;
        (entry, &arena[start..end])
    }

    /// The name of the entry at `index`, without its directory.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    #[must_use]
    pub fn name(&self, index: u32) -> &str {
        std::str::from_utf8(self.name_bytes(index)).unwrap_or_default()
    }

    /// The name of the entry at `index` as bytes.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    #[must_use]
    pub fn name_bytes(&self, index: u32) -> &[u8] {
        self.parts(index).1
    }

    /// Whether the entry at `index` is a directory.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    #[must_use]
    pub fn is_dir(&self, index: u32) -> bool {
        self.entry(index).is_dir()
    }

    /// Whether the entry at `index` has `flag` set.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    #[must_use]
    pub fn has(&self, index: u32, flag: u16) -> bool {
        self.entry(index).flags & flag != 0
    }

    /// Whether the entry at `index` has been deleted since the last seal.
    ///
    /// One branch on a bit that is usually zero, which is cheap enough to sit
    /// in the scan loop: the alternative is a two-pass query that builds a list
    /// of live indices first, and that list is three million `u32`s.
    #[must_use]
    pub fn is_dead(&self, index: u32) -> bool {
        if self.dead_count == 0 {
            return false;
        }
        let index = index as usize;
        self.dead
            .get(index / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    /// Mark the entry at `index` as gone, and report whether it was live.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    pub fn mark_dead(&mut self, index: u32) -> bool {
        let index = index as usize;
        assert!(index < self.len(), "dead mark beyond the catalogue");
        let word = index / 64;
        if self.dead.len() <= word {
            self.dead.resize(word + 1, 0);
        }
        let bit = 1_u64 << (index % 64);
        if self.dead[word] & bit != 0 {
            return false;
        }
        self.dead[word] |= bit;
        self.dead_count += 1;
        true
    }

    /// The entry for `key`, if it is still alive.
    ///
    /// The hash map is consulted first: it holds everything added since the
    /// last seal, including every rename, so a renamed file resolves to its new
    /// name even though the sorted array still points at the old one.
    #[must_use]
    pub fn find_fid(&self, key: u64) -> Option<u32> {
        if key == NO_FID {
            return None;
        }
        if let Some(&index) = self.delta.get(&key)
            && !self.is_dead(index)
        {
            return Some(index);
        }
        let keys = self.keys.as_slice();
        let position = keys.binary_search(&key).ok()?;
        let index = *self.indices.as_slice().get(position)?;
        (!self.is_dead(index)).then_some(index)
    }

    /// The volume table.
    #[must_use]
    pub fn volumes(&self) -> &[VolumeRecord] {
        &self.volumes
    }

    /// The volume table, for the journal reader to record its position in.
    pub fn volumes_mut(&mut self) -> &mut Vec<VolumeRecord> {
        &mut self.volumes
    }

    /// The root entry of the volume with this drive letter.
    #[must_use]
    pub fn volume_root(&self, letter: u8) -> Option<u32> {
        self.volumes
            .iter()
            .find(|volume| volume.letter == letter)
            .map(|volume| volume.root)
    }

    /// The volume number for drive `letter`, if present.
    #[must_use]
    pub fn volume_index_by_letter(&self, letter: u8) -> Option<u8> {
        let letter = letter.to_ascii_uppercase();
        self.volumes
            .iter()
            .position(|volume| volume.letter == letter)
            .and_then(|position| u8::try_from(position).ok())
    }

    /// The volume number the entry at `root` belongs to.
    ///
    /// Part of the key every file record is stored under, so the MFT reader
    /// needs it before it can push anything.
    #[must_use]
    pub fn volume_index(&self, root: u32) -> u8 {
        self.volumes
            .iter()
            .position(|volume| volume.root == root)
            .and_then(|position| u8::try_from(position).ok())
            .unwrap_or(0)
    }

    /// Validates that every recorded volume has a unique uppercase drive
    /// letter, a unique in-bounds live root entry with `parent == NO_PARENT`,
    /// and a root name matching `{letter}:`.
    ///
    /// # Errors
    ///
    /// Returns a static diagnostic string describing the first violated
    /// invariant so a corrupt snapshot is rejected and rebuilt cleanly.
    pub fn validate_volumes(&self) -> Result<(), &'static str> {
        if !self.is_empty() && self.volumes.is_empty() {
            return Err("snapshot has entries but no volume records");
        }
        let mut seen_letters = [false; 26];
        let mut seen_roots: Vec<u32> = Vec::with_capacity(self.volumes.len());
        for volume in &self.volumes {
            if !volume.letter.is_ascii_uppercase() {
                return Err("snapshot has a volume record without an uppercase drive letter");
            }
            let slot = (volume.letter - b'A') as usize;
            if seen_letters[slot] {
                return Err("snapshot has duplicate volume drive letters");
            }
            seen_letters[slot] = true;

            if (volume.root as usize) >= self.len() {
                return Err("snapshot names a volume root that is out of range");
            }
            if seen_roots.contains(&volume.root) {
                return Err("snapshot has multiple volumes sharing the same root entry");
            }
            seen_roots.push(volume.root);

            if self.is_dead(volume.root) {
                return Err("snapshot has a dead volume root entry");
            }
            if self.effective_parent(volume.root) != NO_PARENT {
                return Err("snapshot volume root does not have NO_PARENT");
            }
            let expected = [volume.letter, b':'];
            if self.name_bytes(volume.root) != expected {
                return Err("snapshot volume root name disagrees with its drive letter");
            }
        }
        Ok(())
    }

    /// Add a volume root such as `C:` and return its index.
    pub fn add_root(&mut self, name: &str) -> u32 {
        let index = self.push(NO_PARENT, name, DIR | SYNTHETIC, 0);
        let letter = name.as_bytes().first().copied().unwrap_or(b'C');
        self.volumes.push(VolumeRecord::new(letter, index));
        index
    }

    /// Append an entry under `parent` and return its index.
    ///
    /// A name longer than the 16-bit length field allows is not a name any
    /// filesystem will hand us, so it is truncated rather than rejected; the
    /// alternative would be to fail a whole volume scan over one bad record.
    pub fn push(&mut self, parent: u32, name: &str, flags: u16, size: u32) -> u32 {
        self.push_inner(NO_FID, parent, name, flags, size)
    }

    /// Append an entry that the journal can find again by `key`.
    pub fn push_with_fid(
        &mut self,
        key: u64,
        parent: u32,
        name: &str,
        flags: u16,
        size: u32,
    ) -> u32 {
        self.push_inner(key, parent, name, flags, size)
    }

    fn push_inner(&mut self, key: u64, parent: u32, name: &str, flags: u16, size: u32) -> u32 {
        let index = self.len() as u32;
        assert!(
            index != u32::MAX,
            "catalogue cannot hold more than u32::MAX entries"
        );

        let name_off = self.extra_names.len();
        assert!(
            name_off <= u32::MAX as usize,
            "name arena cannot exceed 4 GiB"
        );

        self.extra_names.extend_from_slice(name.as_bytes());
        self.extra.push(Entry {
            parent,
            name_off: name_off as u32,
            name_len: name.len().min(u16::MAX as usize) as u16,
            flags,
            size,
        });
        if key != NO_FID {
            self.delta.insert(key, index);
        }
        index
    }

    /// Records that directory `old` was renamed or moved to `new`, so any
    /// children whose immutable `Entry::parent` still holds `old` resolve
    /// through `new` until the next [`seal`](Catalog::seal).
    pub fn redirect_parent(&mut self, old: u32, new: u32) {
        if old == new {
            return;
        }
        // Collapse any existing 1-hop redirects that pointed to `old` so
        // repeated renames of the same folder never form long chains.
        for target in self.moved.values_mut() {
            if *target == old {
                *target = new;
            }
        }
        self.moved.insert(old, new);
    }

    /// Resolves `index`'s parent, following any live directory rename/move
    /// redirects in `moved`.
    #[must_use]
    pub fn effective_parent(&self, index: u32) -> u32 {
        let mut parent = self.entry(index).parent;
        if parent == NO_PARENT || self.moved.is_empty() {
            return parent;
        }
        for _ in 0..16 {
            let Some(&next) = self.moved.get(&parent) else {
                break;
            };
            if next == parent {
                break;
            }
            parent = next;
        }
        parent
    }

    /// Marks every non-root entry belonging to volume `root` as dead while
    /// leaving `root` itself and all sibling volumes untouched.
    pub fn mark_volume_entries_dead(&mut self, root: u32) {
        let len = self.len();
        if (root as usize) >= len {
            return;
        }
        // 0 = unknown, 1 = belongs to `root`, 2 = belongs to another volume / orphan.
        let mut state = vec![0u8; len];
        state[root as usize] = 1;
        let mut trail: Vec<usize> = Vec::with_capacity(32);

        for start in 0..len {
            if state[start] != 0 {
                continue;
            }
            trail.clear();
            let mut cur = start;
            let resolved = loop {
                if state[cur] != 0 {
                    break state[cur];
                }
                if trail.len() >= MAX_DEPTH {
                    break 2;
                }
                trail.push(cur);
                let parent = self.effective_parent(cur as u32);
                if parent == NO_PARENT || (parent as usize) >= len {
                    break 2;
                }
                cur = parent as usize;
            };
            for &node in &trail {
                state[node] = resolved;
            }
        }

        for (index, &belongs) in state.iter().enumerate() {
            if belongs == 1 && index != root as usize {
                self.mark_dead(index as u32);
            }
        }
    }

    /// Rebuild the full path of `index`, such as `C:\Windows\System32\cmd.exe`.
    ///
    /// # Panics
    ///
    /// If `index` is out of range.
    #[must_use]
    pub fn path(&self, index: u32) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(8);
        let mut cursor = index;
        let mut depth = 0;
        let mut truncated = false;
        loop {
            parts.push(self.name(cursor));
            let parent = self.effective_parent(cursor);
            depth += 1;
            if parent == NO_PARENT {
                break;
            }
            if depth >= MAX_DEPTH {
                truncated = true;
                break;
            }
            cursor = parent;
        }

        let mut out = String::with_capacity(parts.iter().map(|part| part.len() + 1).sum());
        if truncated {
            out.push_str("…\\");
        }
        for (position, part) in parts.iter().rev().enumerate() {
            if position > 0 {
                out.push('\\');
            }
            out.push_str(part);
        }
        out
    }

    /// The immediate children of `index`, in insertion order.
    ///
    /// Linear in the whole catalogue. Fine for a directory the user just
    /// opened; do not call it in a loop over results.
    #[must_use]
    pub fn children(&self, index: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for position in 0..self.len() {
            let position = position as u32;
            if !self.is_dead(position) && self.effective_parent(position) == index {
                out.push(position);
            }
        }
        out
    }

    /// The record whose key is `key`, or the volume root when the record is
    /// NTFS's own root directory.
    ///
    /// A parent link pointing at record 5 means "top of this volume", so the
    /// lookup has to know which volume it is answering for.
    #[must_use]
    pub fn find_parent(&self, key: u64, root: u32) -> Option<u32> {
        if fid_record(key) == 5 {
            return Some(root);
        }
        self.find_fid(key)
    }

    /// Drop everything but keep the allocated memory for the next build.
    pub fn clear(&mut self) {
        self.base = Section::Owned(Vec::new());
        self.base_names = Section::Owned(Vec::new());
        self.extra.clear();
        self.extra_names.clear();
        self.keys = Section::Owned(Vec::new());
        self.indices = Section::Owned(Vec::new());
        self.delta.clear();
        self.dead.clear();
        self.dead_count = 0;
        self.moved.clear();
        self.volumes.clear();
    }

    /// Hand back the space that doubling left unused.
    ///
    /// Growth doubles, so a finished build routinely sits on a reservation up
    /// to twice what it needs: measured on one volume, 48 MB of reservation for
    /// 27 MB of data, or 69 bytes per entry against 41 in use. A background
    /// process that lives for weeks must not keep that.
    pub fn shrink(&mut self) {
        self.extra.shrink_to_fit();
        self.extra_names.shrink_to_fit();
        self.dead.shrink_to_fit();
    }

    /// The file-record key of every entry, indexed by entry.
    ///
    /// The sorted array answers "which entry is this file"; this is the other
    /// direction, and it is only ever needed in bulk — when a volume is
    /// rescanned and its entries have to be pushed again under the same keys.
    /// One pass over the sorted array, so call it once and reuse it.
    #[must_use]
    pub fn file_keys_by_entry(&self) -> Vec<u64> {
        let mut keys = vec![NO_FID; self.len()];
        for (position, &index) in self.indices.as_slice().iter().enumerate() {
            if let Some(slot) = keys.get_mut(index as usize) {
                *slot = self.keys.as_slice()[position];
            }
        }
        for (&key, &index) in &self.delta {
            if let Some(slot) = keys.get_mut(index as usize) {
                *slot = key;
            }
        }
        keys
    }

    /// Fold the changes into a packed, sorted, delete-free catalogue.
    ///
    /// Three jobs in one pass, because each needs the same walk and doing them
    /// apart would copy the catalogue three times:
    ///
    /// * drop every entry marked deleted, plus anything whose parent was,
    /// * renumber what is left so the snapshot has no holes,
    /// * rebuild the sorted file-key array, which the journal needs to find an
    ///   entry again after a restart.
    ///
    /// Runs at the end of a build and whenever the journal has grown enough to
    /// be worth folding in; between those moments the catalogue is a mapping
    /// plus a short append list.
    pub fn seal(&mut self) {
        let old_len = self.len();
        let keys_by_index = self.file_keys_by_entry();

        // Pass 1: Determine liveness independently of index order so directories
        // renamed or moved to a higher-index parent keep their entire subtree,
        // while entries under deleted directories (or cycles) are dropped.
        // 0 = unvisited, 1 = visiting (cycle), 2 = alive, 3 = dead/orphaned.
        let mut state = vec![0u8; old_len];
        // Volume roots are structural anchors and must never be dropped or
        // aliased onto volume 0 (`C:`) during compaction.
        for volume in &self.volumes {
            let root = volume.root as usize;
            if root < old_len && self.effective_parent(volume.root) == NO_PARENT {
                state[root] = 2;
            }
        }
        let mut trail: Vec<usize> = Vec::with_capacity(32);
        for start in 0..old_len {
            if state[start] != 0 {
                continue;
            }
            trail.clear();
            let mut cur = start;
            let resolved = loop {
                if state[cur] == 2 || state[cur] == 3 {
                    break state[cur];
                }
                if state[cur] == 1 || self.is_dead(cur as u32) || trail.len() >= MAX_DEPTH {
                    break 3;
                }
                state[cur] = 1;
                trail.push(cur);
                let parent = self.effective_parent(cur as u32);
                if parent == NO_PARENT {
                    break 2;
                }
                if (parent as usize) >= old_len {
                    break 3;
                }
                cur = parent as usize;
            };
            for &node in &trail {
                state[node] = resolved;
            }
        }

        // Assign dense new indices for every alive entry first so any parent
        // (even one with old_parent > old_index) already has its final index.
        let mut remap = vec![NO_PARENT; old_len];
        let mut live_total = 0usize;
        for index in 0..old_len {
            if state[index] == 2 {
                remap[index] = live_total as u32;
                live_total += 1;
            }
        }

        let mut entries: Vec<Entry> = Vec::with_capacity(live_total);
        let mut names: Vec<u8> = Vec::with_capacity(self.name_bytes_used());
        for index in 0..old_len {
            if remap[index] == NO_PARENT {
                continue;
            }
            let index_u32 = index as u32;
            let entry = *self.entry(index_u32);
            let old_parent = self.effective_parent(index_u32);
            let new_parent = if old_parent == NO_PARENT {
                NO_PARENT
            } else {
                remap[old_parent as usize]
            };
            entries.push(entry.reparented(new_parent, names.len() as u32));
            names.extend_from_slice(self.name_bytes(index_u32));
        }

        let mut order: Vec<u32> = Vec::with_capacity(entries.len());
        for (index, &key) in keys_by_index.iter().enumerate() {
            if key == NO_FID || remap[index] == NO_PARENT {
                continue;
            }
            order.push(index as u32);
        }
        order.sort_unstable_by_key(|&old| {
            let old = old as usize;
            (keys_by_index[old], remap[old])
        });
        let mut keys: Vec<u64> = Vec::with_capacity(order.len());
        let mut indices: Vec<u32> = Vec::with_capacity(order.len());
        for old in order {
            let old = old as usize;
            keys.push(keys_by_index[old]);
            indices.push(remap[old]);
        }
        drop(keys_by_index);

        self.base = Section::Owned(entries);
        self.base_names = Section::Owned(names);
        self.extra = Vec::new();
        self.extra_names = Vec::new();
        self.keys = Section::Owned(keys);
        self.indices = Section::Owned(indices);
        self.delta = HashMap::new();
        self.dead = Vec::new();
        self.dead_count = 0;
        self.moved.clear();

        // Renumber the volume roots, which the journal reader starts from.
        // Every valid volume root was pinned alive above, so it always has a
        // distinct remapped slot and can never silently collapse to `0` (`C:`).
        for volume in &mut self.volumes {
            let mapped = remap
                .get(volume.root as usize)
                .copied()
                .unwrap_or(NO_PARENT);
            debug_assert_ne!(
                mapped, NO_PARENT,
                "volume root {}: lost during seal",
                char::from(volume.letter)
            );
            if mapped != NO_PARENT {
                volume.root = mapped;
            }
        }
    }

    /// Whether the catalogue is holding enough accumulated change to be worth
    /// a [`seal`](Catalog::seal).
    ///
    /// Compaction costs one pass over everything, so it is worth doing when the
    /// dead entries would otherwise be a tenth of the catalogue, or when the
    /// append list has grown past what a hash lookup should carry.
    #[must_use]
    pub fn wants_seal(&self) -> bool {
        (self.dead_count as usize > 20_000 && self.dead_count as usize > self.len() / 10)
            || self.delta.len() > 200_000
    }

    /// The five sections as the writer needs them, in index order.
    ///
    /// Entries and names come in two halves because a loaded catalogue keeps
    /// its snapshot mapped and its additions beside it; writing the halves back
    /// to back reproduces the single run a reader expects.
    #[must_use]
    pub(crate) fn save_parts(&self) -> SaveParts<'_> {
        SaveParts {
            base_entries: self.base.as_slice(),
            extra_entries: &self.extra,
            base_names: self.base_names.as_slice(),
            extra_names: &self.extra_names,
            keys: self.keys.as_slice(),
            indices: self.indices.as_slice(),
            volumes: &self.volumes,
        }
    }

    /// Rebuild a catalogue around a mapped snapshot.
    pub(crate) fn from_mapped(
        map: &std::sync::Arc<Mapping>,
        layout: &Layout,
        volumes: Vec<VolumeRecord>,
    ) -> Self {
        let base = Section::Mapped(
            std::sync::Arc::clone(map),
            layout.entries_at,
            layout.entries,
        );
        let base_names = Section::Mapped(std::sync::Arc::clone(map), layout.names_at, layout.names);
        let keys = Section::Mapped(std::sync::Arc::clone(map), layout.fids_at, layout.fids);
        let indices = Section::Mapped(std::sync::Arc::clone(map), layout.indices_at, layout.fids);
        Self {
            base,
            base_names,
            extra: Vec::new(),
            extra_names: Vec::new(),
            keys,
            indices,
            delta: HashMap::new(),
            dead: Vec::new(),
            dead_count: 0,
            moved: HashMap::new(),
            volumes,
        }
    }

    /// Whether the entries came from a snapshot rather than a build.
    #[must_use]
    pub fn is_mapped(&self) -> bool {
        self.base.is_mapped()
    }

    /// Mutable access for tests that need to arrange a corrupt catalogue.
    #[cfg(test)]
    fn entry_mut(&mut self, index: u32) -> &mut Entry {
        let base_len = self.base_len();
        &mut self.extra[index as usize - base_len]
    }
}

/// The five sections of a snapshot, borrowed from a live catalogue.
pub(crate) struct SaveParts<'a> {
    pub(crate) base_entries: &'a [Entry],
    pub(crate) extra_entries: &'a [Entry],
    pub(crate) base_names: &'a [u8],
    pub(crate) extra_names: &'a [u8],
    pub(crate) keys: &'a [u64],
    pub(crate) indices: &'a [u32],
    pub(crate) volumes: &'a [VolumeRecord],
}

impl SaveParts<'_> {
    /// Total entries across both halves.
    pub(crate) fn entries(&self) -> usize {
        self.base_entries.len() + self.extra_entries.len()
    }

    /// Total name bytes across both halves.
    pub(crate) fn names(&self) -> usize {
        self.base_names.len() + self.extra_names.len()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample() -> (Catalog, u32, u32) {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let windows = catalog.push(root, "Windows", DIR, 0);
        let system32 = catalog.push(windows, "System32", DIR, 0);
        let exe = catalog.push(system32, "cmd.exe", 0, 289_792);
        let unused = catalog.push(root, "pagefile.sys", HIDDEN | SYSTEM, SIZE_LARGE);
        (catalog, exe, unused)
    }

    #[test]
    fn entry_is_sixteen_bytes() {
        assert_eq!(size_of::<Entry>(), 16);
    }

    #[test]
    fn path_rebuilds_from_parents() {
        let (catalog, exe, _) = sample();
        assert_eq!(catalog.path(exe), r"C:\Windows\System32\cmd.exe");
    }

    #[test]
    fn root_path_is_the_volume_name() {
        let (catalog, _, _) = sample();
        assert_eq!(catalog.path(0), "C:");
    }

    #[test]
    fn flags_and_size_survive_round_trip() {
        let (catalog, _, unused) = sample();
        assert!(catalog.has(unused, HIDDEN));
        assert!(catalog.has(unused, SYSTEM));
        assert!(!catalog.is_dir(unused));
        assert_eq!(catalog.entry(unused).size(), SIZE_LARGE);
    }

    #[test]
    fn directories_are_marked() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("D:");
        assert!(catalog.is_dir(root));
        let file = catalog.push(root, "notes.txt", 0, 12);
        assert!(!catalog.is_dir(file));
    }

    #[test]
    fn name_returns_only_the_component() {
        let (catalog, exe, _) = sample();
        assert_eq!(catalog.name(exe), "cmd.exe");
    }

    #[test]
    fn children_lists_directly_nested_entries() {
        let (catalog, _, _) = sample();
        let root_children = catalog.children(0);
        assert_eq!(root_children.len(), 2);
        assert_eq!(catalog.name(root_children[0]), "Windows");
        assert_eq!(catalog.name(root_children[1]), "pagefile.sys");
    }

    #[test]
    fn clear_keeps_capacity() {
        let (mut catalog, _, _) = sample();
        let capacity = catalog.memory_bytes();
        catalog.clear();
        assert!(catalog.is_empty());
        assert_eq!(catalog.memory_bytes(), capacity);
    }

    #[test]
    fn memory_budget_for_three_million_names() {
        // The number the design is built around: 16 bytes per entry plus a name
        // arena averaging twenty bytes puts three million files near 110 MB,
        // where Windows Search spends 136 MB private on a fraction of the
        // machine.
        let mut catalog = Catalog::with_capacity(3_000_000, 60_000_000);
        let root = catalog.add_root("C:");
        for index in 0..1000 {
            catalog.push(root, &format!("file-{index:05}.txt"), 0, 0);
        }
        assert!(catalog.memory_bytes() >= 3_000_000 * size_of::<Entry>());
    }

    #[test]
    fn keys_carry_the_volume() {
        // Every volume has a record 5 and a record 12345; a key that ignored
        // the volume would let one file answer for three.
        assert_ne!(fid_key(0, 12345), fid_key(1, 12345));
        assert_eq!(fid_volume(fid_key(2, 99)), 2);
        assert_eq!(fid_record(fid_key(2, 99)), 99);
        // Volume 0 offsets to one, so record zero is a key, not the sentinel.
        assert_eq!(fid_key(0, 0), 1_u64 << 48);
        assert_ne!(fid_key(0, 0), NO_FID);
    }

    #[test]
    fn find_fid_returns_the_entry_pushed_with_that_key() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let key = fid_key(0, 42);
        let index = catalog.push_with_fid(key, root, "report.docx", 0, 10);
        assert_eq!(catalog.find_fid(key), Some(index));
        assert_eq!(catalog.find_fid(fid_key(0, 43)), None);
        assert_eq!(catalog.find_fid(NO_FID), None);
    }

    #[test]
    fn a_deleted_entry_is_no_longer_found_by_its_key() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let key = fid_key(0, 7);
        let index = catalog.push_with_fid(key, root, "gone.txt", 0, 0);
        assert!(catalog.mark_dead(index));
        assert!(!catalog.mark_dead(index), "a second delete is a no-op");
        assert_eq!(catalog.find_fid(key), None);
        assert!(catalog.is_dead(index));
        // The root and the deleted file were the only entries.
        assert_eq!(catalog.live_len(), 1);
    }

    #[test]
    fn a_renamed_entry_is_found_by_its_new_name() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let key = fid_key(0, 9);
        let before = catalog.push_with_fid(key, root, "old.txt", 0, 0);
        catalog.mark_dead(before);
        let after = catalog.push_with_fid(key, root, "new.txt", 0, 0);
        assert_eq!(catalog.find_fid(key), Some(after));
        assert_eq!(catalog.name(after), "new.txt");
    }

    #[test]
    fn seal_drops_the_deleted_and_renumbers() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let doomed = catalog.push(root, "doomed", DIR, 0);
        catalog.push(doomed, "child.txt", 0, 0);
        catalog.push(root, "kept.txt", 0, 0);
        let key = fid_key(0, 11);
        catalog.push_with_fid(key, root, "known.txt", 0, 0);
        catalog.mark_dead(doomed);
        catalog.seal();

        // The root, `kept.txt` and `known.txt`: the directory and its child are
        // both gone, because a child of a deleted directory has no path.
        assert_eq!(catalog.len(), 3);
        assert_eq!(catalog.dead_count, 0);
        assert_eq!(catalog.find_fid(key), Some(2));
        assert_eq!(catalog.path(2), r"C:\known.txt");
        assert_eq!(catalog.volume_root(b'C'), Some(0));
    }

    #[test]
    fn seal_keeps_the_sorted_key_array_searchable() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        for record in [900_u64, 12, 5000, 3] {
            catalog.push_with_fid(fid_key(0, record), root, &format!("f{record}"), 0, 0);
        }
        catalog.seal();
        for record in [900_u64, 12, 5000, 3] {
            let index = catalog.find_fid(fid_key(0, record));
            assert!(index.is_some(), "record {record} went missing");
            assert_eq!(catalog.name(index.unwrap()), format!("f{record}"));
        }
    }

    #[test]
    fn a_parent_record_five_means_the_volume_root() {
        let (catalog, _, _) = sample();
        assert_eq!(catalog.find_parent(fid_key(0, 5), 0), Some(0));
        // Any other unknown record is simply unknown.
        assert_eq!(catalog.find_parent(fid_key(0, 77), 0), None);
    }

    #[test]
    fn a_deep_chain_stops_instead_of_looping() {
        // A catalogue corrupted into a cycle must not hang the path builder.
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let first = catalog.push(root, "a", DIR, 0);
        let second = catalog.push(first, "b", DIR, 0);
        // Point `a`'s parent back at its own child: the walk now leads in a
        // circle and can only end by depth.
        catalog.entry_mut(first).parent = second;
        let path = catalog.path(second);
        assert!(path.starts_with('…'), "{path}");
    }

    #[test]
    fn renamed_directory_preserves_subtree_before_and_after_seal() {
        let mut catalog = Catalog::new();
        let root = catalog.add_root("C:");
        let dir_key = fid_key(0, 10);
        let file_key = fid_key(0, 11);
        let old_dir = catalog.push_with_fid(dir_key, root, "OldName", DIR, 0);
        let child = catalog.push_with_fid(file_key, old_dir, "report.txt", 0, 12);
        // Simulate renaming `OldName` -> `NewName` placed at a higher index than `child`.
        catalog.mark_dead(old_dir);
        let new_dir = catalog.push_with_fid(dir_key, root, "NewName", DIR, 0);
        catalog.redirect_parent(old_dir, new_dir);

        assert_eq!(catalog.path(child), r"C:\NewName\report.txt");
        catalog.seal();
        let sealed_child = catalog.find_fid(file_key).expect("child survives seal");
        assert_eq!(catalog.path(sealed_child), r"C:\NewName\report.txt");
    }

    #[test]
    fn mark_volume_entries_dead_preserves_sibling_volumes() {
        let mut catalog = Catalog::new();
        let c_root = catalog.add_root("C:");
        let c_file = catalog.push_with_fid(fid_key(0, 1), c_root, "c.txt", 0, 0);
        let d_root = catalog.add_root("D:");
        let d_file = catalog.push_with_fid(fid_key(1, 2), d_root, "d.txt", 0, 0);

        catalog.mark_volume_entries_dead(c_root);
        assert!(!catalog.is_dead(c_root));
        assert!(catalog.is_dead(c_file));
        assert!(!catalog.is_dead(d_root));
        assert!(!catalog.is_dead(d_file));
    }

    #[test]
    fn seal_preserves_every_volume_root_and_passes_validation() {
        let mut catalog = Catalog::new();
        let c_root = catalog.add_root("C:");
        let c_file = catalog.push_with_fid(fid_key(0, 10), c_root, "c.txt", 0, 1);
        let d_root = catalog.add_root("D:");
        let d_file = catalog.push_with_fid(fid_key(1, 20), d_root, "d.txt", 0, 1);
        let g_root = catalog.add_root("G:");
        let g_file = catalog.push_with_fid(fid_key(2, 30), g_root, "g.txt", 0, 1);

        catalog.mark_dead(c_file);
        // Even if a caller erroneously marks a volume root dead, seal must not
        // collapse D:'s root onto C:'s root (0).
        catalog.mark_dead(d_root);
        catalog.seal();

        assert!(catalog.validate_volumes().is_ok());
        assert_eq!(catalog.volume_index_by_letter(b'C'), Some(0));
        assert_eq!(catalog.volume_index_by_letter(b'D'), Some(1));
        assert_eq!(catalog.volume_index_by_letter(b'G'), Some(2));
        assert_eq!(catalog.volume_index_by_letter(b'g'), Some(2));
        assert_ne!(catalog.volume_root(b'C'), catalog.volume_root(b'D'));
        assert_ne!(catalog.volume_root(b'D'), catalog.volume_root(b'G'));
        let _ = (d_file, g_file);
        let g_idx = catalog.find_fid(fid_key(2, 30)).expect("G file survives");
        assert_eq!(catalog.path(g_idx), r"G:\g.txt");
    }

    #[test]
    fn validate_volumes_rejects_aliased_roots() {
        let mut catalog = Catalog::new();
        let c_root = catalog.add_root("C:");
        let _d_root = catalog.add_root("D:");
        catalog.volumes_mut()[1].root = c_root;
        assert!(catalog.validate_volumes().is_err());
    }
}
