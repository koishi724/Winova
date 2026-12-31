//! Per-monitor identity, geometry and reconciliation.
//!
//! This is the base layer for multi-monitor support: read-only Win32 queries
//! plus pure geometry/planning helpers. Existing window code keeps using
//! `system::primary_monitor`; the P1 callers opt in later.
//!
//! All coordinates are physical pixels in the virtual-desktop space, so
//! monitors left of or above the primary one have negative coordinates. Each
//! display carries its own effective scale; never reuse the primary's scale.

use std::mem::size_of;

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, RECT},
        Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
            MONITOR_DEFAULTTONEAREST, MonitorFromPoint, MonitorFromWindow,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::MONITORINFOF_PRIMARY,
        },
    },
    core::BOOL,
};

/// One monitor: stable device name, physical bounds and its own DPI scale.
///
/// `device` comes from `MONITORINFOEXW::szDevice` (`\\.\DISPLAY1`, ...), which
/// survives reordering and is the key for matching existing surfaces.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub device: String,
    pub primary: bool,
    /// Full-screen bounds in virtual-desktop pixels.
    pub screen: RECT,
    /// Work area (screen minus taskbars/AppBars) in virtual-desktop pixels.
    pub work: RECT,
    /// Effective DPI scale of this monitor: 1.0 = 96 DPI (100%).
    pub scale: f32,
}

/// All monitors, primary first, then by virtual-desktop left and top.
///
/// Returns an empty vector if Windows cannot enumerate displays; it never
/// panics on partial or malformed monitor data.
#[must_use]
pub fn displays() -> Vec<Display> {
    let mut displays = Vec::new();
    let data = LPARAM(std::ptr::from_mut(&mut displays) as isize);
    // SAFETY: `data` points at `displays`, which outlives this synchronous
    // enumeration, and the callback only appends to it.
    let enumerated = unsafe { EnumDisplayMonitors(None, None, Some(collect_display), data) };
    if !enumerated.as_bool() {
        return Vec::new();
    }
    sort_displays(&mut displays);
    displays
}

/// The monitor containing `point`, or the nearest one.
#[must_use]
pub fn display_for_point(point: POINT) -> Option<Display> {
    // SAFETY: Read-only query with a valid `POINT`; the handle is consumed by
    // `display_from_handle` while Windows still owns it.
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    display_from_handle(monitor)
}

/// The monitor containing the largest part of `window`, or the nearest one.
#[must_use]
pub fn display_for_window(window: HWND) -> Option<Display> {
    if window.is_invalid() {
        return None;
    }
    // SAFETY: Read-only query with a valid window handle; the handle may belong
    // to another process, which `MonitorFromWindow` explicitly supports.
    let monitor = unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) };
    display_from_handle(monitor)
}

/// The monitor whose device name matches `device`, case-insensitively.
#[must_use]
pub fn display_by_device(device: &str) -> Option<Display> {
    displays()
        .into_iter()
        .find(|display| display.device.eq_ignore_ascii_case(device))
}

/// What to do with the surfaces that already exist for a set of displays.
///
/// `create` and `update` hold indices into `current`; `destroy` holds the
/// device names of existing surfaces that no longer have a monitor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconcile {
    pub create: Vec<usize>,
    pub destroy: Vec<String>,
    pub update: Vec<usize>,
}

/// Matches existing surface device names against current monitors.
///
/// Matching is multiset-based: each existing entry can satisfy at most one
/// monitor, and each monitor consumes at most one existing entry. That keeps
/// duplicate entries deterministic instead of silently sharing one surface.
#[must_use]
pub fn reconcile_plan(existing: &[String], current: &[Display]) -> Reconcile {
    let mut matched = vec![false; existing.len()];
    let mut plan = Reconcile::default();
    for (current_index, display) in current.iter().enumerate() {
        let match_index = existing.iter().enumerate().find_map(|(index, device)| {
            (!matched[index] && device.eq_ignore_ascii_case(&display.device)).then_some(index)
        });
        match match_index {
            Some(index) => {
                matched[index] = true;
                plan.update.push(current_index);
            }
            None => plan.create.push(current_index),
        }
    }
    for (index, device) in existing.iter().enumerate() {
        if !matched[index] {
            plan.destroy.push(device.clone());
        }
    }
    plan
}

/// Top bar across the monitor's full width, `thickness` pixels tall.
///
/// Negative monitor coordinates are preserved. `thickness` is clamped to the
/// monitor height, so the rectangle can never invert.
#[must_use]
pub fn bar_rect(display: &Display, thickness: i32) -> RECT {
    let height = (display.screen.bottom - display.screen.top).max(0);
    let thickness = thickness.clamp(0, height);
    RECT {
        left: display.screen.left,
        top: display.screen.top,
        right: display.screen.right,
        bottom: display.screen.top + thickness,
    }
}

/// The work area left after reserving a top bar of `thickness` pixels.
///
/// The bar starts at the top of the screen, so the usable top is the lower of
/// the existing work-area top and the bar's bottom. It is clamped to the work
/// area's bottom and never crosses it.
#[must_use]
pub fn work_after_bar(display: &Display, thickness: i32) -> RECT {
    let bar_bottom = display.screen.top.saturating_add(thickness.max(0));
    let top = bar_bottom
        .max(display.work.top)
        .min(display.work.bottom);
    RECT {
        left: display.work.left,
        top,
        right: display.work.right,
        bottom: display.work.bottom,
    }
}

/// Callback for `EnumDisplayMonitors`; appends one `Display` per monitor.
unsafe extern "system" fn collect_display(
    monitor: HMONITOR,
    _device_context: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the `*mut Vec<Display>` created in `displays`, and the
    // vector is alive for the whole synchronous enumeration.
    unsafe {
        let displays = &mut *(data.0 as *mut Vec<Display>);
        if let Some(display) = display_from_handle(monitor) {
            displays.push(display);
        }
    }
    // Non-zero keeps enumerating.
    BOOL(1)
}

/// Reads every field for one monitor. Win32 failures become `None`.
fn display_from_handle(monitor: HMONITOR) -> Option<Display> {
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` begins with a `MONITORINFO` and `cbSize` describes the
    // full `MONITORINFOEXW`, so the call writes only inside `info`.
    let info_ok = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) };
    if !info_ok.as_bool() {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    // SAFETY: Both out pointers refer to live `u32` values. Failure keeps the
    // 96 DPI fallback (scale 1.0) for this monitor only.
    let dpi_ok = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = if dpi_ok.is_ok() && dpi_x > 0 {
        dpi_x as f32 / 96.0
    } else {
        1.0
    };
    Some(Display {
        device: wide_string(&info.szDevice),
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        screen: info.monitorInfo.rcMonitor,
        work: info.monitorInfo.rcWork,
        scale,
    })
}

/// Primary first, then left-to-right and top-to-bottom; device resolves ties.
fn sort_displays(displays: &mut [Display]) {
    displays.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| a.screen.left.cmp(&b.screen.left))
            .then_with(|| a.screen.top.cmp(&b.screen.top))
            .then_with(|| a.device.cmp(&b.device))
    });
}

/// Lossy conversion of a NUL-terminated UTF-16 device name.
fn wide_string(raw: &[u16]) -> String {
    let length = raw.iter().position(|value| *value == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..length])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn display(device: &str, primary: bool, screen: RECT) -> Display {
        Display {
            device: device.to_owned(),
            primary,
            screen,
            work: screen,
            scale: 1.0,
        }
    }

    #[test]
    fn single_display_reserves_a_top_bar() {
        let display = Display {
            work: rect(0, 0, 1920, 1040),
            ..display(r"\\.\DISPLAY1", true, rect(0, 0, 1920, 1080))
        };
        assert_eq!(bar_rect(&display, 40), rect(0, 0, 1920, 40));
        assert_eq!(work_after_bar(&display, 40), rect(0, 40, 1920, 1040));
    }

    #[test]
    fn left_secondary_keeps_negative_coordinates() {
        let secondary = display(r"\\.\DISPLAY2", false, rect(-1920, 0, 0, 1080));
        assert_eq!(bar_rect(&secondary, 40), rect(-1920, 0, 0, 40));
        assert_eq!(
            work_after_bar(&secondary, 40),
            rect(-1920, 40, 0, 1080)
        );
    }

    #[test]
    fn primary_on_the_right_sorts_first_and_keeps_its_geometry() {
        let secondary = display(r"\\.\DISPLAY1", false, rect(-1920, 0, 0, 1080));
        let primary = display(r"\\.\DISPLAY2", true, rect(0, 0, 1920, 1080));
        let mut monitors = vec![secondary, primary];
        sort_displays(&mut monitors);
        assert_eq!(monitors[0].device, r"\\.\DISPLAY2");
        assert!(monitors[0].primary);
        assert_eq!(monitors[1].device, r"\\.\DISPLAY1");
        assert_eq!(bar_rect(&monitors[0], 40), rect(0, 0, 1920, 40));
        assert_eq!(
            bar_rect(&monitors[1], 40),
            rect(-1920, 0, 0, 40)
        );
    }

    #[test]
    fn vertical_stack_sorts_by_top_and_reserves_each_bar() {
        let lower = display(r"\\.\DISPLAY1", false, rect(0, 0, 1920, 1080));
        let upper = display(r"\\.\DISPLAY2", false, rect(0, -1080, 1920, 0));
        let mut monitors = vec![lower, upper];
        sort_displays(&mut monitors);
        assert_eq!(monitors[0].device, r"\\.\DISPLAY2");
        assert_eq!(bar_rect(&monitors[0], 40), rect(0, -1080, 1920, -1040));
        assert_eq!(
            work_after_bar(&monitors[0], 40),
            rect(0, -1040, 1920, 0)
        );
        assert_eq!(work_after_bar(&monitors[1], 40), rect(0, 40, 1920, 1080));
    }

    #[test]
    fn geometry_clamps_thickness_to_the_monitor() {
        let display = display(r"\\.\DISPLAY1", true, rect(0, 0, 800, 600));
        assert_eq!(bar_rect(&display, -10), rect(0, 0, 800, 0));
        assert_eq!(bar_rect(&display, 900), rect(0, 0, 800, 600));
        assert_eq!(work_after_bar(&display, 900), rect(0, 600, 800, 600));
    }

    #[test]
    fn mixed_dpi_scales_are_independent() {
        let left = Display {
            scale: 1.5,
            ..display(r"\\.\DISPLAY1", false, rect(-1920, 0, 0, 1080))
        };
        let right = Display {
            scale: 1.0,
            ..display(r"\\.\DISPLAY2", true, rect(0, 0, 1920, 1080))
        };
        assert_eq!(left.scale, 1.5);
        assert_eq!(right.scale, 1.0);
        // Geometry helpers operate on physical pixels, never on the scale.
        assert_eq!(bar_rect(&left, 40), rect(-1920, 0, 0, 40));
    }

    #[test]
    fn no_displays_produces_an_empty_plan() {
        let plan = reconcile_plan(&[], &[]);
        assert_eq!(plan, Reconcile::default());
    }

    #[test]
    fn reconcile_creates_and_updates_by_device() {
        let existing = vec![r"\\.\DISPLAY1".to_owned()];
        let current = vec![
            display(r"\\.\DISPLAY1", true, rect(0, 0, 1920, 1080)),
            display(r"\\.\DISPLAY2", false, rect(1920, 0, 3840, 1080)),
        ];
        let plan = reconcile_plan(&existing, &current);
        assert_eq!(plan.update, vec![0]);
        assert_eq!(plan.create, vec![1]);
        assert!(plan.destroy.is_empty());
    }

    #[test]
    fn reconcile_destroys_surfaces_without_a_monitor() {
        let existing = vec![
            r"\\.\DISPLAY1".to_owned(),
            r"\\.\DISPLAY2".to_owned(),
        ];
        let current = vec![display(
            r"\\.\DISPLAY2",
            true,
            rect(0, 0, 1920, 1080),
        )];
        let plan = reconcile_plan(&existing, &current);
        assert_eq!(plan.update, vec![0]);
        assert!(plan.create.is_empty());
        assert_eq!(plan.destroy, vec![r"\\.\DISPLAY1".to_owned()]);
    }

    #[test]
    fn reconcile_handles_duplicate_devices() {
        // Two existing surfaces for one monitor: one is kept, one is destroyed.
        let duplicate_existing = vec![
            r"\\.\DISPLAY1".to_owned(),
            r"\\.\DISPLAY1".to_owned(),
        ];
        let current = vec![display(
            r"\\.\DISPLAY1",
            true,
            rect(0, 0, 1920, 1080),
        )];
        let plan = reconcile_plan(&duplicate_existing, &current);
        assert_eq!(plan.update, vec![0]);
        assert!(plan.create.is_empty());
        assert_eq!(plan.destroy, vec![r"\\.\DISPLAY1".to_owned()]);

        // One existing surface for two current monitors: one update, one create.
        let existing = vec![r"\\.\DISPLAY1".to_owned()];
        let duplicate_current = vec![
            display(r"\\.\DISPLAY1", true, rect(0, 0, 1920, 1080)),
            display(r"\\.\DISPLAY1", false, rect(-1920, 0, 0, 1080)),
        ];
        let plan = reconcile_plan(&existing, &duplicate_current);
        assert_eq!(plan.update, vec![0]);
        assert_eq!(plan.create, vec![1]);
        assert!(plan.destroy.is_empty());
    }
}
