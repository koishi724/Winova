//! Lightweight standalone conflict prompt for the desktop layer.
//!
//! Instead of drawing a full-screen scrim onto the click-through desktop layer
//! and polling `GetAsyncKeyState` at 60 Hz, this is a small `420 × 152` layered
//! popup (`UpdateLayeredWindow`, like `menu.rs`) that:
//! - presents its pixels and visibility atomically (zero first-frame blink),
//! - receives genuine Win32 mouse and keyboard events (`WM_MOUSEMOVE`,
//!   `WM_LBUTTONUP`, `WM_KEYDOWN` with Left/Right/Tab/Enter/Space/Esc),
//! - never covers the whole screen and is not `WS_EX_TOPMOST`, so switching to
//!   another app or a fullscreen game naturally covers it without stealing
//!   focus or interrupting gameplay.

use std::{cell::RefCell, sync::OnceLock};

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Radius, Rect, TextStyle, Weight};
use muelle_shell::system::primary_monitor;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
                VK_TAB,
            },
            WindowsAndMessaging::{
                BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow, IDC_ARROW,
                LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow, WM_APP,
                WM_CAPTURECHANGED, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WNDCLASS_STYLES, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_POPUP,
            },
        },
    },
    core::w,
};

use crate::{gfx::Gfx, layered::Layered};

/// Posted to the owning window when the user answers or closes the dialog.
/// `wParam` holds the chosen button slot (`0` = 取消, `1` = 跳过, `2` = 保留两者, `3` = 替换).
pub const WM_ASK_ANSWER: u32 = WM_APP + 80;

/// Not exported by the `windows` crate.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Logical dimensions matching the file browser's conflict prompt
/// (`apps/fileman/src/layout.rs`).
pub const PANEL_W: f32 = 420.0;
pub const PANEL_H: f32 = 152.0;
const PANEL_RADIUS: f32 = 12.0;
const BUTTON_W: f32 = 104.0;
const BUTTON_H: f32 = 30.0;
const BUTTON_GAP: f32 = 10.0;
const BUTTON_RADIUS: f32 = 8.0;
const SHADOW_PAD: f32 = 18.0;
const SHADOW_DROP: f32 = 6.0;

pub const LABELS: [&str; 4] = ["取消", "跳过", "保留两者", "替换"];
pub const CANCEL_SLOT: usize = 0;
pub const DEFAULT_SLOT: usize = 3;

struct Dialog {
    window: Layered,
    gfx: Gfx,
    owner: HWND,
    title: String,
    body: String,
    dark: bool,
    scale: f32,
    pad: f32,
    x: i32,
    y: i32,
    hover: Option<usize>,
    pressed: Option<usize>,
    focused: usize,
    keyboard_focus: bool,
    tracking_leave: bool,
}

thread_local! {
    static ACTIVE: RefCell<Option<Dialog>> = const { RefCell::new(None) };
}

/// Whether the conflict dialog is currently open.
#[must_use]
pub fn is_open() -> bool {
    ACTIVE.with(|cell| cell.borrow().is_some())
}

/// Opens (or replaces) the conflict dialog centred in the primary work area.
pub fn open(
    gfx: &Gfx,
    owner: HWND,
    title: impl Into<String>,
    body: impl Into<String>,
    dark: bool,
) -> Result<()> {
    close();
    let window = create_window()?;
    let hwnd = window.hwnd();
    // SAFETY: `hwnd` is our own freshly created window.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let pad = if crate::effects::tier().materials() {
        (SHADOW_PAD * scale).round()
    } else {
        0.0
    };
    let panel_w_px = (PANEL_W * scale).round() as i32;
    let panel_h_px = (PANEL_H * scale).round() as i32;
    let (x, y) = primary_monitor().map_or((200, 200), |monitor| {
        let cx =
            monitor.work_left + ((monitor.work_right - monitor.work_left - panel_w_px) / 2).max(0);
        let cy =
            monitor.work_top + ((monitor.work_bottom - monitor.work_top - panel_h_px) / 2).max(0);
        (cx, cy)
    });

    let mut dialog = Dialog {
        window,
        gfx: gfx.clone(),
        owner,
        title: title.into(),
        body: body.into(),
        dark,
        scale,
        pad,
        x,
        y,
        hover: None,
        pressed: None,
        focused: DEFAULT_SLOT,
        keyboard_focus: false,
        tracking_leave: false,
    };
    dialog.present()?;
    ACTIVE.with(|cell| *cell.borrow_mut() = Some(dialog));

    // Only claim focus when no fullscreen application owns the display; never
    // kick a fullscreen game back to the desktop.
    if !crate::hud::fullscreen_app() {
        // SAFETY: `hwnd` is our own live window.
        unsafe {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
    }
    Ok(())
}

/// Updates the open dialog's light/dark theme immediately.
pub fn set_theme(dark: bool) {
    ACTIVE.with(|cell| {
        if let Some(dialog) = cell.borrow_mut().as_mut()
            && dialog.dark != dark
        {
            dialog.dark = dark;
            if let Err(error) = dialog.present() {
                eprintln!("muelle: ask_dialog: theme: {error:#}");
            }
        }
    });
}

/// Closes and destroys the dialog without posting an answer.
pub fn close() {
    let dialog = ACTIVE.with(|cell| cell.borrow_mut().take());
    if let Some(dialog) = dialog {
        let hwnd = dialog.window.hwnd();
        drop(dialog);
        // SAFETY: `hwnd` was created by `create_window` and is destroyed once.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Closes the dialog and posts `slot` back to the owning window.
fn commit(slot: usize) {
    let dialog = ACTIVE.with(|cell| cell.borrow_mut().take());
    let Some(dialog) = dialog else {
        return;
    };
    let owner = dialog.owner;
    let hwnd = dialog.window.hwnd();
    drop(dialog);
    // SAFETY: `hwnd` is our own window; posting to `owner` fails harmlessly if gone.
    unsafe {
        let _ = DestroyWindow(hwnd);
        if !owner.0.is_null() {
            let _ = PostMessageW(Some(owner), WM_ASK_ANSWER, WPARAM(slot), LPARAM(0));
        }
    }
}

/// Button `slot` of `count` in logical panel coordinates (`0..PANEL_W`, `0..PANEL_H`).
#[must_use]
pub fn button_rect(slot: usize, count: usize) -> Rect {
    let count = count.max(1);
    let available = PANEL_W - 40.0;
    let gap = BUTTON_GAP * (count - 1) as f32;
    let width = BUTTON_W.min((available - gap) / count as f32);
    let row = width * count as f32 + gap;
    let left = PANEL_W - 20.0 - row;
    Rect::new(
        left + slot as f32 * (width + BUTTON_GAP),
        PANEL_H - 20.0 - BUTTON_H,
        width,
        BUTTON_H,
    )
}

/// Button index under logical panel point `(x, y)`, if any.
#[must_use]
pub fn hit_button(x: f32, y: f32) -> Option<usize> {
    let count = LABELS.len();
    (0..count).find(|&slot| {
        let r = button_rect(slot, count);
        x >= r.x && x <= r.x + r.width && y >= r.y && y <= r.y + r.height
    })
}

/// Advances keyboard button focus by `delta` (`-1` or `+1`), wrapping around.
#[must_use]
pub fn step_focus(current: usize, delta: isize, count: usize) -> usize {
    let count = count.max(1) as isize;
    ((current as isize + delta).rem_euclid(count)) as usize
}

impl Dialog {
    fn logical_point(&self, lparam: LPARAM) -> (f32, f32) {
        let px = (lparam.0 & 0xFFFF) as i16 as f32 - self.pad;
        let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32 - self.pad;
        (px / self.scale, py / self.scale)
    }

    fn present(&mut self) -> Result<()> {
        let width = (PANEL_W * self.scale).round().max(1.0);
        let height = (PANEL_H * self.scale).round().max(1.0);
        let pad = self.pad;
        let surface_w = (width + pad * 2.0) as u32;
        let surface_h = (height + pad * 2.0) as u32;
        let pixels =
            self.gfx
                .device()
                .paint_pixels(surface_w, surface_h, 1.0, (pad, pad), |canvas| {
                    self.paint(canvas)
                })?;
        self.window.present(
            self.x - pad as i32,
            self.y - pad as i32,
            surface_w as i32,
            surface_h as i32,
            &pixels,
        )
    }

    fn paint(&self, canvas: &D2d) -> Result<()> {
        let scale = self.scale;
        let s = |v: f32| v * scale;
        let pane = Rect::new(0.0, 0.0, s(PANEL_W).round(), s(PANEL_H).round());
        let radius = s(PANEL_RADIUS).round();
        if self.pad >= 1.0 {
            crate::menu::cast_shadow(
                canvas,
                pane,
                radius,
                self.pad,
                (SHADOW_DROP * scale).round(),
            )?;
        }
        let (surface, border, title_color, body_color) = if self.dark {
            (
                Color::from_rgba8(44, 44, 46, 250),
                Color::from_rgba8(255, 255, 255, 40),
                Color::from_rgba8(255, 255, 255, 242),
                Color::from_rgba8(255, 255, 255, 209),
            )
        } else {
            (
                Color::from_rgba8(247, 249, 252, 250),
                Color::from_rgba8(0, 0, 0, 30),
                Color::from_rgba8(28, 28, 30, 242),
                Color::from_rgba8(28, 28, 30, 184),
            )
        };
        canvas.fill_rounded(pane, Radius::circular(radius), &Paint::solid(surface))?;
        canvas.stroke_rounded(
            Rect::new(
                0.5,
                0.5,
                (pane.width - 1.0).max(0.0),
                (pane.height - 1.0).max(0.0),
            ),
            Radius::circular((radius - 0.5).max(0.0)),
            &Paint::solid(border),
            1.0,
        )?;

        let font = crate::gfx::interface_font();
        let title_style = TextStyle::new(font, s(13.0)).weight(Weight::Medium);
        canvas.text(
            &self.title,
            Rect::new(s(20.0), s(16.0), s(PANEL_W - 40.0), s(20.0)),
            &title_style,
            &Paint::solid(title_color),
        )?;

        // Wrapped up to 2 lines cleanly above the footer row; DirectWrite
        // ellipsizes automatically if a name exceeds two lines.
        let body_style = TextStyle::new(font, s(12.5)).wrap();
        canvas.text(
            &self.body,
            Rect::new(s(20.0), s(44.0), s(PANEL_W - 40.0), s(44.0)),
            &body_style,
            &Paint::solid(body_color),
        )?;

        let count = LABELS.len();
        let btn_style = TextStyle::new(font, s(12.5)).align(Align::Center);
        let focus_ring = if self.dark {
            Color::from_rgba8(120, 175, 255, 230)
        } else {
            Color::from_rgba8(47, 111, 224, 210)
        };
        for (slot, label) in LABELS.iter().enumerate() {
            let logical = button_rect(slot, count);
            let rect = Rect::new(
                s(logical.x).round(),
                s(logical.y).round(),
                s(logical.width).round(),
                s(logical.height).round(),
            );
            let hovered = self.hover == Some(slot);
            let active = self.pressed == Some(slot) && hovered;
            let accent = slot == count - 1;
            let (fill, ink) = if accent {
                let alpha = if active {
                    200
                } else if hovered {
                    224
                } else {
                    255
                };
                (
                    Color::from_rgba8(47, 111, 224, alpha),
                    Color::from_rgba8(255, 255, 255, 255),
                )
            } else if self.dark {
                let alpha = if active {
                    44
                } else if hovered {
                    31
                } else {
                    15
                };
                (
                    Color::from_rgba8(255, 255, 255, alpha),
                    Color::from_rgba8(255, 255, 255, 219),
                )
            } else {
                let alpha = if active {
                    26
                } else if hovered {
                    16
                } else {
                    8
                };
                (
                    Color::from_rgba8(0, 0, 0, alpha),
                    Color::from_rgba8(28, 28, 30, 209),
                )
            };
            let btn_radius = s(BUTTON_RADIUS).round();
            canvas.fill_rounded(rect, Radius::circular(btn_radius), &Paint::solid(fill))?;
            if self.keyboard_focus && self.focused == slot {
                canvas.stroke_rounded(
                    Rect::new(
                        rect.x + 1.0,
                        rect.y + 1.0,
                        (rect.width - 2.0).max(0.0),
                        (rect.height - 2.0).max(0.0),
                    ),
                    Radius::circular((btn_radius - 1.0).max(0.0)),
                    &Paint::solid(focus_ring),
                    (1.5 * scale).max(1.0),
                )?;
            }
            canvas.text(label, rect, &btn_style, &Paint::solid(ink))?;
        }
        Ok(())
    }
}

fn create_window() -> Result<Layered> {
    static CLASS: OnceLock<()> = OnceLock::new();
    // SAFETY: The class is registered once with a static procedure; the window
    // is configured before it is shown.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaAskDialog");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                style: WNDCLASS_STYLES::default(),
                lpfnWndProc: Some(ask_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW,
            class,
            w!("Winova"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        Layered::new(hwnd)
    }
}

unsafe extern "system" fn ask_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            ACTIVE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(dialog) = guard.as_mut() else {
                    return;
                };
                if !dialog.tracking_leave {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    // SAFETY: `hwnd` is our own live window.
                    if unsafe { TrackMouseEvent(&mut track) }.is_ok() {
                        dialog.tracking_leave = true;
                    }
                }
                let (x, y) = dialog.logical_point(l);
                let next = hit_button(x, y);
                if dialog.hover != next {
                    dialog.hover = next;
                    let _ = dialog.present();
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            ACTIVE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(dialog) = guard.as_mut() else {
                    return;
                };
                dialog.tracking_leave = false;
                if dialog.hover.is_some() {
                    dialog.hover = None;
                    let _ = dialog.present();
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            ACTIVE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(dialog) = guard.as_mut() else {
                    return;
                };
                let (x, y) = dialog.logical_point(l);
                let hit = hit_button(x, y);
                dialog.hover = hit;
                dialog.pressed = hit;
                if let Some(slot) = hit {
                    dialog.focused = slot;
                    dialog.keyboard_focus = false;
                    // SAFETY: `hwnd` is our own live window.
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
                let _ = dialog.present();
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let chosen = ACTIVE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(dialog) = guard.as_mut() else {
                    return None;
                };
                // SAFETY: balances `SetCapture` from `WM_LBUTTONDOWN`.
                unsafe {
                    let _ = ReleaseCapture();
                }
                let (x, y) = dialog.logical_point(l);
                let hit = hit_button(x, y);
                let pressed = dialog.pressed.take();
                dialog.hover = hit;
                if pressed.is_some() && pressed == hit {
                    pressed
                } else {
                    let _ = dialog.present();
                    None
                }
            });
            if let Some(slot) = chosen {
                commit(slot);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            ACTIVE.with(|cell| {
                let mut guard = cell.borrow_mut();
                if let Some(dialog) = guard.as_mut()
                    && dialog.pressed.take().is_some()
                {
                    let _ = dialog.present();
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = w.0 as u16;
            if key == VK_ESCAPE.0 {
                commit(CANCEL_SLOT);
                return LRESULT(0);
            }
            if key == VK_RETURN.0 || key == VK_SPACE.0 {
                let slot = ACTIVE.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map_or(DEFAULT_SLOT, |dialog| dialog.focused)
                });
                commit(slot);
                return LRESULT(0);
            }
            let delta = if key == VK_LEFT.0 {
                Some(-1isize)
            } else if key == VK_RIGHT.0 {
                Some(1isize)
            } else if key == VK_TAB.0 {
                // SAFETY: Read-only modifier query.
                let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
                Some(if shift { -1 } else { 1 })
            } else {
                None
            };
            if let Some(delta) = delta {
                ACTIVE.with(|cell| {
                    let mut guard = cell.borrow_mut();
                    if let Some(dialog) = guard.as_mut() {
                        dialog.focused = step_focus(dialog.focused, delta, LABELS.len());
                        dialog.keyboard_focus = true;
                        let _ = dialog.present();
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            commit(CANCEL_SLOT);
            LRESULT(0)
        }
        _ => {
            // SAFETY: Standard window procedure forwarding.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_buttons_fit_inside_panel_without_overlap() {
        let count = LABELS.len();
        let mut prev_right = 0.0f32;
        for slot in 0..count {
            let r = button_rect(slot, count);
            assert!(r.x >= 19.9, "button {slot} left overflow: {}", r.x);
            assert!(
                r.x + r.width <= PANEL_W - 19.9,
                "button {slot} right overflow: {}",
                r.x + r.width
            );
            assert!(r.x >= prev_right, "button {slot} overlaps previous");
            prev_right = r.x + r.width;
            assert_eq!(
                hit_button(r.x + r.width * 0.5, r.y + r.height * 0.5),
                Some(slot)
            );
        }
        assert_eq!(hit_button(5.0, 5.0), None);
    }

    #[test]
    fn keyboard_focus_wraps_cleanly_in_both_directions() {
        assert_eq!(step_focus(3, 1, 4), 0);
        assert_eq!(step_focus(0, -1, 4), 3);
        assert_eq!(step_focus(1, 1, 4), 2);
        assert_eq!(step_focus(2, -1, 4), 1);
    }
}
