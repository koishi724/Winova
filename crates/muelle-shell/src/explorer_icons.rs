//! Explorer's desktop icon list, hidden while Winova draws the icons itself.
//!
//! Only public window APIs are used: `Progman` → `SHELLDLL_DefView` →
//! `SysListView32`. The wallpaper host (`WorkerW`/WPE) is left untouched, and
//! `show()` is called on exit so the user never loses the native icons if
//! Winova goes away.
//!
//! Hiding `SysListView32` alone is not enough: `SHELLDLL_DefView` is a visible
//! 1920×1080 child of `Progman` that sits above the wallpaper and answers
//! `HTCLIENT`, so every pointer message stopped there even with the icon list
//! hidden. Wallpaper Engine's `WPEDesktopDX11Window` (inside `Progman`'s
//! `WorkerW`) never saw a mouse move, so the wallpaper lost its interaction
//! (2026-11-20). Both windows are hidden now.

use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, ShowWindow, SW_HIDE, SW_SHOWNA,
    },
};

/// `(SHELLDLL_DefView, SysListView32)` pairs found under `Progman`.
fn icon_lists() -> Vec<(HWND, HWND)> {
    let mut found = Vec::new();
    // SAFETY: Read-only lookups by window class name.
    unsafe {
        let Ok(progman) = FindWindowW(windows::core::w!("Progman"), None) else {
            return found;
        };
        let mut view = None;
        while let Ok(defview) = FindWindowExW(
            Some(progman),
            view,
            windows::core::w!("SHELLDLL_DefView"),
            None,
        ) {
            view = Some(defview);
            let mut list = None;
            while let Ok(listview) = FindWindowExW(
                Some(defview),
                list,
                windows::core::w!("SysListView32"),
                None,
            ) {
                list = Some(listview);
                found.push((defview, listview));
            }
        }
    }
    found
}

/// Hides Explorer's icon list and the view that hosts it; idempotent and cheap
/// (a class lookup).
pub fn hide() {
    for (defview, listview) in icon_lists() {
        // SAFETY: Our own desktop session; hiding only affects drawing and
        // pointer routing, and `show()` puts both back.
        unsafe {
            let _ = ShowWindow(listview, SW_HIDE);
            let _ = ShowWindow(defview, SW_HIDE);
        }
    }
}

/// Restores Explorer's icon list (Winova exit, guard, takeover off).
pub fn show() {
    for (defview, listview) in icon_lists() {
        // SAFETY: Same as above. The view comes back before its child so the
        // list is never left visible under a hidden parent.
        unsafe {
            let _ = ShowWindow(defview, SW_SHOWNA);
            let _ = ShowWindow(listview, SW_SHOWNA);
        }
    }
}
