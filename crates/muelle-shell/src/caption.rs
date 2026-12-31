//! Windows' own title bars, brought into Winova's palette.
//!
//! Everything else on screen is drawn by the shell; a window still wearing the
//! system's grey caption is the one place the seam shows. DWM exposes exactly
//! enough to close it — caption colour, border colour, text colour, corner
//! radius — per window, with no subclassing: the app keeps its buttons, its
//! drag behaviour and its own painting.
//!
//! "Apps that draw their own caption ignore these" is only half true, and the
//! half that bites is the one that shipped: an Electron app (QQ) keeps a real
//! non-client frame a few pixels tall above its custom title bar, so DWM does
//! paint `DWMWA_CAPTION_COLOR` there and the result is a bright band of our
//! grey sitting on top of the app's own blue caption. `system_caption` is the
//! guard: the colours are only written for a window whose non-client top is
//! actually a title bar.
//!
//! Older systems reject the colour attributes with `E_INVALIDARG`; the call is
//! best-effort and the failure is not worth reporting, because a title bar in
//! the system's own palette is the state we started from.

use std::mem::size_of;

use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        },
        Gdi::ClientToScreen,
    },
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{GetClientRect, GetWindowRect, SM_CYCAPTION},
    },
};

/// `COLORREF` is `0x00BBGGRR`, the byte order nobody guesses right.
const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | (g << 8) | (b << 16))
}

/// The colours one title bar needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chrome {
    dark: bool,
    caption: COLORREF,
    border: COLORREF,
    text: COLORREF,
}

impl Chrome {
    /// Light and dark are the greys the dock's glass settles on once it is
    /// over a plain background: a caption is flat, so it has to approximate
    /// the tint rather than reproduce it.
    #[must_use]
    pub const fn new(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                caption: rgb(30, 30, 33),
                border: rgb(62, 62, 66),
                text: rgb(240, 240, 243),
            }
        } else {
            Self {
                dark,
                caption: rgb(247, 246, 248),
                border: rgb(214, 212, 216),
                text: rgb(26, 26, 29),
            }
        }
    }

    #[must_use]
    pub const fn dark(self) -> bool {
        self.dark
    }
}

/// Whether `hwnd` really shows a system title bar, i.e. whether DWM will paint
/// the caption colour anywhere the app can see it.
///
/// Measured as "how far the client area sits below the window's top edge"
/// against the caption height for that window's DPI. A window with the normal
/// frame clears it by a full caption; an app that draws its own title bar and
/// only extends the frame by a few pixels — QQ does — comes in at a fifth of
/// that and is left untouched.
fn system_caption(hwnd: HWND) -> bool {
    // SAFETY: `hwnd` is a live top-level window. All three calls only read
    // geometry for the window they are given.
    unsafe {
        let mut frame = RECT::default();
        let mut client = RECT::default();
        let mut origin = POINT::default();
        if GetWindowRect(hwnd, &mut frame).is_err()
            || GetClientRect(hwnd, &mut client).is_err()
            || !ClientToScreen(hwnd, &mut origin).as_bool()
        {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let caption = GetSystemMetricsForDpi(SM_CYCAPTION, dpi);
        let top = origin.y - frame.top;
        // Three quarters of a caption, so a window that pulls its caption in by
        // a pixel or two still counts as having one.
        top * 4 >= caption * 3
    }
}

/// Gives `hwnd` its Winova caption. Best-effort: every attribute is optional
/// and unsupported ones are ignored.
pub fn apply(hwnd: isize, chrome: Chrome) {
    let hwnd = HWND(hwnd as *mut _);
    if hwnd.0.is_null() || !system_caption(hwnd) {
        return;
    }
    let corner = DWMWCP_ROUND;
    // DWM takes this one as a plain `BOOL`, which is `i32` here.
    let dark: i32 = i32::from(chrome.dark);
    let caption = chrome.caption;
    let border = chrome.border;
    let text = chrome.text;
    // SAFETY: `hwnd` is a live top-level window from the tracker's list. Every
    // attribute is passed by pointer to a value of the size DWM documents.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of::<i32>() as u32,
        );
        // Both forms are set: the plain `BOOL` one predates the 20H1 rename and
        // some builds only honour one of them.
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption).cast(),
            size_of::<COLORREF>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            size_of::<COLORREF>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TEXT_COLOR,
            (&raw const text).cast(),
            size_of::<COLORREF>() as u32,
        );
    }
}
