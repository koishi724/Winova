//! Volume HUD: a glass card under the menu bar that appears when the system
//! volume changes, letting the user adjust master volume, switch output
//! devices, and balance per-app audio sessions. Media playback controls live
//! exclusively in the menu bar Dynamic Island and Control Center.
//!
//! Volume is read from the default speaker's callback; output devices from
//! `audio_devices`; per-app sessions are refreshed on demand while visible.
//! The window never takes focus and never blocks the dock.

use crate::type_scale::{CAPTION, LABEL, MICRO, NUMBER};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicIsize, AtomicU64, Ordering},
    time::Instant,
};

use anyhow::Result;
use crate::panel_clock::PanelClock;
use muelle_shell::{
    audio_devices::{self, Output},
    audio_sessions::{self, Session},
    status::AudioWatch,
    system::primary_monitor,
    tracker,
};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionRoundedRectangleGeometry, CompositionSpriteShape, CompositionSurfaceBrush,
            Compositor, ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VK_LBUTTON,
            },
            Shell::{
                QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
                SHQueryUserNotificationState,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                IDC_ARROW, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
                SW_HIDE,
                SWP_NOACTIVATE, SetTimer, SetWindowPos, ShowWindow, WM_CLOSE,
                WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_TIMER, WNDCLASSW,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    gfx::{Gfx, Ink, LabelBrush},
    scene::Theme,
    strings,
    symbols as symbol,
    window_frame,
};

const STATUS_CHANGED: u32 = 0x8000 + 51;
const HIDE_TIMER: usize = 1;
const ANIM_TIMER: usize = 2;
/// Refreshes per-app audio sessions while the volume card is open (e.g. when a
/// player such as NetEase Cloud Music starts playback while the card is up).
/// Killed immediately on hide — zero background polling when closed.
const SESSION_TIMER: usize = 3;
const HIDE_DELAY_MS: u32 = 2800;
const SESSION_REFRESH_MS: u32 = 1000;
/// While the card is fully up the anim timer is slowed to this, purely to
/// notice a click elsewhere on screen. Nothing else polls.
const WATCH_MS: u32 = 50;
/// Below this much of the fade nothing of the card is left to look at, and
/// the last visible frame is this one: the glass is dropped and the window
/// goes away in the same tick. A host backdrop belongs to the *window*, not
/// to the visual tree, so it never follows the card's opacity — waiting for
/// the spring to settle on zero showed the frosted rectangle with no text in
/// it, which is the residue that kept surviving the fade.
const GHOST_OPACITY: f32 = 0.10;
/// Not exported by the `windows` crate.
const WM_MOUSELEAVE: u32 = 0x02A3;

// Card metrics in logical pixels at 96 DPI.
const WIDTH: f32 = 304.0;
const PAD: f32 = 16.0;
const BASE_HEIGHT: f32 = 112.0;
const GLYPH_TOP: f32 = 16.0;
const BAR_TOP: f32 = 48.0;
const BAR_HEIGHT: f32 = 6.0;
/// Same pill as the control centre's slider: the two cards must read as one.
const BAR_KNOB_W: f32 = 26.0;
const BAR_KNOB_H: f32 = 15.0;
/// v5 gives the main bar a speaker glyph at each end, like the control
/// centre's "sound" module. One constant drives the rail's left/right inset,
/// its hit test, the fill and the knob — they used to be four different spans.
const BAR_END: f32 = 13.0;
const BAR_END_GAP: f32 = 9.0;
const BAR_INSET: f32 = PAD + BAR_END + BAR_END_GAP;
const MIX_KNOB_W: f32 = 26.0;
const MIX_KNOB_H: f32 = 15.0;
/// Where a mixer row puts its rail. The row is tall enough for the same pill
/// the main bar uses, so both read as one control in two sizes.
const MIX_TRACK_TOP: f32 = 28.0;
const RULE_TOP: f32 = 68.0;
const DEVICE_TOP: f32 = 74.0;
const DEVICE_ROW: f32 = 30.0;
const LIST_ROW: f32 = 32.0;
/// The menu bar's cards use this radius; the HUD is one of them.
const RADIUS: f32 = 13.0;
const LIST_PAD: f32 = 8.0;
/// One app in the mixer. 48 leaves room for a name and a full-height rail
/// under it with a little air on both sides; 34 was only enough for a hairline.
const MIX_ROW: f32 = 48.0;
const MIX_BAR: f32 = 6.0;
/// Rows a list shows before it scrolls: the card never outgrows the screen.
const DEVICES_VISIBLE: usize = 4;
const SESSIONS_VISIBLE: usize = 4;
/// Height of the "all apps" toggle under the mixer.
const TOGGLE_ROW: f32 = 22.0;
/// Room the mixer leaves on the left for the icon and on the right for the
/// mute button. The right inset clears the pill: at 26 the knob's overhang
/// landed on top of the speaker glyph at full volume.
const MIX_INSET_LEFT: f32 = 30.0;
const MIX_INSET_RIGHT: f32 = 36.0;
const MARGIN: f32 = 16.0;
const TOP: f32 = 38.0;

thread_local! {
    static HUD: RefCell<Option<Hud>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The card is one of the shell's surfaces: its colour comes from the same
/// theme the dock and the menu bar are built from, never from a second idea of
/// light or dark.
#[derive(Clone, Copy)]
struct Palette {
    light: bool,
    rule: Color,
    track: Color,
    fill: Color,
    knob: Color,
    hover: Color,
    ink: Ink,
}

impl Palette {
    fn of(theme: &Theme) -> Self {
        let light = theme.light;
        Self {
            light,
            rule: if light {
                rgba(0, 0, 0, 26)
            } else {
                rgba(255, 255, 255, 24)
            },
            // These are the control centre's rail and fill, not a second
            // set tuned for this card.
            track: if light {
                rgba(21, 24, 29, 44)
            } else {
                rgba(255, 255, 255, 56)
            },
            fill: if light {
                rgba(255, 255, 255, 247)
            } else {
                rgba(255, 255, 255, 224)
            },
            knob: rgba(255, 255, 255, 255),
            hover: if light {
                rgba(0, 0, 0, 16)
            } else {
                rgba(255, 255, 255, 18)
            },
            ink: if light { Ink::Dark } else { Ink::Light },
        }
    }
}

pub fn start(gfx: &Gfx, theme: &Theme) -> Result<()> {
    let hud = Hud::new(gfx, theme)?;
    WINDOW.store(hud.hwnd.0 as isize, Ordering::Release);
    HUD.with(|cell| *cell.borrow_mut() = Some(hud));
    Ok(())
}

pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    let dropped = HUD.with(|cell| cell.borrow_mut().take());
    drop(dropped);
}

/// Rebuilds the card after a theme change: every brush on it carries the ink
/// of the old theme, so a repaint means starting over.
pub fn restart(gfx: &Gfx, theme: &Theme) -> Result<()> {
    stop();
    start(gfx, theme)
}

/// Until when a volume change must not raise the card.
///
/// The control centre has its own slider on the same system level. While that
/// is being dragged, the card sliding in underneath repeats a number the panel
/// already shows — and covers the panel doing it.
static SUPPRESS_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Holds the volume card down for `millis`. For surfaces that write the same
/// level themselves; the caller is expected to keep the deadline fresh while
/// the gesture lasts.
pub fn suppress(millis: u64) {
    let until = now_millis() + millis;
    SUPPRESS_UNTIL.fetch_max(until, Ordering::AcqRel);
}

fn suppressed() -> bool {
    now_millis() < SUPPRESS_UNTIL.load(Ordering::Acquire)
}

/// Whether a full-screen app (a game, a video, a presentation) owns the screen.
///
/// Any window that appears over an exclusive-full-screen app makes DWM leave it
/// and fall back to the desktop, so a flyout must not appear there. The shell
/// reports this state for exactly that reason: its own notifications stay quiet
/// in the same situations.
///
/// The system's answer alone is not enough. Measured 2026-12-06: in a game the
/// card still came up and threw the game back to the desktop, so the shell's own
/// reading is consulted too — a window of another process whose rectangle
/// covers the whole monitor is a game on screen whatever runtime it uses and
/// whatever `SHQueryUserNotificationState` thinks of it. That is the same test
/// the dock uses to take itself off the screen (`App::update_fullscreen`), so
/// the bar, the dock and this card cannot disagree about who owns the display.
pub(crate) fn fullscreen_app() -> bool {
    // Also honor the dock's own fullscreen tracking (e.g. a 1280×960 exclusive
    // game on a 1920×1080 monitor before its mode switch finishes).
    if crate::app::is_fullscreen_active() {
        return true;
    }
    // SAFETY: reads a shell state flag; no pointers and nothing to free.
    let state = unsafe { SHQueryUserNotificationState() };
    if matches!(
        state,
        Ok(state) if state == QUNS_BUSY
            || state == QUNS_RUNNING_D3D_FULL_SCREEN
            || state == QUNS_PRESENTATION_MODE
    ) {
        return true;
    }
    primary_monitor().is_some_and(|monitor| tracker::foreground_covers(monitor.screen))
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Shows the current volume card, as clicking the menu bar's speaker does.
/// The card adjusts master volume, switches output devices, and balances
/// per-app audio sessions.
pub fn poke() {
    // Pointing at the bar's speaker is a request for this card, so it outranks
    // the suppression a slider elsewhere is holding.
    SUPPRESS_UNTIL.store(0, Ordering::Release);
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: Posts our own notification to the HUD window, which the dock
        // thread owns; the message holds no references. `wParam == 3` marks an
        // explicit open/poke so per-app sessions are always refreshed fresh.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(raw as *mut _)),
                STATUS_CHANGED,
                WPARAM(3),
                LPARAM(0),
            );
        }
    }
}

/// Hides the card immediately, the way `Esc` dismisses a system flyout.
pub fn dismiss() {
    dismiss_inner(true);
}

/// Hides the card from a menu bar click without posting `HUD_CLOSED` back to
/// the bar, which already updated its own `selected` chip synchronously.
pub fn dismiss_from_bar() {
    dismiss_inner(false);
}

fn dismiss_inner(notify_bar: bool) {
    HUD.with(|cell| {
        if let Ok(mut hud) = cell.try_borrow_mut()
            && let Some(hud) = hud.as_mut()
        {
            if hud.closing || hud.clock.value() <= 0.05 {
                return;
            }
            if hud.expanded {
                hud.expanded = false;
                let _ = hud.relayout();
            }
            let _ = hud.hide_inner(notify_bar);
        }
    });
}

/// Whether the card is currently on screen. Used by the keyboard hook to let
/// `Esc` close it without swallowing the key from the focused app.
pub fn visible() -> bool {
    WINDOW.load(Ordering::Acquire) != 0
        && HUD.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|hud| {
                    hud.as_ref()
                        .map(|hud| !hud.closing && hud.clock.value() > 0.05)
                })
                .unwrap_or(false)
        })
}

/// One row of the device list: a highlight, the name, and a check mark when it
/// is the one Windows plays to.
struct DeviceRow {
    hit: ShapeVisual,
    /// Held so the drawn bitmap is not released with the brush.
    _label: LabelBrush,
}

/// One app in the mixer: its volume bar is dragged, the glyph on the right
/// mutes it.
struct SessionRow {
    key: String,
    muted: bool,
    hit: ShapeVisual,
    bar: ShapeVisual,
    bar_geometry: CompositionRoundedRectangleGeometry,
    knob: ShapeVisual,
    knob_y: f32,
    /// Held so the drawn bitmap is not released with the brush.
    _name: LabelBrush,
    _icon: Option<CompositionSurfaceBrush>,
}

struct Hud {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    /// The dock's glass material, clipped to the card's rounded rectangle.
    card: ContainerVisual,
    card_geometry: CompositionRoundedRectangleGeometry,
    volume_value: SpriteVisual,
    bar_fill: ShapeVisual,
    /// The two shapes inside `bar_fill`, kept for the life of the card: a drag
    /// moves them instead of rebuilding the whole bar sixty times a second.
    bar_fill_geometry: CompositionRoundedRectangleGeometry,
    bar_fill_shape: CompositionSpriteShape,
    bar_knob_shape: CompositionSpriteShape,
    /// The last number drawn in the card, so a volume tick that does not change
    /// the percentage costs nothing.
    value_shown: String,
    /// Which way the device chevron was drawn, so hovering does not rebuild it.
    chevron_shown: Option<bool>,
    device_hit: ShapeVisual,
    /// Whether the device row's hover plate is currently showing.
    device_on: bool,
    device_text: SpriteVisual,
    device_chevron: SpriteVisual,
    devices_layer: ContainerVisual,
    devices: Vec<Output>,
    rows: Vec<DeviceRow>,
    /// The per-app mixers below the device row, and the apps they describe.
    mixer_layer: ContainerVisual,
    sessions: Vec<Session>,
    session_rows: Vec<SessionRow>,
    /// Off by default: only apps that are playing, as a mixer normally does.
    all_sessions: bool,
    hover_session: Option<usize>,
    /// Which session bar the pointer is dragging, if any.
    dragging_session: Option<usize>,
    device_scroll: usize,
    mixer_scroll: usize,
    /// Icon brushes are not cheap to make: keep them for the life of the card.
    icons: HashMap<String, Option<CompositionSurfaceBrush>>,
    _toggle_label: Option<LabelBrush>,
    expanded: bool,
    hover: Option<usize>,
    _audio: Option<AudioWatch>,
    volume: f32,
    muted: bool,
    palette: Palette,
    clock: PanelClock,
    closing: bool,
    /// Fallback desktop-picture sprite when native host backdrop is unavailable.
    plate: Option<SpriteVisual>,
    _plate_brush: Option<CompositionSurfaceBrush>,
    /// Polled only for the light-dismiss check, never injected.
    left_down: bool,
    /// When the card last came up: presses in the first moments belong to the
    /// click that summoned it.
    shown_at: Instant,
    /// The anim timer is running in its slow watch cadence.
    watching: bool,
    dragging: bool,
    /// The level the pointer is holding but the endpoint has not been told
    /// about yet. A drag writes it when the pointer stops and when the button
    /// comes up, never on the way.
    pending_level: Option<f32>,
    /// When the pointer last moved during a drag; the idle commit is measured
    /// from here.
    moved_at: Instant,
    /// Whether the pointer is over the card: an open list stays while it is.
    inside: bool,
    scale: f32,
    screen: RECT,
    width: f32,
    height: f32,
    _volume_label: Option<LabelBrush>,
    _volume_value_label: Option<LabelBrush>,
    _device_label: Option<LabelBrush>,
}

impl Hud {
    fn new(gfx: &Gfx, theme: &Theme) -> Result<Self> {
        let palette = Palette::of(theme);
        // SAFETY: A class and a window are created on this UI thread; the
        // window lives until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaHud");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(hud_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova HUD"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };
        // No DWM frame/rounding/Mica, plus live `HostBackdropBrush` enabled
        // before `CreateDesktopWindowTarget`.
        let host_backdrop = window_frame::card_backdrop(hwnd, !palette.light);
        let c = &gfx.compositor;
        let target = unsafe {
            c.cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let scale = unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
        let screen = primary_monitor()
            .map(|monitor| monitor.screen)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            });
        let width = (WIDTH * scale).round();
        let height = (BASE_HEIGHT * scale).round();
        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        root.SetOpacity(0.0)?;
        let radius = (RADIUS * scale).round();
        let card_geometry = c.CreateRoundedRectangleGeometry()?;
        card_geometry.SetSize(Vector2::new(width, height))?;
        card_geometry.SetCornerRadius(Vector2::new(radius, radius))?;
        let (card, plate) = if host_backdrop {
            (theme.card_fill(gfx, &card_geometry)?, None)
        } else {
            let (card, plate) = theme.card_fill_picture(gfx, &card_geometry)?;
            (card, Some(plate))
        };
        card.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&card)?;

        // Everything below the card sits in the order it is inserted; the list
        // lives on its own layer so expanding only rebuilds that.
        let devices_layer = c.CreateContainerVisual()?;
        devices_layer.SetSize(Vector2::new(width, 0.0))?;
        devices_layer.SetIsVisible(false)?;
        devices_layer.SetOffset(Vector3::new(
            0.0,
            ((DEVICE_TOP + DEVICE_ROW + LIST_PAD) * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&devices_layer)?;

        let mixer_layer = c.CreateContainerVisual()?;
        mixer_layer.SetSize(Vector2::new(width, 0.0))?;
        mixer_layer.SetOffset(Vector3::new(0.0, (BASE_HEIGHT * scale).round(), 0.0))?;
        root.Children()?.InsertAtTop(&mixer_layer)?;

        // The title row is words and the number only. It used to carry a
        // speaker glyph as well, and with the two glyphs at the ends of the
        // rail that made three speakers on one card.
        let name = gfx.text_brush_sized(strings::text().volume, scale, CAPTION, false, palette.ink)?;
        let volume_label = sprite(gfx, &name)?;
        volume_label.SetOffset(Vector3::new(
            (PAD * scale).round(),
            ((GLYPH_TOP + 5.0) * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&volume_label)?;

        // Label left, value right, as the menu bar's own cards read.
        let value = gfx.text_brush_sized("100", scale, NUMBER, true, palette.ink)?;
        let volume_value = sprite(gfx, &value)?;
        volume_value.SetOffset(Vector3::new(
            (width - PAD * scale - value.width).round(),
            ((GLYPH_TOP - 4.0) * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&volume_value)?;

        let bar_left = (BAR_INSET * scale).round();
        let track_w = (width - 2.0 * BAR_INSET * scale).round();
        let bar_track = rounded(
            gfx,
            track_w,
            (BAR_HEIGHT * scale).round(),
            (BAR_HEIGHT / 2.0 * scale).round(),
            palette.track,
            None,
        )?;
        bar_track.SetOffset(Vector3::new(
            bar_left,
            (BAR_TOP * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&bar_track)?;
        let bar_fill = c.CreateShapeVisual()?;
        // Knob-height, so the pill can ride on the fill without being clipped.
        bar_fill.SetSize(Vector2::new(1.0, (BAR_KNOB_H * scale).round()))?;
        bar_fill.SetOffset(Vector3::new(
            bar_left,
            (BAR_TOP * scale).round() + ((BAR_HEIGHT - BAR_KNOB_H) / 2.0 * scale).round(),
            0.0,
        ))?;
        // The white fill and the pill are created once and then only moved. A
        // drag rebuilds the bar on every pointer move, and creating two
        // geometries and two brushes per move is what made it stutter.
        let bar_fill_geometry = c.CreateRoundedRectangleGeometry()?;
        bar_fill_geometry.SetSize(Vector2::new(
            0.5,
            (BAR_HEIGHT * scale).round(),
        ))?;
        bar_fill_geometry.SetCornerRadius(Vector2::new(
            (BAR_HEIGHT * scale).round() / 2.0,
            (BAR_HEIGHT * scale).round() / 2.0,
        ))?;
        let bar_fill_shape = c.CreateSpriteShapeWithGeometry(&bar_fill_geometry)?;
        bar_fill_shape.SetFillBrush(&c.CreateColorBrushWithColor(palette.fill)?)?;

        let bar_knob_geometry = c.CreateRoundedRectangleGeometry()?;
        bar_knob_geometry.SetSize(Vector2::new(
            (BAR_KNOB_W * scale).round(),
            (BAR_KNOB_H * scale).round(),
        ))?;
        bar_knob_geometry.SetCornerRadius(Vector2::new(
            (BAR_KNOB_H * scale).round() / 2.0,
            (BAR_KNOB_H * scale).round() / 2.0,
        ))?;
        let bar_knob_shape = c.CreateSpriteShapeWithGeometry(&bar_knob_geometry)?;
        bar_knob_shape.SetFillBrush(&c.CreateColorBrushWithColor(palette.knob)?)?;

        bar_fill.Shapes()?.Append(&bar_fill_shape)?;
        bar_fill.Shapes()?.Append(&bar_knob_shape)?;
        root.Children()?.InsertAtTop(&bar_fill)?;

        // Two small speaker glyphs, one at each end of the rail. The design
        // uses them on both the control centre's sound module and this card;
        // they also mark where the draggable span starts and ends.
        let end_side = (BAR_END * scale).round() as u32;
        let end_y = ((BAR_TOP + BAR_HEIGHT / 2.0 - BAR_END / 2.0) * scale).round();
        for (data, x) in [
            (
                if palette.light {
                    symbol::VOLUME_LOW_B
                } else {
                    symbol::VOLUME_LOW_W
                },
                (PAD * scale).round(),
            ),
            (
                if palette.light {
                    symbol::VOLUME_HIGH_B
                } else {
                    symbol::VOLUME_HIGH_W
                },
                (width - PAD * scale - BAR_END * scale).round(),
            ),
        ] {
            let glyph = gfx.symbol_brush(data, end_side)?;
            let visual = sprite(gfx, &glyph)?;
            visual.SetOffset(Vector3::new(x, end_y, 0.0))?;
            root.Children()?.InsertAtTop(&visual)?;
        }

        // A hairline, so the device row reads as its own row instead of
        // floating in the card.
        let rule = c.CreateSpriteVisual()?;
        rule.SetSize(Vector2::new(width - 2.0 * PAD * scale, 1.0))?;
        rule.SetOffset(Vector3::new(
            (PAD * scale).round(),
            (RULE_TOP * scale).round(),
            0.0,
        ))?;
        rule.SetBrush(&c.CreateColorBrushWithColor(palette.rule)?)?;
        root.Children()?.InsertAtTop(&rule)?;

        // The output device: a whole row of the card is the button.
        let device_hit = rounded(
            gfx,
            (width - 2.0 * PAD * scale).round(),
            (DEVICE_ROW * scale).round(),
            (9.0 * scale).round(),
            palette.hover,
            None,
        )?;
        device_hit.SetOffset(Vector3::new(
            (PAD * scale).round(),
            (DEVICE_TOP * scale).round(),
            0.0,
        ))?;
        device_hit.SetIsVisible(false)?;
        root.Children()?.InsertAtTop(&device_hit)?;

        let device_label = gfx.text_brush_fitted(
            "",
            scale,
            LABEL,
            false,
            palette.ink,
            track_w - (30.0 * scale),
        )?;
        let device_text = sprite(gfx, &device_label)?;
        device_text.SetOffset(Vector3::new(
            (PAD * scale).round() + (10.0 * scale).round(),
            ((DEVICE_TOP + 7.0) * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&device_text)?;
        let chevron = gfx.glyph_brush(&[('\u{E70D}', 1.0)], scale, palette.ink)?;
        let device_chevron = sprite(gfx, &chevron)?;
        device_chevron.SetOffset(Vector3::new(
            (width - PAD * scale - chevron.width - (8.0 * scale).round()).round(),
            ((DEVICE_TOP + (DEVICE_ROW - 18.0) / 2.0) * scale).round(),
            0.0,
        ))?;
        root.Children()?.InsertAtTop(&device_chevron)?;

        let mut hud = Self {
            hwnd,
            _target: target,
            compositor: c.clone(),
            root,
            card,
            card_geometry,
            volume_value,
            bar_fill,
            device_hit,
            device_on: false,
            device_text,
            device_chevron,
            devices_layer,
            devices: Vec::new(),
            mixer_layer,
            sessions: Vec::new(),
            session_rows: Vec::new(),
            all_sessions: false,
            hover_session: None,
            dragging_session: None,
            device_scroll: 0,
            mixer_scroll: 0,
            icons: HashMap::new(),
            _toggle_label: None,
            rows: Vec::new(),
            expanded: false,
            hover: None,
            _audio: AudioWatch::new(hwnd.0 as isize, STATUS_CHANGED),
            volume: 1.0,
            muted: false,
            palette,
            clock: PanelClock::new(muelle_core::motion::omega::PANEL),
            closing: true,
            plate,
            _plate_brush: None,
            left_down: false,
            shown_at: Instant::now(),
            watching: false,
            dragging: false,
            pending_level: None,
            moved_at: Instant::now(),
            inside: false,
            scale,
            screen,
            width,
            height,
            _volume_label: Some(name),
            _volume_value_label: Some(value),
            _device_label: Some(device_label),
            bar_fill_geometry,
            bar_fill_shape,
            bar_knob_shape,
            value_shown: String::new(),
            chevron_shown: None,
        };
        hud.place(false)?;
        hud.root.SetOpacity(0.0)?;
        hud._target.SetRoot(&hud.root)?;
        hud.refresh_devices(gfx)?;
        Ok(hud)
    }

    fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    /// Whether the card's window is on screen. Asked before a screen read, so
    /// the glass can never contain a picture of itself.
    fn on_screen(&self) -> bool {
        // SAFETY: Our own window.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    /// Top-left of the card in screen coordinates. The window and the picture
    /// behind its glass both start here; there is no second idea of where it is.
    fn origin(&self) -> (i32, i32) {
        (
            self.screen.right - self.width as i32 - (MARGIN * self.scale).round() as i32,
            self.screen.top + (TOP * self.scale).round() as i32,
        )
    }

    fn place(&mut self, show: bool) -> Result<()> {
        let (x, y) = self.origin();
        // SAFETY: Our own window.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST),
                x,
                y,
                self.width as i32,
                self.height as i32,
                SWP_NOACTIVATE
                    | if show {
                        windows::Win32::UI::WindowsAndMessaging::SWP_SHOWWINDOW
                    } else {
                        windows::Win32::UI::WindowsAndMessaging::SWP_HIDEWINDOW
                    },
            )?;
        }
        Ok(())
    }

    /// The height the card wants right now: the device list and the media row
    /// both grow it, and the window is resized to match.
    /// Logical y where the device list's first row sits.
    fn list_top(&self) -> f32 {
        DEVICE_TOP + DEVICE_ROW + LIST_PAD
    }

    /// Logical y where the mixer starts. The device list, when open, pushes it
    /// down; the mixer pushes the media row down in turn.
    fn mixer_top(&self) -> f32 {
        BASE_HEIGHT
            + if self.expanded {
                LIST_PAD + self.rows.len() as f32 * LIST_ROW + LIST_PAD
            } else {
                0.0
            }
    }

    /// Logical height of the mixer block; zero when no app is listed.
    fn mixer_height(&self) -> f32 {
        if self.session_rows.is_empty() {
            return 0.0;
        }
        LIST_PAD + self.session_rows.len() as f32 * MIX_ROW + self.toggle_height() + LIST_PAD
    }

    /// The toggle only earns its row when there is something to switch to.
    fn toggle_height(&self) -> f32 {
        if self.session_rows.is_empty() {
            0.0
        } else {
            TOGGLE_ROW
        }
    }

    fn shows(&self, session: &Session) -> bool {
        self.all_sessions || session.active
    }

    fn shown_sessions(&self) -> Vec<Session> {
        self.sessions
            .iter()
            .filter(|session| self.shows(session))
            .cloned()
            .collect()
    }

    fn wanted_height(&self) -> f32 {
        let mut logical = BASE_HEIGHT;
        if self.expanded {
            logical += LIST_PAD + self.rows.len() as f32 * LIST_ROW + LIST_PAD;
        }
        logical += self.mixer_height();
        (logical * self.scale).round()
    }

    /// Applies the current size whenever the device list or mixer grows or
    /// shrinks.
    fn relayout(&mut self) -> Result<()> {
        let height = self.wanted_height();
        // The list's layer is only as tall as the card; without this it would
        // show through the mixer once the card grows under it.
        self.devices_layer.SetIsVisible(self.expanded)?;
        self.mixer_layer.SetOffset(Vector3::new(
            0.0,
            (self.mixer_top() * self.scale).round(),
            0.0,
        ))?;
        self.mixer_layer.SetSize(Vector2::new(
            self.width,
            (self.mixer_height() * self.scale).round(),
        ))?;
        if (height - self.height).abs() > 0.5 {
            self.height = height;
            self.root.SetSize(Vector2::new(self.width, self.height))?;
            self.card.SetSize(Vector2::new(self.width, self.height))?;
            self.card_geometry
                .SetSize(Vector2::new(self.width, self.height))?;
            self.place(self.clock.value() > 0.0)?;
        }
        Ok(())
    }

    fn show(&mut self, gfx: &Gfx) -> Result<()> {
        // A full-screen app owns the screen: showing the card over it makes DWM
        // drop that app back to the desktop, which is exactly what happened when
        // the volume was turned down inside a game. Windows' own on-screen
        // display stays away there too, so the level changes quietly and the
        // card does not open. Nothing else is affected — the card is simply not
        // the thing to show over someone else's full screen.
        if fullscreen_app() {
            return Ok(());
        }
        self.closing = false;
        self.watching = false;
        if !self.on_screen() || self.clock.value() <= 0.001 {
            self.clock.restart();
            self.root.SetOpacity(0.0)?;
            self.root.SetOffset(Vector3::new(0.0, (-8.0 * self.scale).round(), 0.0))?;
        } else {
            self.clock.show();
        }
        // The glass: a picture of what is behind the card, taken while the
        // window is still hidden. Taken taller than the card so the device
        // list and the mixer, which grow it downward, land on picture and not
        // on bare wallpaper.
        // Only while the window is still hidden: showing the card already on
        // screen would photograph the card into its own glass, and every
        // further volume tick would blur that copy again.
        if let Some(plate) = &self.plate {
            let (x, y) = self.origin();
            let tall = (self.height as i32 + (420.0 * self.scale).round() as i32)
                .min(self.screen.bottom - y);
            if !self.on_screen()
                && let Some(shot) = crate::backdrop::capture(x, y, self.width as i32, tall)
            {
                let brush = gfx.picture_brush(&shot, self.width as u32, tall as u32)?;
                plate.SetSize(Vector2::new(self.width, tall as f32))?;
                plate.SetBrush(&brush)?;
                plate.SetIsVisible(true)?;
                self._plate_brush = Some(brush);
            }
        }
        self.card.SetIsVisible(true)?;
        self.devices_layer.SetIsVisible(self.expanded)?;
        self.mixer_layer.SetIsVisible(true)?;
        // Whatever the button is doing right now belongs to the click that
        // summoned the card, not to a click "outside" it.
        self.left_down = left_button_down();
        self.shown_at = Instant::now();
        self.place(true)?;
        // SAFETY: Timers on our own window. `SESSION_TIMER` only runs while the
        // card is open and is killed on hide — zero background polling when closed.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), HIDE_TIMER);
            SetTimer(Some(self.hwnd), HIDE_TIMER, HIDE_DELAY_MS, None);
            SetTimer(Some(self.hwnd), ANIM_TIMER, 16, None);
            SetTimer(Some(self.hwnd), SESSION_TIMER, SESSION_REFRESH_MS, None);
        }
        Ok(())
    }

    fn hide(&mut self) -> Result<()> {
        self.hide_inner(true)
    }

    fn hide_inner(&mut self, notify_bar: bool) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        self.closing = true;
        // The speaker in the bar keeps a "selected" chip while this card is
        // open. Notify only for external dismissals (timeout, outside click,
        // Esc); menu bar clicks update `selected` synchronously.
        if notify_bar {
            crate::menubar::note_hud_closed();
        }
        self.watching = false;
        self.clock.hide();
        // SAFETY: Timers on our own window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SESSION_TIMER);
            SetTimer(Some(self.hwnd), ANIM_TIMER, 16, None);
        }
        Ok(())
    }

    /// Light dismiss: a press anywhere outside the card closes it, the way a
    /// system flyout closes. The button is only read, never synthesized.
    fn watch_outside_click(&mut self) -> Result<()> {
        let down = left_button_down();
        let pressed = down && !self.left_down;
        self.left_down = down;
        if !pressed || self.dragging || self.dragging_session.is_some() {
            return Ok(());
        }
        // The gesture that summoned the card ends with a release; give it a
        // moment so a stray tick does not swallow the card it just opened.
        if self.shown_at.elapsed().as_millis() < 150 {
            return Ok(());
        }
        let mut point = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: Both calls read state of this machine; the window is ours.
        unsafe {
            let _ = GetCursorPos(&raw mut point);
            let _ = GetWindowRect(self.hwnd, &raw mut rect);
        }
        let outside = point.x < rect.left
            || point.x >= rect.right
            || point.y < rect.top
            || point.y >= rect.bottom;
        if outside && !crate::menubar::bar_contains(point) {
            self.hide()?;
        }
        Ok(())
    }

    /// Keeps the card up while the list is open, as a menu would.
    fn stay(&mut self) {
        // SAFETY: Timer on our own window.
        unsafe {
            SetTimer(Some(self.hwnd), HIDE_TIMER, HIDE_DELAY_MS, None);
        }
    }

    /// The rail's left edge and length, in window pixels. The fill, the knob
    /// and the drag all read these two values; there is no second geometry.
    fn bar_left(&self) -> f32 {
        self.px(BAR_INSET)
    }

    fn bar_span(&self) -> f32 {
        (self.width - 2.0 * self.px(BAR_INSET)).max(1.0)
    }

    fn set_bar(&mut self) -> Result<()> {
        let span = self.bar_span();
        let left = self.bar_left();
        let rail_h = self.px(BAR_HEIGHT);
        let knob_w = self.px(BAR_KNOB_W);
        let knob_h = self.px(BAR_KNOB_H);
        let fill = (span * if self.muted { 0.0 } else { self.volume })
            .round()
            .max(0.0);

        // Both shapes already exist: a drag only resizes the fill and slides
        // the pill. Creating them per pointer move was the stutter — every
        // move allocated two geometries and two brushes.
        if fill > 0.0 {
            self.bar_fill_geometry
                .SetSize(Vector2::new(fill, rail_h))?;
            self.bar_fill_shape
                .SetOffset(Vector2::new(0.0, (knob_h - rail_h) / 2.0))?;
        } else {
            // A zero-width rounded rectangle is rejected: keep a hairline that
            // is clipped away instead.
            self.bar_fill_geometry.SetSize(Vector2::new(0.5, rail_h))?;
        }
        // Centred on the end of the fill, but never off the rail: at zero the
        // pill's left edge is the rail's left edge, so it cannot hang over the
        // speaker glyph, and at full its right edge is the rail's.
        let knob_x = (fill - knob_w / 2.0).clamp(0.0, (span - knob_w).max(0.0));
        self.bar_knob_shape.SetOffset(Vector2::new(knob_x, 0.0))?;
        self.bar_fill.SetSize(Vector2::new(span, knob_h))?;
        self.bar_fill.SetOffset(Vector3::new(
            left,
            self.px(BAR_TOP) + rail_h / 2.0 - knob_h / 2.0,
            0.0,
        ))?;
        Ok(())
    }

    /// Rebuilds the mixer from `self.sessions`. Only `SESSIONS_VISIBLE` rows
    /// are built at a time, so the card keeps a known maximum height.
    fn build_mixer(&mut self, gfx: &Gfx) -> Result<()> {
        self.mixer_layer.Children()?.RemoveAll()?;
        self.session_rows.clear();
        self._toggle_label = None;
        self.hover_session = None;
        let shown = self.shown_sessions();
        if shown.is_empty() {
            return Ok(());
        }
        let max = shown.len().saturating_sub(SESSIONS_VISIBLE);
        if self.mixer_scroll > max {
            self.mixer_scroll = max;
        }
        let width = self.width - 2.0 * self.px(PAD);
        let bar_left = self.px(PAD) + self.px(MIX_INSET_LEFT);
        let bar_span = width - self.px(MIX_INSET_LEFT) - self.px(MIX_INSET_RIGHT);

        // A rule, so the mixer reads as its own block under the device row.
        let rule = gfx.compositor.CreateSpriteVisual()?;
        rule.SetSize(Vector2::new(width, 1.0))?;
        rule.SetOffset(Vector3::new(self.px(PAD), 0.0, 0.0))?;
        rule.SetBrush(
            &gfx.compositor
                .CreateColorBrushWithColor(self.palette.rule)?,
        )?;
        self.mixer_layer.Children()?.InsertAtTop(&rule)?;

        let first = self.px(LIST_PAD);
        for (visible, session) in shown
            .iter()
            .skip(self.mixer_scroll)
            .take(SESSIONS_VISIBLE)
            .enumerate()
        {
            let top = first + visible as f32 * self.px(MIX_ROW);
            let hit = rounded(
                gfx,
                width,
                self.px(MIX_ROW) - self.px(2.0),
                self.px(9.0),
                self.palette.hover,
                None,
            )?;
            hit.SetOffset(Vector3::new(self.px(PAD), top, 0.0))?;
            hit.SetIsVisible(false)?;
            self.mixer_layer.Children()?.InsertAtTop(&hit)?;

            let side = (20.0 * self.scale).round();
            if let Some(brush) = self.icon_for(gfx, &session.exe) {
                let picture = gfx.compositor.CreateSpriteVisual()?;
                picture.SetSize(Vector2::new(side, side))?;
                picture.SetOffset(Vector3::new(
                    self.px(PAD) + self.px(5.0),
                    top + ((self.px(MIX_ROW) - side) / 2.0).round(),
                    0.0,
                ))?;
                picture.SetBrush(&brush)?;
                self.mixer_layer.Children()?.InsertAtTop(&picture)?;
            }

            let label = gfx.text_brush_fitted(
                &session.name,
                self.scale,
                LABEL,
                false,
                self.palette.ink,
                bar_span,
            )?;
            let name = sprite(gfx, &label)?;
            name.SetOffset(Vector3::new(bar_left, top + self.px(5.0), 0.0))?;
            self.mixer_layer.Children()?.InsertAtTop(&name)?;

            let track = rounded(
                gfx,
                bar_span,
                self.px(MIX_BAR),
                self.px(MIX_BAR / 2.0),
                self.palette.track,
                None,
            )?;
            track.SetOffset(Vector3::new(bar_left, top + self.px(MIX_TRACK_TOP), 0.0))?;
            self.mixer_layer.Children()?.InsertAtTop(&track)?;

            let (bar, bar_geometry, knob) = self.mix_bar(bar_span, session)?;
            bar.SetOffset(Vector3::new(bar_left, top + self.px(MIX_TRACK_TOP), 0.0))?;
            self.mixer_layer.Children()?.InsertAtTop(&bar)?;
            let knob_y = top
                + self.px(MIX_TRACK_TOP)
                + (self.px(MIX_BAR) - self.px(MIX_KNOB_H)) / 2.0;
            let knob_travel = (bar_span - self.px(MIX_KNOB_W)).max(0.0);
            knob.SetOffset(Vector3::new(
                bar_left
                    + ((bar_span * session.volume).round() - self.px(MIX_KNOB_W) / 2.0)
                        .clamp(0.0, knob_travel),
                knob_y,
                0.0,
            ))?;
            self.mixer_layer.Children()?.InsertAtTop(&knob)?;

            let glyph = if session.muted {
                '\u{E74F}'
            } else {
                '\u{E995}'
            };
            let mute_label = gfx.glyph_brush(&[(glyph, 1.0)], self.scale, self.palette.ink)?;
            let mute = sprite(gfx, &mute_label)?;
            mute.SetOffset(Vector3::new(
                (self.width - self.px(PAD) - mute_label.width - self.px(4.0)).round(),
                top + ((self.px(MIX_ROW) - mute_label.height) / 2.0).round(),
                0.0,
            ))?;
            if session.muted {
                mute.SetOpacity(0.55)?;
            }
            // The layer holds it; no field needed.
            self.mixer_layer.Children()?.InsertAtTop(&mute)?;

            self.session_rows.push(SessionRow {
                key: session.key.clone(),
                muted: session.muted,
                hit,
                bar,
                bar_geometry,
                knob,
                knob_y,
                _name: label,
                _icon: None,
            });
        }

        // What is hidden, and a way to see it.
        let rows_end = first + self.session_rows.len() as f32 * self.px(MIX_ROW);
        let caption = if self.all_sessions {
            strings::text().mixer_playing.to_owned()
        } else {
            let hidden = self
                .sessions
                .iter()
                .filter(|session| !self.shows(session))
                .count();
            if hidden > 0 {
                format!("{}  +{hidden}", strings::text().mixer_all)
            } else {
                strings::text().mixer_all.to_owned()
            }
        };
        let toggle = gfx.text_brush_sized(&caption, self.scale, CAPTION, false, self.palette.ink)?;
        let toggle_visual = sprite(gfx, &toggle)?;
        toggle_visual.SetOffset(Vector3::new(
            self.px(PAD) + self.px(2.0),
            rows_end + self.px((TOGGLE_ROW - 15.0) / 2.0),
            0.0,
        ))?;
        self.mixer_layer.Children()?.InsertAtTop(&toggle_visual)?;
        self._toggle_label = Some(toggle);

        // Rows below the fold: say so, otherwise a wheel is the only hint.
        let hidden_below = shown
            .len()
            .saturating_sub(self.mixer_scroll + self.session_rows.len());
        if hidden_below > 0 {
            let more = strings::text()
                .mixer_more
                .replace("{}", &hidden_below.to_string());
            let label = gfx.text_brush_sized(&more, self.scale, MICRO, false, self.palette.ink)?;
            let visual = sprite(gfx, &label)?;
            visual.SetOffset(Vector3::new(
                (self.width - self.px(PAD) - self.px(2.0) - label.width).round(),
                rows_end + self.px((TOGGLE_ROW - 15.0) / 2.0),
                0.0,
            ))?;
            let _ = visual.SetOpacity(0.55);
            self.mixer_layer.Children()?.InsertAtTop(&visual)?;
        }
        Ok(())
    }

    /// A bar filled to the session's level. The geometry is handed back so a
    /// drag can resize it without rebuilding the row.
    fn mix_bar(
        &self,
        span: f32,
        session: &Session,
    ) -> Result<(
        ShapeVisual,
        CompositionRoundedRectangleGeometry,
        ShapeVisual,
    )> {
        let c = &self.compositor;
        let width = (span * session.volume).max(0.0).round();
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(Vector2::new(width, self.px(MIX_BAR)))?;
        geometry.SetCornerRadius(Vector2::new(self.px(MIX_BAR / 2.0), self.px(MIX_BAR / 2.0)))?;
        let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
        // v5: the mixer uses the very same white fill / grey rail / white
        // pill as the main bar, only smaller. The cyan line and round dot were
        // a second, unrelated slider language.
        let fill = if session.muted {
            if self.palette.light {
                rgba(255, 255, 255, 160)
            } else {
                rgba(255, 255, 255, 120)
            }
        } else {
            self.palette.fill
        };
        shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
        let visual = c.CreateShapeVisual()?;
        visual.Shapes()?.Append(&shape)?;
        visual.SetSize(Vector2::new(width, self.px(MIX_BAR)))?;

        let knob_w = self.px(MIX_KNOB_W);
        let knob_h = self.px(MIX_KNOB_H);
        let knob_geometry = c.CreateRoundedRectangleGeometry()?;
        knob_geometry.SetSize(Vector2::new(knob_w, knob_h))?;
        knob_geometry.SetCornerRadius(Vector2::new(knob_h / 2.0, knob_h / 2.0))?;
        let knob_shape = c.CreateSpriteShapeWithGeometry(&knob_geometry)?;
        knob_shape.SetFillBrush(&c.CreateColorBrushWithColor(self.palette.knob)?)?;
        let knob = c.CreateShapeVisual()?;
        knob.SetSize(Vector2::new(knob_w, knob_h))?;
        knob.Shapes()?.Append(&knob_shape)?;
        Ok((visual, geometry, knob))
    }

    /// The app's icon, once. A missing icon is remembered too, so a path that
    /// cannot be resolved is not retried on every refresh.
    fn icon_for(&mut self, gfx: &Gfx, exe: &str) -> Option<CompositionSurfaceBrush> {
        let key = exe.to_ascii_lowercase();
        if let Some(cached) = self.icons.get(&key) {
            return cached.clone();
        }
        let side = (20.0 * self.scale).round().max(16.0) as u32;
        let brush = muelle_shell::icons::load_icon(exe, side)
            .ok()
            .and_then(|image| gfx.icon_brush(&image, side).ok());
        const MAX_ICON_CACHE: usize = 64;
        if self.icons.len() >= MAX_ICON_CACHE {
            self.icons.clear();
        }
        self.icons.insert(key, brush.clone());
        brush
    }

    /// Re-reads the sessions. Only on demand: enumerating is a COM walk.
    /// Keeps the current scroll position; `build_mixer` clamps it if rows
    /// disappeared, so muting an app no longer jumps the list back to the top.
    fn refresh_sessions(&mut self, gfx: &Gfx) -> Result<()> {
        self.sessions = audio_sessions::sessions();
        self.build_mixer(gfx)
    }

    /// Lightweight visible-only session refresh: rebuilds the mixer visuals
    /// only when the session list or active/volume/mute state actually changed.
    fn refresh_sessions_if_changed(&mut self, gfx: &Gfx) -> Result<()> {
        if self.closing || !self.on_screen() || self.dragging_session.is_some() {
            return Ok(());
        }
        let next = audio_sessions::sessions();
        if !sessions_changed(&self.sessions, &next) {
            return Ok(());
        }
        self.sessions = next;
        self.build_mixer(gfx)?;
        self.relayout()
    }

    /// Mutes or unmutes one row.
    fn toggle_session_mute(&mut self, gfx: &Gfx, visible: usize) -> Result<()> {
        let Some(row) = self.session_rows.get(visible) else {
            return Ok(());
        };
        let (key, muted) = (row.key.clone(), row.muted);
        if audio_sessions::set_mute(&key, !muted) {
            self.refresh_sessions(gfx)?;
            self.relayout()?;
            self.stay();
        }
        Ok(())
    }

    /// Follows the pointer along one row's bar.
    fn drag_session_to(&mut self, x: f32) {
        let Some(visible) = self.dragging_session else {
            return;
        };
        let bar_left = self.px(PAD) + self.px(MIX_INSET_LEFT);
        let span =
            (self.width - 2.0 * self.px(PAD) - self.px(MIX_INSET_LEFT) - self.px(MIX_INSET_RIGHT))
                .max(1.0);
        let level = ((x - bar_left) / span).clamp(0.0, 1.0);
        let bar_height = self.px(MIX_BAR);
        let knob_w = self.px(MIX_KNOB_W);
        let Some(row) = self.session_rows.get_mut(visible) else {
            return;
        };
        let key = row.key.clone();
        if audio_sessions::set_volume(&key, level) {
            let width = (span * level).max(0.0);
            let _ = row.bar_geometry.SetSize(Vector2::new(width, bar_height));
            let _ = row.bar.SetSize(Vector2::new(width, bar_height));
            let _ = row.knob.SetOffset(Vector3::new(
                bar_left + (width - knob_w / 2.0).clamp(0.0, (span - knob_w).max(0.0)),
                row.knob_y,
                0.0,
            ));
            row.muted = false;
            // Keep the snapshot in step with the bar: scrolling rebuilds the
            // mixer from `self.sessions`, and a stale level made the bar snap
            // back to its pre-drag value.
            if let Some(session) = self.sessions.iter_mut().find(|session| session.key == key) {
                session.volume = level;
                session.muted = false;
            }
        }
    }

    /// Wheel over the card: the open device list scrolls, otherwise the mixer.
    fn scroll(&mut self, gfx: &Gfx, delta: i32) -> Result<()> {
        if self.expanded && self.devices.len() > DEVICES_VISIBLE {
            let max = (self.devices.len() - DEVICES_VISIBLE) as i32;
            let next = (self.device_scroll as i32 + delta).clamp(0, max) as usize;
            if next != self.device_scroll {
                self.device_scroll = next;
                self.build_rows(gfx)?;
            }
            return Ok(());
        }
        let shown = self.shown_sessions().len();
        if shown > SESSIONS_VISIBLE {
            let max = (shown - SESSIONS_VISIBLE) as i32;
            let next = (self.mixer_scroll as i32 + delta).clamp(0, max) as usize;
            if next != self.mixer_scroll {
                self.mixer_scroll = next;
                self.build_mixer(gfx)?;
            }
        }
        Ok(())
    }

    /// Re-reads the outputs and rebuilds the list rows. Cheap (a COM
    /// enumeration over a handful of devices) and only on demand.
    fn refresh_devices(&mut self, gfx: &Gfx) -> Result<()> {
        self.devices = audio_devices::outputs();
        let name = self
            .devices
            .iter()
            .find(|device| device.default)
            .map(|device| device.name.clone())
            .unwrap_or_else(|| strings::text().volume.to_owned());
        let label = gfx.text_brush_fitted(
            &name,
            self.scale,
            LABEL,
            false,
            self.palette.ink,
            self.width - 2.0 * self.px(PAD) - self.px(32.0),
        )?;
        self.device_text
            .SetSize(Vector2::new(label.width, label.height))?;
        self.device_text.SetBrush(&label.brush)?;
        self._device_label = Some(label);
        self.build_rows(gfx)
    }

    fn build_rows(&mut self, gfx: &Gfx) -> Result<()> {
        self.devices_layer.Children()?.RemoveAll()?;
        self.rows.clear();
        let width = self.width - 2.0 * self.px(PAD);
        let listed: Vec<(String, bool)> = self
            .devices
            .iter()
            .map(|device| (device.name.clone(), device.default))
            .collect();
        for (index, (name, current)) in listed
            .into_iter()
            .skip(self.device_scroll)
            .take(DEVICES_VISIBLE)
            .enumerate()
        {
            let hit = rounded(
                gfx,
                width,
                self.px(LIST_ROW) - self.px(4.0),
                self.px(8.0),
                self.palette.hover,
                None,
            )?;
            hit.SetOffset(Vector3::new(
                self.px(PAD),
                index as f32 * self.px(LIST_ROW) + self.px(2.0),
                0.0,
            ))?;
            hit.SetIsVisible(false)?;
            self.devices_layer.Children()?.InsertAtTop(&hit)?;
            let label = gfx.text_brush_fitted(
                &name,
                self.scale,
                LABEL,
                false,
                self.palette.ink,
                width - self.px(40.0),
            )?;
            let text = sprite(gfx, &label)?;
            text.SetOffset(Vector3::new(
                self.px(PAD) + self.px(12.0),
                index as f32 * self.px(LIST_ROW) + self.px(9.0),
                0.0,
            ))?;
            self.devices_layer.Children()?.InsertAtTop(&text)?;
            let check = gfx.glyph_brush(&[('\u{E73E}', 1.0)], self.scale, self.palette.ink)?;
            let visual = sprite(gfx, &check)?;
            visual.SetOffset(Vector3::new(
                self.px(PAD) + width - check.width - self.px(12.0),
                index as f32 * self.px(LIST_ROW) + self.px(9.0),
                0.0,
            ))?;
            visual.SetIsVisible(current)?;
            self.devices_layer.Children()?.InsertAtTop(&visual)?;
            self.rows.push(DeviceRow { hit, _label: label });
        }
        self.devices_layer.SetSize(Vector2::new(
            self.width,
            self.rows.len() as f32 * self.px(LIST_ROW),
        ))?;
        Ok(())
    }

    /// Swaps the chevron for the list's state, so the row says what a click
    /// will do.
    fn set_chevron(&mut self, gfx: &Gfx, open: bool) -> Result<()> {
        // The glyph is a font render and a surface upload. The card asks for it
        // on every volume tick, which is once per drag pixel.
        if self.chevron_shown == Some(open) {
            return Ok(());
        }
        let glyph = if open { '\u{E70E}' } else { '\u{E70D}' };
        let chevron = gfx.glyph_brush(&[(glyph, 1.0)], self.scale, self.palette.ink)?;
        self.device_chevron.SetBrush(&chevron.brush)?;
        self.device_chevron
            .SetSize(Vector2::new(chevron.width, chevron.height))?;
        self.chevron_shown = Some(open);
        Ok(())
    }

    fn toggle_list(&mut self, gfx: &Gfx) -> Result<()> {
        self.expanded = !self.expanded;
        self.hover = None;
        self.device_scroll = 0;
        if self.expanded {
            self.refresh_devices(gfx)?;
        }
        self.set_chevron(gfx, self.expanded)?;
        self.relayout()?;
        self.stay();
        Ok(())
    }

    /// Points Windows at another output. `IPolicyConfig` is undocumented, so a
    /// refusal is expected sometimes: the card then opens the sound settings
    /// page, where the same switch can be made.
    fn choose_device(&mut self, gfx: &Gfx, index: usize) -> Result<()> {
        let Some(device) = self.devices.get(index).cloned() else {
            return Ok(());
        };
        if !device.default && !audio_devices::set_default(&device.id) {
            open_sound_settings();
        }
        self.expanded = false;
        self.set_chevron(gfx, false)?;
        self.refresh_devices(gfx)?;
        self.refresh_sessions(gfx)?;
        self.relayout()?;
        self.stay();
        self.show(gfx)
    }

    /// Redraws the big number (or the word "静音"). Only a changed text is
    /// rebuilt: a DirectWrite layout plus a surface upload is the one part of a
    /// volume tick that cannot be made free, so the same percentage never pays
    /// for it twice.
    fn set_value(&mut self, gfx: &Gfx, level: f32, muted: bool) -> Result<()> {
        let ink = self.palette.ink;
        let percent = (level * 100.0).round() as u32;
        let value_text = if muted {
            strings::text().muted.to_owned()
        } else {
            percent.to_string()
        };
        if self.value_shown == value_text {
            return Ok(());
        }
        let value = gfx.text_brush_sized(&value_text, self.scale, NUMBER, true, ink)?;
        self.volume_value
            .SetSize(Vector2::new(value.width, value.height))?;
        self.volume_value.SetBrush(&value.brush)?;
        self.volume_value.SetOffset(Vector3::new(
            (self.width - self.px(PAD) - value.width).round(),
            self.px(GLYPH_TOP - 4.0),
            0.0,
        ))?;
        self._volume_value_label = Some(value);
        self.value_shown = value_text;
        Ok(())
    }

    fn volume_changed(&mut self, gfx: &Gfx, force_sessions: bool) -> Result<()> {
        // While the thumb is down the pointer owns the level: `drag_to` has
        // already moved the bar and the number, and reading anything back here
        // would cost three cross-process calls to learn what the pointer just
        // said. A drag only reaches this on the idle commit.
        if self.dragging {
            let (level, muted) = (self.volume, self.muted);
            return self.set_value(gfx, level, muted);
        }
        let Some((level, muted)) = self._audio.as_mut().and_then(AudioWatch::level) else {
            return Ok(());
        };
        self.volume = level;
        self.muted = muted;
        self.set_value(gfx, level, muted)?;
        self.set_bar()?;
        self.set_chevron(gfx, self.expanded)?;
        if self.devices.iter().all(|device| !device.default) {
            self.refresh_devices(gfx)?;
        }
        // Always refresh per-app sessions when the card is opening, re-opening
        // during a fade-out, or explicitly poked from the menu bar — never let
        // a newly-playing app like NetEase Cloud Music stay missing.
        if force_sessions || self.closing || !self.on_screen() || self.clock.value() <= 0.05 {
            self.refresh_sessions(gfx)?;
        }
        self.relayout()?;
        // A surface that is already dragging this same level (the control
        // centre's own slider) owns it: the card must not slide in under the
        // pointer, and one that is already up belongs to an older gesture and
        // is in the way — take it down rather than merely not raising it.
        if suppressed() {
            if self.clock.opening() {
                self.hide()?;
            }
            return Ok(());
        }
        self.show(gfx)
    }

    /// Re-reads output endpoints and per-app sessions silently when an audio
    /// device is added, removed, or changes state; updates the card layout if
    /// it is open.
    fn devices_changed(&mut self, gfx: &Gfx) -> Result<()> {
        self.refresh_devices(gfx)?;
        if let Some((level, muted)) = self._audio.as_mut().and_then(AudioWatch::level) {
            self.volume = level;
            self.muted = muted;
            self.set_value(gfx, level, muted)?;
            self.set_bar()?;
        }
        self.refresh_sessions(gfx)?;
        self.relayout()
    }

    /// Tears down all visible DComp layers and hides the HUD window cleanly so
    /// `HostBackdropBrush` / semi-transparent visuals never leave a ghost plate
    /// on screen after dismissal.
    fn finish_hide(&mut self) -> Result<()> {
        self.root.SetOpacity(0.0)?;
        self.card.SetIsVisible(false)?;
        self.devices_layer.SetIsVisible(false)?;
        self.mixer_layer.SetIsVisible(false)?;
        if let Some(plate) = &self.plate {
            plate.SetIsVisible(false)?;
        }
        // SAFETY: Timers and window are ours.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            let _ = KillTimer(Some(self.hwnd), SESSION_TIMER);
            let _ = KillTimer(Some(self.hwnd), HIDE_TIMER);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.watching = false;
        self.closing = false;
        Ok(())
    }

    fn animate(&mut self) -> Result<()> {
        let now = Instant::now();
        // A drag that has stopped moving is a level the user has chosen: hand
        // it to the endpoint now, so the speakers catch up while the button is
        // still down instead of waiting for the release.
        if self.dragging
            && self.pending_level.is_some()
            && (now - self.moved_at).as_millis() >= 140
        {
            self.commit_level();
        }
        let value = self.clock.advance();
        if self.closing && value < GHOST_OPACITY {
            // Drop opacity to 0 and hide every backdrop/content layer *before*
            // hiding the Win32 window so no frosted ghost frame ever lingers.
            return self.finish_hide();
        }
        self.root.SetOpacity(value)?;
        self.root.SetOffset(Vector3::new(
            0.0,
            ((1.0 - value) * -8.0 * self.scale).round(),
            0.0,
        ))?;
        if self.clock.settled() {
            if self.closing {
                return self.finish_hide();
            } else {
                // Fully up: nothing to animate, but a click elsewhere still
                // has to close the card, so the timer drops to a slow tick.
                if !self.watching {
                    self.watching = true;
                    // SAFETY: Timer on our own window.
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
                        SetTimer(Some(self.hwnd), ANIM_TIMER, WATCH_MS, None);
                    }
                }
                self.watch_outside_click()?;
            }
        }
        Ok(())
    }

    /// What a press at this point means. Everything is measured in logical
    /// pixels, so the zones hold at any DPI.
    fn press(&mut self, gfx: &Gfx, x: f32, y: f32) {
        let lx = x / self.scale;
        let ly = y / self.scale;
        let list_top = self.list_top();
        if self.expanded && ly >= list_top {
            let visible = ((ly - list_top) / LIST_ROW) as usize;
            let index = self.device_scroll + visible;
            if visible < self.rows.len() && index < self.devices.len() {
                let _ = self.choose_device(gfx, index);
                return;
            }
        }
        if !self.session_rows.is_empty() {
            let top = self.mixer_top() + LIST_PAD;
            let bottom = top + self.session_rows.len() as f32 * MIX_ROW;
            if ly >= top && ly < bottom {
                let visible = ((ly - top) / MIX_ROW) as usize;
                if visible < self.session_rows.len() {
                    let row_top = top + visible as f32 * MIX_ROW;
                    if lx >= WIDTH - PAD - 22.0 {
                        // The glyph on the right is the mute button.
                        let _ = self.toggle_session_mute(gfx, visible);
                    } else if lx >= PAD + MIX_INSET_LEFT && ly - row_top >= 20.0 {
                        // Only the rail band starts a drag, not the name.
                        self.dragging_session = Some(visible);
                        self.drag_session_to(x);
                        self.stay();
                    }
                    return;
                }
            }
            if ly >= bottom && ly < bottom + TOGGLE_ROW {
                self.all_sessions = !self.all_sessions;
                self.mixer_scroll = 0;
                let _ = self.build_mixer(gfx);
                let _ = self.relayout();
                self.stay();
                return;
            }
        }
        if ly >= DEVICE_TOP && ly < DEVICE_TOP + DEVICE_ROW {
            if self.devices.is_empty() {
                open_sound_settings();
            } else {
                let _ = self.toggle_list(gfx);
            }
            return;
        }
        if lx < PAD + 34.0 && ly < GLYPH_TOP + 30.0 {
            if let Some((level, muted)) = self._audio.as_mut().and_then(AudioWatch::toggle_mute) {
                self.volume = level;
                self.muted = muted;
                let _ = self.set_bar();
                self.stay();
            }
            return;
        }
        if ly >= BAR_TOP - 12.0 && ly <= BAR_TOP + BAR_HEIGHT + 10.0 {
            self.dragging = true;
            self.pending_level = None;
            let _ = self.drag_to(gfx, x);
        }
    }

    /// Moves the thumb and the number to where the pointer is. Deliberately
    /// does not talk to the audio endpoint.
    ///
    /// Writing the level is one blocking call into the audio service, and it
    /// also broadcasts a change notification to every listener registered for
    /// the default endpoint — one of which is this card, which then posts
    /// itself a message that re-enters the same code. At pointer speed that is
    /// a queue of blocking calls and a queue of messages arriving faster than
    /// they are drained, and the thumb spends each move waiting on both. The
    /// mixer's rows do not have this cost: they write a *session*, which
    /// nothing listens to. That asymmetry is exactly why only this one slider
    /// stuttered.
    ///
    /// So the pointer is the source of truth while it is down. The endpoint is
    /// told once, when the pointer stops (`animate`) or the button comes up.
    fn drag_to(&mut self, gfx: &Gfx, x: f32) -> Result<()> {
        if !self.dragging {
            return Ok(());
        }
        let left = self.bar_left();
        let span = self.bar_span();
        let level = ((x - left) / span).clamp(0.0, 1.0);
        // A move that stays inside the same thousandth changes nothing on
        // screen, and rounding it there keeps the number's text in step.
        if (level - self.volume).abs() < 0.0005 && !self.muted {
            return Ok(());
        }
        self.volume = level;
        self.muted = false;
        self.pending_level = Some(level);
        self.moved_at = Instant::now();
        self.set_bar()?;
        self.set_value(gfx, level, false)
    }

    /// Hands the level the pointer has been holding to the endpoint, once.
    fn commit_level(&mut self) {
        let Some(level) = self.pending_level.take() else {
            return;
        };
        // `set_level` is the slow path — it looks the default endpoint up,
        // unmutes and reads the result back — but it runs once per gesture
        // instead of once per pixel, and the unmute is the reason it is here.
        let _ = self._audio.as_mut().and_then(|audio| audio.set_level(level, Some(false)));
        self.moved_at = Instant::now();
    }

    fn hover(&mut self, x: f32, y: f32) -> Result<()> {
        let ly = y / self.scale;
        let list_top = DEVICE_TOP + DEVICE_ROW + LIST_PAD;
        let row = if self.expanded && ly >= list_top {
            let index = ((ly - list_top) / LIST_ROW) as usize;
            (index < self.devices.len()).then_some(index)
        } else {
            None
        };
        if row != self.hover {
            self.hover = row;
            for (index, visual) in self.rows.iter().enumerate() {
                let _ = visual.hit.SetIsVisible(Some(index) == row);
            }
        }
        let on_device = ly >= DEVICE_TOP && ly < DEVICE_TOP + DEVICE_ROW;
        // One property write per move is one too many while a drag is running:
        // the row only changes when the pointer crosses it.
        if self.device_on != on_device {
            self.device_on = on_device;
            let _ = self.device_hit.SetIsVisible(on_device);
        }
        let _ = x;
        let mix_top = self.mixer_top() + LIST_PAD;
        let session = if !self.session_rows.is_empty() && ly >= mix_top {
            let visible = ((ly - mix_top) / MIX_ROW) as usize;
            (visible < self.session_rows.len()).then_some(visible)
        } else {
            None
        };
        if session != self.hover_session {
            self.hover_session = session;
            for (index, row) in self.session_rows.iter().enumerate() {
                let _ = row.hit.SetIsVisible(Some(index) == session);
            }
        }
        Ok(())
    }
}

impl Drop for Hud {
    fn drop(&mut self) {
        // SAFETY: Our own window, destroyed once. `restart` relies on this so
        // a theme change does not leave a hidden window behind.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn hud_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        STATUS_CHANGED => {
            // The dock's Gfx is needed to draw new text; borrow it here rather
            // than storing a second graphics device on this window.
            crate::app::with_gfx(|gfx| {
                HUD.with(|cell| {
                    if let Ok(mut hud) = cell.try_borrow_mut()
                        && let Some(hud) = hud.as_mut()
                    {
                        match w.0 {
                            1 => {
                                let _ = hud.devices_changed(gfx);
                            }
                            2 => {
                                let _ = hud.refresh_devices(gfx);
                                let _ = hud.volume_changed(gfx, true);
                            }
                            3 => {
                                let _ = hud.volume_changed(gfx, true);
                            }
                            _ => {
                                let _ = hud.volume_changed(gfx, false);
                            }
                        }
                    }
                });
            });
        }
        WM_TIMER if w.0 == SESSION_TIMER => {
            crate::app::with_gfx(|gfx| {
                HUD.with(|cell| {
                    if let Ok(mut hud) = cell.try_borrow_mut()
                        && let Some(hud) = hud.as_mut()
                    {
                        let _ = hud.refresh_sessions_if_changed(gfx);
                    }
                });
            });
        }
        WM_TIMER if w.0 == HIDE_TIMER => {
            // SAFETY: Timer on this window.
            unsafe {
                let _ = KillTimer(Some(hwnd), HIDE_TIMER);
            }
            HUD.with(|cell| {
                if let Ok(mut hud) = cell.try_borrow_mut()
                    && let Some(hud) = hud.as_mut()
                {
                    if hud.dragging || (hud.expanded && hud.inside) {
                        // Keep the card alive while the pointer is down or the
                        // list is open and being looked at.
                        hud.stay();
                    } else {
                        // Walking away closes the list, so the card does not
                        // stay on screen for ever.
                        if hud.expanded {
                            hud.expanded = false;
                            let _ = hud.relayout();
                        }
                        let _ = hud.hide();
                    }
                }
            });
        }
        WM_LBUTTONDOWN => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            crate::app::with_gfx(|gfx| {
                HUD.with(|cell| {
                    if let Ok(mut hud) = cell.try_borrow_mut()
                        && let Some(hud) = hud.as_mut()
                    {
                        hud.press(gfx, x, y);
                        if hud.dragging || hud.dragging_session.is_some() {
                            // SAFETY: Captures the pointer for this window
                            // while the button is down; released on mouse-up.
                            // A mixer row needs it as much as the main bar:
                            // without capture the mouse-up landed in whatever
                            // window the pointer was over, the row stayed
                            // "dragging" and kept following the mouse.
                            unsafe {
                                let _ = SetCapture(hwnd);
                            }
                        }
                    }
                });
            });
        }
        WM_MOUSEMOVE => {
            let x = (l.0 & 0xFFFF) as i16 as f32;
            let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
            HUD.with(|cell| {
                if let Ok(mut hud) = cell.try_borrow_mut()
                    && let Some(hud) = hud.as_mut()
                {
                    if !hud.inside {
                        hud.inside = true;
                        // SAFETY: Asks to be told when the pointer leaves.
                        unsafe {
                            let mut track = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&raw mut track);
                        }
                    }
                    // A release that happened outside the window leaves the
                    // drag armed; the physical button is the truth. Whatever
                    // level the pointer had reached is still the level the
                    // user chose, so it is written before the drag is dropped.
                    if (hud.dragging || hud.dragging_session.is_some()) && !left_button_down() {
                        hud.commit_level();
                        hud.dragging = false;
                        hud.dragging_session = None;
                    }
                    let _ = hud.hover(x, y);
                    if hud.dragging {
                        crate::app::with_gfx(|gfx| {
                            let _ = hud.drag_to(gfx, x);
                        });
                    }
                    hud.drag_session_to(x);
                }
            });
        }
        WM_MOUSELEAVE => {
            HUD.with(|cell| {
                if let Ok(mut hud) = cell.try_borrow_mut()
                    && let Some(hud) = hud.as_mut()
                {
                    hud.inside = false;
                    hud.hover = None;
                    for row in &hud.rows {
                        let _ = row.hit.SetIsVisible(false);
                    }
                    let _ = hud.device_hit.SetIsVisible(false);
                }
            });
        }
        WM_LBUTTONUP => {
            let mut rebuild_mixer = false;
            HUD.with(|cell| {
                if let Ok(mut hud) = cell.try_borrow_mut()
                    && let Some(hud) = hud.as_mut()
                {
                    hud.dragging = false;
                    // The gesture ends where the pointer left the thumb: write
                    // that level now. Nothing was written on the way, so this
                    // is the only chance the endpoint gets.
                    hud.commit_level();
                    rebuild_mixer = hud.dragging_session.take().is_some();
                }
            });
            if rebuild_mixer {
                // A drag can unmute the app; rebuild so the bar and the mute
                // glyph stop showing the pre-drag state.
                crate::app::with_gfx(|gfx| {
                    HUD.with(|cell| {
                        if let Ok(mut hud) = cell.try_borrow_mut()
                            && let Some(hud) = hud.as_mut()
                        {
                            let _ = hud.build_mixer(gfx);
                            let _ = hud.relayout();
                            hud.stay();
                        }
                    });
                });
            }
            // SAFETY: Balances the capture taken on mouse-down and restarts
            // the dismiss timer.
            unsafe {
                let _ = ReleaseCapture();
                SetTimer(Some(hwnd), HIDE_TIMER, HIDE_DELAY_MS, None);
            }
        }
        WM_MOUSEWHEEL => {
            let steps = ((w.0 >> 16) & 0xFFFF) as i16;
            crate::app::with_gfx(|gfx| {
                HUD.with(|cell| {
                    if let Ok(mut hud) = cell.try_borrow_mut()
                        && let Some(hud) = hud.as_mut()
                    {
                        let _ = hud.scroll(gfx, if steps > 0 { -1 } else { 1 });
                    }
                });
            });
        }
        WM_TIMER if w.0 == ANIM_TIMER => {
            HUD.with(|cell| {
                if let Ok(mut hud) = cell.try_borrow_mut()
                    && let Some(hud) = hud.as_mut()
                {
                    let _ = hud.animate();
                }
            });
        }
        WM_CLOSE => {
            // Esc, and every other dismiss, goes out the same door as the
            // timer: the card fades, drops its glass and tells the bar that
            // the speaker is no longer selected. Hiding the window on the spot
            // is what left the bar's chip and the window's shadow behind.
            crate::hud::dismiss();
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

/// The sound settings page: where switching still works if the private
/// interface Windows uses is ever taken away. Launched off the UI thread via
/// `launcher::open` (with `SEE_MASK_FLAG_NO_UI` + `mmsys.cpl` fallback) so a
/// broken `ms-settings:` handler can never freeze the dock with a modal dialog.
fn open_sound_settings() {
    std::thread::spawn(|| {
        let _ = muelle_shell::launcher::open("ms-settings:sound");
    });
}

fn sprite(gfx: &Gfx, label: &LabelBrush) -> Result<SpriteVisual> {
    let visual = gfx.compositor.CreateSpriteVisual()?;
    visual.SetSize(Vector2::new(label.width, label.height))?;
    visual.SetBrush(&label.brush)?;
    Ok(visual)
}

/// Whether two per-app audio session snapshots differ enough to warrant
/// rebuilding the mixer UI.
fn sessions_changed(prev: &[Session], next: &[Session]) -> bool {
    if prev.len() != next.len() {
        return true;
    }
    prev.iter().zip(next.iter()).any(|(a, b)| {
        a.key != b.key
            || a.name != b.name
            || a.active != b.active
            || a.muted != b.muted
            || (a.volume - b.volume).abs() > 0.01
    })
}

/// Whether the main mouse button is down right now. Passive read: the state is
/// inspected, never consumed and never synthesized. It is also what tells the
/// mixer that a drag is over: the HUD is told about releases through its own
/// messages, and one that lands in another window never arrives.
fn left_button_down() -> bool {
    // SAFETY: A query of the current button state; no window handles involved.
    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16) & 0x8000 != 0 }
}

fn rounded(
    gfx: &Gfx,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<ShapeVisual> {
    let c = &gfx.compositor;
    let geometry = c.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2::new(width, height))?;
    geometry.SetCornerRadius(Vector2::new(radius, radius))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(color) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(color)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.Shapes()?.Append(&shape)?;
    visual.SetSize(Vector2::new(width, height))?;
    Ok(visual)
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session(key: &str, name: &str, active: bool, volume: f32, muted: bool) -> Session {
        Session {
            key: key.to_owned(),
            name: name.to_owned(),
            exe: format!("C:\\Apps\\{key}.exe"),
            active,
            volume,
            muted,
        }
    }

    #[test]
    fn sessions_changed_detects_newly_active_player() {
        let before = vec![
            sample_session("wallpaper", "Wallpaper Engine", true, 1.0, false),
            sample_session("cloudmusic", "网易云音乐", false, 0.8, false),
        ];
        let after_same = before.clone();
        assert!(!sessions_changed(&before, &after_same));

        let after_playing = vec![
            sample_session("wallpaper", "Wallpaper Engine", true, 1.0, false),
            sample_session("cloudmusic", "网易云音乐", true, 0.8, false),
        ];
        assert!(sessions_changed(&before, &after_playing));
    }

    #[test]
    fn sessions_changed_detects_added_or_muted_session() {
        let before = vec![sample_session("wallpaper", "Wallpaper Engine", true, 1.0, false)];
        let added = vec![
            sample_session("wallpaper", "Wallpaper Engine", true, 1.0, false),
            sample_session("cloudmusic", "网易云音乐", true, 0.7, false),
        ];
        assert!(sessions_changed(&before, &added));

        let muted = vec![sample_session("wallpaper", "Wallpaper Engine", true, 1.0, true)];
        assert!(sessions_changed(&before, &muted));
    }
}
