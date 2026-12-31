//! Standalone feasibility probe for Winova's launcher index.
//!
//! Read-only:
//!   * opens a raw NTFS volume handle with `CreateFileW("\\.\X:")`
//!   * enumerates the MFT with `FSCTL_ENUM_USN_DATA`
//!   * queries the USN journal with `FSCTL_QUERY_USN_JOURNAL`
//!   * tails the USN journal with `FSCTL_READ_USN_JOURNAL` (fresh-query
//!     FirstUsn anchor, then follows the returned NextUsn cursor)
//!   * reports process working-set / peak working-set
//!
//! It never reads file contents, never writes to the probed volume, and never
//! attempts elevation. Opening a raw volume normally requires an elevated
//! administrator token; when that is missing the probe reports
//! ERROR_ACCESS_DENIED exactly as returned by Win32.
//!
//! Usage:
//!   index-probe.exe [C]
//!   index-probe.exe [--volume C] [--buffer-mb 1]
//!
//! Result JSON is written next to `Cargo.toml` (compile-time CARGO_MANIFEST_DIR).

#![cfg(windows)]

use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows::core::{Error as WinError, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, ERROR_HANDLE_EOF, ERROR_INVALID_PARAMETER,
    ERROR_JOURNAL_ENTRY_DELETED, ERROR_JOURNAL_NOT_ACTIVE, ERROR_MORE_DATA, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, MFT_ENUM_DATA_V0,
    READ_USN_JOURNAL_DATA_V0, READ_USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V0,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;

const SAMPLE_COUNT: usize = 5;
const DEFAULT_ENUM_BUFFER: usize = 1 << 20; // 1 MiB per DeviceIoControl round
// Follow the returned NextUsn cursor until we catch up with the journal tail
// (or hit this cap). 512 rounds x 1 MiB covers journals up to 512 MiB.
const USN_READ_MAX_ROUNDS: usize = 512;
// MSDN's canonical "Walking a Buffer of Change Journal Records" sample uses
// 0xFFFFFFFF for ReasonMask (all reasons, including USN_REASON_CLOSE).
const REASON_MASK_ALL: u32 = 0xFFFF_FFFF;

// ---------------------------------------------------------------------------
// Small Win32 helpers
// ---------------------------------------------------------------------------

fn win32_code(e: &WinError) -> u32 {
    let hr = e.code().0 as u32;
    // HRESULT_FROM_WIN32: 0x8007_xxxx -> low 16 bits are the Win32 error.
    if (hr & 0xFFFF_0000) == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

fn err_json(e: &WinError) -> ErrJson {
    ErrJson {
        win32: win32_code(e),
        hresult: e.code().0 as u32,
        message: e.message(),
    }
}

fn skipped_err(message: &str) -> ErrJson {
    ErrJson {
        win32: 0,
        hresult: 0,
        message: message.to_string(),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One DeviceIoControl call. Returns the Win32 result plus `lpBytesReturned`,
/// which is meaningful even when the call fails with ERROR_MORE_DATA.
fn ioctl_raw(
    handle: HANDLE,
    code: u32,
    input: Option<&[u8]>,
    out: &mut [u8],
) -> (Result<(), WinError>, u32) {
    let mut returned = 0u32;
    let result = unsafe {
        DeviceIoControl(
            handle,
            code,
            input.map(|b| b.as_ptr() as *const c_void),
            input.map(|b| b.len() as u32).unwrap_or(0),
            Some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    (result, returned)
}

fn open_volume(volume_path: &str) -> Result<HANDLE, WinError> {
    let path = wide(volume_path);
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0),
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
}

// ---------------------------------------------------------------------------
// FSCTL_READ_USN_JOURNAL parameter construction (pure, unit-testable)
// ---------------------------------------------------------------------------
//
// Root cause of the original Win32 87 (ERROR_INVALID_PARAMETER): the probe
// fabricated StartUsn = NextUsn - 1 MiB. That is (a) not a documented anchor
// (docs bless 0, FirstUsn, or a USN returned by a previous read) and (b) stale:
// the MFT enumeration ran ~5.6 s between QUERY and READ on a journal that was
// already over MaximumSize (span 245.6 MB > max 233.8 MB), i.e. actively
// wrapping. Once FirstUsn advances past the fabricated start, NTFS rejects the
// request. The fix uses only documented anchors and re-queries immediately
// before reading; the attempt ladder below discriminates the exact rejection
// mechanism on the next elevated run.

/// Canonical start anchor: the current FirstUsn from a *fresh* journal query.
/// Never fabricate a USN arithmetically (e.g. NextUsn - N): record boundaries
/// are variable-length and a wrapping journal invalidates stale values.
fn select_start_usn(first_usn: i64) -> i64 {
    first_usn.max(0)
}

fn build_read_v0(start_usn: i64, journal_id: u64) -> READ_USN_JOURNAL_DATA_V0 {
    READ_USN_JOURNAL_DATA_V0 {
        StartUsn: start_usn,
        ReasonMask: REASON_MASK_ALL,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
    }
}

/// V1 variant (48 bytes): same prefix plus Min/MaxMajorVersion = 2 to request
/// USN_RECORD_V2 on NTFS. Used as a fallback in case a build rejects V0 input.
fn build_read_v1(start_usn: i64, journal_id: u64) -> READ_USN_JOURNAL_DATA_V1 {
    READ_USN_JOURNAL_DATA_V1 {
        StartUsn: start_usn,
        ReasonMask: REASON_MASK_ALL,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
    }
}

/// Cursor decision after a read round: continue only if the driver advanced
/// the cursor and we have not reached the queried journal tail yet.
fn advance_cursor(returned_next: i64, prev_cursor: i64, journal_next: i64) -> Option<i64> {
    if returned_next <= prev_cursor || returned_next >= journal_next {
        None
    } else {
        Some(returned_next)
    }
}

/// Borrow a `#[repr(C)]` input struct as its Win32 byte image.
fn struct_bytes<T>(v: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v as *const T as *const u8, std::mem::size_of::<T>()) }
}

// ---------------------------------------------------------------------------
// USN record parsing (USN_RECORD_V2, majors 2)
// ---------------------------------------------------------------------------
//
// Offsets inside USN_RECORD_V2 (see Win32 docs):
//   0  RecordLength u32
//   4  MajorVersion u16
//   6  MinorVersion u16
//   8  FileReferenceNumber u64
//   16 ParentFileReferenceNumber u64
//   24 Usn i64
//   32 TimeStamp i64
//   40 Reason u32
//   44 SourceInfo u32
//   48 SecurityId u32
//   52 FileAttributes u32
//   56 FileNameLength u16 (bytes)
//   58 FileNameOffset u16 (bytes from record start, normally 60)
//   60 FileName UTF-16LE, not necessarily NUL terminated
//
// Records are 8-byte aligned by RecordLength. We therefore read all fields
// from byte slices instead of casting the buffer to a struct: the slice-based
// reads are alignment-safe and make the `FileNameOffset` handling explicit.

#[derive(Default)]
struct ParseStats {
    records: u64,
    files: u64,
    dirs: u64,
    v2_records: u64,
    other_version_records: u64,
    empty_names: u64,
    malformed: u64,
}

#[derive(Clone)]
struct SampleRecord {
    file_ref: u64,
    parent_ref: u64,
    usn: i64,
    reason: u32,
    attributes: u32,
    file_name: String,
}

fn parse_usn_records(
    buf: &[u8],
    max_samples: usize,
    samples: &mut Vec<SampleRecord>,
) -> ParseStats {
    let mut stats = ParseStats::default();
    let mut offset = 0usize;

    while offset + 4 <= buf.len() {
        let rec_len =
            u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap()) as usize;
        // V2 header is 60 bytes; a record ending past the buffer is malformed.
        if rec_len < 60 || offset + rec_len > buf.len() {
            stats.malformed += 1;
            break;
        }

        let rec = &buf[offset..offset + rec_len];
        let major = u16::from_le_bytes(rec[4..6].try_into().unwrap());
        if major == 2 {
            stats.v2_records += 1;
        } else {
            stats.other_version_records += 1;
        }

        let file_ref = u64::from_le_bytes(rec[8..16].try_into().unwrap());
        let parent_ref = u64::from_le_bytes(rec[16..24].try_into().unwrap());
        let usn = i64::from_le_bytes(rec[24..32].try_into().unwrap());
        let reason = u32::from_le_bytes(rec[40..44].try_into().unwrap());
        let attributes = u32::from_le_bytes(rec[52..56].try_into().unwrap());
        let name_len = u16::from_le_bytes(rec[56..58].try_into().unwrap()) as usize;
        let name_off = u16::from_le_bytes(rec[58..60].try_into().unwrap()) as usize;

        stats.records += 1;
        if attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            stats.dirs += 1;
        } else {
            stats.files += 1;
        }

        if name_off < 60 || name_off + name_len > rec_len || name_len % 2 != 0 {
            stats.malformed += 1;
            offset += rec_len;
            continue;
        }

        let name_bytes = &rec[name_off..name_off + name_len];
        let units: Vec<u16> = name_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let file_name = String::from_utf16_lossy(&units);
        if file_name.is_empty() {
            stats.empty_names += 1;
        }

        if samples.len() < max_samples {
            samples.push(SampleRecord {
                file_ref,
                parent_ref,
                usn,
                reason,
                attributes,
                file_name,
            });
        }

        offset += rec_len;
    }

    stats
}

// ---------------------------------------------------------------------------
// Probe steps
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct ErrJson {
    win32: u32,
    hresult: u32,
    message: String,
}

struct OpenReport {
    ok: bool,
    error: Option<ErrJson>,
}

struct JournalReport {
    ok: bool,
    error: Option<ErrJson>,
    journal_id: u64,
    first_usn: i64,
    next_usn: i64,
    lowest_valid_usn: i64,
    max_usn: i64,
    maximum_size: u64,
    allocation_delta: u64,
}

struct EnumReport {
    ok: bool,
    error: Option<ErrJson>,
    entries: u64,
    files: u64,
    dirs: u64,
    v2_records: u64,
    other_version_records: u64,
    empty_names: u64,
    malformed_records: u64,
    rounds: u64,
    buffer_bytes: usize,
    high_usn: i64,
    reached_eof: bool,
    elapsed_ms: f64,
    entries_per_second: f64,
    samples: Vec<SampleRecord>,
}

/// One parameter-set attempt in the read ladder; kept for diagnostics so an
/// elevated run can pinpoint which anchor/struct version NTFS accepts.
struct ReadAttempt {
    label: &'static str,
    start_usn: i64,
    input_size: usize,
    error: Option<ErrJson>,
}

struct ReadReport {
    ok: bool,
    error: Option<ErrJson>,
    requested_start_usn: i64,
    actual_start_usn: i64,
    next_usn: i64,
    bytes_read: u64,
    records: u64,
    rounds: u64,
    elapsed_ms: f64,
    caught_up: bool,
    start_usn_source: &'static str,
    journal_requeried: bool,
    journal_id_used: u64,
    first_usn_at_read: i64,
    next_usn_at_read: i64,
    attempts: Vec<ReadAttempt>,
    samples: Vec<SampleRecord>,
}

impl Default for ReadReport {
    fn default() -> Self {
        Self {
            ok: false,
            error: None,
            requested_start_usn: 0,
            actual_start_usn: 0,
            next_usn: 0,
            bytes_read: 0,
            records: 0,
            rounds: 0,
            elapsed_ms: 0.0,
            caught_up: false,
            start_usn_source: "none",
            journal_requeried: false,
            journal_id_used: 0,
            first_usn_at_read: 0,
            next_usn_at_read: 0,
            attempts: Vec::new(),
            samples: Vec::new(),
        }
    }
}

struct MemReport {
    working_set_bytes: usize,
    peak_working_set_bytes: usize,
    error: Option<ErrJson>,
}

fn query_journal(handle: HANDLE) -> JournalReport {
    // Allocate room for V1/V2 variants; the V0 prefix is layout-compatible.
    let mut buf = vec![0u8; 128];
    let (result, returned) = ioctl_raw(handle, FSCTL_QUERY_USN_JOURNAL, None, &mut buf);
    let size = std::mem::size_of::<USN_JOURNAL_DATA_V0>();

    match result {
        Ok(()) if returned as usize >= size => {
            // The buffer is device-provided; read_unaligned keeps this sound.
            let j: USN_JOURNAL_DATA_V0 =
                unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const USN_JOURNAL_DATA_V0) };
            JournalReport {
                ok: true,
                error: None,
                journal_id: j.UsnJournalID,
                first_usn: j.FirstUsn,
                next_usn: j.NextUsn,
                lowest_valid_usn: j.LowestValidUsn,
                max_usn: j.MaxUsn,
                maximum_size: j.MaximumSize,
                allocation_delta: j.AllocationDelta,
            }
        }
        Ok(()) => JournalReport {
            ok: false,
            error: Some(skipped_err(&format!(
                "FSCTL_QUERY_USN_JOURNAL returned {} bytes, expected at least {}",
                returned, size
            ))),
            ..JournalReport::default()
        },
        Err(e) => JournalReport {
            ok: false,
            error: Some(err_json(&e)),
            ..JournalReport::default()
        },
    }
}

impl Default for JournalReport {
    fn default() -> Self {
        Self {
            ok: false,
            error: None,
            journal_id: 0,
            first_usn: 0,
            next_usn: 0,
            lowest_valid_usn: 0,
            max_usn: 0,
            maximum_size: 0,
            allocation_delta: 0,
        }
    }
}

fn enumerate_mft(handle: HANDLE, high_usn: i64, buffer_bytes: usize) -> EnumReport {
    let mut out = vec![0u8; buffer_bytes];
    let mut input = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: high_usn,
    };

    let mut report = EnumReport {
        ok: true,
        error: None,
        entries: 0,
        files: 0,
        dirs: 0,
        v2_records: 0,
        other_version_records: 0,
        empty_names: 0,
        malformed_records: 0,
        rounds: 0,
        buffer_bytes,
        high_usn,
        reached_eof: false,
        elapsed_ms: 0.0,
        entries_per_second: 0.0,
        samples: Vec::with_capacity(SAMPLE_COUNT),
    };

    let started = Instant::now();

    loop {
        let input_bytes = unsafe {
            std::slice::from_raw_parts(
                &input as *const MFT_ENUM_DATA_V0 as *const u8,
                std::mem::size_of::<MFT_ENUM_DATA_V0>(),
            )
        };
        let (result, returned) =
            ioctl_raw(handle, FSCTL_ENUM_USN_DATA, Some(input_bytes), &mut out);
        report.rounds += 1;

        let mut stop = false;
        match &result {
            Ok(()) => {}
            Err(e) => {
                let code = win32_code(e);
                if code == ERROR_HANDLE_EOF.0 {
                    // Normal termination: MFT exhausted.
                    report.reached_eof = true;
                    stop = true;
                } else if code == ERROR_MORE_DATA.0 {
                    // Buffer full; the continuation FRN is in the output buffer.
                } else {
                    report.ok = false;
                    report.error = Some(err_json(e));
                    stop = true;
                }
            }
        }

        let n = (returned as usize).min(out.len());
        if n >= 8 {
            let next_frn = u64::from_le_bytes(out[0..8].try_into().unwrap());
            let stats = parse_usn_records(&out[8..n], SAMPLE_COUNT, &mut report.samples);
            report.entries += stats.records;
            report.files += stats.files;
            report.dirs += stats.dirs;
            report.v2_records += stats.v2_records;
            report.other_version_records += stats.other_version_records;
            report.empty_names += stats.empty_names;
            report.malformed_records += stats.malformed;

            if !stop {
                // Guard against a stuck driver: the continuation FRN must advance.
                if next_frn == 0 || next_frn <= input.StartFileReferenceNumber {
                    stop = true;
                } else {
                    input.StartFileReferenceNumber = next_frn;
                }
            }
        } else if !stop {
            stop = true;
        }

        if stop {
            break;
        }
    }

    let elapsed = started.elapsed();
    report.elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    report.entries_per_second = if report.elapsed_ms > 0.0 {
        report.entries as f64 / (report.elapsed_ms / 1000.0)
    } else {
        0.0
    };
    report
}

/// Why a round loop stopped with an error: on the very first call (no data
/// produced, caller may retry with another anchor) or on a later round
/// (partial data already accumulated in the report).
enum RoundFailure {
    First(ErrJson),
    Later(ErrJson),
}

/// Run the read loop for one parameter set, following the returned NextUsn
/// cursor. `input_image` is the byte image of a V0/V1 request struct; StartUsn
/// is the first field (LE i64) in both, so the cursor is patched in place.
fn read_rounds(
    handle: HANDLE,
    input_image: &[u8],
    start_usn: i64,
    journal_next: i64,
    report: &mut ReadReport,
) -> Result<(), RoundFailure> {
    let mut out = vec![0u8; DEFAULT_ENUM_BUFFER];
    let mut input = input_image.to_vec();
    let mut cursor = start_usn;

    for round in 0..USN_READ_MAX_ROUNDS {
        input[0..8].copy_from_slice(&cursor.to_le_bytes());
        let (result, returned) =
            ioctl_raw(handle, FSCTL_READ_USN_JOURNAL, Some(&input), &mut out);
        report.rounds += 1;

        let mut stop = false;
        match &result {
            Ok(()) => {}
            Err(e) => {
                let code = win32_code(e);
                if code == ERROR_HANDLE_EOF.0 {
                    stop = true;
                } else if code == ERROR_MORE_DATA.0 {
                    // More data is available; keep reading.
                } else {
                    let info = err_json(e);
                    return Err(if round == 0 {
                        RoundFailure::First(info)
                    } else {
                        RoundFailure::Later(info)
                    });
                }
            }
        }

        let n = (returned as usize).min(out.len());
        report.bytes_read += n as u64;

        if n >= 8 {
            let next_usn = i64::from_le_bytes(out[0..8].try_into().unwrap());
            let stats = parse_usn_records(&out[8..n], SAMPLE_COUNT, &mut report.samples);
            report.records += stats.records;
            report.next_usn = next_usn;

            match advance_cursor(next_usn, cursor, journal_next) {
                Some(next) => cursor = next,
                None => {
                    report.caught_up = next_usn >= journal_next;
                    stop = true;
                }
            }
        } else if !stop {
            stop = true;
        }

        if stop {
            break;
        }
    }
    Ok(())
}

fn read_usn_window(handle: HANDLE, stale: &JournalReport) -> ReadReport {
    // Re-query immediately before reading. The MFT enumeration above can take
    // seconds; on a journal that is already over MaximumSize (this machine:
    // span 245.6 MB > max 233.8 MB) FirstUsn advances as old extents are
    // trimmed, so any start USN computed from the earlier query can already
    // be deleted by the time we read. This staleness — combined with a
    // fabricated, non-record-boundary StartUsn — was the root cause of the
    // original ERROR_INVALID_PARAMETER (87).
    let fresh = query_journal(handle);
    let (j, requeried) = if fresh.ok { (&fresh, true) } else { (stale, false) };

    let anchor = select_start_usn(j.first_usn);
    let mut report = ReadReport {
        journal_requeried: requeried,
        journal_id_used: j.journal_id,
        first_usn_at_read: j.first_usn,
        next_usn_at_read: j.next_usn,
        requested_start_usn: anchor,
        actual_start_usn: anchor,
        next_usn: anchor,
        samples: Vec::with_capacity(SAMPLE_COUNT),
        ..ReadReport::default()
    };

    // Attempt ladder, all documented anchors:
    //   1. V0 @ fresh FirstUsn  (canonical full/tail read start)
    //   2. V0 @ 0               (docs: "start at the first record")
    //   3. V1 @ fresh FirstUsn, Min/MaxMajorVersion = 2 (in case this build
    //      rejects the 40-byte V0 input)
    // Per-attempt errors plus the fresh journal snapshot are recorded so the
    // next elevated run pinpoints the exact rejection mechanism.
    let v0_first = build_read_v0(anchor, j.journal_id);
    let v0_zero = build_read_v0(0, j.journal_id);
    let v1_first = build_read_v1(anchor, j.journal_id);
    let ladder: [(&'static str, &[u8], i64); 3] = [
        ("v0@first_usn", struct_bytes(&v0_first), anchor),
        ("v0@zero", struct_bytes(&v0_zero), 0),
        ("v1@first_usn", struct_bytes(&v1_first), anchor),
    ];

    let started = Instant::now();

    for (label, image, start) in ladder {
        report.requested_start_usn = start;
        report.actual_start_usn = start;
        report.next_usn = start;
        let mut attempt = ReadAttempt {
            label,
            start_usn: start,
            input_size: image.len(),
            error: None,
        };

        match read_rounds(handle, image, start, j.next_usn, &mut report) {
            Ok(()) => {
                report.ok = true;
                report.error = None;
                report.start_usn_source = label;
                report.attempts.push(attempt);
                break;
            }
            Err(RoundFailure::First(info)) => {
                let retryable = info.win32 == ERROR_INVALID_PARAMETER.0
                    || info.win32 == ERROR_JOURNAL_ENTRY_DELETED.0
                    || info.win32 == ERROR_JOURNAL_NOT_ACTIVE.0;
                attempt.error = Some(info.clone());
                report.attempts.push(attempt);
                report.error = Some(info);
                if retryable {
                    continue;
                }
                break;
            }
            Err(RoundFailure::Later(info)) => {
                attempt.error = Some(info.clone());
                report.attempts.push(attempt);
                report.error = Some(info);
                break;
            }
        }
    }

    report.elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    // The first returned record tells us where the read actually started.
    if let Some(first) = report.samples.first() {
        report.actual_start_usn = first.usn;
    }
    report
}

fn memory_counters() -> MemReport {
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let process = unsafe { GetCurrentProcess() };
    let result = unsafe { GetProcessMemoryInfo(process, &mut pmc, pmc.cb) };
    match result {
        Ok(()) => MemReport {
            working_set_bytes: pmc.WorkingSetSize,
            peak_working_set_bytes: pmc.PeakWorkingSetSize,
            error: None,
        },
        Err(e) => MemReport {
            working_set_bytes: 0,
            peak_working_set_bytes: 0,
            error: Some(err_json(&e)),
        },
    }
}

// ---------------------------------------------------------------------------
// JSON output (tiny hand-rolled serializer; no extra dependencies)
// ---------------------------------------------------------------------------

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            // ASCII stays readable; everything else is escaped so the JSON
            // file itself is pure ASCII. Windows tools (notably PowerShell
            // 5.1's default ANSI Get-Content) mis-decode UTF-8 without BOM,
            // and localized Win32 messages / CJK file names would otherwise
            // break their parser at an unterminated string.
            c if (c as u32) < 0x7F => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    out
}

fn opt_err_json(e: &Option<ErrJson>) -> String {
    match e {
        None => "null".to_string(),
        Some(e) => format!(
            "{{\"win32\":{},\"hresult\":{},\"message\":\"{}\"}}",
            e.win32,
            e.hresult,
            json_escape(&e.message)
        ),
    }
}

fn samples_json(samples: &[SampleRecord]) -> String {
    let items: Vec<String> = samples
        .iter()
        .map(|s| {
            format!(
                "{{\"file_reference_number\":{},\"parent_file_reference_number\":{},\"usn\":{},\"reason\":{},\"file_attributes\":{},\"file_name\":\"{}\"}}",
                s.file_ref,
                s.parent_ref,
                s.usn,
                s.reason,
                s.attributes,
                json_escape(&s.file_name)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn attempts_json(attempts: &[ReadAttempt]) -> String {
    let items: Vec<String> = attempts
        .iter()
        .map(|a| {
            format!(
                "{{\"label\":\"{}\",\"start_usn\":{},\"input_size\":{},\"error\":{}}}",
                a.label,
                a.start_usn,
                a.input_size,
                opt_err_json(&a.error)
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn write_result_json(
    path: &PathBuf,
    volume_path: &str,
    open: &OpenReport,
    journal: &JournalReport,
    mft: &EnumReport,
    usn_read: &ReadReport,
    mem: &MemReport,
) -> std::io::Result<()> {
    let generated_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let json = format!(
        concat!(
            "{{\n",
            "  \"probe\": \"index-probe\",\n",
            "  \"read_only\": true,\n",
            "  \"elevation_attempted\": false,\n",
            "  \"generated_unix_ms\": {},\n",
            "  \"volume_path\": \"{}\",\n",
            "  \"open\": {{\"ok\": {}, \"error\": {}}},\n",
            "  \"journal\": {{\n",
            "    \"ok\": {}, \"error\": {},\n",
            "    \"journal_id\": {}, \"first_usn\": {}, \"next_usn\": {},\n",
            "    \"lowest_valid_usn\": {}, \"max_usn\": {},\n",
            "    \"maximum_size\": {}, \"allocation_delta\": {}\n",
            "  }},\n",
            "  \"mft_enum\": {{\n",
            "    \"ok\": {}, \"error\": {},\n",
            "    \"entries\": {}, \"files\": {}, \"directories\": {},\n",
            "    \"v2_records\": {}, \"other_version_records\": {},\n",
            "    \"empty_names\": {}, \"malformed_records\": {},\n",
            "    \"rounds\": {}, \"buffer_bytes\": {}, \"high_usn\": {},\n",
            "    \"reached_eof\": {}, \"elapsed_ms\": {:.3}, \"entries_per_second\": {:.1},\n",
            "    \"first_records\": {}\n",
            "  }},\n",
            "  \"usn_read\": {{\n",
            "    \"ok\": {}, \"error\": {},\n",
            "    \"requested_start_usn\": {}, \"actual_start_usn\": {},\n",
            "    \"next_usn\": {}, \"bytes_read\": {}, \"records\": {}, \"rounds\": {},\n",
            "    \"elapsed_ms\": {:.3}, \"caught_up\": {}, \"start_usn_source\": \"{}\",\n",
            "    \"journal_requeried\": {}, \"journal_id_used\": {},\n",
            "    \"first_usn_at_read\": {}, \"next_usn_at_read\": {},\n",
            "    \"attempts\": {},\n",
            "    \"first_records\": {}\n",
            "  }},\n",
            "  \"memory\": {{\"working_set_bytes\": {}, \"peak_working_set_bytes\": {}, \"error\": {}}}\n",
            "}}\n"
        ),
        generated_unix_ms,
        json_escape(volume_path),
        open.ok,
        opt_err_json(&open.error),
        journal.ok,
        opt_err_json(&journal.error),
        journal.journal_id,
        journal.first_usn,
        journal.next_usn,
        journal.lowest_valid_usn,
        journal.max_usn,
        journal.maximum_size,
        journal.allocation_delta,
        mft.ok,
        opt_err_json(&mft.error),
        mft.entries,
        mft.files,
        mft.dirs,
        mft.v2_records,
        mft.other_version_records,
        mft.empty_names,
        mft.malformed_records,
        mft.rounds,
        mft.buffer_bytes,
        mft.high_usn,
        mft.reached_eof,
        mft.elapsed_ms,
        mft.entries_per_second,
        samples_json(&mft.samples),
        usn_read.ok,
        opt_err_json(&usn_read.error),
        usn_read.requested_start_usn,
        usn_read.actual_start_usn,
        usn_read.next_usn,
        usn_read.bytes_read,
        usn_read.records,
        usn_read.rounds,
        usn_read.elapsed_ms,
        usn_read.caught_up,
        usn_read.start_usn_source,
        usn_read.journal_requeried,
        usn_read.journal_id_used,
        usn_read.first_usn_at_read,
        usn_read.next_usn_at_read,
        attempts_json(&usn_read.attempts),
        samples_json(&usn_read.samples),
        mem.working_set_bytes,
        mem.peak_working_set_bytes,
        opt_err_json(&mem.error),
    );

    fs::write(path, json)
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn print_err(label: &str, e: &Option<ErrJson>) {
    if let Some(e) = e {
        println!(
            "{label}: Win32={} HRESULT=0x{:08X} {}",
            e.win32, e.hresult, e.message
        );
    }
}

fn main() {
    let mut drive = "C".to_string();
    let mut buffer_bytes = DEFAULT_ENUM_BUFFER;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--volume" => {
                if i + 1 < args.len() {
                    drive = args[i + 1].trim_end_matches(':').to_string();
                    i += 1;
                }
            }
            "--buffer-mb" => {
                if i + 1 < args.len() {
                    if let Ok(mb) = args[i + 1].parse::<usize>() {
                        buffer_bytes = mb.max(1) * (1 << 20);
                    }
                    i += 1;
                }
            }
            other => {
                let other = other.trim_end_matches(':');
                if !other.is_empty() {
                    drive = other.to_string();
                }
            }
        }
        i += 1;
    }
    let drive_letter = drive.chars().next().unwrap_or('C').to_ascii_uppercase();
    let volume_path = format!(r"\\.\{}:", drive_letter);

    println!("== index-probe ==");
    println!("volume: {volume_path}");
    println!("buffer: {} bytes", buffer_bytes);
    println!(
        "note: raw volume access normally requires an elevated administrator token; this probe will NOT elevate."
    );

    let mem_before = memory_counters();
    let mut open_handle: Option<HANDLE> = None;
    let open = match open_volume(&volume_path) {
        Ok(handle) => {
            open_handle = Some(handle);
            println!("CreateFileW: OK (handle open)");
            OpenReport {
                ok: true,
                error: None,
            }
        }
        Err(e) => {
            let info = err_json(&e);
            println!(
                "CreateFileW: FAILED Win32={} HRESULT=0x{:08X} {}",
                info.win32, info.hresult, info.message
            );
            if info.win32 == 5 {
                println!("=> ERROR_ACCESS_DENIED: run this probe from an elevated terminal (admin).");
            }
            OpenReport {
                ok: false,
                error: Some(info),
            }
        }
    };

    let (journal, mft, usn_read) = match open_handle {
        Some(handle) => {
            let journal = query_journal(handle);
            if journal.ok {
                println!(
                    "FSCTL_QUERY_USN_JOURNAL: OK journal_id={} first_usn={} next_usn={}",
                    journal.journal_id, journal.first_usn, journal.next_usn
                );
            } else {
                println!("FSCTL_QUERY_USN_JOURNAL: FAILED");
                print_err("  error", &journal.error);
            }

            // If the journal is unavailable, still try the MFT with a wide USN
            // bound so the enumeration path gets exercised.
            let high_usn = if journal.ok { journal.next_usn } else { i64::MAX };
            let mft = enumerate_mft(handle, high_usn, buffer_bytes);
            if mft.ok {
                println!(
                    "FSCTL_ENUM_USN_DATA: entries={} dirs={} files={} rounds={} elapsed={:.1} ms ({:.0} entries/s)",
                    mft.entries,
                    mft.dirs,
                    mft.files,
                    mft.rounds,
                    mft.elapsed_ms,
                    mft.entries_per_second
                );
                println!("  first {} records:", mft.samples.len());
                for s in &mft.samples {
                    println!(
                        "    frn={} parent={} usn={} attrs=0x{:X} name={}",
                        s.file_ref, s.parent_ref, s.usn, s.attributes, s.file_name
                    );
                }
            } else {
                println!("FSCTL_ENUM_USN_DATA: FAILED");
                print_err("  error", &mft.error);
            }

            let usn_read = if journal.ok {
                let r = read_usn_window(handle, &journal);
                if r.ok {
                    println!(
                        "FSCTL_READ_USN_JOURNAL: start_usn={} (source={}) bytes={} records={} rounds={} caught_up={} elapsed={:.1} ms",
                        r.actual_start_usn,
                        r.start_usn_source,
                        r.bytes_read,
                        r.records,
                        r.rounds,
                        r.caught_up,
                        r.elapsed_ms
                    );
                    println!(
                        "  journal at read: id={} first_usn={} next_usn={} (requeried={})",
                        r.journal_id_used, r.first_usn_at_read, r.next_usn_at_read, r.journal_requeried
                    );
                    for s in &r.samples {
                        println!(
                            "    usn={} reason=0x{:X} name={}",
                            s.usn, s.reason, s.file_name
                        );
                    }
                } else {
                    println!("FSCTL_READ_USN_JOURNAL: FAILED");
                    print_err("  error", &r.error);
                    println!(
                        "  journal at read: id={} first_usn={} next_usn={} (requeried={})",
                        r.journal_id_used, r.first_usn_at_read, r.next_usn_at_read, r.journal_requeried
                    );
                    for a in &r.attempts {
                        print_err(&format!("  attempt {} (start_usn={})", a.label, a.start_usn), &a.error);
                    }
                }
                r
            } else {
                ReadReport {
                    ok: false,
                    error: Some(skipped_err("journal query failed; read skipped")),
                    ..ReadReport::default()
                }
            };

            unsafe {
                let _ = CloseHandle(handle);
            }
            (journal, mft, usn_read)
        }
        None => {
            let skipped = |msg: &str| EnumReport {
                ok: false,
                error: Some(skipped_err(msg)),
                entries: 0,
                files: 0,
                dirs: 0,
                v2_records: 0,
                other_version_records: 0,
                empty_names: 0,
                malformed_records: 0,
                rounds: 0,
                buffer_bytes,
                high_usn: 0,
                reached_eof: false,
                elapsed_ms: 0.0,
                entries_per_second: 0.0,
                samples: Vec::new(),
            };
            (
                JournalReport {
                    ok: false,
                    error: Some(skipped_err("volume handle unavailable (open failed)")),
                    ..JournalReport::default()
                },
                skipped("volume handle unavailable (open failed)"),
                ReadReport {
                    ok: false,
                    error: Some(skipped_err("volume handle unavailable (open failed)")),
                    ..ReadReport::default()
                },
            )
        }
    };

    let mem_after = memory_counters();
    println!(
        "memory: working_set={} bytes peak={} bytes",
        mem_after.working_set_bytes, mem_after.peak_working_set_bytes
    );
    if mem_before.working_set_bytes != 0 {
        println!(
            "memory delta vs start: {} bytes",
            mem_after.working_set_bytes as i64 - mem_before.working_set_bytes as i64
        );
    }

    let result_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("result.json");
    match write_result_json(
        &result_path,
        &volume_path,
        &open,
        &journal,
        &mft,
        &usn_read,
        &mem_after,
    ) {
        Ok(()) => println!("result: {}", result_path.display()),
        Err(e) => eprintln!("failed to write {}: {e}", result_path.display()),
    }

    if !open.ok {
        std::process::exit(2);
    }
}

// ---------------------------------------------------------------------------
// Tests: parser correctness without needing an elevated volume handle.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn build_record(name: &str, file_ref: u64, parent: u64, attrs: u32) -> Vec<u8> {
        let name16: Vec<u16> = name.encode_utf16().collect();
        let name_len = name16.len() * 2;
        let rec_len = (60 + name_len + 7) & !7;
        let mut rec = vec![0u8; rec_len];
        rec[0..4].copy_from_slice(&(rec_len as u32).to_le_bytes());
        rec[4..6].copy_from_slice(&2u16.to_le_bytes());
        rec[6..8].copy_from_slice(&0u16.to_le_bytes());
        rec[8..16].copy_from_slice(&file_ref.to_le_bytes());
        rec[16..24].copy_from_slice(&parent.to_le_bytes());
        rec[24..32].copy_from_slice(&123i64.to_le_bytes());
        rec[40..44].copy_from_slice(&1u32.to_le_bytes());
        rec[52..56].copy_from_slice(&attrs.to_le_bytes());
        rec[56..58].copy_from_slice(&(name_len as u16).to_le_bytes());
        rec[58..60].copy_from_slice(&60u16.to_le_bytes());
        for (i, unit) in name16.iter().enumerate() {
            rec[60 + i * 2..62 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        rec
    }

    #[test]
    fn parses_v2_records_with_utf16_names_and_alignment() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&build_record("alpha.txt", 42, 5, 0x80));
        buf.extend_from_slice(&build_record("目录", 43, 5, FILE_ATTRIBUTE_DIRECTORY.0));
        // A third record proves alignment survives non-8-byte name lengths.
        buf.extend_from_slice(&build_record("x", 44, 5, 0x80));

        let mut samples = Vec::new();
        let stats = parse_usn_records(&buf, 5, &mut samples);

        assert_eq!(stats.records, 3);
        assert_eq!(stats.v2_records, 3);
        assert_eq!(stats.files, 2);
        assert_eq!(stats.dirs, 1);
        assert_eq!(stats.malformed, 0);
        assert_eq!(samples[0].file_name, "alpha.txt");
        assert_eq!(samples[1].file_name, "目录");
        assert_eq!(samples[1].file_ref, 43);
        assert_eq!(samples[2].file_name, "x");
    }

    #[test]
    fn reports_truncated_record_as_malformed() {
        let mut buf = build_record("ok.txt", 1, 5, 0x80);
        let mut truncated = build_record("broken.txt", 2, 5, 0x80);
        truncated[0..4].copy_from_slice(&4096u32.to_le_bytes());
        buf.extend_from_slice(&truncated);

        let mut samples = Vec::new();
        let stats = parse_usn_records(&buf, 5, &mut samples);
        assert_eq!(stats.records, 1);
        assert_eq!(stats.malformed, 1);
    }

    #[test]
    fn malformed_name_offset_is_counted_not_panicked() {
        let mut rec = build_record("bad", 7, 5, 0x80);
        rec[58..60].copy_from_slice(&65000u16.to_le_bytes());
        let mut samples = Vec::new();
        let stats = parse_usn_records(&rec, 5, &mut samples);
        assert_eq!(stats.records, 1);
        assert_eq!(stats.malformed, 1);
        assert!(samples.is_empty());
    }

    #[test]
    fn json_escape_escapes_quotes_and_controls() {
        assert_eq!(json_escape("a\"b\\c\n"), "a\\\"b\\\\c\\n");
    }

    #[test]
    fn json_escape_makes_output_ascii_safe() {
        assert_eq!(json_escape("目录"), "\\u76ee\\u5f55");
        assert_eq!(json_escape("拒绝访问。"), "\\u62d2\\u7edd\\u8bbf\\u95ee\\u3002");
        // Non-BMP characters become a surrogate pair.
        assert_eq!(json_escape("\u{1F600}"), "\\ud83d\\ude00");
        assert!(json_escape("目录 \u{1F600}").is_ascii());
    }

    // ------------------------------------------------------------------
    // Win32 ABI + parameter-construction regression tests (Win32 87 fix).
    // ------------------------------------------------------------------

    #[test]
    fn read_struct_sizes_match_winioctl() {
        // winioctl.h: V0 = 8+4+4+8+8+8 = 40 bytes; V1 adds two WORDs = 48.
        assert_eq!(std::mem::size_of::<READ_USN_JOURNAL_DATA_V0>(), 40);
        assert_eq!(std::mem::align_of::<READ_USN_JOURNAL_DATA_V0>(), 8);
        assert_eq!(std::mem::size_of::<READ_USN_JOURNAL_DATA_V1>(), 48);
        assert_eq!(std::mem::size_of::<USN_JOURNAL_DATA_V0>(), 56);
        assert_eq!(std::mem::size_of::<MFT_ENUM_DATA_V0>(), 24);
    }

    #[test]
    fn read_struct_field_offsets_match_winioctl() {
        let v0 = build_read_v0(0, 0);
        let base = &v0 as *const _ as usize;
        assert_eq!(std::ptr::addr_of!(v0.StartUsn) as usize - base, 0);
        assert_eq!(std::ptr::addr_of!(v0.ReasonMask) as usize - base, 8);
        assert_eq!(std::ptr::addr_of!(v0.ReturnOnlyOnClose) as usize - base, 12);
        assert_eq!(std::ptr::addr_of!(v0.Timeout) as usize - base, 16);
        assert_eq!(std::ptr::addr_of!(v0.BytesToWaitFor) as usize - base, 24);
        assert_eq!(std::ptr::addr_of!(v0.UsnJournalID) as usize - base, 32);

        let v1 = build_read_v1(0, 0);
        let base1 = &v1 as *const _ as usize;
        assert_eq!(std::ptr::addr_of!(v1.MinMajorVersion) as usize - base1, 40);
        assert_eq!(std::ptr::addr_of!(v1.MaxMajorVersion) as usize - base1, 42);
    }

    #[test]
    fn fsctl_codes_match_ctl_code_definitions() {
        // CTL_CODE(FILE_DEVICE_FILE_SYSTEM=9, function, method, FILE_ANY_ACCESS=0)
        assert_eq!(FSCTL_READ_USN_JOURNAL, (9 << 16) | (46 << 2) | 3); // METHOD_NEITHER
        assert_eq!(FSCTL_ENUM_USN_DATA, (9 << 16) | (44 << 2) | 3); // METHOD_NEITHER
        assert_eq!(FSCTL_QUERY_USN_JOURNAL, (9 << 16) | (61 << 2) | 0); // METHOD_BUFFERED
    }

    #[test]
    fn build_read_v0_matches_msdn_canonical_request() {
        let v = build_read_v0(121044992000, 133904831558859101);
        assert_eq!(v.StartUsn, 121044992000);
        // MSDN "Walking a Buffer of Change Journal Records" uses 0xFFFFFFFF.
        assert_eq!(v.ReasonMask, 0xFFFF_FFFF);
        assert_eq!(v.ReturnOnlyOnClose, 0);
        assert_eq!(v.Timeout, 0);
        assert_eq!(v.BytesToWaitFor, 0);
        assert_eq!(v.UsnJournalID, 133904831558859101);

        // This byte image (and its length = cbSize) is what DeviceIoControl gets.
        let b = struct_bytes(&v);
        assert_eq!(b.len(), 40);
        assert_eq!(&b[0..8], &121044992000i64.to_le_bytes());
        assert_eq!(&b[8..12], &0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(&b[12..16], &0u32.to_le_bytes());
        assert_eq!(&b[16..24], &0u64.to_le_bytes());
        assert_eq!(&b[24..32], &0u64.to_le_bytes());
        assert_eq!(&b[32..40], &133904831558859101u64.to_le_bytes());
    }

    #[test]
    fn build_read_v1_prefix_equals_v0_and_pins_record_version() {
        let v0 = build_read_v0(42 * 8, 7);
        let v1 = build_read_v1(42 * 8, 7);
        assert_eq!(v1.MinMajorVersion, 2);
        assert_eq!(v1.MaxMajorVersion, 2);
        let b1 = struct_bytes(&v1);
        assert_eq!(b1.len(), 48);
        assert_eq!(&b1[..40], struct_bytes(&v0));
    }

    #[test]
    fn start_anchor_is_first_usn_not_fabricated_window() {
        // Real values from the failing elevated run (result-elevated-2026-11-19.json).
        let first = 121044992000i64;
        let next = 121290601752i64;
        let anchor = select_start_usn(first);
        assert_eq!(anchor, first);
        assert_eq!(anchor % 8, 0);

        // The old bug: StartUsn = NextUsn - 1 MiB is an arithmetic value, not a
        // documented anchor (0 / FirstUsn / a previously returned NextUsn).
        let old_start = next - (1 << 20);
        assert_eq!(old_start, 121289553176);
        assert_ne!(anchor, old_start);

        // And it goes stale: the journal was over MaximumSize (span 245.6 MB >
        // 233.8 MB), so FirstUsn advances while we enumerate the MFT. Once it
        // passes the fabricated start, that USN no longer exists.
        let wrapped_first = 121290000000i64;
        assert!(old_start < wrapped_first);
        assert!(select_start_usn(wrapped_first) >= wrapped_first);

        // Guards.
        assert_eq!(select_start_usn(0), 0);
        assert_eq!(select_start_usn(-8), 0);
    }

    #[test]
    fn advance_cursor_only_moves_forward_and_stops_at_tail() {
        assert_eq!(advance_cursor(150, 100, 200), Some(150));
        assert_eq!(advance_cursor(100, 100, 200), None); // no progress
        assert_eq!(advance_cursor(90, 100, 200), None); // went backwards
        assert_eq!(advance_cursor(200, 100, 200), None); // caught up with tail
        assert_eq!(advance_cursor(250, 100, 200), None); // past snapshot tail
    }
}
