//! The gallery: one panel that puts a card back on the desktop.
//!
//! It is a layered window (see `layered`), not a composition target: the
//! pixels and the visibility reach Windows in one call, so the panel arrives
//! finished instead of arriving as an empty blurred box.
//!
//! The picture is the whole content, redrawn whenever the state changes. Five
//! cards is a still life; there is nothing to animate, and nothing to keep
//! alive between openings.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Gradient, GradientStop, Paint, Radius, Rect, Weight};
use windows::core::{w, PCWSTR};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::ClientToScreen,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetWindowRect,
            HWND_TOPMOST, IDC_ARROW, LoadCursorW, PostMessageW, RegisterClassW, SetWindowPos,
            SWP_NOACTIVATE, SWP_NOSIZE, WM_CAPTURECHANGED, WM_KILLFOCUS, WM_LBUTTONDOWN,
            WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW, WS_EX_LAYERED,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
};

use super::{card, free_cell, with_host, Look};
use crate::{backdrop, gfx::Gfx, layered::Layered};

/// One card in the panel, in logical pixels.
const CARD: f32 = 96.0;
const GAP: f32 = 18.0;
const PAD: f32 = 26.0;
const RADIUS: f32 = 20.0;

const WIDTH: f32 = 7.0 * CARD + 6.0 * GAP + 2.0 * PAD;
const HEIGHT: f32 = 232.0;

/// `WM_KEYDOWN`: not in the bindings this crate pulls in, and it is one number.
const WM_KEYDOWN: u32 = 0x0100;

/// `WM_APP + 81`: take the capture — but only once the message that opened the
/// panel has been through the queue. See `open`.
const WM_ARM: u32 = 0x0400 + 81;

/// `WM_APP + 82`: the probe asking the UI thread what the drag left behind.
const WM_APP_PROBE: u32 = 0x0400 + 82;

/// How long the panel must live before losing the capture counts as "the user
/// went somewhere else". The menu that opened it releases its capture on the
/// same message it was dispatched from, and without this grace that release
/// read as a dismissal and the panel flickered shut.
const ARM_GRACE: Duration = Duration::from_millis(160);

/// Cursor travel before a press on a card becomes a drag onto the desktop.
const DRAG_SLOP: i32 = 4;

/// The cards the panel offers, in the order it draws them.
const CARDS: [&str; 7] = [
    "clock",
    "occupancy",
    "calendar",
    "music",
    "weather",
    "battery",
    "screen_time",
];

const STYLE_PILL_W: f32 = 168.0;
const STYLE_PILL_H: f32 = 24.0;
const STYLE_PILL_TOP: f32 = 21.0;

fn style_pill_rect() -> Rect {
    Rect::new(WIDTH - PAD - STYLE_PILL_W, STYLE_PILL_TOP, STYLE_PILL_W, STYLE_PILL_H)
}

fn style_hit_at(x: f32, y: f32) -> Option<super::WidgetStyle> {
    let r = style_pill_rect();
    if x < r.x || x >= r.x + r.width || y < r.y || y >= r.y + r.height {
        return None;
    }
    let idx = (((x - r.x) / (r.width / 3.0)).floor() as i32).clamp(0, 2);
    Some(match idx {
        0 => super::WidgetStyle::Light,
        1 => super::WidgetStyle::Dark,
        _ => super::WidgetStyle::Glass,
    })
}

thread_local! {
    static GALLERY: RefCell<Option<Gallery>> = const { RefCell::new(None) };
}

static GALLERY_OPEN: AtomicBool = AtomicBool::new(false);
const ANIM_TIMER: usize = 2;
const ANIM_DURATION_MS: f32 = 170.0;

struct Gallery {
    window: Layered,
    x: i32,
    y: i32,
    scale: f32,
    dark: bool,
    /// The card the pointer went down on, if it is still down.
    press: Option<(usize, POINT)>,
    /// A press that has become a drag: the card is a small window of its own
    /// following the pointer, and nothing has been created yet.
    ghost: Option<Ghost>,
    /// When the capture was taken. `None` until `WM_ARM` has run, and losing
    /// the capture before `ARM_GRACE` has passed is not a dismissal.
    armed: Option<Instant>,
    /// Entrance animation start time (unified with Super Search slide-fade).
    opened_at: Instant,
    frame_bgra: Vec<u8>,
    frame_size: (i32, i32),
}

/// The card on its way to the desktop.
///
/// A drag used to hand the press straight to a widget that had already been
/// made: the card appeared the moment the pointer moved four pixels, at a cell
/// the user had not chosen, and the rest of the gesture belonged to a window
/// that had just been created. The panel now carries a picture of the card and
/// the widget is made on the drop. That is also what makes "put it back"
/// expressible: dropping anywhere the panel refuses creates nothing at all.
struct Ghost {
    window: Layered,
    /// The card's side on screen, in physical pixels.
    side: i32,
}

impl Ghost {
    /// Destroys the window. `Layered` owns GDI objects, not the window.
    fn discard(self) {
        // SAFETY: our own window, created by `ghost_window`.
        unsafe {
            let _ = DestroyWindow(self.window.hwnd());
        }
    }
}

pub fn visible() -> bool {
    GALLERY_OPEN.load(Ordering::Acquire)
}

pub fn close() {
    GALLERY_OPEN.store(false, Ordering::Release);
    let previous = GALLERY.with(|cell| cell.borrow_mut().take());
    if let Some(gallery) = previous {
        // SAFETY: our own window; releasing a capture we may or may not hold is
        // a no-op, and both windows are ours to destroy.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(
                Some(gallery.window.hwnd()),
                ANIM_TIMER,
            );
            if gallery.armed.is_some() {
                let _ = ReleaseCapture();
            }
            if let Some(ghost) = gallery.ghost {
                ghost.discard();
            }
            let _ = DestroyWindow(gallery.window.hwnd());
        }
    }
    super::refresh_all();
}

/// `true` once the panel has held the capture for longer than `ARM_GRACE`.
fn armed_long_enough() -> bool {
    GALLERY.with(|cell| {
        cell.borrow()
            .as_ref()
            .and_then(|gallery| gallery.armed)
            .is_some_and(|armed| armed.elapsed() >= ARM_GRACE)
    })
}

/// Opens the panel in the middle of the screen, over whatever the desktop is
/// showing. Opening an open panel brings it back rather than stacking another.
pub fn open(gfx: &Gfx, dark: bool) -> Result<()> {
    if visible() {
        close();
        return Ok(());
    }
    let monitor = muelle_shell::system::primary_monitor();
    let screen = monitor.as_ref().map_or(
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        |monitor| monitor.screen,
    );
    let scale = monitor.as_ref().map_or(1.0, |monitor| monitor.scale).max(1.0);
    let width = (WIDTH * scale).round() as i32;
    let height = (HEIGHT * scale).round() as i32;
    let x = screen.left + (screen.right - screen.left - width) / 2;
    let y = screen.top + (screen.bottom - screen.top - height) / 2;

    let mut gallery = Gallery {
        window: window()?,
        x,
        y,
        scale,
        dark,
        press: None,
        ghost: None,
        armed: None,
        opened_at: Instant::now(),
        frame_bgra: Vec::new(),
        frame_size: (0, 0),
    };
    GALLERY_OPEN.store(true, Ordering::Release);
    gallery.present_frame_animated(gfx, !muelle_shell::system::reduce_motion())?;
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(gallery.window.hwnd());
        let _ = PostMessageW(Some(gallery.window.hwnd()), WM_ARM, WPARAM(0), LPARAM(0));
        if !muelle_shell::system::reduce_motion() {
            windows::Win32::UI::WindowsAndMessaging::SetTimer(
                Some(gallery.window.hwnd()),
                ANIM_TIMER,
                16,
                None,
            );
        }
    }
    GALLERY.with(|cell| *cell.borrow_mut() = Some(gallery));
    super::refresh_all();
    Ok(())
}

impl Gallery {
    /// Which cards are already on the desktop. Drawn faded, and a press on one
    /// does nothing: there is one of each, and a second copy is not a thing
    /// the desktop can hold.
    fn on_desktop(&self, id: &str) -> bool {
        with_host(|host| host.widgets.iter().any(|widget| widget.kind.id() == id))
            .unwrap_or(false)
    }

    /// Redraws the panel and hands it to Windows in one call.
    fn present_frame(&mut self, gfx: &Gfx) -> Result<()> {
        self.present_frame_animated(gfx, false)
    }

    fn present_frame_animated(&mut self, gfx: &Gfx, initial_fade: bool) -> Result<()> {
        let (width, height, scale, dark) = (
            (WIDTH * self.scale).round(),
            (HEIGHT * self.scale).round(),
            self.scale,
            self.dark,
        );
        // The glass is taken before the window is shown: once it is on screen,
        // what is behind it is the panel itself.
        let glass_on = muelle_shell::system::transparency_enabled() && crate::effects::tier().materials();
        let shot = if glass_on {
            backdrop::capture(self.x, self.y, width as i32, height as i32)
        } else {
            None
        };
        let present: Vec<bool> = CARDS.iter().map(|id| self.on_desktop(id)).collect();
        let pixels = gfx.device().paint_pixels(
            width as u32,
            height as u32,
            scale,
            (0.0, 0.0),
            |canvas| paint(canvas, width, height, dark, glass_on, shot.as_ref(), &present),
        )?;
        self.frame_size = (width as i32, height as i32);
        self.frame_bgra = pixels;
        let (dy, alpha) = if initial_fade {
            ((14.0 * self.scale).round() as i32, 24u8)
        } else {
            (0, 255u8)
        };
        self.window.present_alpha(
            self.x,
            self.y + dy,
            self.frame_size.0,
            self.frame_size.1,
            &self.frame_bgra,
            alpha,
        )
    }
}

/// Where the panel draws a card, in logical units.
fn cell(index: usize) -> Rect {
    let x = PAD + index as f32 * (CARD + GAP);
    Rect::new(x, 62.0, CARD, CARD)
}

/// The card under a point, in the panel's own (logical) coordinates.
fn card_at(x: f32, y: f32) -> Option<usize> {
    CARDS.iter().enumerate().find_map(|(index, _)| {
        let rect = cell(index);
        (x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height)
            .then_some(index)
    })
}

/// The whole panel, painted once.
fn paint(
    canvas: &D2d,
    width: f32,
    height: f32,
    dark: bool,
    glass_on: bool,
    shot: Option<&backdrop::Glass>,
    present: &[bool],
) -> Result<()> {
    let mut builder = canvas.path()?;
    builder.rounded_rect(Rect::new(0.0, 0.0, width, height), RADIUS);
    let mask = builder.build()?;
    canvas.push_mask(&mask, Rect::new(0.0, 0.0, width, height), 1.0)?;

    if let Some(glass) = shot {
        let bitmap = canvas.bitmap(&glass.bgra, glass.width, glass.height)?;
        canvas.draw_bitmap(&bitmap, Rect::new(0.0, 0.0, width, height), 1.0)?;
    }
    // Unified panel glass recipe (`panel_tint` when transparency is on,
    // opaque shell surface when off — identical to Search, Fileman, Quick Look).
    let tone = crate::glass::Tone::of(dark);
    let color = if glass_on && shot.is_some() {
        crate::glass::panel_tint(tone)
    } else {
        crate::glass::opaque(tone)
    };
    let tint = Color::from_rgba8(color.R, color.G, color.B, color.A);
    canvas.fill_rect(Rect::new(0.0, 0.0, width, height), &Paint::solid(tint))?;

    let ink = if dark {
        Color::from_rgba8(255, 255, 255, 240)
    } else {
        Color::from_rgba8(14, 15, 18, 240)
    };
    let sub = if dark {
        Color::from_rgba8(255, 255, 255, 140)
    } else {
        Color::from_rgba8(14, 15, 18, 130)
    };

    canvas.text(
        "小组件",
        Rect::new(PAD, 24.0, width - PAD * 2.0, 24.0),
        &card::cjk(15.0, Weight::Semibold),
        &Paint::solid(ink),
    )?;
    let active_style = super::current_global_style();
    let pill = style_pill_rect();
    let pill_bg = if dark {
        Color::from_rgba8(255, 255, 255, 24)
    } else {
        Color::from_rgba8(0, 0, 0, 16)
    };
    canvas.fill_rounded(pill, Radius::circular(STYLE_PILL_H / 2.0), &Paint::solid(pill_bg))?;
    let seg_w = pill.width / 3.0;
    for (i, (st, label)) in [
        (super::WidgetStyle::Light, "浅色"),
        (super::WidgetStyle::Dark, "深色"),
        (super::WidgetStyle::Glass, "毛玻璃"),
    ]
    .into_iter()
    .enumerate()
    {
        let sr = Rect::new(pill.x + i as f32 * seg_w + 2.0, pill.y + 2.0, seg_w - 4.0, pill.height - 4.0);
        let selected = st == active_style;
        if selected {
            let chip = if dark {
                Color::from_rgba8(255, 255, 255, 58)
            } else {
                Color::from_rgba8(255, 255, 255, 245)
            };
            canvas.fill_rounded(sr, Radius::circular((pill.height - 4.0) / 2.0), &Paint::solid(chip))?;
        }
        canvas.text(
            label,
            sr,
            &card::cjk(11.0, if selected { Weight::Semibold } else { Weight::Regular }).align(Align::Center),
            &Paint::solid(if selected { ink } else { sub }),
        )?;
    }

    for (index, id) in CARDS.iter().enumerate() {
        let rect = cell(index);
        let preview_style = active_style;
        let look = Look {
            side: CARD,
            width: CARD,
            dark: preview_style == super::WidgetStyle::Dark || preview_style == super::WidgetStyle::Glass,
            style: preview_style,
            scale: 1.0,
        };
        // A card already on the desktop is drawn as a ghost: it is still the
        // thing the user sees, it just cannot be picked up twice.
        let ghost = present.get(index).copied().unwrap_or(false);
        if ghost {
            canvas.push_clip(rect);
        }
        card::plate_in(canvas, &look, rect.x, rect.y)?;
        if ghost {
            canvas.pop_clip();
        }
        match *id {
            "clock" => clock(canvas, rect.x, rect.y, &look)?,
            "occupancy" => occupancy(canvas, rect.x, rect.y, &look)?,
            "calendar" => calendar(canvas, rect.x, rect.y, &look)?,
            "music" => music(canvas, rect.x, rect.y, &look)?,
            "battery" => super::battery::paint_preview(canvas, rect.x, rect.y, &look)?,
            "screen_time" => {
                let snap = crate::screen_time::snapshot();
                canvas.push_clip(rect);
                super::screen_time::paint_card_at(canvas, &look, rect.x, rect.y, false, &snap, false)?;
                canvas.pop_clip();
            }
            _ => weather(canvas, rect.x, rect.y, &look)?,
        }
        if ghost {
            canvas.fill_rounded(
                rect,
                Radius::circular(CARD * 0.093),
                // Just enough to read as "already there": a heavier veil
                // turned the weather card into a blank blue tile.
                &Paint::solid(if dark {
                    Color::from_rgba8(30, 31, 36, 96)
                } else {
                    Color::from_rgba8(250, 250, 252, 88)
                }),
            )?;
        }
        canvas.text(
            name(*id),
            Rect::new(rect.x, rect.y + CARD + 9.0, CARD, 16.0),
            &card::cjk(11.0, Weight::Regular).align(Align::Center),
            &Paint::solid(if ghost { sub } else { ink }),
        )?;
    }

    canvas.text(
        if present.iter().any(|shown| *shown) {
            "卡片右上角 × 移除，随时可以拖回来"
        } else {
            "拖到桌面任意位置放下"
        },
        Rect::new(PAD, height - 26.0, width - PAD * 2.0, 16.0),
        &card::cjk(10.0, Weight::Regular),
        &Paint::solid(sub),
    )?;

    canvas.pop_mask();
    Ok(())
}

fn name(id: &str) -> &'static str {
    match id {
        "clock" => "时钟",
        "occupancy" => "系统占用",
        "calendar" => "日历",
        "music" => "正在播放",
        "battery" => crate::strings::text().battery_title,
        "screen_time" => "使用时长",
        _ => "天气",
    }
}

/* ------------------------------------------------ the previews themselves */

/// Every preview keeps the card's own ratios, scaled to the panel's 96 px.

fn clock(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    let r = s * 0.485;
    card::disc(canvas, ox + s / 2.0, oy + s / 2.0, r, look.face())?;
    let tw = (1.0f32).max(r * 0.030);
    let (cx, cy) = (ox + s / 2.0, oy + s / 2.0);
    for step in 0..60 {
        let angle = step as f32 * card::TAU / 60.0;
        let (sin, cos) = angle.sin_cos();
        if step % 5 == 0 {
            let key = (step / 5) % 3 == 0;
            let radius = r * 0.8975;
            canvas.line_round(
                (cx + radius * sin, cy - radius * cos),
                (cx + r * 0.865 * sin, cy - r * 0.865 * cos),
                &Paint::solid(if key { look.accent() } else { look.ink() }),
                if key { tw * 1.4 } else { tw },
            )?;
        } else {
            let radius = r * 0.9175;
            canvas.line_round(
                (cx + radius * sin, cy - radius * cos),
                (cx + r * 0.905 * sin, cy - r * 0.905 * cos),
                &Paint::faded(look.ink(), 0.42),
                (tw * 0.62).max(0.55),
            )?;
        }
    }
    let size = (r * 0.185).max(5.0);
    for hour in 1..=12 {
        let angle = hour as f32 * card::TAU / 12.0;
        let (sin, cos) = angle.sin_cos();
        let key = matches!(hour, 12 | 3 | 6 | 9);
        let box_size = size * 2.2;
        card::centered(
            canvas,
            &hour.to_string(),
            Rect::new(
                cx + r * 0.66 * sin - box_size / 2.0,
                cy - r * 0.66 * cos - box_size / 2.0,
                box_size,
                box_size,
            ),
            &card::style(
                size,
                if key { Weight::Semibold } else { Weight::Regular },
            ),
            look.ink(),
        )?;
    }
    let hand = Paint::solid(look.ink());
    // Ten past ten: the pose every clock face is drawn in.
    let hour_angle = 10.0 * 30.0 + 10.0 * 0.5;
    let (hs, hc) = (hour_angle * std::f32::consts::PI / 180.0).sin_cos();
    canvas.line_round(
        (cx, cy),
        (cx + r * 0.38 * hs, cy - r * 0.38 * hc),
        &hand,
        (1.8f32).max(r * 0.075),
    )?;
    let (ms, mc) = (60.0f32 * std::f32::consts::PI / 180.0).sin_cos();
    canvas.line_round(
        (cx, cy),
        (cx + r * 0.56 * ms, cy - r * 0.56 * mc),
        &hand,
        (1.0f32).max(r * 0.042),
    )?;
    card::disc(canvas, cx, cy, (1.4f32).max(r * 0.05), look.ink())?;
    Ok(())
}

fn occupancy(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    let cx = ox + s * 0.2715;
    let cy = oy + s * 0.305;
    let width = s * 0.041;
    let gap = s * 0.0145;
    let outer = s * 0.2075 - width / 2.0;
    let metrics: [(Color, Color, Color, f32); 3] = [
        (card::rgb(0xFF, 0x2A, 0x6D), card::rgb(0x7A, 0x1C, 0x36), card::rgb(0xE1, 0x2C, 0x64), 14.0),
        (card::rgb(0x92, 0xE8, 0x00), card::rgb(0x2F, 0x6B, 0x0C), card::rgb(0x63, 0xAC, 0x00), 38.0),
        (card::rgb(0x14, 0xA0, 0xDC), card::rgb(0x11, 0x4E, 0x70), card::rgb(0x2B, 0x9F, 0xD4), 9.0),
    ];
    for (index, (arc, track, _, value)) in metrics.iter().enumerate() {
        let radius = outer - index as f32 * (width + gap);
        card::gauge(canvas, cx, cy, radius, width, *value, *track, *arc)?;
    }
    let labels = ["CPU", "RAM", "SSD"];
    let em = s * 0.094;
    let pitch = s * 0.102;
    let mut top = oy + s * 0.641;
    for (index, label) in labels.iter().enumerate() {
        canvas.text(
            &format!("{label} {}%", metrics[index].3.round() as i32),
            Rect::new(ox + s * 0.093, top - pitch / 2.0, s - s * 0.186, pitch),
            &card::style(em, Weight::Semibold),
            &Paint::solid(if look.dark { metrics[index].0 } else { metrics[index].2 }),
        )?;
        top += pitch;
    }
    Ok(())
}

fn calendar(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    let pad = s * 0.088;
    let inside = s - pad * 2.0;
    canvas.text(
        "12月",
        Rect::new(ox + pad, oy + s * 0.045, inside * 0.6, s * 0.12),
        &card::cjk(s * 0.085, Weight::Semibold),
        &Paint::solid(look.ink()),
    )?;
    // At this size a date grid is confetti; the month and the shape of a week
    // are what the card still says.
    let column = inside / 7.0;
    let pitch = s * 0.098;
    let top = oy + s * 0.245;
    let cell = (s * 0.052).max(2.0);
    for row in 0..4 {
        for col in 0..7 {
            let today = row == 0 && col == 1;
            let colour = if today {
                look.accent()
            } else if col >= 5 {
                look.faint()
            } else {
                look.sub()
            };
            // A mark, not a numeral: at this size a date is a smudge, and the
            // shape of a month is what the card still says.
            canvas.fill_rounded(
                Rect::new(
                    ox + pad + column * (col as f32 + 0.5) - cell / 2.0,
                    top + pitch * row as f32,
                    cell,
                    cell,
                ),
                Radius::circular(cell * 0.22),
                &Paint::solid(colour),
            )?;
        }
    }
    Ok(())
}

fn music(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    let cover = s * 0.48;
    let left = ox + (s - cover) / 2.0;
    let top = oy + s * 0.05;
    canvas.fill_rounded(
        Rect::new(left, top, cover, cover),
        Radius::circular(s * 0.06),
        &Paint::Linear(Gradient::vertical(vec![
            GradientStop { at: 0.0, color: card::rgb(0x2E, 0x3A, 0x50) },
            GradientStop { at: 0.5, color: card::rgb(0x54, 0x42, 0x5A) },
            GradientStop { at: 1.0, color: card::rgb(0xB0, 0x78, 0x60) },
        ])),
    )?;
    card::centered(
        canvas,
        "星の舟",
        Rect::new(ox, oy + s * 0.585, s, s * 0.09),
        &card::cjk(s * 0.072, Weight::Semibold),
        look.ink(),
    )?;
    card::centered(
        canvas,
        "Lia",
        Rect::new(ox, oy + s * 0.695, s, s * 0.08),
        &card::cjk(s * 0.058, Weight::Regular),
        look.sub(),
    )?;
    Ok(())
}

fn weather(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    // The real card is a baked sky; the panel shows the same weather on a
    // still, low sky so the preview reads at a glance.
    canvas.fill_rounded(
        Rect::new(ox, oy, s, s),
        Radius::circular(s * 0.093),
        &Paint::Linear(Gradient::vertical(vec![
            GradientStop { at: 0.0, color: card::rgb(0x5C, 0x7A, 0x92) },
            GradientStop { at: 0.55, color: card::rgb(0x8C, 0xA6, 0xB7) },
            GradientStop { at: 1.0, color: card::rgb(0xC3, 0xD2, 0xDA) },
        ])),
    )?;
    let ink = card::rgba(20, 30, 34, 245);
    let sub = card::rgba(20, 30, 34, 196);
    canvas.text(
        "北京",
        Rect::new(ox + s * 0.10, oy + s * 0.075, s * 0.8, s * 0.08),
        &card::cjk(s * 0.058, Weight::Medium),
        &Paint::solid(sub),
    )?;
    canvas.text(
        "9°",
        Rect::new(ox + s * 0.095, oy + s * 0.26, s * 0.8, s * 0.32),
        &card::style(s * 0.30, Weight::Regular),
        &Paint::solid(ink),
    )?;
    canvas.text(
        "多云",
        Rect::new(ox + s * 0.10, oy + s * 0.60, s * 0.8, s * 0.09),
        &card::cjk(s * 0.062, Weight::Medium),
        &Paint::solid(ink),
    )?;
    canvas.text(
        "12° / 3°",
        Rect::new(ox + s * 0.10, oy + s * 0.705, s * 0.8, s * 0.08),
        &card::cjk(s * 0.050, Weight::Regular),
        &Paint::solid(sub),
    )?;
    Ok(())
}

/* ------------------------------------------------------------------ window */

fn window() -> Result<Layered> {
    // SAFETY: a class and a window created on this UI thread; both live until
    // the process exits. Registering a class twice is an error we ignore.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaWidgetGallery");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(gallery_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            // Layered, so the panel's pixels and its visibility are one call:
            // a composed window shows a frame of its own frame — the blurred
            // empty box — before the tree lands.
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("Winova Widgets"),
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

unsafe extern "system" fn gallery_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_ARM => {
            // SAFETY: our own window; nothing holds the capture by now, and if
            // something else does Windows takes it anyway.
            unsafe {
                SetCapture(hwnd);
            }
            GALLERY.with(|cell| {
                if let Some(gallery) = cell.borrow_mut().as_mut() {
                    gallery.armed = Some(Instant::now());
                }
            });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            if armed_long_enough() {
                close();
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == 0x1B => {
            // Escape: the panel was opened by accident.
            close();
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == ANIM_TIMER => {
            let done = GALLERY.with(|cell| {
                let Ok(mut slot) = cell.try_borrow_mut() else {
                    return true;
                };
                let Some(gallery) = slot.as_mut() else {
                    return true;
                };
                let elapsed = gallery.opened_at.elapsed().as_secs_f32() * 1000.0;
                let t = (elapsed / ANIM_DURATION_MS).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - t).powi(3);
                let dy = ((1.0 - ease) * 14.0 * gallery.scale).round() as i32;
                let alpha = (ease * 255.0).round().clamp(1.0, 255.0) as u8;
                if !gallery.frame_bgra.is_empty() && gallery.frame_size.0 > 0 {
                    let _ = gallery.window.present_alpha(
                        gallery.x,
                        gallery.y + dy,
                        gallery.frame_size.0,
                        gallery.frame_size.1,
                        &gallery.frame_bgra,
                        alpha,
                    );
                }
                t >= 1.0
            });
            if done {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), ANIM_TIMER);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let point = screen_point(hwnd, lparam);
            enum PressResult {
                Outside,
                SwitchStyle(super::WidgetStyle),
                Card,
            }
            let result = GALLERY.with(|cell| {
                let mut slot = cell.borrow_mut();
                let Some(gallery) = slot.as_mut() else {
                    return PressResult::Outside;
                };
                let (x, y) = (
                    (point.x - gallery.x) as f32 / gallery.scale,
                    (point.y - gallery.y) as f32 / gallery.scale,
                );
                if x < 0.0 || y < 0.0 || x > WIDTH || y > HEIGHT {
                    return PressResult::Outside;
                }
                if let Some(style) = style_hit_at(x, y) {
                    return PressResult::SwitchStyle(style);
                }
                gallery.press = card_at(x, y).map(|index| (index, point));
                PressResult::Card
            });
            match result {
                PressResult::Outside => {
                    close();
                }
                PressResult::SwitchStyle(style) => {
                    // Run outside `GALLERY.borrow_mut()` so `set_global_style`
                    // and `refresh_all` never re-enter `GALLERY`!
                    super::set_global_style(style);
                    GALLERY.with(|cell| {
                        if let Ok(mut slot) = cell.try_borrow_mut()
                            && let Some(gallery) = slot.as_mut()
                        {
                            crate::app::with_gfx(|gfx| {
                                let _ = gallery.present_frame(gfx);
                            });
                        }
                    });
                }
                PressResult::Card => {}
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let point = screen_point(hwnd, lparam);
            let step = GALLERY.with(|cell| {
                let mut slot = cell.borrow_mut();
                let gallery = slot.as_mut()?;
                let (index, down) = gallery.press?;
                if gallery.ghost.is_some() {
                    return Some(Step::Move);
                }
                let travel = (point.x - down.x).abs() + (point.y - down.y).abs();
                (travel >= DRAG_SLOP).then_some(Step::Carry(index))
            });
            match step {
                Some(Step::Carry(index)) => carry(index, point),
                Some(Step::Move) => move_ghost(point),
                None => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let point = screen_point(hwnd, lparam);
            let (outcome, ghost_to_discard) = GALLERY.with(|cell| {
                let mut slot = cell.borrow_mut();
                let Some(gallery) = slot.as_mut() else {
                    return (None, None);
                };
                let Some((index, _)) = gallery.press.take() else {
                    return (None, None);
                };
                let over_panel = point.x >= gallery.x
                    && point.y >= gallery.y
                    && point.x < gallery.x + (WIDTH * gallery.scale).round() as i32
                    && point.y < gallery.y + (HEIGHT * gallery.scale).round() as i32;
                match gallery.ghost.take() {
                    // Dropping the card back on the panel it came from means
                    // "never mind": nothing is created and the panel stays.
                    Some(ghost) => {
                        let out = if over_panel {
                            Outcome::Nothing
                        } else {
                            Outcome::Place(index)
                        };
                        (Some(out), Some(ghost))
                    }
                    None => (Some(Outcome::Click(index)), None),
                }
            });
            if let Some(ghost) = ghost_to_discard {
                ghost.discard();
            }
            match outcome {
                Some(Outcome::Click(index)) => {
                    let id = CARDS[index];
                    let added = with_host(|host| host.add(id, None)).transpose();
                    if let Err(error) = added {
                        eprintln!("winova: gallery: {error:#}");
                    }
                    close();
                }
                Some(Outcome::Place(index)) => {
                    drop_card(CARDS[index], point);
                    close();
                }
                Some(Outcome::Nothing) | None => {}
            }
            LRESULT(0)
        }
        WM_APP_PROBE => {
            let placed = with_host(|host| (host.widgets.len(), host.drag.is_some()));
            eprintln!("winova: gallery probe: widgets={placed:?}");
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            // The mouse went elsewhere without a press reaching this window —
            // another popup, a hotkey, a drag the panel handed over. Either
            // way the panel is done; `close` is safe to call twice. A release
            // that lands inside `ARM_GRACE` came from the menu that opened us,
            // not from the user.
            if armed_long_enough() {
                close();
            }
            LRESULT(0)
        }
        _ => {
            // SAFETY: the default handler owns everything else.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}

/// The screen position of a mouse message. Read from the message rather than
/// from `GetCursorPos`: the two disagree while the pointer is being warped (a
/// display change, a probe), and only the message is the press the window is
/// actually answering.
fn screen_point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let packed = lparam.0 as u32;
    let mut point = POINT {
        x: (packed & 0xffff) as i16 as i32,
        y: ((packed >> 16) & 0xffff) as i16 as i32,
    };
    // SAFETY: our own window; the call only maps a point between two spaces.
    unsafe {
        let _ = ClientToScreen(hwnd, &mut point);
    }
    point
}

/// What a mouse move means for the press the panel is holding.
enum Step {
    /// The press has travelled far enough: lift the card out of the panel.
    Carry(usize),
    /// The card is already lifted; move it.
    Move,
}

/// What releasing the pointer means.
enum Outcome {
    /// A press that never moved: put the card in its usual cell.
    Click(usize),
    /// A drag that ended over the desktop: put the card where it was dropped.
    Place(usize),
    /// A drag that ended back on the panel, or a press on nothing.
    Nothing,
}

/// Lifts the card into a small window of its own and hangs it under the
/// pointer. The panel keeps the capture, so the rest of the gesture is still
/// its own: no window is created on the desktop until the drop.
fn carry(card: usize, point: POINT) {
    let Some(ghost) = make_ghost(card, point) else {
        return;
    };
    if probing() {
        eprintln!("winova: gallery: carry {} at {},{}", CARDS[card], point.x, point.y);
    }
    GALLERY.with(|cell| {
        if let Some(gallery) = cell.borrow_mut().as_mut() {
            gallery.ghost = Some(ghost);
        }
    });
}

/// Slides the carried card so its middle stays under the pointer.
fn move_ghost(point: POINT) {
    GALLERY.with(|cell| {
        let slot = cell.borrow();
        let Some(ghost) = slot.as_ref().and_then(|gallery| gallery.ghost.as_ref()) else {
            return;
        };
        let offset = ghost.side / 2;
        // SAFETY: our own window; position only.
        unsafe {
            let _ = SetWindowPos(
                ghost.window.hwnd(),
                Some(HWND_TOPMOST),
                point.x - offset,
                point.y - offset,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    });
}

/// Puts the card on the desktop in the cell under the pointer — or moves the
/// one that is already there to it.
fn drop_card(id: &str, point: POINT) {
    let placed = with_host(|host| -> Result<()> {
        let side = host.grid.side;
        let want = host
            .grid
            .cell_at(point.x - side / 2, point.y - side / 2, 1);
        if let Some(index) = host.widgets.iter().position(|widget| widget.kind.id() == id) {
            let span = host.widgets[index].kind.span();
            let target = free_cell(&host.widgets, span, want, Some(index), host.grid.cols);
            return host.settle(index, target);
        }
        host.add(id, Some(want)).map(|_| ())
    });
    if probing() {
        eprintln!("winova: gallery: drop {id} -> {placed:?}");
    }
    if let Err(error) = placed.unwrap_or(Ok(())) {
        eprintln!("winova: gallery: {error:#}");
    }
}

/// Builds the card's travelling copy: the same picture at the card's own size,
/// in a window of its own so it can leave the panel.
fn make_ghost(index: usize, point: POINT) -> Option<Ghost> {
    let (device, side, scale, dark) = with_host(|host| {
        (host.device.clone(), host.grid.side, host.scale, host.dark)
    })?;
    let logical = side as f32 / scale;
    let pixels = device
        .paint_pixels(side as u32, side as u32, scale, (0.0, 0.0), |canvas| {
            paint_ghost(canvas, logical, dark, CARDS[index])
        })
        .ok()?;
    let mut window = ghost_window().ok()?;
    let offset = side / 2;
    // Shown with its pixels: a layered window's content *is* its bitmap, so the
    // card is never a blank box for a frame.
    window
        .present(point.x - offset, point.y - offset, side, side, &pixels)
        .ok()?;
    Some(Ghost { window, side })
}

/// One card at `side`, the way the panel draws it, without the label.
fn paint_ghost(canvas: &D2d, side: f32, _dark: bool, id: &str) -> Result<()> {
    let preview_style = super::current_global_style();
    let look = Look {
        side,
        width: side,
        dark: preview_style == super::WidgetStyle::Dark || preview_style == super::WidgetStyle::Glass,
        style: preview_style,
        scale: 1.0,
    };
    card::plate_in(canvas, &look, 0.0, 0.0)?;
    match id {
        "clock" => clock(canvas, 0.0, 0.0, &look),
        "occupancy" => occupancy(canvas, 0.0, 0.0, &look),
        "calendar" => calendar(canvas, 0.0, 0.0, &look),
        "music" => music(canvas, 0.0, 0.0, &look),
        "battery" => super::battery::paint_preview(canvas, 0.0, 0.0, &look),
        _ => weather(canvas, 0.0, 0.0, &look),
    }
}

/// The travelling card takes no input at all — the panel keeps the capture —
/// so its window procedure is the default one.
unsafe extern "system" fn ghost_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: everything the default handler owns.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// A layered, never-activated popup for the travelling card.
fn ghost_window() -> Result<Layered> {
    // SAFETY: a class and a window created on this UI thread; the class lives
    // until the process exits. Registering a class twice is an error we ignore.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaWidgetGhost");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(ghost_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        // Allow activation so keyboard Escape always reaches `gallery_proc`.
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!("Winova Widget Drag"),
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

/// Whether the panel narrates itself. Same switch the launcher probe uses.
fn probing() -> bool {
    std::env::var_os("WINOVA_GALLERY_PROBE").is_some()
}

/// Drives the press, move and release a user would make, out of messages.
///
/// The messages go to the panel's own window, so they are handled on the UI
/// thread, where the panel state lives; this function only walks up to it. The
/// window is found by class because the gallery's state is a thread local and
/// a probe thread cannot read the UI thread's copy.
pub fn probe_drag() {
    std::thread::spawn(|| {
        let class = w!("WinovaWidgetGallery");
        let mut hwnd = HWND::default();
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(100));
            // SAFETY: a read-only lookup of a class this process registered.
            let found = unsafe { FindWindowW(class, PCWSTR::null()) }.unwrap_or_default();
            if !found.is_invalid() {
                hwnd = found;
                break;
            }
        }
        if hwnd.is_invalid() {
            eprintln!("winova: gallery probe: no window");
            return;
        }
        // Let the panel take its capture before a press is allowed to mean
        // anything: the grace window is longer than the open message.
        std::thread::sleep(Duration::from_millis(400));
        let mut rect = RECT::default();
        // SAFETY: our own window; the call fills a local.
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        let scale = ((rect.right - rect.left) as f32 / WIDTH).max(1.0);
        let post = |message: u32, x: f32, y: f32| {
            let x = (x * scale).round() as i32;
            let y = (y * scale).round() as i32;
            // SAFETY: our own window; these are the messages a mouse sends.
            unsafe {
                let _ = PostMessageW(
                    Some(hwnd),
                    message,
                    WPARAM(0),
                    LPARAM((y << 16 | (x & 0xffff)) as isize),
                );
            }
        };
        // The digit at the end of the switch picks the card, so the probe can
        // aim at one that is not on the desktop yet.
        let index = std::env::var("WINOVA_GALLERY_PROBE")
            .ok()
            .and_then(|value| value.chars().last().and_then(|c| c.to_digit(10)))
            .unwrap_or(0) as usize;
        let slot = cell(index.min(CARDS.len() - 1));
        let (cx, cy) = (slot.x + CARD / 2.0, slot.y + CARD / 2.0);
        post(WM_LBUTTONDOWN, cx, cy);
        for travel in [8.0, 34.0, 92.0] {
            std::thread::sleep(Duration::from_millis(40));
            post(WM_MOUSEMOVE, cx + travel, cy + travel * 0.5);
        }
        // "hold" keeps the card in the air long enough for a screenshot; the
        // release is the same code either way.
        let hold = std::env::var("WINOVA_GALLERY_PROBE").is_ok_and(|value| value.starts_with("hold"));
        std::thread::sleep(Duration::from_millis(if hold { 9_000 } else { 120 }));
        // Released well left of the panel: dropping onto the panel itself
        // means "never mind", so a probe that ended where it started would
        // create nothing and prove nothing.
        post(WM_LBUTTONUP, cx - 460.0, cy + 240.0);
        std::thread::sleep(Duration::from_millis(200));
        // SAFETY: our own window; the handler only narrates.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_PROBE, WPARAM(0), LPARAM(0));
        }
    });
}
