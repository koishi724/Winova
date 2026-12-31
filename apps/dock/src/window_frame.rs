//! DWM frame applied to every top-level window Winova creates.
//!
//! Only attributes that belong to the window chrome are touched: the dark-mode
//! hint, the thin border DWM draws around popups, and the corner preference.
//! Windows 10 rejects the attributes it does not know, and no window needs a
//! frame to work, so every failure is silently ignored.

use std::mem::size_of_val;

use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Dwm::{
            DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
            DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_HOSTBACKDROPBRUSH, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND, DwmSetWindowAttribute,
        },
    },
    core::BOOL,
};

/// Applies Winova's frame to one of our own windows.
///
/// `dark` follows the shell theme, never the system theme alone. `round` is
/// false for full-screen surfaces, where rounded corners would show the
/// desktop at the screen edges.
pub fn apply(hwnd: HWND, dark: bool, round: bool) {
    let dark = u32::from(dark);
    let border = DWMWA_COLOR_NONE;
    let corner = if round {
        DWMWCP_ROUND
    } else {
        DWMWCP_DONOTROUND
    };
    // SAFETY: `hwnd` is a live window owned by this process, and every pointer
    // below points to a local value of the size DWM documents for that
    // attribute. DWM rejects unknown attributes without modifying the window.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of_val(&dark) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const border).cast(),
            size_of_val(&border) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of_val(&corner) as u32,
        );
    }
}

/// Turns off DWM's drop shadow for one of our windows.
///
/// Every top-level window gets a shadow, and it starts at the window's own edge
/// at full strength before fading out over a dozen pixels. Under a bar whose
/// scrim fades to nothing, that shadow's first row is precisely the line that
/// shows: the scrim is gone, then twelve pixels of somebody else's grey.
pub fn without_shadow(hwnd: HWND) {
    let policy = DWMNCRP_DISABLED;
    // SAFETY: As above: live window, local value of the documented size.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&raw const policy).cast(),
            size_of_val(&policy) as u32,
        );
    }
}

/// The frame every floating card wants: none at all.
///
/// A card paints its own rounded rectangle, and its window is exactly that
/// rectangle. DWM cannot know the shape: `DWMWCP_ROUND` rounds the window at
/// the system radius — eight pixels — and draws the frame's drop shadow from
/// *that* outline. A card with a 13 px radius therefore ends up with two
/// corners: its own at 13, and a shallower frame corner crossing it at 8, which
/// shows as a sliver of somebody else's plate just outside the card's curve.
/// The shadow is window-level as well: it does not follow the card's opacity
/// and is still there for a moment after the window has gone, which reads as a
/// shadow that outlives its window.
///
/// `DWMWCP_DONOTROUND` is the only setting that draws neither, which is why the
/// control centre — the card that never showed the artefact — has always used
/// it. Every card window goes through here now, and `refresh_theme` goes
/// through it again: re-rounding a live window on a theme change brought the
/// frame and its shadow straight back.
pub fn card(hwnd: HWND, dark: bool) {
    apply(hwnd, dark, false);
    without_shadow(hwnd);
    // Windows 11 also paints a system backdrop (Mica) into the whole window
    // rectangle, in the shape of the corners it was about to round. On a card
    // the corners are the only place it can be seen, which is exactly where the
    // desktop is meant to be.
    let none: u32 = 1; // DWMSBT_NONE
    // SAFETY: live window, local value of the documented size.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const none).cast(),
            size_of::<u32>() as u32,
        );
    }
}

/// Applies [`card`] (no DWM rounding, shadow, or system backdrop) and enables
/// DWM's live `CreateHostBackdropBrush()` on `hwnd`.
///
/// Must be called **before** `CreateDesktopWindowTarget(hwnd, true)` so DWM
/// feeds the live blurred desktop/windows into `HostBackdropBrush` rather than
/// black pixels. With `card()` stripping the window-level frame and system
/// backdrop, the host backdrop is clipped strictly to each DirectComposition
/// visual's `GeometricClip`, fades to 0 residue with `Visual::SetOpacity(0.0)`,
/// updates at monitor refresh rate on the GPU, and stays visible in every
/// screenshot tool without `WDA_EXCLUDEFROMCAPTURE`.
pub fn card_backdrop(hwnd: HWND, dark: bool) -> bool {
    card(hwnd, dark);
    let enable = BOOL::from(true);
    // SAFETY: live window owned by this process, local `BOOL` of documented size.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enable).cast(),
            size_of::<BOOL>() as u32,
        )
        .is_ok()
    }
}
