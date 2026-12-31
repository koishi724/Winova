//! Reserves the strips the shell owns in the work area.
//!
//! With Explorer running, `SHAppBarMessage` does this: the taskbar owns the
//! AppBar service and publishes the new work area. Without Explorer that
//! service is gone, so a maximized window would cover the dock and the menu
//! bar. `SPI_SETWORKAREA` keeps working in that case (measured 2026-11-26),
//! which is what this module uses — but only as a fallback: two owners writing
//! the same value would fight each other on every refresh.

use windows::Win32::{
    Foundation::RECT,
    UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SPI_SETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    },
};

/// `SPIF_UPDATEINIFILE | SPIF_SENDCHANGE`: persist the value and broadcast the
/// change so already-open windows re-read it.
const SPIF_BOTH: SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0x01 | 0x02);

/// Reads the work area the system currently publishes.
#[must_use]
pub fn current() -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live, correctly sized RECT written by the call.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rect as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    (ok && rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

/// Publishes a new work area. Returns whether the system accepted it.
fn publish(rect: RECT) -> bool {
    // SAFETY: `rect` is a valid RECT read by the call for the duration.
    unsafe {
        SystemParametersInfoW(
            SPI_SETWORKAREA,
            0,
            Some(&rect as *const _ as *mut core::ffi::c_void),
            SPIF_BOTH,
        )
    }
    .is_ok()
}

/// Owns the work area while Explorer is away.
///
/// Every call is idempotent: the value is written only when the requested
/// rectangle differs from the last one this instance wrote, because each write
/// broadcasts `WM_SETTINGCHANGE` and would otherwise loop through the dock's
/// own refresh handler.
#[derive(Default)]
pub struct WorkArea {
    applied: Option<RECT>,
}

impl WorkArea {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserves `top` pixels at the top and `bottom` pixels at the bottom of
    /// `monitor`. A zero inset means that edge stays free.
    pub fn reserve(&mut self, monitor: RECT, top: i32, bottom: i32) {
        let wanted = RECT {
            left: monitor.left,
            top: monitor.top + top.max(0),
            right: monitor.right,
            bottom: monitor.bottom - bottom.max(0),
        };
        if wanted.bottom <= wanted.top || wanted.right <= wanted.left {
            return;
        }
        if self.applied == Some(wanted) || current() == Some(wanted) {
            self.applied = Some(wanted);
            return;
        }
        if publish(wanted) {
            self.applied = Some(wanted);
        }
    }

    /// Gives the whole monitor back to the system. Called on the way out so a
    /// restart with Explorer does not inherit a phantom strip.
    pub fn release(&mut self, monitor: RECT) {
        if self.applied.take().is_some() {
            publish(monitor);
        }
    }

    /// Drops ownership without writing anything: Explorer is back and publishes
    /// its own value, so touching the system here would undo it.
    pub fn forget(&mut self) {
        self.applied = None;
    }

    /// Whether this instance currently owns the work area.
    #[must_use]
    pub fn is_holding(&self) -> bool {
        self.applied.is_some()
    }
}
