//! Desktop widgets: plates of glassless card that sit on the wallpaper.
//!
//! One window per card, owned by the desktop layer, kept at the bottom of the
//! Z-order and never activated: a widget is furniture, not an app. Each card
//! paints into one Direct2D surface and only repaints when its content moves,
//! so a still desktop costs no frames.
//!
//! The sheet's unit is a square. Four of them, plus three gaps, fill the space
//! between the menu bar and the dock; two side by side make a long card. A
//! widget may be dragged anywhere, and drops onto the nearest free cell, so
//! the arrangement stays a grid without the user having to aim.

mod battery;
mod calendar;
mod card;
mod clock;
mod ext_widget;
mod gallery;
mod music;
mod occupancy;
mod screen_time;
mod weather;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    mem::size_of,
    path::PathBuf,
    sync::atomic::{AtomicIsize, Ordering},
};

use anyhow::Result;
use muelle_canvas::{Align, Canvas, D2d, Device, Paint, Rect, Weight};
use muelle_shell::system::primary_monitor;
use serde::{Deserialize, Serialize};
use windows::{
    UI::Composition::{Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::Input::KeyboardAndMouse::{
            ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
        },
        UI::{
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetClassNameW,
                GetCursorPos, GetWindow, GetWindowRect, GW_HWNDPREV, HWND_BOTTOM, IDC_ARROW,
                KillTimer, LoadCursorW, RegisterClassW,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
                SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow,
                WM_CAPTURECHANGED, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDOWN, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_TIMER,
                WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::Vector2;

use crate::{gfx::Gfx, scene::Theme};

/* ------------------------------------------------------------------ layout */

/// The sheet's unit: a square. Four of them fill the column between the menu
/// bar and the dock, which is where the whole grid comes from.
const ROWS: i32 = 4;
/// Columns the cards were arranged in before the grid covered the screen. It
/// is also the floor: a narrow display must still hold two cards side by side.
const MIN_COLS: i32 = 2;
/// Between cells, and between the outer columns and the screen edges.
const GAP: f32 = 14.0;
const MARGIN: f32 = 14.0;
/// Inside the column: below the menu bar, above the dock.
const DROP: f32 = 14.0;
/// Logical height reserved below every widget card for its centered caption
/// (5 px top air + crisp 11.5 pt title, macOS desktop widget style).
const CAPTION_H: f32 = 22.0;
const CAPTION_GAP: f32 = 5.0;
/// Vertical gap between one widget's caption and the next row's card.
const ROW_GAP: f32 = 10.0;

/// `WM_MOUSELEAVE`. The constant is not in the bindings this crate pulls in,
/// and it is one number.
const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER: usize = 1;
const TICK_MS: u32 = 1_000;
/// Cursor travel before a press on a widget becomes a drag.
const DRAG_SLOP: i32 = 4;

const CLASS: windows::core::PCWSTR = w!("WinovaWidget");

/// Visual appearance theme for desktop widgets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WidgetStyle {
    Light,
    Dark,
    #[default]
    Glass,
}

impl WidgetStyle {
    pub fn from_dark(dark: bool) -> Self {
        if dark { Self::Dark } else { Self::Light }
    }
}

/// What a card needs to know about the grid: its own square, its own width,
/// whether the shell is dark, the active widget style, and the display scale.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    pub side: f32,
    pub width: f32,
    pub dark: bool,
    pub style: WidgetStyle,
    pub scale: f32,
}

impl Look {
    /// Corner radius: the reference sheet's, as a share of the square.
    pub fn radius(&self) -> f32 {
        self.side * 0.093
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    col: i32,
    row: i32,
}

impl Pos {
    const fn new(col: i32, row: i32) -> Self {
        Self { col, row }
    }
}

#[derive(Clone, Copy)]
struct Grid {
    x: i32,
    y: i32,
    /// A square card, in physical pixels.
    side: i32,
    /// Caption strip below each card, in physical pixels.
    caption: i32,
    /// Horizontal cell pitch (card + horizontal gap).
    pitch: i32,
    /// Vertical cell pitch (card + caption + row gap).
    row_pitch: i32,
    /// How many of them fit side by side: the whole screen, not just the
    /// sheet's two-column column.
    cols: i32,
}

impl Grid {
    fn origin(self, pos: Pos) -> (i32, i32) {
        (self.x + pos.col * self.pitch, self.y + pos.row * self.row_pitch)
    }

    /// The nearest cell to a window position, clamped to the grid.
    fn cell_at(self, left: i32, top: i32, span: i32) -> Pos {
        let col = ((left - self.x) as f32 / self.pitch as f32).round() as i32;
        let row = ((top - self.y) as f32 / self.row_pitch as f32).round() as i32;
        Pos::new(col.clamp(0, self.cols - span), row.clamp(0, ROWS - 1))
    }
}

/* ------------------------------------------------------------------ state */

thread_local! {
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Runs `f` against the host, or gives up when it is already borrowed.
///
/// Windows posts some messages *synchronously* from inside another message:
/// `SetCapture`, `SetWindowPos` and `ReleaseCapture` all re-enter this window
/// procedure while the outer borrow is still alive. Re-borrowing there aborted
/// the process (`RefCell already borrowed` in the crash log, four times), so a
/// nested message is dropped instead. It is only a side effect of the call we
/// are already making, and the state the outer message is building already
/// accounts for it.
fn with_host<R>(f: impl FnOnce(&mut Host) -> R) -> Option<R> {
    HOST.with(|cell| {
        let mut slot = cell.try_borrow_mut().ok()?;
        let host = slot.as_mut()?;
        Some(f(host))
    })
}

pub fn start(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    let host = Host::new(gfx, theme)?;
    WINDOW.store(host.widgets.first().map_or(0, |w| w.hwnd.0 as isize), Ordering::Release);
    HOST.with(|cell| *cell.borrow_mut() = Some(host));
    Ok(())
}

pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    let previous = HOST.with(|cell| cell.borrow_mut().take());
    if let Some(host) = previous {
        for widget in &host.widgets {
            // SAFETY: our own windows, created on this thread.
            unsafe {
                let _ = KillTimer(Some(widget.hwnd), TIMER);
                let _ = DestroyWindow(widget.hwnd);
            }
        }
    }
}

pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    start(gfx, theme)
}

/// The gallery: the panel that puts a card back on the desktop.
pub fn open_gallery(gfx: &Gfx, dark: bool) -> Result<()> {
    gallery::open(gfx, dark)
}

/// Posts the press, move and release the panel would get from a mouse; see
/// `gallery::probe_drag`. Verification may post messages, not move the pointer.
pub fn probe_gallery_drag() {
    gallery::probe_drag();
}

pub fn close_gallery() {
    gallery::close();
}

pub fn gallery_open() -> bool {
    gallery::visible()
}

pub(crate) fn current_global_style() -> WidgetStyle {
    HOST.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|s| {
                s.as_ref().map(|h| {
                    h.global_style
                        .unwrap_or_else(|| WidgetStyle::from_dark(h.dark))
                })
            })
            .unwrap_or(WidgetStyle::Glass)
    })
}

/// One-click global switch: updates every live widget to `style` and clears
/// per-widget overrides.
pub(crate) fn set_global_style(style: WidgetStyle) {
    with_host(|host| {
        host.global_style = Some(style);
        host.item_styles.clear();
        for widget in &mut host.widgets {
            widget.look.style = style;
            widget.look.dark = style == WidgetStyle::Dark || style == WidgetStyle::Glass;
            if let Some(bg) = &widget.backdrop {
                let _ = bg.SetIsVisible(style == WidgetStyle::Glass);
            }
            let _ = widget.paint();
        }
        host.save();
    });
}

/// Shared embedded renderer used by Control Center when desktop widgets are
/// placed inside the Control Center grid.
pub(crate) fn paint_embedded(
    id: &str,
    canvas: &D2d,
    look: &Look,
    wide: bool,
) -> Result<()> {
    match id {
        "screen_time" => {
            let snap = crate::screen_time::snapshot();
            screen_time::paint_card_at(canvas, look, 0.0, 0.0, wide, &snap, false)
        }
        "clock" => clock::Clock::new().paint(canvas, look),
        "occupancy" => occupancy::Occupancy::new().paint(canvas, look),
        "calendar" => calendar::Calendar::new().paint(canvas, look),
        "music" => music::Music::new(HWND::default()).paint(canvas, look),
        "battery" => battery::Battery::new(HWND::default()).paint(canvas, look),
        _ => Ok(()),
    }
}

/// Repaints every live desktop widget (called when entering/leaving edit mode
/// or switching widget themes).
pub(crate) fn refresh_all() {
    with_host(|host| {
        for widget in &host.widgets {
            if let Err(error) = widget.paint() {
                eprintln!("winova: widget: {error:#}");
            }
        }
    });
}

/// Immediately re-ticks and repaints the clock and calendar cards after the
/// display-clock override changes, without waiting for the next minute.
pub(crate) fn sync_clock_widgets() {
    with_host(|host| {
        for widget in &mut host.widgets {
            if matches!(widget.kind, Kind::Clock(_) | Kind::Calendar(_)) {
                let look = widget.look;
                widget.kind.tick(&look);
                if let Err(error) = widget.paint() {
                    eprintln!("winova: widget clock sync: {error:#}");
                }
            }
        }
    });
}

/// Logical work-area-relative rectangles `(left, top, right, bottom)` covered
/// by live desktop widgets (inflated by an 8 px safety margin so icons never
/// touch widget edges).
pub fn occupied_rects() -> Vec<(f32, f32, f32, f32)> {
    // Tight 2 px breathing room around the actual card + caption so desktop
    // icons use adjacent empty space cleanly instead of leaving wide dead gaps.
    const PAD: f32 = 2.0;
    let mut work = RECT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
            0,
            Some((&raw mut work).cast()),
            windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    HOST.with(|cell| {
        let Ok(cell) = cell.try_borrow() else {
            return Vec::new();
        };
        let Some(host) = cell.as_ref() else {
            return Vec::new();
        };
        let scale = host.scale.max(1.0);
        let trim_bottom = (4.0 * scale).round() as i32;
        host.widgets
            .iter()
            .map(|widget| {
                let (x, y) = host.grid.origin(widget.pos);
                let (w, h) = widget.size(host.grid);
                let left = (x - work.left) as f32 / scale - PAD;
                let top = (y - work.top) as f32 / scale - PAD;
                let right = (x + w - work.left) as f32 / scale + PAD;
                let bottom = (y + (h - trim_bottom).max(0) - work.top) as f32 / scale + PAD;
                (left, top, right, bottom)
            })
            .collect()
    })
}

fn notify_desktop_widgets_changed() {
    // SAFETY: read-only lookup and value-only message posted to our own desktop.
    unsafe {
        if let Ok(desktop) = FindWindowW(w!("WinovaDesktop"), None)
            && !desktop.0.is_null()
        {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(desktop),
                crate::desktop::WM_WIDGETS_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Puts the cards back directly under the icon layer.
///
/// The desktop layer sinks `Progman` to the bottom of the Z order whenever it
/// re-asserts (Wallpaper Engine's reparent lifts the whole chain above the
/// application windows). The cards are positioned relative to that layer, so
/// they have to follow it or they end up over the user's windows.
/// Whether `window` is one of the card windows.
fn is_card(window: HWND) -> bool {
    let mut buffer = [0u16; 32];
    // SAFETY: 32 wide chars, the documented class-name limit; static literal
    // to compare against.
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    length > 0 && String::from_utf16_lossy(&buffer[..length as usize]) == "WinovaWidget"
}

/// Whether a card is being dragged right now.
///
/// The desktop re-assert moves every card back into the band, and it must not
/// do that between the press and the drop: the card would be yanked out from
/// under the pointer on every pass, which reads as "the widget stopped
/// dragging".
pub fn is_dragging() -> bool {
    HOST.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|cell| cell.as_ref().map(|host| host.drag.is_some()))
            .unwrap_or(false)
    })
}

pub fn restack_below_desktop() -> usize {
    // SAFETY: read-only class lookup; the handle is only a Z-order reference.
    let Ok(desktop) = (unsafe { FindWindowW(w!("WinovaDesktop"), None) }) else {
        return 0;
    };
    // Following the desktop layer down is not enough: `WinovaDesktopHit` is a
    // full-screen click catcher that sits a few slots above it, so a card
    // parked under the desktop layer is also under the catcher and every click
    // lands on the catcher instead of the card. Anchor the cards to the window
    // just above the catcher: they stay under the user's windows, but nothing
    // of ours covers them.
    //
    // The band is the gap directly under whatever sits above the click
    // catcher. On a working desktop that is a window of ours, but it is often
    // the user's: any application open on this desktop sits above the catcher,
    // because the catcher hugs the drawing layer at the bottom.
    //
    // The anchor used to be accepted only when it belonged to this process.
    // When the window above the catcher was the user's — which is most of the
    // time — the fallback was the drawing layer, and inserting a card *below*
    // the drawing layer puts it under the click catcher as well: the card
    // stopped receiving every click and could not be dragged. Anchoring on the
    // user's window instead inserts the card under it, which never covers their
    // work and keeps the card above the catcher.
    let anchor = unsafe {
        FindWindowW(w!("WinovaDesktopHit"), None)
            .ok()
            .and_then(|hit| GetWindow(hit, GW_HWNDPREV).ok())
            .filter(|above| !above.0.is_null())
    }
    .unwrap_or(desktop);
    HOST.with(|cell| {
        let Ok(cell) = cell.try_borrow() else {
            return 0;
        };
        let Some(host) = cell.as_ref() else {
            return 0;
        };
        let mut moved = 0;
        for widget in &host.widgets {
            // The card that *is* the anchor defines the band. Inserting it
            // after itself is a no-op that reported a move on every pass —
            // which re-bound the desktop root, recomposited a full-screen
            // layer and made the cards (and any menu over them) blink.
            if widget.hwnd == anchor {
                continue;
            }
            let after = anchor;
            // Already in the band: moving a window to where it already is
            // still repaints it, and this runs on every foreground change —
            // clicking an empty patch of desktop was enough to make the cards
            // flicker. Treat "the window above me is the anchor, or another
            // card" as placed.
            // SAFETY: our own windows; read-only Z-order queries.
            let placed = unsafe {
                GetWindow(widget.hwnd, GW_HWNDPREV)
                    .map(|prev| {
                        !prev.0.is_null()
                            && (prev.0 == after.0 || is_card(prev))
                    })
                    .unwrap_or(false)
            };
            if placed {
                continue;
            }
            // SAFETY: our own window; Z-order only.
            unsafe {
                let _ = SetWindowPos(
                    widget.hwnd,
                    Some(after),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
                moved += 1;
            }
        }
        moved
    })
}

/* ------------------------------------------------------------------ kinds */

enum Kind {
    Clock(clock::Clock),
    Occupancy(occupancy::Occupancy),
    Calendar(calendar::Calendar),
    Music(music::Music),
    Weather(weather::Weather),
    Battery(battery::Battery),
    ScreenTime(screen_time::ScreenTime),
    Extension(ext_widget::ExtWidget),
}

impl Kind {
    fn id(&self) -> &str {
        match self {
            Self::Clock(_) => "clock",
            Self::Occupancy(_) => "occupancy",
            Self::Calendar(_) => "calendar",
            Self::Music(_) => "music",
            Self::Weather(_) => "weather",
            Self::Battery(_) => "battery",
            Self::ScreenTime(_) => "screen_time",
            Self::Extension(card) => card.id(),
        }
    }

    /// Concise desktop caption shown centered underneath the widget card.
    fn label(&self) -> &str {
        match self {
            Self::Clock(_) => "时钟",
            Self::Occupancy(_) => "系统占用",
            Self::Calendar(_) => "日历",
            Self::Music(_) => "音乐",
            Self::Weather(_) => "天气",
            Self::Battery(_) => "设备电量",
            Self::ScreenTime(_) => "使用时长",
            Self::Extension(card) => card.label(),
        }
    }

    fn span(&self) -> i32 {
        // Every card is one square: the sheet's unit, and what the column is
        // measured in.
        1
    }

    /// Samples whatever the card shows; `true` means the surface is stale.
    fn tick(&mut self, look: &Look) -> bool {
        match self {
            Self::Clock(card) => card.tick(),
            Self::Occupancy(card) => card.tick(),
            Self::Calendar(card) => card.tick(look),
            Self::Music(card) => card.tick(),
            Self::Weather(card) => card.tick(look),
            Self::Battery(card) => card.tick(),
            Self::ScreenTime(card) => card.tick(),
            Self::Extension(card) => card.tick(),
        }
    }

    /// The grid moved. Only the weather card owns surfaces of its own; the
    /// rest draw into the one surface the widget already resized.
    fn resize(&mut self, look: &Look) -> Result<()> {
        match self {
            Self::Weather(card) => card.resize(look),
            _ => Ok(()),
        }
    }

    fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        match self {
            Self::Clock(card) => card.paint(canvas, look),
            Self::Occupancy(card) => card.paint(canvas, look),
            Self::Calendar(card) => card.paint(canvas, look),
            Self::Music(card) => card.paint(canvas, look),
            Self::Weather(card) => card.paint(canvas, look),
            Self::Battery(card) => card.paint(canvas, look),
            Self::ScreenTime(card) => card.paint(canvas, look),
            Self::Extension(card) => card.paint(canvas, look),
        }
    }

    /// A press that never became a drag: `true` when the card changed.
    fn click(&mut self, x: f32, y: f32, look: &Look) -> Result<bool> {
        match self {
            Self::Music(card) => card.click(x, y, look),
            Self::Extension(card) => card.click(x, y, look),
            _ => Ok(false),
        }
    }

    fn message(&mut self, message: u32, wparam: WPARAM) -> bool {
        match self {
            Self::Music(card) => card.message(message, wparam),
            Self::Battery(card) => card.message(message, wparam),
            _ => false,
        }
    }
}

/* ----------------------------------------------------------------- widget */

struct Widget {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    _sprite: SpriteVisual,
    backdrop: Option<ContainerVisual>,
    canvas: Canvas,
    device: Device,
    kind: Kind,
    pos: Pos,
    look: Look,
    /// Where the pointer went down, in screen pixels.
    press: Option<POINT>,
    /// Cursor offset from the window corner while dragging.
    grab: Option<(i32, i32)>,
    /// The pointer is over the card: the remove disc is drawn and can be hit.
    hover: bool,
}

/// The remove disc, in logical pixels: a corner of the card, clear of the
/// content on every card the shell ships.
const CLOSE_SIZE: f32 = 22.0;
const CLOSE_INSET: f32 = 7.0;

impl Widget {
    fn paint(&self) -> Result<()> {
        let look = self.look;
        let kind = &self.kind;
        let editing = gallery::visible();
        self.canvas.draw(&self.device, |canvas| {
            kind.paint(canvas, &look)?;
            if editing {
                close_disc(canvas, &look)?;
            }
            paint_caption(canvas, &look, kind.label())?;
            Ok(())
        })
    }

    /// The grid moved — a monitor change, a resolution change, the dock
    /// resized — so the surface behind the card has to follow.
    fn resize(&mut self, width: u32, height: u32, card_height: u32, scale: f32) -> Result<()> {
        self.canvas.set_scale(scale);
        if !self.canvas.resize(&self.device, width, height)? {
            return Ok(());
        }
        let brush = self.canvas.brush(&self.device)?;
        self._sprite.SetBrush(&brush)?;
        self._sprite
            .SetSize(Vector2::new(width as f32, height as f32))?;
        self.root.SetSize(Vector2::new(width as f32, height as f32))?;
        if let Some(bg) = &self.backdrop {
            let _ = bg.SetSize(Vector2::new(width as f32, card_height as f32));
            let radius = (self.look.radius() * scale).round();
            if let Ok(geo) = bg.Compositor().and_then(|c| c.CreateRoundedRectangleGeometry()) {
                let _ = geo.SetSize(Vector2::new(width as f32, card_height as f32));
                let _ = geo.SetCornerRadius(Vector2::new(radius, radius));
                if let Ok(clip) = bg.Compositor().and_then(|c| c.CreateGeometricClipWithGeometry(&geo)) {
                    let _ = bg.SetClip(&clip);
                }
            }
        }
        // The card's own layers, if it has any, are sized in logical units.
        let look = self.look;
        self.kind.resize(&look)
    }

    fn size(&self, grid: Grid) -> (i32, i32) {
        let span = self.kind.span();
        (
            span * grid.side + (span - 1) * (grid.pitch - grid.side),
            grid.side + grid.caption,
        )
    }
}

/// Centered macOS-style desktop label floating directly underneath a widget
/// card with a soft dark drop shadow so it stays legible on any wallpaper.
fn paint_caption(canvas: &D2d, look: &Look, text: &str) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let style = card::cjk(11.5, Weight::Medium).align(Align::Center);
    let y = look.side + CAPTION_GAP;
    let h = (CAPTION_H - CAPTION_GAP).max(14.0);
    // Soft shadow layer for contrast over bright wallpapers
    canvas.text(
        text,
        Rect::new(0.0, y + 1.0, look.width, h),
        &style,
        &Paint::solid(card::rgba(0, 0, 0, 165)),
    )?;
    canvas.text(
        text,
        Rect::new(0.0, y + 0.5, look.width, h),
        &style,
        &Paint::solid(card::rgba(0, 0, 0, 80)),
    )?;
    // Crisp luminous white foreground
    canvas.text(
        text,
        Rect::new(0.0, y, look.width, h),
        &style,
        &Paint::solid(card::rgba(255, 255, 255, 244)),
    )
}

/// The remove disc: a plain circle with a cross, drawn where the card has
/// nothing to say. It appears only while the pointer is over the card, so an
/// idle desktop stays the picture the sheet drew.
fn close_disc(canvas: &D2d, look: &Look) -> Result<()> {
    let size = CLOSE_SIZE.min(look.side * 0.22);
    let (x, y) = (look.width - CLOSE_INSET - size, CLOSE_INSET);
    let (fill, ink) = if look.dark {
        (card::rgba(64, 66, 72, 236), card::rgba(255, 255, 255, 200))
    } else {
        (card::rgba(255, 255, 255, 236), card::rgba(14, 15, 18, 150))
    };
    canvas.fill_ellipse(Rect::new(x, y, size, size), &Paint::solid(fill))?;
    let inset = size * 0.36;
    let stroke = Paint::solid(ink);
    let width = (size * 0.075).max(1.2);
    canvas.line_round(
        (x + inset, y + inset),
        (x + size - inset, y + size - inset),
        &stroke,
        width,
    )?;
    canvas.line_round(
        (x + size - inset, y + inset),
        (x + inset, y + size - inset),
        &stroke,
        width,
    )?;
    Ok(())
}

/// Whether a card-local press landed on the remove disc. The disc is a little
/// wider than it looks: a corner target the size of its pixels is a target the
/// user misses.
fn hits_close(look: &Look, x: f32, y: f32) -> bool {
    let size = CLOSE_SIZE.min(look.side * 0.22);
    let (cx, cy) = (
        look.width - CLOSE_INSET - size / 2.0,
        CLOSE_INSET + size / 2.0,
    );
    let radius = size / 2.0 + 3.0;
    (x - cx) * (x - cx) + (y - cy) * (y - cy) <= radius * radius
}

/* ------------------------------------------------------------------- host */

struct Host {
    widgets: Vec<Widget>,
    grid: Grid,
    scale: f32,
    screen: RECT,
    drag: Option<usize>,
    /// Kept here so a card can be made after start-up: the gallery creates one
    /// when the user drops it on the desktop, and that happens long after
    /// `start` had the `Gfx` in hand.
    dark: bool,
    device: Device,
    compositor: Compositor,
    /// Cards the user removed. Written out by `save`, skipped by `new`.
    hidden: BTreeSet<String>,
    /// Global style chosen by the user (`None` follows shell light/dark).
    global_style: Option<WidgetStyle>,
    /// Per-widget style overrides keyed by widget id.
    item_styles: BTreeMap<String, WidgetStyle>,
}

impl Host {
    fn effective_style(&self, id: &str) -> WidgetStyle {
        self.item_styles
            .get(id)
            .copied()
            .or(self.global_style)
            .unwrap_or_else(|| WidgetStyle::from_dark(self.dark))
    }

    fn new(gfx: &Gfx, theme: &Theme) -> Result<Self> {
        let dark = !theme.light;
        let monitor = primary_monitor();
        let screen = monitor.as_ref().map_or(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            |monitor| monitor.screen,
        );
        let scale = monitor
            .map_or(1.0, |monitor| monitor.scale)
            .max(1.0);
        let grid = grid(screen, scale);
        let side = grid.side as f32 / scale;
        let (saved, saved_cols, hidden, global_style, item_styles) = load_state();
        // Positions are absolute columns; a layout written on a narrower grid
        // was pinned to the right edge, so it is shifted with that edge. This
        // is what keeps an existing layout where the user left it on the day
        // the grid grows from the sheet's column to the whole screen.
        let shift = grid.cols - saved_cols.clamp(MIN_COLS, grid.cols);

        let mut widgets: Vec<Widget> = Vec::new();
        for (id, span, fallback) in DEFAULTS {
            if hidden.contains(*id) {
                continue;
            }
            let width = *span as f32 * side + (*span as f32 - 1.0) * GAP;
            let style = item_styles
                .get(*id)
                .copied()
                .or(global_style)
                .unwrap_or_else(|| WidgetStyle::from_dark(dark));
            let look = Look {
                side,
                width,
                dark: style == WidgetStyle::Dark || style == WidgetStyle::Glass,
                style,
                scale,
            };
            let want = saved
                .get(*id)
                .map(|[col, row]| Pos::new(*col + shift, *row))
                .unwrap_or(Pos::new(grid.cols - MIN_COLS + fallback.col, fallback.row));
            let mut pos = Pos::new(
                want.col.clamp(0, grid.cols - span),
                want.row.clamp(0, ROWS - 1),
            );
            if occupied(&widgets, pos, *span, None) {
                pos = Pos::new(
                    (grid.cols - MIN_COLS + fallback.col).clamp(0, grid.cols - span),
                    fallback.row,
                );
            }
            pos = free_cell(&widgets, *span, pos, None, grid.cols);
            widgets.push(create(
                gfx.device(),
                &gfx.compositor,
                *span,
                look,
                grid,
                scale,
                pos,
                |hwnd, root| kind_of(id, gfx.device(), &gfx.compositor, hwnd, root),
            )?);
        }

        // Third-party extension widgets (isolated child processes, gated by
        // `extensions_enabled` Restricted Mode in config.json).
        let ext_enabled = muelle_config::load(&muelle_config::default_path())
            .ok()
            .flatten()
            .is_some_and(|cfg| cfg.extensions_enabled);
        if ext_enabled {
            for ext in winova_ext::registry::list(env!("CARGO_PKG_VERSION")) {
                for surf in ext.manifest.widget_surfaces() {
                    let widget_id = format!("ext:{}:{}", ext.manifest.id, surf.id);
                    if hidden.contains(&widget_id) {
                        continue;
                    }
                    let style = item_styles
                        .get(&widget_id)
                        .copied()
                        .or(global_style)
                        .unwrap_or_else(|| WidgetStyle::from_dark(dark));
                    let look = Look {
                        side,
                        width: side,
                        dark: style == WidgetStyle::Dark || style == WidgetStyle::Glass,
                        style,
                        scale,
                    };
                    let want = saved
                        .get(&widget_id)
                        .map(|[col, row]| Pos::new(*col + shift, *row))
                        .unwrap_or(Pos::new(grid.cols.saturating_sub(3), 0));
                    let pos = free_cell(
                        &widgets,
                        1,
                        Pos::new(want.col.clamp(0, grid.cols - 1), want.row.clamp(0, ROWS - 1)),
                        None,
                        grid.cols,
                    );
                    let ext_clone = ext.clone();
                    let surf_id = surf.id.clone();
                    if let Ok(w) = create(
                        gfx.device(),
                        &gfx.compositor,
                        1,
                        look,
                        grid,
                        scale,
                        pos,
                        |_hwnd, _root| {
                            Ok(Kind::Extension(ext_widget::ExtWidget::new(
                                ext_clone,
                                surf_id,
                                &look,
                            )))
                        },
                    ) {
                        widgets.push(w);
                    }
                }
            }
        }

        let host = Self {
            widgets,
            grid,
            scale,
            screen,
            drag: None,
            dark,
            device: gfx.device().clone(),
            compositor: gfx.compositor.clone(),
            hidden,
            global_style,
            item_styles,
        };
        for index in 0..host.widgets.len() {
            host.widgets[index].paint()?;
        }
        host.save();
        // The cards belong to the desktop layer, not to the bottom of the Z
        // order. `HWND_BOTTOM` put them *under* the wallpaper window that
        // Wallpaper Engine parents to `WorkerW`, which is opaque: the cards
        // disappeared and came back whenever that window repainted. Insert
        // them right under the icon layer, so they sit above the wallpaper and
        // below every application window, exactly like the icons.
        //
        // They are anchored to the window just above the click catcher, never
        // to the desktop layer itself: everything under the desktop layer is
        // painted over by it, and the rubber band lives in that layer — so a
        // card parked under it is the one the band covered.
        // SAFETY: read-only lookups by class name; the handles are only used
        // as a Z-order reference.
        let insert = insertion_point();
        for index in 0..host.widgets.len() {
            // SAFETY: our own window; a timer on this thread.
            unsafe {
                SetTimer(Some(host.widgets[index].hwnd), TIMER, TICK_MS, None);
                let _ = ShowWindow(host.widgets[index].hwnd, SW_SHOWNOACTIVATE);
            }
            // SAFETY: our own window; Z-order only.
            unsafe {
                let _ = SetWindowPos(
                    host.widgets[index].hwnd,
                    Some(insert),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
        notify_desktop_widgets_changed();
        Ok(host)
    }

    fn index_of(&self, hwnd: HWND) -> Option<usize> {
        self.widgets.iter().position(|widget| widget.hwnd == hwnd)
    }

    /// Moves a widget to its cell and remembers the arrangement.
    fn settle(&mut self, index: usize, pos: Pos) -> Result<()> {
        let (x, y) = self.grid.origin(pos);
        let (width, height) = self.widgets[index].size(self.grid);
        self.widgets[index].pos = pos;
        // SAFETY: our own window; rectangle only.
        unsafe {
            let _ = SetWindowPos(
                self.widgets[index].hwnd,
                None,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
        self.save();
        notify_desktop_widgets_changed();
        Ok(())
    }

    /// Takes a card off the desktop. The window goes, the name is remembered,
    /// and the layout is written: "removed" is a state the next start has to
    /// know about, or the card is back on every boot.
    fn remove(&mut self, index: usize) -> Result<()> {
        if index >= self.widgets.len() {
            return Ok(());
        }
        let widget = self.widgets.remove(index);
        // SAFETY: our own window; the timer was set on it in `new`.
        unsafe {
            let _ = KillTimer(Some(widget.hwnd), TIMER);
            let _ = DestroyWindow(widget.hwnd);
        }
        // The drag index pointed into the vector that just shifted.
        self.drag = None;
        self.hidden.insert(widget.kind.id().to_string());
        self.save();
        notify_desktop_widgets_changed();
        Ok(())
    }

    /// Puts a card back — at `want` when the user dropped it there, in its
    /// usual cell otherwise. `None` when that card is already on the desktop.
    fn add(&mut self, id: &str, want: Option<Pos>) -> Result<Option<usize>> {
        if self.widgets.iter().any(|widget| widget.kind.id() == id) {
            return Ok(None);
        }
        let Some((_, span, fallback)) = DEFAULTS.iter().find(|(name, _, _)| *name == id) else {
            return Ok(None);
        };
        let side = self.grid.side as f32 / self.scale;
        let style = self.effective_style(id);
        let look = Look {
            side,
            width: *span as f32 * side + (*span as f32 - 1.0) * GAP,
            dark: style == WidgetStyle::Dark || style == WidgetStyle::Glass,
            style,
            scale: self.scale,
        };
        let want = want.unwrap_or(Pos::new(
            self.grid.cols - MIN_COLS + fallback.col,
            fallback.row,
        ));
        let pos = Pos::new(
            want.col.clamp(0, self.grid.cols - span),
            want.row.clamp(0, ROWS - 1),
        );
        let pos = free_cell(&self.widgets, *span, pos, None, self.grid.cols);
        let device = self.device.clone();
        let compositor = self.compositor.clone();
        let widget = create(
            &device,
            &compositor,
            *span,
            look,
            self.grid,
            self.scale,
            pos,
            |hwnd, root| kind_of(id, &device, &compositor, hwnd, root),
        )?;
        widget.paint()?;
        let insert = insertion_point();
        // SAFETY: our own window; a timer and a Z-order slot on this thread.
        unsafe {
            SetTimer(Some(widget.hwnd), TIMER, TICK_MS, None);
            let _ = ShowWindow(widget.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                widget.hwnd,
                Some(insert),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        self.widgets.push(widget);
        self.hidden.remove(id);
        self.save();
        notify_desktop_widgets_changed();
        Ok(Some(self.widgets.len() - 1))
    }

    fn save(&self) {
        let Some(path) = state_path() else {
            return;
        };
        let mut positions = BTreeMap::new();
        for widget in &self.widgets {
            positions.insert(
                widget.kind.id().to_string(),
                [widget.pos.col, widget.pos.row],
            );
        }
        let saved = Saved {
            positions,
            cols: Some(self.grid.cols),
            hidden: self.hidden.iter().cloned().collect(),
            global_style: self.global_style,
            item_styles: self.item_styles.clone(),
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&saved) {
            if let Err(error) = fs::write(&path, bytes) {
                eprintln!("winova: widgets: no se pudo guardar: {error}");
            }
        }
    }

    /// The screen moved, changed resolution or changed scale: the grid is new
    /// and every widget has to be rebuilt on it.
    fn relayout(&mut self) -> Result<()> {
        if let Some(monitor) = primary_monitor() {
            self.screen = monitor.screen;
            self.scale = monitor.scale.max(1.0);
        }
        self.grid = grid(self.screen, self.scale);
        let side = self.grid.side as f32 / self.scale;
        for index in 0..self.widgets.len() {
            let span = self.widgets[index].kind.span();
            let look = Look {
                side,
                width: span as f32 * side + (span as f32 - 1.0) * GAP,
                dark: self.widgets[index].look.dark,
                style: self.widgets[index].look.style,
                scale: self.scale,
            };
            self.widgets[index].look = look;
            let (x, y) = self.grid.origin(self.widgets[index].pos);
            let (width, height) = self.widgets[index].size(self.grid);
            self.widgets[index].resize(width as u32, height as u32, self.grid.side as u32, self.scale)?;
            // SAFETY: our own window; rectangle only.
            unsafe {
                let _ = SetWindowPos(
                    self.widgets[index].hwnd,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                );
            }
            self.widgets[index].paint()?;
        }
        Ok(())
    }
}

/* ---------------------------------------------------------------- windows */

/// What sits directly above the click catcher: the slot a card belongs in.
///
/// Never the desktop layer itself — everything below it is painted over by it,
/// and the rubber band lives down there, so a card parked under it is the one
/// the band covers.
fn insertion_point() -> HWND {
    // SAFETY: read-only lookups by class name; the handles are only used as a
    // Z-order reference.
    unsafe { FindWindowW(w!("WinovaDesktopHit"), None) }
        .ok()
        .and_then(|hit| unsafe { GetWindow(hit, GW_HWNDPREV) }.ok())
        .filter(|above| !above.0.is_null())
        .or_else(|| unsafe { FindWindowW(w!("WinovaDesktop"), None) }.ok())
        .unwrap_or(HWND_BOTTOM)
}

/// The card a name stands for. Shared by start-up and the gallery, so a card
/// dropped from the panel is the same object as one the shell made itself.
fn kind_of(
    id: &str,
    device: &Device,
    compositor: &Compositor,
    hwnd: HWND,
    root: &ContainerVisual,
) -> Result<Kind> {
    Ok(match id {
        "clock" => Kind::Clock(clock::Clock::new()),
        "occupancy" => Kind::Occupancy(occupancy::Occupancy::new()),
        "calendar" => Kind::Calendar(calendar::Calendar::new()),
        "music" => Kind::Music(music::Music::new(hwnd)),
        "battery" => Kind::Battery(battery::Battery::new(hwnd)),
        "screen_time" => Kind::ScreenTime(screen_time::ScreenTime::new()),
        _ => Kind::Weather(weather::Weather::new(device, compositor, root)?),
    })
}

fn create(
    device: &Device,
    compositor: &Compositor,
    span: i32,
    look: Look,
    grid: Grid,
    scale: f32,
    pos: Pos,
    make: impl FnOnce(HWND, &ContainerVisual) -> Result<Kind>,
) -> Result<Widget> {
    let width = span * grid.side + (span - 1) * (grid.pitch - grid.side);
    let card_height = grid.side;
    let height = card_height + grid.caption;
    let (x, y) = grid.origin(pos);
    let hwnd = widget_window(x, y, width, height, look.dark)?;

    let c = compositor.clone();
    let target = unsafe {
        c.cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, true)?
    };
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(width as f32, height as f32))?;
    root.SetIsVisible(true)?;
    // The card may want to put layers of its own *under* the text it draws,
    // so it is made after the root exists.
    let mut kind = make(hwnd, &root)?;

    let radius = (look.radius() * scale).round();
    // Always build the rounded DWM live frosted glass backdrop behind ONLY the
    // card square (`card_height`), leaving the bottom caption floating cleanly
    // over the wallpaper without a glass plate behind the text.
    let backdrop = if let Ok(geo) = c.CreateRoundedRectangleGeometry() {
        let _ = geo.SetSize(Vector2::new(width as f32, card_height as f32));
        let _ = geo.SetCornerRadius(Vector2::new(radius, radius));
        let container = c.CreateContainerVisual()?;
        container.SetSize(Vector2::new(width as f32, card_height as f32))?;
        if let Ok(clip) = c.CreateGeometricClipWithGeometry(&geo) {
            container.SetClip(&clip)?;
        }
        if let Ok(card_brush) = c.CreateHostBackdropBrush() {
            let plate = c.CreateSpriteVisual()?;
            plate.SetRelativeSizeAdjustment(Vector2::new(1.0, 1.0))?;
            plate.SetBrush(&card_brush)?;
            container.Children()?.InsertAtTop(&plate)?;
        }
        // Subtle Liquid Glass frost veil (clean luminous frost over live blur).
        let frost = windows::UI::Color {
            A: 42,
            R: 255,
            G: 255,
            B: 255,
        };
        if let Ok(tint_brush) = c.CreateColorBrushWithColor(frost) {
            let tint = c.CreateSpriteVisual()?;
            tint.SetRelativeSizeAdjustment(Vector2::new(1.0, 1.0))?;
            tint.SetBrush(&tint_brush)?;
            container.Children()?.InsertAtTop(&tint)?;
        }
        container.SetIsVisible(look.style == WidgetStyle::Glass)?;
        root.Children()?.InsertAtBottom(&container)?;
        Some(container)
    } else {
        None
    };

    let device = device.clone();
    let mut canvas = device.canvas(width as u32, height as u32)?;
    canvas.set_scale(scale);
    let brush = canvas.brush(&device)?;
    let sprite = c.CreateSpriteVisual()?;
    sprite.SetSize(Vector2::new(width as f32, height as f32))?;
    sprite.SetBrush(&brush)?;
    root.Children()?.InsertAtTop(&sprite)?;
    target.SetRoot(&root)?;
    // Cards that own extra surfaces (the weather sky) bake themselves at the
    // size they are about to be shown at.
    kind.resize(&look)?;

    Ok(Widget {
        hwnd,
        _target: target,
        root,
        _sprite: sprite,
        backdrop,
        canvas,
        device,
        kind,
        pos,
        look,
        press: None,
        grab: None,
        hover: false,
    })
}

fn widget_window(x: i32, y: i32, width: i32, height: i32, dark: bool) -> Result<HWND> {
    // SAFETY: a class and a window created on this UI thread. Registering the
    // class twice is an error the shell does not care about.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(widget_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        CreateWindowExW(
            // No `TRANSPARENT`: the cards take clicks now, and a drag has to
            // start somewhere. The window rectangle is the card, so nothing
            // invisible is swallowed.
            //
            // No `LAYERED` either: a layered window backed by a composition
            // surface has no pixels as far as USER32 is concerned, so hit
            // testing skipped the whole card and the buttons never fired.
            // DirectComposition does not need the bit.
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            CLASS,
            w!("Winova Widget"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )?
    };
    let _ = crate::window_frame::card_backdrop(hwnd, dark);
    Ok(hwnd)
}

const WM_RBUTTONUP: u32 = 0x0205;
const MENU_FOLLOW: u32 = 1;
const MENU_LIGHT: u32 = 2;
const MENU_DARK: u32 = 3;
const MENU_GLASS: u32 = 4;
const MENU_EDIT: u32 = 5;
const MENU_REMOVE: u32 = 6;

thread_local! {
    static MENU_TARGET: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

unsafe extern "system" fn widget_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TIMER if wparam.0 == TIMER => {
            let _perf = crate::perf::Guard::new("widget-paint", 6.0);
            with_host(|host| {
                let Some(index) = host.index_of(hwnd) else {
                    return;
                };
                let look = host.widgets[index].look;
                if host.widgets[index].kind.tick(&look)
                    && let Err(error) = host.widgets[index].paint()
                {
                    eprintln!("winova: widget: {error:#}");
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with_host(|host| {
                let Some(index) = host.index_of(hwnd) else {
                    return;
                };
                host.drag = None;
                host.widgets[index].press = cursor();
                host.widgets[index].grab = None;
                // SAFETY: our own window.
                unsafe {
                    SetCapture(hwnd);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            with_host(|host| {
                let Some(index) = host.index_of(hwnd) else {
                    return;
                };
                // The remove disc exists only while the pointer is here, and
                // `WM_MOUSELEAVE` is the only way to learn it has left.
                if !host.widgets[index].hover && host.widgets[index].press.is_none() {
                    host.widgets[index].hover = true;
                    // SAFETY: our own window; the call arms a one-shot message.
                    unsafe {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut track);
                    }
                    if let Err(error) = host.widgets[index].paint() {
                        eprintln!("winova: widget: {error:#}");
                    }
                }
                if let Err(error) = host.drag(index) {
                    eprintln!("winova: widget: {error:#}");
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_host(|host| {
                let Some(index) = host.index_of(hwnd) else {
                    return;
                };
                if host.widgets[index].hover {
                    host.widgets[index].hover = false;
                    if let Err(error) = host.widgets[index].paint() {
                        eprintln!("winova: widget: {error:#}");
                    }
                }
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let menu_info = with_host(|host| {
                let index = host.index_of(hwnd)?;
                let id = host.widgets[index].kind.id();
                let current_override = host.item_styles.get(id).copied();
                let dark = host.dark;
                Some((current_override, dark))
            })
            .flatten();
            if let Some((current_override, dark)) = menu_info {
                MENU_TARGET.with(|slot| *slot.borrow_mut() = Some(hwnd));
                use crate::menu::MenuItem;
                let items = vec![
                    MenuItem::Action {
                        command: MENU_FOLLOW,
                        label: "风格：跟随全局".into(),
                        checked: current_override.is_none(),
                        enabled: true,
                        icon: None,
                    },
                    MenuItem::Action {
                        command: MENU_LIGHT,
                        label: "浅色".into(),
                        checked: current_override == Some(WidgetStyle::Light),
                        enabled: true,
                        icon: None,
                    },
                    MenuItem::Action {
                        command: MENU_DARK,
                        label: "深色".into(),
                        checked: current_override == Some(WidgetStyle::Dark),
                        enabled: true,
                        icon: None,
                    },
                    MenuItem::Action {
                        command: MENU_GLASS,
                        label: "毛玻璃（透明）".into(),
                        checked: current_override == Some(WidgetStyle::Glass),
                        enabled: true,
                        icon: None,
                    },
                    MenuItem::Separator,
                    MenuItem::action(MENU_EDIT, "编辑小组件…"),
                    MenuItem::action(MENU_REMOVE, "移除此小组件"),
                ];
                crate::app::with_gfx(|gfx| {
                    let _ = crate::menu::open(
                        gfx,
                        hwnd,
                        &items,
                        pt,
                        crate::menu::Place::Below,
                        dark,
                        crate::menu::Kind::Desktop,
                    );
                });
            }
            LRESULT(0)
        }
        crate::menu::MENU_CHOICE => {
            let cmd = wparam.0 as u32;
            let target = MENU_TARGET.with(|slot| slot.borrow_mut().take()).unwrap_or(hwnd);
            if cmd == 0 {
                return LRESULT(0);
            }
            match cmd {
                MENU_FOLLOW | MENU_LIGHT | MENU_DARK | MENU_GLASS => {
                    let chosen = match cmd {
                        MENU_LIGHT => Some(WidgetStyle::Light),
                        MENU_DARK => Some(WidgetStyle::Dark),
                        MENU_GLASS => Some(WidgetStyle::Glass),
                        _ => None,
                    };
                    with_host(|host| {
                        if let Some(index) = host.index_of(target) {
                            let id = host.widgets[index].kind.id().to_string();
                            match chosen {
                                Some(st) => {
                                    host.item_styles.insert(id.clone(), st);
                                }
                                None => {
                                    host.item_styles.remove(&id);
                                }
                            }
                            let eff = host.effective_style(&id);
                            host.widgets[index].look.style = eff;
                            host.widgets[index].look.dark =
                                eff == WidgetStyle::Dark || eff == WidgetStyle::Glass;
                            if let Some(bg) = &host.widgets[index].backdrop {
                                let _ = bg.SetIsVisible(eff == WidgetStyle::Glass);
                            }
                            let _ = host.widgets[index].paint();
                            host.save();
                        }
                    });
                }
                MENU_EDIT => {
                    let dark = with_host(|host| host.dark).unwrap_or(true);
                    crate::app::with_gfx(|gfx| {
                        let _ = open_gallery(gfx, dark);
                    });
                }
                MENU_REMOVE => {
                    with_host(|host| {
                        if let Some(index) = host.index_of(target) {
                            let _ = host.remove(index);
                        }
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_host(|host| {
                if let Err(error) = host.release(hwnd) {
                    eprintln!("winova: widget: {error:#}");
                }
            });
            // SAFETY: matching the capture taken on press.
            unsafe {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        // The capture is gone — another window took it, or the desktop was
        // switched. Forget the press, or a later move would start a drag the
        // user never asked for.
        WM_CAPTURECHANGED => {
            with_host(|host| {
                if let Some(index) = host.index_of(hwnd) {
                    host.drag = None;
                    host.widgets[index].press = None;
                    host.widgets[index].grab = None;
                }
            });
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            with_host(|host| {
                if let Err(error) = host.relayout() {
                    eprintln!("winova: widgets: {error:#}");
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: our own timer on our own window.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER);
            }
            LRESULT(0)
        }
        _ => {
            let handled = with_host(|host| {
                let index = host.index_of(hwnd)?;
                Some(host.widgets[index].kind.message(message, wparam))
            })
            .flatten();
            if handled == Some(true) {
                with_host(|host| {
                    if let Some(index) = host.index_of(hwnd)
                        && let Err(error) = host.widgets[index].paint()
                    {
                        eprintln!("winova: widget: {error:#}");
                    }
                });
                return LRESULT(0);
            }
            // SAFETY: the default handler owns everything else.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}

impl Host {
    /// Mouse travel while the button is down: a drag once it passes the slop
    /// distance, then the window follows the pointer.
    fn drag(&mut self, index: usize) -> Result<()> {
        let Some(press) = self.widgets[index].press else {
            return Ok(());
        };
        let Some(now) = cursor() else {
            return Ok(());
        };
        if self.drag.is_none() {
            if (now.x - press.x).abs() + (now.y - press.y).abs() < DRAG_SLOP {
                return Ok(());
            }
            let mut rect = RECT::default();
            // SAFETY: our own window, a live rectangle slot.
            unsafe {
                let _ = GetWindowRect(self.widgets[index].hwnd, &mut rect);
            }
            self.widgets[index].grab = Some((now.x - rect.left, now.y - rect.top));
            self.drag = Some(index);
        }
        if self.drag != Some(index) {
            return Ok(());
        }
        let (grab_x, grab_y) = self.widgets[index].grab.unwrap_or((0, 0));
        // SAFETY: our own window; position only.
        unsafe {
            let _ = SetWindowPos(
                self.widgets[index].hwnd,
                None,
                now.x - grab_x,
                now.y - grab_y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
        Ok(())
    }

    fn release(&mut self, hwnd: HWND) -> Result<()> {
        let Some(index) = self.index_of(hwnd) else {
            return Ok(());
        };
        let dragged = self.drag.take() == Some(index);
        let press = self.widgets[index].press.take();
        self.widgets[index].grab = None;
        if dragged {
            let mut rect = RECT::default();
            // SAFETY: our own window, a live rectangle slot.
            unsafe {
                let _ = GetWindowRect(self.widgets[index].hwnd, &mut rect);
            }
            let span = self.widgets[index].kind.span();
            let want = self.grid.cell_at(rect.left, rect.top, span);
            let target = free_cell(&self.widgets, span, want, Some(index), self.grid.cols);
            self.settle(index, target)?;
            return Ok(());
        }
        let Some(press) = press else {
            return Ok(());
        };
        let mut rect = RECT::default();
        // SAFETY: our own window, a live rectangle slot.
        unsafe {
            let _ = GetWindowRect(self.widgets[index].hwnd, &mut rect);
        }
        let (x, y) = (
            (press.x - rect.left) as f32 / self.scale,
            (press.y - rect.top) as f32 / self.scale,
        );
        let look = self.widgets[index].look;
        if gallery::visible() && hits_close(&look, x, y) {
            return self.remove(index);
        }
        if self.widgets[index].kind.click(x, y, &look)? {
            self.widgets[index].paint()?;
        }
        Ok(())
    }
}

/* ------------------------------------------------------------ persistence */

/// `%LOCALAPPDATA%\Winova\widgets.json`: where each card was left.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    positions: BTreeMap<String, [i32; 2]>,
    /// How many columns the grid had when these were written. A file from
    /// before the grid covered the screen has none, and its two columns were
    /// pinned to the right edge — so they are read as right-aligned in two.
    #[serde(default)]
    cols: Option<i32>,
    /// The cards the user took off the desktop. A card is on the desktop when
    /// it is not in here; an older file has no list, which is the same as
    /// "nothing was ever removed", which is what those files mean.
    #[serde(default)]
    hidden: Vec<String>,
    #[serde(default)]
    global_style: Option<WidgetStyle>,
    #[serde(default)]
    item_styles: BTreeMap<String, WidgetStyle>,
}

fn state_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("widgets.json"),
    )
}

/// The saved layout: where each card was, how wide the grid was when the file
/// was written, which cards the user had removed, and style preferences.
fn load_state() -> (
    BTreeMap<String, [i32; 2]>,
    i32,
    BTreeSet<String>,
    Option<WidgetStyle>,
    BTreeMap<String, WidgetStyle>,
) {
    state_path()
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
        .map(|saved| {
            (
                saved.positions,
                saved.cols.unwrap_or(MIN_COLS),
                saved.hidden.into_iter().collect(),
                saved.global_style,
                saved.item_styles,
            )
        })
        .unwrap_or_else(|| {
            (
                BTreeMap::new(),
                MIN_COLS,
                BTreeSet::new(),
                None,
                BTreeMap::new(),
            )
        })
}

/* ------------------------------------------------------------------ grid */

/// Where each card starts: the clock and the occupancy rings on the top row,
/// the calendar and the player below them, the weather across the bottom.
/// The columns are counted from the right edge, where the sheet puts them.
const DEFAULTS: &[(&str, i32, Pos)] = &[
    ("occupancy", 1, Pos::new(0, 0)),
    ("clock", 1, Pos::new(1, 0)),
    ("calendar", 1, Pos::new(0, 1)),
    ("music", 1, Pos::new(1, 1)),
    ("weather", 1, Pos::new(0, 2)),
    ("battery", 1, Pos::new(1, 2)),
    ("screen_time", 1, Pos::new(0, 3)),
];

fn grid(screen: RECT, scale: f32) -> Grid {
    let min_gap = (GAP * scale).round() as i32;
    let caption = (CAPTION_H * scale).round() as i32;
    let row_gap = (ROW_GAP * scale).round() as i32;
    let margin = (MARGIN * scale).round() as i32;
    let drop = (DROP * scale).round() as i32;
    let top = screen.top + bar_height() + drop;
    let bottom = dock_top().unwrap_or(screen.bottom - (120.0 * scale) as i32) - drop;
    let height = (bottom - top).max(min_gap * 6);
    // Vertical budget stays strictly 4 rows tall (macOS desktop widget rhythm).
    let side = ((height - ROWS * caption - (ROWS - 1) * row_gap) as f32 / ROWS as f32).floor();
    let side = side.max(120.0 * scale) as i32;
    let row_pitch = side + caption + row_gap;
    // Span edge-to-edge with a slim outer margin (~14 px) by absorbing any
    // horizontal remainder into the inter-column gap instead of pushing both
    // outer columns far away from the screen edges.
    let room = ((screen.right - screen.left) - 2 * margin).max(side * MIN_COLS + min_gap);
    let cols = ((room + min_gap) / (side + min_gap)).max(MIN_COLS);
    let pitch = if cols > 1 {
        ((room - side) / (cols - 1)).max(side + min_gap)
    } else {
        side + min_gap
    };
    let span_w = side + (cols - 1) * pitch;
    let leftover = (room - span_w).max(0);
    Grid {
        x: screen.left + margin + leftover / 2,
        y: top,
        side,
        caption,
        pitch,
        row_pitch,
        cols,
    }
}

/// Whether a card of `span` cells at `pos` would land on another one. The
/// whole grid is one row tall per card, so only the row and the column span
/// matter.
fn blocked(cells: &[(Pos, i32)], index: usize, pos: Pos, span: i32) -> bool {
    cells.iter().enumerate().any(|(other_index, (other, other_span))| {
        other_index != index
            && pos.row == other.row
            && pos.col < other.col + other_span
            && other.col < pos.col + span
    })
}

/// The nearest cell to `want` a card of `span` cells fits into on a grid
/// `cols` wide, and whether there was room at all. Without room the card
/// stays where it was dropped.
///
/// Manhattan, and not `muelle_files_view::nearest_free`: this grid is bounded
/// (`ROWS` × `cols`) and a card can span more than one cell, so a diagonal step
/// costs two here — a card should slide sideways before it hops a corner. The
/// file grid's Chebyshev rings are a different rule for a different surface.
/// Both are correct; unifying them would change every drop landing spot.
fn nearest_free(cells: &[(Pos, i32)], span: i32, want: Pos, cols: i32) -> Option<Pos> {
    let mut best: Option<(i32, Pos)> = None;
    for row in 0..ROWS {
        for col in 0..=(cols - span) {
            let candidate = Pos::new(col, row);
            if blocked(cells, usize::MAX, candidate, span) {
                continue;
            }
            let distance = (col - want.col).abs() + (row - want.row).abs();
            if best.is_none_or(|(closest, _)| distance < closest) {
                best = Some((distance, candidate));
            }
        }
    }
    best.map(|(_, pos)| pos)
}

fn occupied(widgets: &[Widget], pos: Pos, span: i32, skip: Option<usize>) -> bool {
    let cells = cells_of(widgets);
    let index = skip.unwrap_or(usize::MAX);
    blocked(&cells, index, pos, span)
}

/// Where a card of `span` cells wants to be, moved to the nearest free cell.
/// Without room it keeps the cell the pointer asked for.
fn free_cell(widgets: &[Widget], span: i32, want: Pos, skip: Option<usize>, cols: i32) -> Pos {
    let mut cells: Vec<(Pos, i32)> = cells_of(widgets);
    if let Some(skip) = skip {
        cells[skip] = (Pos::new(-99, -99), 1);
    }
    nearest_free(&cells, span, want, cols).unwrap_or(want)
}

fn cells_of(widgets: &[Widget]) -> Vec<(Pos, i32)> {
    widgets
        .iter()
        .map(|widget| (widget.pos, widget.kind.span()))
        .collect()
}

fn cursor() -> Option<POINT> {
    let mut point = POINT::default();
    // SAFETY: a live slot; the call only reads the pointer position.
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some(point)
}

/// The menu bar's bottom edge; the column starts below it. A hidden bar still
/// reports its rectangle, so the cards never climb under the clock.
fn bar_height() -> i32 {
    // SAFETY: a read-only lookup of a window this shell owns.
    let bar = unsafe { FindWindowW(w!("WinovaMenuBar"), None) }.ok();
    let Some(bar) = bar else {
        return 28;
    };
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live slot.
    if unsafe { GetWindowRect(bar, &mut rect) }.is_err() {
        return 28;
    }
    (rect.bottom - rect.top).max(0)
}

/// The dock's top edge: the column stops above it.
fn dock_top() -> Option<i32> {
    // SAFETY: a read-only lookup of a window this shell owns.
    let dock = unsafe { FindWindowW(w!("Winova"), None) }.ok()?;
    let mut rect = RECT::default();
    // SAFETY: `rect` is a live slot.
    unsafe { GetWindowRect(dock, &mut rect) }.ok()?;
    Some(rect.top)
}

#[cfg(test)]
mod tests {
    use super::{MIN_COLS, Pos, Saved, nearest_free};
    use std::collections::BTreeMap;

    #[test]
    fn a_drop_lands_on_the_closest_free_cell() {
        // Clock at the top right, weather across the bottom.
        let cells = [(Pos::new(1, 0), 1), (Pos::new(0, 2), 2)];
        assert_eq!(
            nearest_free(&cells, 1, Pos::new(1, 0), MIN_COLS),
            Some(Pos::new(0, 0))
        );
        assert_eq!(
            nearest_free(&cells, 1, Pos::new(1, 1), MIN_COLS),
            Some(Pos::new(1, 1))
        );
        // A long card cannot pass a square on the same row.
        assert_eq!(
            nearest_free(&cells, 2, Pos::new(0, 0), MIN_COLS),
            Some(Pos::new(0, 1))
        );
    }

    #[test]
    fn a_wide_grid_takes_a_card_across_the_screen() {
        // Same cards on a grid that spans the screen: the free column between
        // them is a legal landing spot, not out of bounds.
        let cells = [(Pos::new(9, 0), 1), (Pos::new(8, 2), 2)];
        assert_eq!(
            nearest_free(&cells, 1, Pos::new(0, 0), 10),
            Some(Pos::new(0, 0))
        );
        assert_eq!(
            nearest_free(&cells, 1, Pos::new(9, 1), 10),
            Some(Pos::new(9, 1))
        );
        // The right edge is still the edge, whatever the width.
        assert_eq!(
            nearest_free(&cells, 2, Pos::new(9, 3), 10),
            Some(Pos::new(8, 3))
        );
    }

    #[test]
    fn a_full_grid_has_no_room() {
        let cells = [
            (Pos::new(0, 0), 1),
            (Pos::new(1, 0), 1),
            (Pos::new(0, 1), 1),
            (Pos::new(1, 1), 1),
            (Pos::new(0, 2), 2),
            (Pos::new(0, 3), 2),
        ];
        assert_eq!(nearest_free(&cells, 1, Pos::new(0, 0), MIN_COLS), None);
    }

    #[test]
    fn a_removed_card_survives_the_file() {
        let saved = Saved {
            positions: BTreeMap::new(),
            cols: Some(6),
            hidden: vec!["music".into()],
            global_style: None,
            item_styles: BTreeMap::new(),
        };
        let bytes = serde_json::to_vec(&saved).expect("a layout is JSON");
        let read: Saved = serde_json::from_slice(&bytes).expect("and back");
        assert_eq!(read.hidden, vec!["music".to_string()]);
    }

    #[test]
    fn a_file_from_before_the_list_removes_nothing() {
        // Every file written before the gallery existed has no `hidden` key.
        // Reading it as "everything was removed" would empty the desktop on
        // the first start after the update.
        let read: Saved =
            serde_json::from_slice(br#"{"positions":{},"cols":6}"#).expect("an old layout");
        assert!(read.hidden.is_empty());
    }
}
