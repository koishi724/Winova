//! Machine occupancy for the desktop widgets: CPU, memory and how hard the
//! disk is working — all three as percentages.
//!
//! The disk figure is *activity*, not capacity: a widget that says "99 %"
//! because the volume is full tells you nothing about what the machine is
//! doing right now, and the two are what people mean by different things.
//! Activity comes from the same counter Task Manager uses
//! (`\PhysicalDisk(_Total)\% Disk Time`), so read and write are both in it.
//!
//! The label follows the hardware (`SSD` / `HDD`) instead of the drive letter;
//! a volume that does not answer the seek-penalty query is called `DISK`
//! rather than guessed at.
//!
//! `GetSystemTimes` only reports cumulative counters, so the CPU figure is the
//! difference between two reads; the first read of a process has nothing to
//! subtract and reports `None` until a second read lands.

use std::{
    mem::size_of,
    thread,
    time::Duration,
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Performance::{
                PDH_FMT_DOUBLE, PDH_FMT_COUNTERVALUE, PDH_HCOUNTER, PDH_HQUERY,
                PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                PdhGetFormattedCounterValue, PdhOpenQueryW,
            },
            SystemInformation::{GlobalMemoryStatusEx, GetWindowsDirectoryW, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    },
    core::{PCWSTR, w},
};

/// `IOCTL_STORAGE_QUERY_PROPERTY` — not emitted by the crate for this SDK
/// surface, so it is spelled out with the other storage constants.
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;
const PROPERTY_STANDARD_QUERY: u32 = 0;

/// One sample of what the machine is doing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Totals {
    /// Busy share of all processors, 0–100. `None` until two reads exist.
    pub cpu: Option<f32>,
    /// Committed physical memory, 0–100, straight from `dwMemoryLoad`.
    pub ram: f32,
    /// Disk time (reads plus writes) over the last second, 0–100.
    pub disk_busy: Option<f32>,
    /// `SSD`, `HDD` or `DISK` when the volume did not say.
    pub disk_label: &'static str,
}

#[derive(Clone, Copy)]
struct Counters {
    idle: u64,
    kernel: u64,
    user: u64,
}

pub struct Sampler {
    previous: Option<Counters>,
    /// Hardware type of the Windows volume, read once.
    volume: Option<&'static str>,
    /// `None` when the performance counters are unavailable.
    disk: Option<DiskMeter>,
}

impl Sampler {
    pub fn new() -> Self {
        let disk = DiskMeter::new();
        // A rate counter needs two collections separated in time; without this
        // sleep the first widget frame would read "0 %" for a second.
        thread::sleep(Duration::from_millis(120));
        Self {
            previous: counters(),
            volume: volume_kind_once(),
            disk,
        }
    }

    /// Samples again. The caller decides how often; the widgets ask once a
    /// second, which is the interval `% Disk Time` is published at.
    pub fn sample(&mut self) -> Totals {
        let now = counters();
        let cpu = match (self.previous, now) {
            (Some(before), Some(after)) => Some(cpu_share(before, after)),
            _ => None,
        };
        self.previous = now;
        Totals {
            cpu,
            ram: memory_share(),
            disk_busy: self.disk.as_mut().and_then(DiskMeter::busy),
            disk_label: self.volume.unwrap_or("DISK"),
        }
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

/* ------------------------------------------------------------- disk meter */

/// `\PhysicalDisk(_Total)\% Disk Time`: the busiest moment of the interval as
/// a share of wall clock, which is what "disk at 60 %" means.
struct DiskMeter {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}

impl DiskMeter {
    fn new() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: a local query handle, closed by `Drop`.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: the counter path is a static string and `query` is live.
        let added = unsafe {
            PdhAddEnglishCounterW(query, w!("\\PhysicalDisk(_Total)\\% Disk Time"), 0, &mut counter)
        };
        if added != 0 {
            // SAFETY: the query was opened above.
            unsafe { PdhCloseQuery(query) };
            return None;
        }
        // SAFETY: as above.
        unsafe { PdhCollectQueryData(query) };
        Some(Self { query, counter })
    }

    fn busy(&mut self) -> Option<f32> {
        // SAFETY: both handles are the ones this struct owns.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: the counter belongs to the query collected above.
        let asked =
            unsafe { PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &mut value) };
        if asked != 0 {
            return None;
        }
        // SAFETY: `PDH_FMT_DOUBLE` makes the double member the live one.
        let raw = unsafe { value.Anonymous.doubleValue };
        if !raw.is_finite() {
            return None;
        }
        // Overlapping I/O can push this above 100; the widget shows a share.
        Some((raw as f32).clamp(0.0, 100.0))
    }
}

impl Drop for DiskMeter {
    fn drop(&mut self) {
        // SAFETY: the query came from `PdhOpenQueryW` and is closed once.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/* ------------------------------------------------------------------ maths */

/// Busy share between two cumulative reads.
///
/// `kernel` includes idle time, so the busy ticks are
/// `(kernel - idle) + user`, and the total is `kernel + user`.
fn cpu_share(before: Counters, after: Counters) -> f32 {
    let idle = after.idle.saturating_sub(before.idle) as f64;
    let kernel = after.kernel.saturating_sub(before.kernel) as f64;
    let user = after.user.saturating_sub(before.user) as f64;
    let total = kernel + user;
    if total <= 0.0 {
        return 0.0;
    }
    (((kernel - idle) + user) / total * 100.0).clamp(0.0, 100.0) as f32
}

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/* --------------------------------------------------------------- readings */

fn counters() -> Option<Counters> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: three live FILETIME slots written by the call.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some(Counters {
        idle: ticks(idle),
        kernel: ticks(kernel),
        user: ticks(user),
    })
}

fn memory_share() -> f32 {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is set as the call requires; the struct is live.
    if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
        return 0.0;
    }
    f32::from(status.dwMemoryLoad.min(100) as u8)
}

/// The Windows volume, typed once: `SSD`, `HDD`, or `DISK` when it declines.
fn volume_kind_once() -> Option<&'static str> {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer is live and passed as a slice.
    let length = unsafe { GetWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || buffer.len() < 4 {
        return None;
    }
    let root = [buffer[0], buffer[1], b'\\' as u16, b'\\' as u16];
    Some(volume_kind(&root))
}

/// `SSD` / `HDD` from the seek-penalty property. A removable or network volume
/// has no such property, and neither does a device that refuses the query.
fn volume_kind(root: &[u16; 4]) -> &'static str {
    // `C:\` → `\\.\C:`: a volume handle, not a file.
    let mut device = [b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16, 0, 0, 0, 0];
    device[4] = root[0];
    device[5] = root[1];
    // SAFETY: the device path is null-terminated and read by the call.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(device.as_mut_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(handle) = handle else {
        return "DISK";
    };
    let kind = seek_penalty(handle);
    // SAFETY: the handle came from `CreateFileW` above and is closed once.
    unsafe {
        let _ = CloseHandle(handle);
    }
    match kind {
        Some(true) => "HDD",
        Some(false) => "SSD",
        None => "DISK",
    }
}

fn seek_penalty(handle: HANDLE) -> Option<bool> {
    // Both structs are 12 bytes in the SDK: the trailing byte is padded to
    // the struct alignment, and saying 9 makes the driver refuse the query.
    #[repr(C)]
    struct Query {
        property: u32,
        kind: u32,
        additional: [u8; 4],
    }
    #[repr(C)]
    struct Descriptor {
        version: u32,
        size: u32,
        penalty: u8,
        _pad: [u8; 3],
    }
    let query = Query {
        property: STORAGE_DEVICE_SEEK_PENALTY_PROPERTY,
        kind: PROPERTY_STANDARD_QUERY,
        additional: [0; 4],
    };
    let mut answer = Descriptor {
        version: 0,
        size: 0,
        penalty: 0,
        _pad: [0; 3],
    };
    let mut returned = 0u32;
    // SAFETY: both buffers are sized for this property and live across the call.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of::<Query>() as u32,
            Some((&raw mut answer).cast()),
            size_of::<Descriptor>() as u32,
            Some(&mut returned),
            None,
        )
    };
    if ok.is_err() || returned == 0 {
        return None;
    }
    Some(answer.penalty != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counters_at(idle: u64, kernel: u64, user: u64) -> Counters {
        Counters { idle, kernel, user }
    }

    #[test]
    fn a_busy_second_is_a_hundred_percent() {
        let before = counters_at(1_000, 2_000, 1_000);
        let after = counters_at(1_000, 3_000, 2_000);
        assert!((cpu_share(before, after) - 100.0).abs() < 0.01);
    }

    #[test]
    fn an_idle_second_is_zero() {
        let before = counters_at(1_000, 1_000, 0);
        let after = counters_at(2_000, 2_000, 0);
        assert!(cpu_share(before, after).abs() < 0.01);
    }

    #[test]
    fn half_the_ticks_busy_is_half() {
        let before = counters_at(0, 0, 0);
        let after = counters_at(500, 1_000, 0);
        assert!((cpu_share(before, after) - 50.0).abs() < 0.01);
    }

    #[test]
    fn a_stalled_counter_reads_zero_instead_of_dividing_by_zero() {
        let before = counters_at(5, 5, 5);
        assert!(cpu_share(before, before).abs() < 0.01);
    }

    #[test]
    fn the_windows_volume_is_named() {
        let label = volume_kind_once();
        assert!(matches!(label, Some("SSD" | "HDD" | "DISK")));
    }

    #[test]
    fn the_sampler_answers_a_percentage_for_every_row() {
        let mut sampler = Sampler::new();
        let totals = sampler.sample();
        assert!((0.0..=100.0).contains(&totals.ram));
        assert!(matches!(totals.disk_label, "SSD" | "HDD" | "DISK"));
        if let Some(busy) = totals.disk_busy {
            assert!((0.0..=100.0).contains(&busy));
        }
    }
}
