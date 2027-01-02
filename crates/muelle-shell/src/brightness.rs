//! Display brightness: laptop `\\.\LCD` IOCTLs first, then external-monitor DDC/CI.
//!
//! The control centre shows a display slider only where one can actually be
//! driven. Order of preference:
//!
//! 1. `Backend::Lcd`: `\\.\LCD` console panel handle (`<1ms` per IOCTL), with
//!    the firmware's own brightness level table snapped via [`Levels`].
//! 2. `Backend::DdcCi`: standard `dxva2.dll` VESA DDC/CI (`GetMonitorBrightness`
//!    / `SetMonitorBrightness`) on the primary monitor's first physical display.
//!    Monitors that do not support DDC/CI return `FALSE` (or `max <= min`) on
//!    `GetMonitorBrightness`, so `open()` immediately destroys the physical
//!    monitor handles and returns `None` — the slider simply hides itself.
//!
//! DDC/CI writes cost 30–80ms on real hardware, so `set()` never touches the bus
//! on the UI thread: it records the latest requested percent (`<1µs`) and wakes a
//! dedicated writer thread that coalesces rapid slider drags over a 35ms window
//! before issuing one `SetMonitorBrightness` call.

use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, POINT},
        Graphics::Gdi::HMONITOR,
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::IO::DeviceIoControl,
    },
    core::w,
};

/// `CTL_CODE(FILE_DEVICE_VIDEO, 0x125, METHOD_BUFFERED, FILE_ANY_ACCESS)`
const IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS: u32 = 0x0023_0494;
/// `CTL_CODE(FILE_DEVICE_VIDEO, 0x126, METHOD_BUFFERED, FILE_ANY_ACCESS)`
const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
/// `CTL_CODE(FILE_DEVICE_VIDEO, 0x127, METHOD_BUFFERED, FILE_ANY_ACCESS)`
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
/// Drag-coalescing window for DDC/CI writes.
const DDC_COALESCE: Duration = Duration::from_millis(35);

// Raw dxva2 C ABI declarations so we do not depend on the `Win32_Devices_Display`
// feature flag (which is shared across crates). Layout matches `PHYSICAL_MONITOR`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    h_physical: HANDLE,
    description: [u16; 128],
}

impl Default for PhysicalMonitor {
    fn default() -> Self {
        // SAFETY: Plain C POD struct; all-zero is a valid default handle value.
        Self {
            h_physical: HANDLE::default(),
            description: [0u16; 128],
        }
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn MonitorFromPoint(pt: POINT, dwflags: u32) -> HMONITOR;
}

/// `MC_CAPS_BRIGHTNESS` from `highlevelmonitorconfigurationapi.h`.
const MC_CAPS_BRIGHTNESS: u32 = 0x0000_0002;

#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor: HMONITOR, count: *mut u32) -> i32;
    fn GetPhysicalMonitorsFromHMONITOR(
        hmonitor: HMONITOR,
        count: u32,
        monitors: *mut PhysicalMonitor,
    ) -> i32;
    fn DestroyPhysicalMonitors(count: u32, monitors: *const PhysicalMonitor) -> i32;
    fn GetMonitorCapabilities(hmon: HANDLE, caps: *mut u32, color_temps: *mut u32) -> i32;
    fn GetMonitorBrightness(hmon: HANDLE, min: *mut u32, cur: *mut u32, max: *mut u32) -> i32;
    fn SetMonitorBrightness(hmon: HANDLE, brightness: u32) -> i32;
}

/// Converts a monitor's native `[min..=max]` brightness into `0..=100`.
#[must_use]
pub(crate) fn ddc_to_percent(min: u32, cur: u32, max: u32) -> Option<u8> {
    if max <= min {
        return None;
    }
    let cur = cur.clamp(min, max);
    let pct = ((u64::from(cur - min) * 100 + u64::from(max - min) / 2) / u64::from(max - min)) as u8;
    Some(pct.min(100))
}

/// Converts `0..=100` percent back to the monitor's `[min..=max]` range.
#[must_use]
pub(crate) fn percent_to_ddc(min: u32, percent: u8, max: u32) -> u32 {
    if max <= min {
        return min;
    }
    let pct = u64::from(percent.min(100));
    let span = u64::from(max - min);
    min + ((pct * span + 50) / 100) as u32
}

/// The brightness levels the panel's firmware offers, in the order it lists
/// them. Almost every laptop answers `0..=100`; a few step in twenties.
#[derive(Clone, Debug)]
pub struct Levels {
    steps: Vec<u8>,
}

impl Levels {
    /// The nearest level the panel can actually show, so the slider's value and
    /// the panel's value never disagree by a rounding step.
    #[must_use]
    pub fn snap(&self, percent: u8) -> u8 {
        let target = percent.min(100);
        let mut best = self.steps.first().copied().unwrap_or(0);
        let mut distance = u8::MAX;
        for step in self.steps.iter().copied() {
            let gap = step.abs_diff(target);
            if gap < distance {
                distance = gap;
                best = step;
            }
        }
        best
    }
}

enum Backend {
    Lcd {
        handle: HANDLE,
        levels: Levels,
    },
    DdcCi {
        min: u32,
        max: u32,
        shared: Arc<(Mutex<Option<u8>>, Condvar)>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
        monitors: Vec<PhysicalMonitor>,
    },
}

/// An open handle to a controllable display (built-in LCD or DDC/CI monitor).
pub struct Display {
    backend: Backend,
    percent: u8,
}

// SAFETY: LCD handle is used only from the UI thread; the DDC/CI bus handle is
// exclusively owned and driven by the dedicated writer thread.
unsafe impl Send for Display {}

impl Display {
    /// Opens the built-in panel first, falling back to external DDC/CI.
    ///
    /// `None` means neither mechanism is supported (e.g. a desktop monitor
    /// without DDC/CI or virtual machine), so no brightness slider is shown.
    #[must_use]
    pub fn open() -> Option<Self> {
        Self::open_lcd().or_else(Self::open_ddc_ci)
    }

    fn open_lcd() -> Option<Self> {
        // SAFETY: Device path owned by the display class driver; closed in `Drop`.
        let handle = unsafe {
            CreateFileW(
                w!(r"\\.\LCD"),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()?;
        let levels = match query_levels(handle) {
            Some(levels) => levels,
            None => {
                // SAFETY: Opened just above, closed exactly once.
                let _ = unsafe { CloseHandle(handle) };
                return None;
            }
        };
        let percent = query_percent(handle).unwrap_or_else(|| levels.snap(60));
        Some(Self {
            backend: Backend::Lcd { handle, levels },
            percent,
        })
    }

    fn open_ddc_ci() -> Option<Self> {
        // SAFETY: Read-only Win32 monitor enumeration and brightness query.
        unsafe {
            let hmonitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if hmonitor.0.is_null() {
                return None;
            }
            let mut count = 0u32;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) == 0 || count == 0 {
                return None;
            }
            let mut monitors = vec![PhysicalMonitor::default(); count as usize];
            if GetPhysicalMonitorsFromHMONITOR(hmonitor, count, monitors.as_mut_ptr()) == 0 {
                return None;
            }
            let first = monitors[0].h_physical;
            // Verify DDC/CI brightness capability explicitly: some drivers answer
            // `GetMonitorBrightness` with stale/stub values even when the display
            // advertises no DDC/CI capabilities (`GetMonitorCapabilities == FALSE`
            // or `MC_CAPS_BRIGHTNESS` unset).
            let (mut caps, mut color_temps) = (0u32, 0u32);
            if GetMonitorCapabilities(first, &mut caps, &mut color_temps) == 0
                || (caps & MC_CAPS_BRIGHTNESS) == 0
            {
                let _ = DestroyPhysicalMonitors(count, monitors.as_ptr());
                return None;
            }
            let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
            let ok = GetMonitorBrightness(first, &mut min, &mut cur, &mut max);
            if ok == 0 || max <= min {
                // Monitor does not support DDC/CI brightness: clean up immediately.
                let _ = DestroyPhysicalMonitors(count, monitors.as_ptr());
                return None;
            }
            let percent = ddc_to_percent(min, cur, max).unwrap_or(50);

            let shared = Arc::new((Mutex::new(None), Condvar::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let worker = {
                let shared = Arc::clone(&shared);
                let stop = Arc::clone(&stop);
                // Pass raw handle value across threads (`HANDLE` is a plain pointer).
                let h_raw = first.0 as usize;
                thread::Builder::new()
                    .name("winova-ddc-brightness".to_owned())
                    .spawn(move || {
                        let hmon = HANDLE(h_raw as *mut core::ffi::c_void);
                        ddc_writer_loop(hmon, min, max, &shared, &stop);
                    })
                    .ok()
            };
            let Some(worker) = worker else {
                let _ = DestroyPhysicalMonitors(count, monitors.as_ptr());
                return None;
            };
            Some(Self {
                backend: Backend::DdcCi {
                    min,
                    max,
                    shared,
                    stop,
                    worker: Some(worker),
                    monitors,
                },
                percent,
            })
        }
    }

    #[must_use]
    pub fn percent(&self) -> u8 {
        self.percent
    }

    /// Writes brightness (or queues the latest value for DDC/CI). Returns the
    /// level the display ended up at / was last told to reach.
    pub fn set(&mut self, percent: u8) -> u8 {
        match &mut self.backend {
            Backend::Lcd { handle, levels } => {
                let level = levels.snap(percent);
                let request = [1u8, level, level];
                let mut returned = 0u32;
                // SAFETY: Valid write handle and 3-byte stack buffer.
                let ok = unsafe {
                    DeviceIoControl(
                        *handle,
                        IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
                        Some(request.as_ptr().cast()),
                        request.len() as u32,
                        None,
                        0,
                        Some(&raw mut returned),
                        None,
                    )
                }
                .is_ok();
                if ok {
                    self.percent = level;
                }
                self.percent
            }
            Backend::DdcCi {
                shared, min, max, ..
            } => {
                // Coarse-validate using range mapping so extreme values stay in range.
                let level = ddc_to_percent(*min, percent_to_ddc(*min, percent.min(100), *max), *max)
                    .unwrap_or(percent.min(100));
                self.percent = level;
                let (lock, cv) = (&shared.0, &shared.1);
                if let Ok(mut slot) = lock.lock() {
                    *slot = Some(level);
                    cv.notify_one();
                }
                self.percent
            }
        }
    }
}

fn ddc_writer_loop(
    hmon: HANDLE,
    min: u32,
    max: u32,
    shared: &Arc<(Mutex<Option<u8>>, Condvar)>,
    stop: &Arc<AtomicBool>,
) {
    let (lock, cv) = (&shared.0, &shared.1);
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        // Wait for first value in the burst.
        let mut pending = match lock.lock() {
            Ok(mut guard) => loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                if let Some(p) = guard.take() {
                    break p;
                }
                guard = match cv.wait(guard) {
                    Ok(g) => g,
                    Err(e) => e.into_inner(),
                };
            },
            Err(e) => e.into_inner().take().unwrap_or(50),
        };
        // 35ms coalescing window: absorb further slider positions and only keep latest.
        let deadline = std::time::Instant::now() + DDC_COALESCE;
        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            if let Ok(mut guard) = lock.lock() {
                if let Some(newer) = guard.take() {
                    pending = newer;
                    continue;
                }
            }
            let remain = deadline.saturating_duration_since(std::time::Instant::now());
            if let Ok(guard) = lock.lock()
                && let Ok((mut g, _)) = cv.wait_timeout(guard, remain)
                && let Some(newer) = g.take()
            {
                pending = newer;
            }
        }
        // SAFETY: Monitor handle owned by `Display`; serialised on this one thread.
        unsafe {
            let _ = SetMonitorBrightness(hmon, percent_to_ddc(min, pending, max));
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        match &mut self.backend {
            Backend::Lcd { handle, .. } => {
                // SAFETY: This handle is owned by `self` and is closed once.
                let _ = unsafe { CloseHandle(*handle) };
            }
            Backend::DdcCi {
                stop,
                worker,
                monitors,
                shared,
                ..
            } => {
                stop.store(true, Ordering::Release);
                shared.1.notify_all();
                if let Some(h) = worker.take() {
                    let _ = h.join();
                }
                // Worker has joined, so nobody touches the bus handles anymore.
                // SAFETY: Array allocated by `GetPhysicalMonitorsFromHMONITOR`.
                unsafe {
                    let _ = DestroyPhysicalMonitors(monitors.len() as u32, monitors.as_ptr());
                }
            }
        }
    }
}

fn query_levels(handle: HANDLE) -> Option<Levels> {
    let mut buffer = [0u8; 256];
    let mut returned = 0u32;
    // SAFETY: Output buffer is a plain byte array that outlives the call.
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VIDEO_QUERY_SUPPORTED_BRIGHTNESS,
            None,
            0,
            Some(buffer.as_mut_ptr().cast()),
            buffer.len() as u32,
            Some(&raw mut returned),
            None,
        )
    }
    .ok()?;
    let steps: Vec<u8> = buffer[..returned as usize]
        .iter()
        .copied()
        .filter(|step| *step <= 100)
        .collect();
    if steps.is_empty() {
        return None;
    }
    Some(Levels { steps })
}

fn query_percent(handle: HANDLE) -> Option<u8> {
    let mut returned = [0u8; 3];
    let mut written = 0u32;
    // SAFETY: Output buffer is three bytes (`DISPLAY_BRIGHTNESS`).
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some(returned.as_mut_ptr().cast()),
            returned.len() as u32,
            Some(&raw mut written),
            None,
        )
    }
    .ok()?;
    if written < 3 {
        return None;
    }
    Some(returned[1].min(100))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_picks_the_nearest_supported_step() {
        let levels = Levels {
            steps: vec![0, 20, 40, 60, 80, 100],
        };
        assert_eq!(levels.snap(0), 0);
        assert_eq!(levels.snap(31), 40);
        assert_eq!(levels.snap(30), 20);
        assert_eq!(levels.snap(99), 100);
        assert_eq!(levels.snap(200), 100);
    }

    #[test]
    fn snap_never_leaves_the_list() {
        let levels = Levels { steps: vec![10, 90] };
        assert_eq!(levels.snap(60), 90);
        assert_eq!(levels.snap(0), 10);
    }

    #[test]
    fn ddc_range_mapping_and_invalid_monitor_rejection() {
        // Monitors reporting max <= min are treated as unsupported (None).
        assert_eq!(ddc_to_percent(10, 20, 10), None);
        assert_eq!(ddc_to_percent(10, 20, 5), None);

        assert_eq!(ddc_to_percent(0, 0, 100), Some(0));
        assert_eq!(ddc_to_percent(0, 100, 100), Some(100));
        assert_eq!(ddc_to_percent(0, 40, 100), Some(40));
        // Offset range (e.g. 20..80).
        assert_eq!(ddc_to_percent(20, 20, 80), Some(0));
        assert_eq!(ddc_to_percent(20, 80, 80), Some(100));
        assert_eq!(ddc_to_percent(20, 50, 80), Some(50));

        assert_eq!(percent_to_ddc(20, 0, 80), 20);
        assert_eq!(percent_to_ddc(20, 100, 80), 80);
        assert_eq!(percent_to_ddc(20, 50, 80), 50);
        assert_eq!(percent_to_ddc(20, 200, 80), 80);
    }
}
