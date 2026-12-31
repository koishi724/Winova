//! The built-in panel's brightness, through the display driver's own IOCTLs.
//!
//! The control centre shows a display slider only where one can actually be
//! driven. Two ways to ask are wrong here and deliberately not used:
//!
//! - `WmiMonitorBrightness` answers for the built-in panel and gives a current
//!   value, but it costs a COM and WMI connection (tens of milliseconds on the
//!   machines we tried) and the write side has to go through
//!   `WmiMonitorBrightnessMethods` anyway.
//! - DDC/CI reaches external monitors, but `GetPhysicalMonitors` on a second
//!   panel is where the brand differences start, and several of them simply
//!   refuse the write. A slider that works on some screens and stalls 200 ms on
//!   the others is worse than no slider.
//!
//! `\\.\LCD` is the console-session name the display class driver answers on.
//! It is synchronously open and the three IOCTLs below return in well under a
//! millisecond, which is what a slider being dragged needs.

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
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

/// An open handle to the panel, when there is one that accepts brightness
/// writes.
pub struct Display {
    handle: HANDLE,
    levels: Levels,
    percent: u8,
}

// SAFETY: the handle is owned by this value, is never shared, and is only used
// from the thread that opened it (the shell's UI thread). `Send` is not
// claimed, so it cannot travel to another thread by accident.
impl Display {
    /// Opens the panel and reads what it supports.
    ///
    /// `None` is the whole test: desktops, external-only screens, virtual
    /// machines and sessions without a console panel all land here, and the
    /// control centre then builds no display slider at all.
    #[must_use]
    pub fn open() -> Option<Self> {
        // SAFETY: A device path owned by the display class driver; the handle is
        // closed in `Drop`.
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
            handle,
            levels,
            percent,
        })
    }

    #[must_use]
    pub fn percent(&self) -> u8 {
        self.percent
    }

    /// Writes the nearest level the panel supports. Returns the level it
    /// ended up at.
    pub fn set(&mut self, percent: u8) -> u8 {
        let level = self.levels.snap(percent);
        // `DISPLAY_BRIGHTNESS`: policy 1 means the one value applies to both
        // AC and battery, which is what a laptop does when you drag the
        // Windows slider.
        let request = [1u8, level, level];
        let mut returned = 0u32;
        // SAFETY: The handle was opened for write access, the input buffer is
        // a plain byte array that outlives the call.
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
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
}

impl Drop for Display {
    fn drop(&mut self) {
        // SAFETY: This handle is owned by `self` and is closed once.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

fn query_levels(handle: HANDLE) -> Option<Levels> {
    // The driver writes one byte per supported level; 256 is more than the
    // largest list we have seen (101).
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
    // SAFETY: Output buffer is three bytes (`DISPLAY_BRIGHTNESS`), as the IOCTL
    // documents.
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
    // `ucACBrightness`; the console session is normally on AC, and the policy
    // byte collapses both when they differ.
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
}
