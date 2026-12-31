//! Reading a whole volume through the NTFS Master File Table.
//!
//! `FSCTL_ENUM_USN_DATA` returns every record on the volume in a single cheap
//! pass over metadata, without opening a single file. That is what makes a
//! three-million-entry index take seconds instead of the hours a directory
//! walk would need — and it is also why this path requires elevation while
//! [`crate::scan::walk`] does not.
//!
//! Two things the MFT does not provide, both of which shape the code below:
//!
//! * **No file size.** The USN record carries the name, the record number, the
//!   parent record number and the attribute bits — nothing else. Size stays
//!   zero on this path, which the UI has to read as "unknown" rather than
//!   "empty".
//! * **No order.** A child is routinely listed before its directory, so the
//!   catalogue cannot be filled while records arrive. They are collected,
//!   sorted by parent, then walked breadth-first from the root.
//!
//! # Why the ioctl is driven by hand
//!
//! A single `DeviceIoControl` call can **fail to return**. That is not a
//! theory: on this machine one call scrolled through cached `$MFT` pages for
//! minutes — a hundred percent kernel CPU, not one byte transferred — and a
//! `for entry in volume.mft()` loop had no way to notice, and no way to stop.
//! The whole service hung on one damaged volume.
//!
//! So each call is timed: a watchdog thread cancels one that overruns, and the
//! enumeration resumes past the window it was stuck on. A bad stretch of record
//! numbers costs that stretch — which is usually a run of record numbers that
//! hold nothing at all — not the volume and not the service.
//!
//! The calls themselves are plain synchronous `DeviceIoControl`, opened exactly
//! the way the volume-handle documentation says. An overlapped volume handle
//! does **not** work for this ioctl: the very first call fails with "end of
//! file", which is how an attempt to make the scan cancellable once turned
//! every volume into a directory walk.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_HANDLE_EOF, ERROR_OPERATION_ABORTED, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl};
use windows::core::PCWSTR;

use crate::catalog::{Catalog, DIR, HIDDEN, SYSTEM, fid_key};
use crate::scan::{Skip, Stats};

/// NTFS keeps the root directory in record 5, and every top-level entry points
/// at it as its parent.
const ROOT_RECORD: u64 = 5;

/// Low 48 bits of a file reference: the record number into `$MFT`.
const RECORD_NUMBER_MASK: u64 = (1 << 48) - 1;

/// `FSCTL_ENUM_USN_DATA`, from `winioctl.h`.
const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;

/// Bytes per `FSCTL_ENUM_USN_DATA` call.
///
/// Much smaller than it could be, and that is the point. **The kernel fills the
/// buffer before it returns**, so the buffer size is a licence to scroll: ask
/// for four megabytes and a call may walk a long stretch of record numbers it
/// will not report before it can hand anything back. On this machine that was
/// the difference between six seconds and a call that never returned. A quarter
/// of a megabyte still carries a couple of thousand records, so the extra
/// ioctls cost nothing measurable.
const BUFFER_BYTES: usize = 256 << 10;

/// Milliseconds one enumeration call may run before the watchdog cancels it.
const CALL_TIMEOUT_MS: u64 = 4_000;

/// How often the watchdog looks at the clock.
const WATCH_TICK_MS: u64 = 100;

/// Record numbers to jump the first time a call gets stuck, multiplied by four
/// for each further stall.
///
/// The stuck call started at `start` and had to scroll some unknown distance to
/// fill its buffer, so the trouble is ahead of `start` — but how far ahead is
/// unknown. Starting small keeps the loss at tens of thousands of records in
/// the ordinary case, and quadrupling reaches the far end of a large `$MFT` in
/// a handful of attempts.
const FIRST_SKIP: u64 = 1 << 16;

/// How many stalls one volume gets before the rest of it is left unindexed.
const MAX_STALLS: u32 = 6;

/// Records between progress reports, so a slow volume never looks dead.
const PROGRESS_EVERY: usize = 200_000;

/// How long a single enumeration call is allowed to take, for callers that want
/// to say so in a message.
#[must_use]
pub const fn stall_timeout() -> Duration {
    Duration::from_millis(CALL_TIMEOUT_MS)
}

/// Hidden and system are the same bits in every record version.
const ATTR_HIDDEN: u32 = 0x0000_0002;
const ATTR_SYSTEM: u32 = 0x0000_0004;
const ATTR_DIRECTORY: u32 = 0x0000_0010;

// Field offsets in the two record versions. Written out rather than read
// through a struct because both records are packed and their tail is
// byte-aligned against the name, and written out **from the header** because
// getting them wrong fails silently: a wrong offset reads `SecurityId` as the
// name length, every record is then rejected as zero-length, and the volume
// comes back with no entries and no error. That is exactly what happened.
//
// `USN_RECORD_V2` — 60 bytes, `FileAttributes` after `SecurityId`:
pub(crate) const V2_ATTRIBUTES: usize = 52;
pub(crate) const V2_NAME_LEN: usize = 56;
pub(crate) const V2_NAME_AT: usize = 58;
//
// `USN_RECORD_V3` — 76 bytes, both reference numbers are 128 bits, so every
// field after them shifts by 16:
const V3_ATTRIBUTES: usize = 68;
const V3_NAME_LEN: usize = 72;
const V3_NAME_AT: usize = 74;

/// What a scan reports while it runs.
pub enum Event {
    /// `records` have been collected from this volume so far.
    Progress(usize),
    /// One call hung and was cancelled; the scan resumes at record number `to`.
    Stalled { from: u64, to: u64, attempt: u32 },
    /// The volume stalled [`MAX_STALLS`] times; the rest of it is unindexed.
    GaveUp { attempt: u32 },
    /// The scan hit the entry limit and stopped with the volume unfinished.
    Capped { limit: usize },
}

/// Input to `FSCTL_ENUM_USN_DATA`, `MFT_ENUM_DATA_V1`.
///
/// The two version words are what ask for `USN_RECORD_V2` specifically. V3
/// records carry 128-bit identifiers, and those identifiers are ordinary 64-bit
/// references zero-extended — which is exactly the shape that once made an
/// entire volume come back empty, because a 64-bit reader was handed 128 bits.
#[repr(C)]
#[derive(Clone, Copy)]
struct EnumInput {
    start_fid: u64,
    low_usn: i64,
    high_usn: i64,
    min_major: u16,
    max_major: u16,
}

/// What one enumeration call produced.
enum Chunk {
    /// The volume has no more records.
    Done,
    /// `bytes` bytes of buffer: an eight-byte next-cursor, then whole records.
    Records(usize),
    /// The call did not return in time and was cancelled.
    Stalled,
}

/// One MFT record, before the tree is known.
#[derive(Clone, Copy)]
struct Raw {
    fid: u64,
    parent: u64,
    name_off: u32,
    name_len: u16,
    flags: u16,
}

/// Why a record was not used.
enum Reject {
    /// An identifier wider than 64 bits, so it has no record number (ReFS).
    Wide,
    /// The record does not parse: unknown version, or a field runs off the end.
    Malformed,
}

/// A handle on a volume, plus the watchdog that can break a call that will not
/// return on its own.
struct Reader {
    handle: HANDLE,
    watch: Arc<Watchdog>,
    watcher: Option<JoinHandle<()>>,
}

impl Reader {
    fn open(letter: char) -> io::Result<Self> {
        let path: Vec<u16> = format!("\\\\.\\{letter}:")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `path` is a null-terminated wide string that outlives the
        // call; the security attributes and template are optional and omitted.
        //
        // `FILE_GENERIC_READ` rather than `GENERIC_READ`: a volume handle does
        // not get the generic mapping applied the way a file handle does, and
        // the access must include `FILE_READ_DATA` for the enumeration to be
        // permitted at all. Synchronous, too — see the module comment.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES::default(),
                None,
            )
        }
        .map_err(|error| {
            io::Error::other(format!(
                "打开卷 {letter}: 失败（{error}），读取 MFT 需要管理员"
            ))
        })?;

        let watch = Arc::new(Watchdog::default());
        let watcher = spawn_watchdog(Arc::clone(&watch));
        Ok(Self {
            handle,
            watch,
            watcher: Some(watcher),
        })
    }

    /// Read the next buffer of records starting at record number `start`.
    fn chunk(&mut self, start: u64, buffer: &mut [u8]) -> io::Result<Chunk> {
        let input = EnumInput {
            start_fid: start,
            low_usn: 0,
            high_usn: i64::MAX,
            min_major: 2,
            max_major: 2,
        };
        let mut bytes = 0_u32;
        self.watch.begin(self.handle);
        // SAFETY: both buffers are live for the whole call and passed with
        // exactly the lengths given; the call is synchronous, so no pointer
        // outlives it.
        let issued = unsafe {
            DeviceIoControl(
                self.handle,
                FSCTL_ENUM_USN_DATA,
                Some(ptr::from_ref(&input).cast()),
                size_of::<EnumInput>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                Some(&mut bytes),
                None,
            )
        };
        let cancelled = self.watch.end();

        if let Err(error) = issued {
            // A watchdog kill can surface as whatever the filesystem felt like
            // returning, so it is checked first.
            if cancelled || error.code() == ERROR_OPERATION_ABORTED.into() {
                return Ok(Chunk::Stalled);
            }
            // End of file is how the enumeration says "nothing left", not a
            // failure. Treating it as one is what once sent every volume, C:
            // included, to the directory walk.
            if error.code() == ERROR_HANDLE_EOF.into() {
                return Ok(Chunk::Done);
            }
            return Err(io::Error::other(format!(
                "FSCTL_ENUM_USN_DATA: {}",
                error.message()
            )));
        }

        let bytes = bytes as usize;
        // Eight bytes is only the next-cursor: nothing left to enumerate.
        Ok(if bytes <= size_of::<u64>() {
            Chunk::Done
        } else {
            Chunk::Records(bytes)
        })
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.watch.stop();
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        // SAFETY: opened here, unused afterwards.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// The clock the watchdog and the caller agree on.
fn now_ms() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Cancels an enumeration call that has been running too long.
///
/// A separate thread rather than a timer on the call itself: the call is
/// synchronous and cannot check anything while it is inside the kernel, which
/// is precisely the state it has to be rescued from.
#[derive(Default)]
struct WatchState {
    /// Active raw handle while a synchronous ioctl is in flight, or `0` when idle.
    handle: usize,
    /// Start timestamp from [`now_ms`], or `0` when idle.
    started: u64,
    /// Whether the current call was cancelled by the watchdog.
    fired: bool,
}

#[derive(Default)]
struct Watchdog {
    inner: Mutex<WatchState>,
    stop: AtomicBool,
}

impl Watchdog {
    fn begin(&self, handle: HANDLE) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.fired = false;
            guard.handle = handle.0 as usize;
            guard.started = now_ms().max(1);
        }
    }

    /// Mark the call finished, and report whether the watchdog killed it.
    /// Synchronizes with the watchdog thread so `CancelIoEx` can never race
    /// against `CloseHandle` or a subsequent call.
    fn end(&self) -> bool {
        if let Ok(mut guard) = self.inner.lock() {
            guard.handle = 0;
            guard.started = 0;
            guard.fired
        } else {
            false
        }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut guard) = self.inner.lock() {
            guard.handle = 0;
            guard.started = 0;
        }
    }
}

fn spawn_watchdog(watch: Arc<Watchdog>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !watch.stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(WATCH_TICK_MS));
            let Ok(mut guard) = watch.inner.lock() else {
                continue;
            };
            if guard.started == 0 || guard.handle == 0 || guard.fired {
                continue;
            }
            if now_ms().saturating_sub(guard.started) < CALL_TIMEOUT_MS {
                continue;
            }
            guard.fired = true;
            // SAFETY: `guard` is held, so `end()` / `Drop` cannot close the
            // handle until `CancelIoEx` returns.
            unsafe {
                let _ = CancelIoEx(HANDLE(guard.handle as *mut c_void), None);
            }
        }
    })
}

/// Read an entire NTFS volume into `catalog` under `root`.
///
/// `letter` is the drive letter, `'C'` rather than `"C:"`. Directories matching
/// `skip` are dropped along with everything under them; entries whose parent
/// never appears are dropped too, because a path that cannot be rebuilt is
/// worse than no result. `events` receives progress and any stall, so the
/// caller can say what the scan is doing while it does it.
///
/// # Errors
///
/// If the volume cannot be opened. For a fixed disk that means the process is
/// not elevated, which the caller treats as "fall back to the directory walk"
/// rather than as a failure to report.
pub fn read_volume(
    catalog: &mut Catalog,
    root: u32,
    letter: char,
    skip: &Skip,
    events: &mut dyn FnMut(Event),
) -> Result<Stats, io::Error> {
    let slot = catalog.volume_index(root);
    let mut reader = Reader::open(letter)?;
    let mut buffer = vec![0_u8; BUFFER_BYTES];
    let mut collector = Collector::new(skip);

    let mut start = 0_u64;
    let mut stalls = 0_u32;
    let mut skip_by = FIRST_SKIP;
    let limit = skip.max_entries();

    loop {
        match reader.chunk(start, &mut buffer)? {
            Chunk::Done => break,
            Chunk::Records(bytes) => {
                // The first eight bytes are the cursor to hand back in.
                let next = u64_at(&buffer, 0).unwrap_or(0);
                let before = collector.rows.len() / PROGRESS_EVERY;
                collector.parse(&buffer[size_of::<u64>()..bytes]);
                if collector.rows.len() / PROGRESS_EVERY != before {
                    events(Event::Progress(collector.rows.len()));
                }
                // A cursor that does not move would re-read the same buffer
                // forever. That is a kernel bug or a damaged volume; either
                // way, the scan stops rather than spins.
                if next <= start {
                    break;
                }
                start = next;
                stalls = 0;
                skip_by = FIRST_SKIP;
            }
            Chunk::Stalled => {
                stalls += 1;
                if stalls > MAX_STALLS {
                    events(Event::GaveUp { attempt: stalls });
                    break;
                }
                let from = start;
                start = start.saturating_add(skip_by);
                skip_by = skip_by.saturating_mul(4);
                events(Event::Stalled {
                    from,
                    to: start,
                    attempt: stalls,
                });
                // The abandoned call may still write where the old buffer was,
                // so it is leaked rather than reused.
                let dead = std::mem::replace(&mut buffer, vec![0_u8; BUFFER_BYTES]);
                std::mem::forget(dead);
            }
        }

        if catalog.len() + collector.rows.len() >= limit {
            // Hitting the limit is a different outcome from finishing the
            // volume, and one the caller has to be able to tell apart: the
            // records that were not read are not "skipped by rule", they are
            // simply absent, and only a rescan brings them back.
            events(Event::Capped { limit });
            break;
        }
    }
    events(Event::Progress(collector.rows.len()));

    // Sorting by parent turns "give me the children of this directory" into a
    // contiguous slice, which is what lets the walk below avoid a hash map per
    // directory — the structure that would otherwise dominate memory here.
    let mut rows = collector.rows;
    let names = collector.names;
    rows.sort_unstable_by_key(|row| (row.parent, row.fid));

    let mut first_child: HashMap<u64, u32> = HashMap::with_capacity(rows.len() / 4);
    for (position, row) in rows.iter().enumerate() {
        first_child.entry(row.parent).or_insert(position as u32);
    }

    let mut stats = Stats {
        errors: collector.unreadable,
        ..Stats::default()
    };
    let mut visited: HashSet<u64> = HashSet::with_capacity(rows.len() / 8);
    visited.insert(ROOT_RECORD);

    // Breadth-first from the root. Depth-first would be one `Vec` cheaper but
    // would put every child of the first directory ahead of everything else in
    // the catalogue, and insertion order is the tie-breaker the query uses.
    let mut queue: Vec<(u64, u32)> = vec![(ROOT_RECORD, root)];
    let mut head = 0_usize;

    while head < queue.len() {
        let (fid, parent_index) = queue[head];
        head += 1;

        let Some(&first) = first_child.get(&fid) else {
            continue;
        };
        let mut position = first as usize;
        while position < rows.len() {
            let row = rows[position];
            if row.parent != fid {
                break;
            }
            position += 1;

            let start = row.name_off as usize;
            let end = start + row.name_len as usize;
            let Ok(name) = std::str::from_utf8(&names[start..end]) else {
                continue;
            };

            let index =
                catalog.push_with_fid(fid_key(slot, row.fid), parent_index, name, row.flags, 0);
            if row.flags & DIR != 0 {
                stats.dirs += 1;
                // Hard links put the same directory in several parents; the
                // first one wins and the subtree is walked only once.
                if visited.insert(row.fid) {
                    queue.push((row.fid, index));
                }
            } else {
                stats.files += 1;
            }

            if catalog.len() >= limit {
                events(Event::Capped { limit });
                return Ok(stats);
            }
        }
    }

    // Everything the walk never reached: deleted records still listed in the
    // MFT, entries whose parent was filtered out, and hard links beyond the
    // first. Counted rather than silently dropped.
    stats.skipped += rows.len().saturating_sub(stats.total());
    stats.skipped += collector.wide + collector.unknown;
    Ok(stats)
}

/// Collects records out of enumeration buffers.
struct Collector<'a> {
    rows: Vec<Raw>,
    names: Vec<u8>,
    skip: &'a Skip,
    unreadable: usize,
    wide: usize,
    unknown: usize,
}

impl<'a> Collector<'a> {
    fn new(skip: &'a Skip) -> Self {
        Self {
            rows: Vec::new(),
            names: Vec::new(),
            skip,
            unreadable: 0,
            wide: 0,
            unknown: 0,
        }
    }

    /// Walk every whole record in one enumeration buffer.
    fn parse(&mut self, buffer: &[u8]) {
        let mut at = 0_usize;
        while at + size_of::<u32>() <= buffer.len() {
            let Some(length) = u32_at(buffer, at) else {
                break;
            };
            let length = length as usize;
            // A length that runs off the end means the buffer lost its frame.
            // The next buffer starts at a record boundary, so stop here instead
            // of guessing where the following record begins.
            if length < 8 || at + length > buffer.len() {
                self.unreadable += 1;
                break;
            }
            match self.one(&buffer[at..at + length]) {
                Ok(()) => {}
                Err(Reject::Wide) => self.wide += 1,
                Err(Reject::Malformed) => self.unreadable += 1,
            }
            at += length;
        }
    }

    /// Take one record, or say why not.
    fn one(&mut self, record: &[u8]) -> Result<(), Reject> {
        let major = u16_at(record, 4).ok_or(Reject::Malformed)?;
        // Field offsets differ between versions and are read by hand rather
        // than through a struct, because the record is packed and its padding
        // is not something to rely on.
        let (record_number, parent, attributes, name_at, name_len) = match major {
            2 => (
                u64_at(record, 8).ok_or(Reject::Malformed)?,
                u64_at(record, 16).ok_or(Reject::Malformed)?,
                u32_at(record, V2_ATTRIBUTES).ok_or(Reject::Malformed)?,
                u16_at(record, V2_NAME_AT).ok_or(Reject::Malformed)? as usize,
                u16_at(record, V2_NAME_LEN).ok_or(Reject::Malformed)? as usize,
            ),
            3 => {
                let high = u64_at(record, 16).ok_or(Reject::Malformed)?;
                let parent_high = u64_at(record, 32).ok_or(Reject::Malformed)?;
                if high != 0 || parent_high != 0 {
                    return Err(Reject::Wide);
                }
                (
                    u64_at(record, 8).ok_or(Reject::Malformed)?,
                    u64_at(record, 24).ok_or(Reject::Malformed)?,
                    u32_at(record, V3_ATTRIBUTES).ok_or(Reject::Malformed)?,
                    u16_at(record, V3_NAME_AT).ok_or(Reject::Malformed)? as usize,
                    u16_at(record, V3_NAME_LEN).ok_or(Reject::Malformed)? as usize,
                )
            }
            _ => return Err(Reject::Malformed),
        };

        let fid = record_number & RECORD_NUMBER_MASK;
        let parent = parent & RECORD_NUMBER_MASK;
        if fid == ROOT_RECORD || name_len == 0 {
            return Ok(());
        }
        // A name never starts inside its own record header, so a smaller offset
        // means the record was read with the wrong field layout. Checked, not
        // assumed: a wrong layout otherwise yields garbage names and empty
        // volumes without a single error to point at.
        let header = if major == 2 { 60 } else { 76 };
        if name_at < header || !name_len.is_multiple_of(2) {
            return Err(Reject::Malformed);
        }
        let Some(units) = record.get(name_at..name_at + name_len) else {
            return Err(Reject::Malformed);
        };
        let name: String = String::from_utf16_lossy(
            &units
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect::<Vec<u16>>(),
        );
        if name.is_empty() || is_metadata(parent, &name) {
            return Ok(());
        }

        let is_dir = attributes & ATTR_DIRECTORY != 0;
        if is_dir && self.skip.excludes(&name) {
            return Ok(());
        }
        let mut flags = if is_dir { DIR } else { 0 };
        if attributes & ATTR_HIDDEN != 0 {
            flags |= HIDDEN;
        }
        if attributes & ATTR_SYSTEM != 0 {
            flags |= SYSTEM;
        }

        self.rows.push(Raw {
            fid,
            parent,
            name_off: self.names.len() as u32,
            name_len: name.len().min(u16::MAX as usize) as u16,
            flags,
        });
        self.names.extend_from_slice(name.as_bytes());
        Ok(())
    }
}

/// Little-endian field readers, `None` when the field runs off the record.
fn u16_at(buffer: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buffer.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(buffer: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buffer.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(buffer: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(buffer.get(at..at + 8)?.try_into().ok()?))
}

/// Whether a record is one of NTFS's own bookkeeping entries.
///
/// `$MFT`, `$LogFile`, `$Bitmap` and the rest all live in the volume root and
/// every one of their names starts with `$`. The root scoping is the whole
/// point: applied at every level, the prefix rule also swallowed any folder
/// literally named `$something`, and everything behind it disappeared from the
/// index without leaving a trace.
///
/// `$Recycle.Bin` stays out too, but by `Skip` and on purpose: its contents are
/// renamed to `$R3F2A1.docx`, so indexing them would not help anyone find the
/// file they deleted — the original name only exists inside the `$I` sibling.
fn is_metadata(parent: u64, name: &str) -> bool {
    parent == ROOT_RECORD && name.starts_with('$')
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// A synthetic `USN_RECORD_V2`, laid out by the book.
    ///
    /// The `SecurityId` field is filled with a large value on purpose: it sits
    /// exactly where a wrong reader looks for the name length, so a synthetic
    /// record that leaves it zero would pass a reader that had its offsets
    /// wrong. That is not a hypothetical — it is how every volume went to zero
    /// entries while the tests stayed green.
    fn v2(record: u64, parent: u64, attributes: u32, name: &str) -> Vec<u8> {
        let name: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = name.len() * 2;
        let mut out = vec![0_u8; 60 + name_bytes];
        let length = out.len() as u32;
        out[0..4].copy_from_slice(&length.to_le_bytes());
        out[4..6].copy_from_slice(&2_u16.to_le_bytes());
        out[8..16].copy_from_slice(&record.to_le_bytes());
        out[16..24].copy_from_slice(&parent.to_le_bytes());
        out[48..52].copy_from_slice(&256_u32.to_le_bytes());
        out[V2_ATTRIBUTES..V2_ATTRIBUTES + 4].copy_from_slice(&attributes.to_le_bytes());
        out[V2_NAME_LEN..V2_NAME_LEN + 2].copy_from_slice(&(name_bytes as u16).to_le_bytes());
        out[V2_NAME_AT..V2_NAME_AT + 2].copy_from_slice(&60_u16.to_le_bytes());
        for (position, unit) in name.iter().enumerate() {
            out[60 + position * 2..62 + position * 2].copy_from_slice(&unit.to_le_bytes());
        }
        out
    }

    fn collect(records: &[Vec<u8>]) -> Collector<'static> {
        static NONE: std::sync::LazyLock<Skip> = std::sync::LazyLock::new(Skip::none);
        let mut collector = Collector::new(&NONE);
        let joined: Vec<u8> = records.concat();
        collector.parse(&joined);
        collector
    }

    #[test]
    fn a_v2_record_becomes_a_row() {
        let collector = collect(&[v2(0x42, 5, 0, "notes.txt")]);
        assert_eq!(collector.rows.len(), 1);
        assert_eq!(collector.rows[0].fid, 0x42);
        assert_eq!(collector.rows[0].parent, 5);
        assert_eq!(collector.rows[0].flags, 0);
        assert_eq!(collector.names, b"notes.txt");
    }

    #[test]
    fn directories_hidden_and_system_carry_their_bits() {
        let collector = collect(&[v2(7, 5, ATTR_DIRECTORY | ATTR_HIDDEN, "docs")]);
        let flags = collector.rows[0].flags;
        assert_ne!(flags & DIR, 0);
        assert_ne!(flags & HIDDEN, 0);
        assert_eq!(flags & SYSTEM, 0);
    }

    #[test]
    fn only_the_volume_root_hides_dollar_names() {
        // Metafiles: hidden whatever they are.
        assert!(is_metadata(ROOT_RECORD, "$MFT"));
        assert!(is_metadata(ROOT_RECORD, "$Recycle.Bin"));
        // A folder a user made called `$archive` keeps its subtree.
        assert!(!is_metadata(1234, "$archive"));
        // And an ordinary name was never affected.
        assert!(!is_metadata(ROOT_RECORD, "Windows"));
    }

    #[test]
    fn a_dollar_record_at_the_root_is_dropped() {
        let collector = collect(&[v2(0x11, ROOT_RECORD, 0, "$LogFile")]);
        assert!(collector.rows.is_empty());
    }

    #[test]
    fn the_root_record_itself_is_skipped() {
        let collector = collect(&[v2(ROOT_RECORD, ROOT_RECORD, ATTR_DIRECTORY, ".")]);
        assert!(collector.rows.is_empty());
    }

    #[test]
    fn a_truncated_record_does_not_lose_the_rest() {
        // The second record claims a length past the end of the buffer; the
        // parse stops there and counts it, rather than resynchronising on a
        // byte that might be the middle of a name.
        let mut records = v2(1, 5, 0, "a.txt");
        let mut broken = v2(2, 5, 0, "b.txt");
        broken[0..4].copy_from_slice(&9999_u32.to_le_bytes());
        records.extend_from_slice(&broken);
        let collector = collect(&[records]);
        assert_eq!(collector.rows.len(), 1);
        assert_eq!(collector.unreadable, 1);
    }

    /// A synthetic `USN_RECORD_V3`, 128-bit identifiers and all.
    fn v3(record: u128, parent: u128, attributes: u32, name: &str) -> Vec<u8> {
        let name: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = name.len() * 2;
        let mut out = vec![0_u8; 76 + name_bytes];
        let length = out.len() as u32;
        out[0..4].copy_from_slice(&length.to_le_bytes());
        out[4..6].copy_from_slice(&3_u16.to_le_bytes());
        out[8..24].copy_from_slice(&record.to_le_bytes());
        out[24..40].copy_from_slice(&parent.to_le_bytes());
        out[64..68].copy_from_slice(&256_u32.to_le_bytes());
        out[V3_ATTRIBUTES..V3_ATTRIBUTES + 4].copy_from_slice(&attributes.to_le_bytes());
        out[V3_NAME_LEN..V3_NAME_LEN + 2].copy_from_slice(&(name_bytes as u16).to_le_bytes());
        out[V3_NAME_AT..V3_NAME_AT + 2].copy_from_slice(&76_u16.to_le_bytes());
        for (position, unit) in name.iter().enumerate() {
            out[76 + position * 2..78 + position * 2].copy_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[test]
    fn a_v3_record_becomes_a_row_when_its_id_fits() {
        let collector = collect(&[v3(0x51, 5, ATTR_DIRECTORY, "项目")]);
        assert_eq!(collector.rows.len(), 1);
        assert_eq!(collector.rows[0].fid, 0x51);
        assert_eq!(collector.rows[0].parent, 5);
        assert_ne!(collector.rows[0].flags & DIR, 0);
        assert_eq!(collector.names, "项目".as_bytes());
    }

    #[test]
    fn a_v3_record_with_a_wide_id_is_reported_not_indexed() {
        // ReFS identifiers do not fit in 64 bits, so they carry no record
        // number and cannot be found by the journal afterwards.
        let collector = collect(&[v3(1_u128 << 64, 5, 0, "x.txt")]);
        assert!(collector.rows.is_empty());
        assert_eq!(collector.wide, 1);
    }

    #[test]
    fn a_volume_that_cannot_be_opened_reports_an_error() {
        // Z: is not mounted on any machine this is expected to run on, and
        // even if it were, opening a volume handle without elevation fails.
        let mut catalog = Catalog::new();
        let root = catalog.add_root("Z:");
        let mut events = |_: Event| {};
        assert!(read_volume(&mut catalog, root, 'Z', &Skip::none(), &mut events).is_err());
        assert_eq!(catalog.len(), 1);
    }
}
