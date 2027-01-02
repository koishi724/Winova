//! The control centre: the panel under the menu bar's status items.
//!
//! There is no back plate, and no translucent frame either: the window itself
//! is shaped to the union of the modules' rounded rectangles (see
//! [`Center::set_region`]). A host backdrop is painted per window, so a
//! rectangular window can only ever blur the whole rectangle — the gaps came
//! out as an untinted fog and tinting them just made an obvious plate. Shaped
//! to the cards, the blur exists exactly where a card is and the gaps show the
//! desktop as it is.
//!
//! Data comes from where Windows keeps it: radios and the network list from
//! `muelle_shell::radios`, the panel's brightness from its own driver IOCTLs,
//! volume from the endpoint callback, media from the same SMTC watch the HUD
//! uses. The radios are read on a worker because that call blocks; everything
//! else here answers in under a millisecond.
//!
//! Nothing polls: the card is event-driven, and the one timer that runs while
//! it is open exists to notice a click outside it.

use crate::type_scale::{CAPTION, LABEL, MICRO};
use std::{
    cell::RefCell,
    mem::size_of,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use anyhow::Result;
use muelle_canvas::Weight;
use muelle_ui::SHEET_RADIUS;

use crate::panel_clock::PanelClock;
use muelle_shell::{
    bluetooth_battery::{self, BluetoothDevice, DeviceKind},
    brightness::Display,
    launcher,
    radios::{self, Networks, RadioPower, Radios},
    status::AudioWatch,
    system::primary_monitor,
};
use windows::{
    Devices::Radios::RadioKind,
    UI::{
        Color,
        Composition::{
            CompositionRoundedRectangleGeometry, CompositionSurfaceBrush, Compositor,
            ContainerVisual, Desktop::DesktopWindowTarget, ShapeVisual, SpriteVisual,
            VisualCollection,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW, Registry::*, WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_LBUTTON},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowRect,
                HWND_TOPMOST, IDC_ARROW, IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW,
                SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetTimer,
                SetWindowPos, ShowWindow, WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
                WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, KillTimer,
            },
        },
    },
    core::{Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    app,
    backdrop,
    gfx::{Gfx, Ink, LabelBrush},
    media::{self, Track},
    scene::Theme,
    symbols as symbol,
    window_frame,
};

/// Logical pixels, from the v5 design, narrowed once: the card keeps half the
/// screen's height, so the only way to stop every control from looking blown
/// up is to give the same height less width.
const WIDTH: f32 = 300.0;
const COLUMN: f32 = 145.0;
const GAP: f32 = 10.0;
const MEDIA_ROW: f32 = 131.0;
const WIFI_H: f32 = 62.0;
/// The two round buttons beside the Wi-Fi capsule: 56 px, 33 apart.
const ROUND: f32 = 56.0;
const ROUND_GAP: f32 = 33.0;
const FOCUS_H: f32 = 52.0;
const SQUARE_W: f32 = 67.5;
const SLIDER_H: f32 = 64.0;
const RAIL_H: f32 = 6.0;
const KNOB_W: f32 = 26.0;
const KNOB_H: f32 = 15.0;
const ADJUST_W: f32 = 108.0;
const ADJUST_H: f32 = 26.0;
/// Gap between the menu bar and the top of the card.
const TOP_GAP: f32 = 6.0;
const MARGIN: f32 = 8.0;
/// How much of the screen's height the card aims to fill. The card is taller
/// than it is wide, so this lands at roughly half the visible area.
const PANEL_SHARE: f32 = 0.46;
const SHOW_MS: u32 = 16;
/// How often the open card checks whether the pointer has been pressed
/// outside it. Nothing else runs while it sits there.
const WATCH_MS: u32 = 55;
const ANIM_TIMER: usize = 1;
const WATCH_TIMER: usize = 2;
/// Long-press threshold on the Bluetooth round button to morph into the
/// macOS-style Bluetooth device detail sheet.
const BT_HOLD_TIMER: usize = 3;
const BT_HOLD_MS: u32 = 320;

const STATUS_CHANGED: u32 = 0x8000 + 71;
const MEDIA_CHANGED: u32 = 0x8000 + 72;
const PROBE_DONE: u32 = 0x8000 + 73;
/// Far from the menu bar's own ids; only this window sees them.
const CLOSE_ASKS: u32 = 0x8000 + 74;
/// The menu bar asked for the card to come or go.
const TOGGLE_ASKS: u32 = 0x8000 + 75;
const THEME_ASKS: u32 = 0x8000 + 76;
const BT_CHANGED: u32 = 0x8000 + 77;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The radios the control centre can switch, read on a worker.
static RADIOS: Mutex<Option<Radios>> = Mutex::new(None);
static PROBING: AtomicBool = AtomicBool::new(false);
/// bit 0: dark, bit 1: frosted. Written by the dock, read by this window.
static THEME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static FOCUS_ACTIVE: AtomicBool = AtomicBool::new(false);

/// True while Control Center's Focus / Do Not Disturb mode is toggled on.
pub fn focus_active() -> bool {
    FOCUS_ACTIVE.load(Ordering::Acquire)
}

/// Toggles Focus / DND from outside Control Center's window (e.g. Spotlight NL
/// action) and pushes the same Dynamic Island toast as the control tile.
pub fn toggle_focus_external() {
    let next = !focus_active();
    let _ = set_focus(next);
    FOCUS_ACTIVE.store(next, Ordering::Release);
    push_focus_toast(next);
}

fn push_focus_toast(next_focus: bool) {
    let (title, sub) = match crate::strings::language_code() {
        3 => (
            if next_focus { "专注模式已开启" } else { "专注模式已关闭" },
            if next_focus { "通知横幅已静音" } else { "已恢复通知提醒" },
        ),
        1 => (
            if next_focus { "Modo de concentración activado" } else { "Modo de concentración desactivado" },
            if next_focus { "Banners de notificación silenciados" } else { "Avisos de notificación restaurados" },
        ),
        _ => (
            if next_focus { "Focus mode on" } else { "Focus mode off" },
            if next_focus { "Notification banners muted" } else { "Notification alerts restored" },
        ),
    };
    crate::island::push_toast(winova_island_ipc::ToastKind::Focus, title, sub, 2200);
}

thread_local! {
    static CENTER: RefCell<Option<Center>> = const { RefCell::new(None) };
}

/// The accent the "on" state uses, from the design: the shell's own blue
/// rather than the Windows accent, which can be any hue including ones that
/// vanish under white glyphs.
const ACCENT_L: Color = rgb(47, 111, 179);
const ACCENT_D: Color = rgb(91, 158, 224);

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color { A: 255, R: r, G: g, B: b }
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { A: a, R: r, G: g, B: b }
}

/// Everything a module needs to know about the surface it is drawn on.
#[derive(Clone, Copy)]
struct Palette {
    light: bool,
    ink: Ink,
    accent: Color,
    /// Text under a label: the second line of Wi-Fi, the artist.
    sub: Color,
    /// The circle behind a module's glyph: a white plate when the state is
    /// on (the glyph takes the accent), a dim disc when it is off.
    dot_on: Color,
    dot_off: Color,
    hover: Color,
    rail: Color,
    fill: Color,
    knob: Color,
    rule: Color,
}

impl Palette {
    fn of(light: bool) -> Self {
        if light {
            Self {
                light,
                ink: Ink::Dark,
                accent: ACCENT_L,
                sub: rgba(86, 94, 104, 255),
                dot_on: rgb(255, 255, 255),
                dot_off: rgba(21, 24, 29, 26),
                hover: rgba(255, 255, 255, 77),
                rail: rgba(21, 24, 29, 44),
                fill: rgba(255, 255, 255, 247),
                knob: rgb(255, 255, 255),
                rule: rgba(21, 24, 29, 26),
            }
        } else {
            Self {
                light,
                ink: Ink::Light,
                accent: ACCENT_D,
                sub: rgba(170, 177, 186, 255),
                dot_on: rgba(255, 255, 255, 240),
                dot_off: rgba(255, 255, 255, 36),
                hover: rgba(255, 255, 255, 23),
                rail: rgba(255, 255, 255, 56),
                fill: rgba(255, 255, 255, 224),
                knob: rgb(255, 255, 255),
                rule: rgba(255, 255, 255, 26),
            }
        }
    }
}

/// What a click can land on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Id {
    Wifi,
    Bluetooth,
    Share,
    Focus,
    Mirror,
    TaskView,
    DarkMode,
    Calculator,
    Timer,
    Screenshot,
    Adjust,
    OpenAddSheet,
    ResetLayout,
    RemoveModule(usize),
    AddModule(usize),
    CloseAddSheet,
    MediaPrevious,
    MediaToggle,
    MediaNext,
    Brightness,
    Volume,
    Output,
    /// The radio switch at the top of the Wi-Fi panel.
    WifiSwitch,
    /// A network row with a saved profile, by index into `networks.list`.
    WifiJoin(usize),
    MoreNetworks,
    WifiSettings,
    /// Back header inside the Bluetooth detail sheet.
    BluetoothBack,
    /// The radio switch at the top of the Bluetooth detail sheet.
    BluetoothSwitch,
    /// Clicking a paired Bluetooth device row in the detail sheet.
    BluetoothDevice(usize),
    /// Footer links in the Bluetooth detail sheet.
    BluetoothSettings,
    PhoneSettings,
}

/// The two sliders, told apart when a drag is in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slider {
    Brightness,
    Volume,
}

/// A rectangle a click can land in, in logical pixels.
#[derive(Clone, Copy)]
struct Hit {
    rect: Rect,
    id: Id,
}

#[derive(Clone, Copy, Default)]
struct Rect {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    const fn new(left: f32, top: f32, width: f32, height: f32) -> Self {
        Self {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    fn at(self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    fn width(self) -> f32 {
        self.right - self.left
    }
}

/// Where every module sits, for the state the card is in.
///
/// The vertical rhythm is the design's: 10 between modules, 14 before a
/// slider, 14 before the four circles and 12 before the button. When the
/// machine has no brightness control the whole display module is left out and
/// everything below it moves up 74, which is why the card has two heights
/// instead of a gap.
#[derive(Clone, Copy)]
struct Layout {
    wifi: Rect,
    bluetooth: Rect,
    share: Rect,
    media: Rect,
    focus: Rect,
    mirror: Rect,
    task_view: Rect,
    brightness: Option<Rect>,
    volume: Rect,
    circles: [Rect; 4],
    adjust: Rect,
    height: f32,
}

impl Layout {
    fn new(brightness: bool) -> Self {
        let left = 0.0;
        let right = COLUMN + GAP;
        let wifi = Rect::new(left, 0.0, COLUMN, WIFI_H);
        let rounds = wifi.bottom + GAP;
        let bluetooth = Rect::new(left, rounds, ROUND, ROUND);
        let share = Rect::new(left + ROUND + ROUND_GAP, rounds, ROUND, ROUND);
        let media = Rect::new(right, 0.0, COLUMN, MEDIA_ROW);

        let tall = MEDIA_ROW + GAP;
        let focus = Rect::new(left, tall, COLUMN, FOCUS_H);
        let mirror = Rect::new(right, tall, SQUARE_W, FOCUS_H);
        let task_view = Rect::new(right + SQUARE_W + GAP, tall, SQUARE_W, FOCUS_H);

        let mut y = tall + FOCUS_H;
        let brightness_rect = brightness.then(|| {
            y += 14.0;
            let rect = Rect::new(left, y, WIDTH, SLIDER_H);
            y += SLIDER_H;
            rect
        });
        y += GAP;
        let volume = Rect::new(left, y, WIDTH, SLIDER_H);
        y += SLIDER_H + 14.0;

        // Four circles spread edge to edge, as the design spaces them.
        let step = (WIDTH - ROUND) / 3.0;
        let circles = [
            Rect::new(step * 0.0, y, ROUND, ROUND),
            Rect::new(step * 1.0, y, ROUND, ROUND),
            Rect::new(step * 2.0, y, ROUND, ROUND),
            Rect::new(step * 3.0, y, ROUND, ROUND),
        ];
        y += ROUND + 12.0;
        let adjust = Rect::new((WIDTH - ADJUST_W) / 2.0, y, ADJUST_W, ADJUST_H);
        y += ADJUST_H;

        Self {
            wifi,
            bluetooth,
            share,
            media,
            focus,
            mirror,
            task_view,
            brightness: brightness_rect,
            volume,
            circles,
            adjust,
            height: y,
        }
    }
}

/// The two states the Wi-Fi panel has: hidden, or covering the modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sheet {
    Closed,
    /// The gooey outline is growing; the panel itself is still fading in.
    Growing,
    Open,
    Closing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SheetKind {
    Wifi,
    Bluetooth,
}

struct Center {
    hwnd: HWND,
    /// Held for as long as the window exists: dropping the target unbinds the
    /// composition from the window and leaves it fully transparent.
    target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    /// The modules, faded out while the Wi-Fi panel covers them.
    modules: ContainerVisual,
    /// The gooey outline layer, above the modules and below the panel.
    goo: ContainerVisual,
    sheet: ContainerVisual,
    wifi_panel: Option<ContainerVisual>,
    /// The outline that grows out of the Wi-Fi capsule, and its geometry: one
    /// rounded rectangle whose size and radius follow the design's keyframes.
    goo_sprite: Option<ShapeVisual>,
    goo_geometry: Option<CompositionRoundedRectangleGeometry>,

    scale: f32,
    /// The DPI factor alone. `scale` is `dpi * zoom`, so distances that belong
    /// to the screen (the gap under the menu bar, the margin to its edge) must
    /// not grow with the card.
    dpi: f32,
    palette: Palette,
    glass: bool,
    /// The frosted switch the current modules were drawn with. `glass` is the
    /// live setting; comparing the two is what lets a transparency-only change
    /// rebuild the card.
    drawn_glass: bool,
    screen: RECT,
    width: f32,
    height: f32,
    /// True when Windows 11 native DWM `CreateHostBackdropBrush()` is active
    /// on this card window (live GPU blur, screenshot-visible, zero residue).
    host_backdrop: bool,
    /// Fallback picture of the desktop when native host backdrop is unavailable.
    shot: Option<backdrop::Glass>,
    /// Keeps each module's slice alive while it is on screen.
    _plate_brushes: std::cell::RefCell<Vec<CompositionSurfaceBrush>>,

    open: bool,
    clock: PanelClock,
    closing: bool,
    shown_at: Instant,
    animating: bool,
    sheet_state: Sheet,
    sheet_kind: SheetKind,
    sheet_progress: f32,
    /// When the current grow started, for the gooey outline's own timing.
    sheet_started: Option<Instant>,
    /// Long-press tracking on the Bluetooth round toggle.
    bt_hold_active: bool,
    bt_hold_opened: bool,
    /// Always-on Bluetooth device watcher (paired + connected + charging).
    bt_watch: Option<bluetooth_battery::Watch>,
    bt_devices: Vec<BluetoothDevice>,
    bt_seen_initialized: bool,
    bt_known_connected: std::collections::HashSet<String>,

    layout: Layout,
    config: crate::control_layout::ControlConfig,
    editing: bool,
    add_sheet_open: bool,
    hits: Vec<Hit>,
    /// Hits that only exist while the Wi-Fi panel is up.
    sheet_hits: Vec<Hit>,
    hovers: Vec<(Id, ShapeVisual)>,
    hover: Option<Id>,
    inside: bool,
    left_down: bool,

    radios: Radios,
    networks: Networks,
    focus: bool,
    dark: bool,
    display: Option<Display>,
    brightness_percent: u8,

    volume: f32,
    muted: bool,
    track: Option<Track>,
    art_token: u64,

    sliders: Vec<SliderVisual>,
    dragging: Option<Slider>,
    _audio: Option<AudioWatch>,
    media_watch: Option<media::Watch>,
    _labels: Vec<LabelBrush>,
}

/// One slider's moving parts: the rail is static, the fill and the knob move.
struct SliderVisual {
    which: Slider,
    fill_geometry: CompositionRoundedRectangleGeometry,
    fill: ShapeVisual,
    knob: ShapeVisual,
    /// Left edge of the rail and its length, in window pixels.
    left: f32,
    span: f32,
    top: f32,
}

impl Center {
    fn px(&self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }

    /// Screen distances: DPI only, never the card's own zoom.
    fn dpi_px(&self, logical: f32) -> f32 {
        (logical * self.dpi).round()
    }

    /// Whether the panel's window is on screen. Asked before every screen
    /// read: a panel photographed into its own glass would compound.
    fn on_screen(&self) -> bool {
        // SAFETY: Our own window.
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    fn place(&mut self) -> Result<()> {
        // Anchored by its top-right corner: growing the card pushes it left
        // and down, which is the direction the design grows in.
        let x = self.screen.right - self.width as i32 - self.dpi_px(MARGIN) as i32;
        let y = self.screen.top + self.dpi_px(28.0 + TOP_GAP) as i32;
        // SAFETY: Our own window; the topmost flag keeps the card over the
        // applications it belongs to without taking focus.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                self.width as i32,
                self.height as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        Ok(())
    }

    fn show(&mut self, gfx: &Gfx) -> Result<()> {
        self.open = true;
        self.closing = false;
        self.shown_at = Instant::now();
        self.clock.restart();
        self.probe();
        let (dark, glass) = app::shell_theme();
        self.dark = dark;
        self.glass = glass;
        self.palette = Palette::of(!dark);
        self.hover = None;
        self.inside = false;
        self.left_down = false;
        // One screen read for the whole panel, taken before the window is
        // placed: a copy taken later would include the panel doing the copying.
        // Each module cuts its own slice out of it in `card`.
        self._plate_brushes.borrow_mut().clear();
        self.shot = None;
        if !self.host_backdrop && !self.on_screen() {
            let x = self.screen.right - self.width as i32 - self.dpi_px(MARGIN) as i32;
            let y = self.screen.top + self.dpi_px(28.0 + TOP_GAP) as i32;
            self.shot =
                crate::backdrop::capture(x, y, self.width as i32, self.height as i32);
        }
        self.reload(gfx)?;
        self.place()?;
        self.root.SetIsVisible(true)?;
        self.root.SetOpacity(0.0)?;
        self.start_animation(ANIM_TIMER, SHOW_MS);
        self.start_animation(WATCH_TIMER, WATCH_MS);
        Ok(())
    }

    fn hide(&mut self) -> Result<()> {
        if !self.open {
            return Ok(());
        }
        self.open = false;
        self.closing = true;
        self.editing = false;
        self.add_sheet_open = false;
        // Without this the spring still aims at fully open, so the fade never
        // runs and the card never hides.
        self.clock.hide();
        self.dragging = None;
        self.hover = None;
        self.inside = false;
        self.left_down = false;
        let _ = self.leave();
        // The slider may have written the level a moment ago; hold the volume
        // card down through its own fade-in window as the panel goes away.
        crate::hud::suppress(1500);
        // A card hidden mid-grow would otherwise leave the modules faded out
        // and the Wi-Fi sheet visible behind the next opening.
        self.dismiss_sheet()?;
        // SAFETY: Our own timers.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), WATCH_TIMER);
        }
        self.start_animation(ANIM_TIMER, SHOW_MS);
        // The card sits under the bar's sliders button, which keeps a
        // "selected" chip while it is up. Nothing about this dismissal reaches
        // the bar, so it has to be told.
        crate::menubar::note_card_closed(crate::menubar::CHIP_QUICK_SETTINGS);
        Ok(())
    }

    fn start_animation(&mut self, id: usize, millis: u32) {
        // SAFETY: Timers on our own window; setting an existing id replaces it.
        unsafe {
            SetTimer(Some(self.hwnd), id, millis, None);
        }
        self.animating = true;
    }

    /// Reads the radios on a worker. The WinRT call blocks, and a control
    /// centre that stalls the UI thread for 100 ms every time it opens is not
    /// one worth opening.
    fn probe(&self) {
        if PROBING.swap(true, Ordering::AcqRel) {
            return;
        }
        let raw = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let state = radios::state();
            if let Ok(mut slot) = RADIOS.lock() {
                *slot = state;
            }
            PROBING.store(false, Ordering::Release);
            // SAFETY: Posts to a window this module created; a window closed in
            // the meantime simply ignores it.
            unsafe {
                let hwnd = HWND(raw as *mut core::ffi::c_void);
                let _ = PostMessageW(Some(hwnd), PROBE_DONE, WPARAM(0), LPARAM(0));
            }
        });
    }

    fn adopt_radios(&mut self) {
        if let Ok(slot) = RADIOS.lock()
            && let Some(state) = *slot
        {
            self.radios = state;
        }
    }

    /// Rebuilds the whole card from the current state. Cheap enough at this
    /// size, and it keeps every module's pixels a function of one struct —
    /// sliders are the exception, they move their own shapes.
    fn reload(&mut self, gfx: &Gfx) -> Result<()> {
        self.drawn_glass = self.glass;
        self.modules.SetOpacity(1.0)?;
        self.modules.Children()?.RemoveAll()?;
        self.hits.clear();
        self.hovers.clear();
        self.sliders.clear();
        self._labels.clear();
        self.place_modules(gfx)?;
        Ok(())
    }

    /// Rebuild the card and, when the Wi-Fi panel is up, its content as well.
    /// Both read the same radio/network state; rebuilding only the card left
    /// the panel's switch and network rows showing the previous state.
    fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.reload(gfx)?;
        if self.sheet_state != Sheet::Closed {
            self.reload_sheet(gfx)?;
        }
        Ok(())
    }
}

fn sprite(c: &Compositor, item: &LabelBrush) -> Result<SpriteVisual> {
    let visual = c.CreateSpriteVisual()?;
    visual.SetSize(Vector2::new(item.width, item.height))?;
    visual.SetBrush(&item.brush)?;
    Ok(visual)
}

fn put(
    c: &Compositor,
    layer: &VisualCollection,
    item: &LabelBrush,
    x: f32,
    y: f32,
) -> Result<SpriteVisual> {
    let visual = sprite(c, item)?;
    visual.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
    layer.InsertAtTop(&visual)?;
    Ok(visual)
}

impl Center {

    /// The material every module is drawn with: the same glass the dock uses,
    /// with DWM supplying the frost behind each card.
    fn theme(&self) -> Theme {
        Theme::for_config(self.palette.light, self.glass)
    }

    /// Draws every module for the current state. One pass, no diffing: at this
    /// size a rebuild costs less than deciding what changed, and the sliders
    /// keep their own shapes so dragging never comes through here.
    /// Draws every module from `self.config.modules` using the modular
    /// 4-column grid engine (`control_layout`), including embedded desktop
    /// widgets (`ScreenTime`, `Clock`, `Occupancy`, `Calendar`, `Battery`,
    /// `Music`). In edit mode, each module gets a top-left `−` remove badge
    /// and the footer exposes `+ 添加`, `重置`, and `完成`.
    fn place_modules(&mut self, gfx: &Gfx) -> Result<()> {
        let theme = self.theme();
        let packed = crate::control_layout::pack_grid(&self.config.modules, self.display.is_some());
        let footer_y = packed.height + 12.0;
        let total_h = footer_y + ADJUST_H;
        let new_h = (total_h * self.scale).round() + 2.0;
        if (new_h - self.height).abs() > 1.0 {
            self.height = new_h;
            let sz = Vector2::new(self.width, self.height);
            let _ = self.root.SetSize(sz);
            let _ = self.modules.SetSize(sz);
            let _ = self.goo.SetSize(sz);
            let _ = self.sheet.SetSize(sz);
            if self.open {
                let _ = self.place();
            }
        }

        let mut labels: Vec<LabelBrush> = Vec::new();
        let dark = self.dark;
        let editing = self.editing;

        if self.add_sheet_open {
            let avail = crate::control_layout::available_to_add(&self.config.modules);
            let panel_rect = Rect::new(0.0, 0.0, WIDTH, (avail.len() as f32 * 30.0 + 56.0).max(180.0));
            let (root, content, _) = self.card(gfx, &theme, panel_rect, SHEET_RADIUS, false)?;
            let header = gfx.text_brush_weighted(
                "添加控制项或小组件",
                self.scale,
                CAPTION,
                Weight::Semibold,
                self.palette.ink,
            )?;
            put(&self.compositor, &content, &header, self.px(14.0), self.px(12.0))?;
            labels.push(header);
            let close_lbl = gfx.text_brush_colored(
                "完成",
                self.scale,
                MICRO,
                Weight::Semibold,
                self.palette.accent,
            )?;
            put(
                &self.compositor,
                &content,
                &close_lbl,
                self.px(WIDTH - 14.0) - close_lbl.width,
                self.px(13.0),
            )?;
            labels.push(close_lbl);
            self.hits.push(Hit {
                rect: Rect::new(WIDTH - 64.0, 0.0, 64.0, 38.0),
                id: Id::CloseAddSheet,
            });
            for (idx, m) in avail.iter().enumerate() {
                let ry = 42.0 + idx as f32 * 30.0;
                let tag = if m.is_widget() { "小组件" } else { "控制" };
                let text = format!("+  {}   {}", m.label(), tag);
                let lbl = gfx.text_brush_weighted(
                    &text,
                    self.scale,
                    MICRO,
                    Weight::Medium,
                    self.palette.ink,
                )?;
                put(&self.compositor, &content, &lbl, self.px(14.0), self.px(ry + 7.0))?;
                labels.push(lbl);
                self.hits.push(Hit {
                    rect: Rect::new(4.0, ry, WIDTH - 8.0, 28.0),
                    id: Id::AddModule(idx),
                });
            }
            self.modules.Children()?.InsertAtTop(&root)?;
            self._labels = labels;
            return Ok(());
        }

        for pm in &packed.placed {
            let rect = Rect::new(pm.x, pm.y, pm.width, pm.height);
            use crate::control_layout::ControlModule as CM;
            match pm.module {
                CM::Wifi => self.module_wifi(gfx, &theme, rect, &mut labels)?,
                CM::Bluetooth => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::Bluetooth,
                    symbol::BLUETOOTH_B,
                    symbol::BLUETOOTH_W,
                    self.radios.bluetooth,
                    &mut labels,
                )?,
                CM::Share => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::Share,
                    symbol::SHARE_B,
                    symbol::SHARE_W,
                    RadioPower::Off,
                    &mut labels,
                )?,
                CM::Media => self.module_media(gfx, &theme, rect, &mut labels)?,
                CM::Focus => self.module_focus(gfx, &theme, rect, &mut labels)?,
                CM::Mirror => self.module_square(
                    gfx,
                    &theme,
                    rect,
                    Id::Mirror,
                    symbol::DISPLAY_B,
                    symbol::DISPLAY_W,
                    &mut labels,
                )?,
                CM::TaskView => self.module_square(
                    gfx,
                    &theme,
                    rect,
                    Id::TaskView,
                    symbol::TASKVIEW_B,
                    symbol::TASKVIEW_W,
                    &mut labels,
                )?,
                CM::Brightness => {
                    self.module_slider(gfx, &theme, rect, Slider::Brightness, &mut labels)?;
                }
                CM::Volume => {
                    self.module_slider(gfx, &theme, rect, Slider::Volume, &mut labels)?;
                }
                CM::DarkMode => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::DarkMode,
                    symbol::MOON_B,
                    symbol::MOON_W,
                    if dark { RadioPower::On } else { RadioPower::Off },
                    &mut labels,
                )?,
                CM::Calculator => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::Calculator,
                    symbol::CALC_B,
                    symbol::CALC_W,
                    RadioPower::Off,
                    &mut labels,
                )?,
                CM::Timer => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::Timer,
                    symbol::TIMER_B,
                    symbol::TIMER_W,
                    RadioPower::Off,
                    &mut labels,
                )?,
                CM::Screenshot => self.module_round(
                    gfx,
                    &theme,
                    rect,
                    Id::Screenshot,
                    symbol::SHOT_B,
                    symbol::SHOT_W,
                    RadioPower::Off,
                    &mut labels,
                )?,
                m if m.is_widget() => {
                    let widget_id = m.widget_id().unwrap_or("screen_time");
                    let wide = m == CM::ScreenTime;
                    let (root, content, _) = self.card(gfx, &theme, rect, SHEET_RADIUS, false)?;
                    let pw = self.px(rect.width()).max(1.0) as u32;
                    let ph = self.px(rect.bottom - rect.top).max(1.0) as u32;
                    // Match Control Center's own Light/Dark polarity so text is
                    // dark in Light mode and white in Dark mode, and never draw
                    // a second nested border inside Control Center's glass card.
                    let style = crate::widgets::WidgetStyle::from_dark(self.dark);
                    let look = crate::widgets::Look {
                        side: rect.bottom - rect.top,
                        width: rect.width(),
                        dark: self.dark,
                        style,
                        scale: self.scale,
                    };
                    if let Ok(pixels) = gfx.device().paint_pixels(
                        pw,
                        ph,
                        self.scale,
                        (0.0, 0.0),
                        |canvas| {
                            crate::widgets::paint_embedded(widget_id, canvas, &look, wide)
                        },
                    ) && let Ok(brush) = gfx.draw(pw, ph, |d2d| {
                        d2d.image(
                            &pixels,
                            pw,
                            ph,
                            muelle_canvas::Rect::new(0.0, 0.0, pw as f32, ph as f32),
                            muelle_canvas::Quality::Nearest,
                        )
                    }) {
                        let vis = self.compositor.CreateSpriteVisual()?;
                        vis.SetSize(Vector2::new(pw as f32, ph as f32))?;
                        vis.SetBrush(&brush)?;
                        content.InsertAtTop(&vis)?;
                    }
                    self.modules.Children()?.InsertAtTop(&root)?;
                }
                _ => {}
            }

            if editing {
                let badge = Rect::new(rect.left + 2.0, rect.top + 2.0, 18.0, 18.0);
                let geo = self.compositor.CreateRoundedRectangleGeometry()?;
                geo.SetSize(Vector2::new(self.px(18.0), self.px(18.0)))?;
                geo.SetCornerRadius(Vector2::new(self.px(9.0), self.px(9.0)))?;
                let shape = self.compositor.CreateSpriteShapeWithGeometry(&geo)?;
                shape.SetFillBrush(&self.compositor.CreateColorBrushWithColor(rgb(214, 72, 62))?)?;
                let vis = self.compositor.CreateShapeVisual()?;
                vis.SetSize(Vector2::new(self.px(18.0), self.px(18.0)))?;
                vis.Shapes()?.Append(&shape)?;
                let minus = gfx.text_brush_colored(
                    "−",
                    self.scale,
                    MICRO,
                    Weight::Bold,
                    rgb(255, 255, 255),
                )?;
                let ms = sprite(&self.compositor, &minus)?;
                ms.SetOffset(Vector3::new(
                    (self.px(18.0) - minus.width) / 2.0,
                    (self.px(18.0) - minus.height) / 2.0 - 0.5,
                    0.0,
                ))?;
                labels.push(minus);
                let wrap = self.compositor.CreateContainerVisual()?;
                wrap.SetOffset(Vector3::new(self.px(badge.left), self.px(badge.top), 0.0))?;
                wrap.Children()?.InsertAtTop(&vis)?;
                wrap.Children()?.InsertAtTop(&ms)?;
                self.modules.Children()?.InsertAtTop(&wrap)?;
                self.hits.push(Hit {
                    rect: Rect::new(rect.left - 2.0, rect.top - 2.0, 24.0, 24.0),
                    id: Id::RemoveModule(pm.index),
                });
            }
        }

        // Footer buttons
        if editing {
            let bw = 88.0;
            let gap = (WIDTH - bw * 3.0) / 2.0;
            for (i, (text, id)) in [
                ("+ 添加", Id::OpenAddSheet),
                ("重置", Id::ResetLayout),
                ("完成", Id::Adjust),
            ]
            .into_iter()
            .enumerate()
            {
                let r = Rect::new(i as f32 * (bw + gap), footer_y, bw, ADJUST_H);
                let (root, content, _) = self.card(gfx, &theme, r, ADJUST_H / 2.0, true)?;
                let caption = if id == Id::Adjust {
                    gfx.text_brush_colored(
                        text,
                        self.scale,
                        MICRO,
                        Weight::Semibold,
                        self.palette.accent,
                    )?
                } else {
                    gfx.text_brush_weighted(
                        text,
                        self.scale,
                        MICRO,
                        Weight::Medium,
                        self.palette.ink,
                    )?
                };
                put(
                    &self.compositor,
                    &content,
                    &caption,
                    (self.px(bw) - caption.width) / 2.0,
                    (self.px(ADJUST_H) - caption.height) / 2.0,
                )?;
                labels.push(caption);
                self.modules.Children()?.InsertAtTop(&root)?;
                self.hits.push(Hit { rect: r, id });
            }
        } else {
            let r = Rect::new((WIDTH - ADJUST_W) / 2.0, footer_y, ADJUST_W, ADJUST_H);
            let (root, content, _) = self.card(gfx, &theme, r, ADJUST_H / 2.0, true)?;
            let caption = gfx.text_brush_weighted(
                crate::strings::text().control_center_adjust,
                self.scale,
                MICRO,
                Weight::Regular,
                self.palette.ink,
            )?;
            put(
                &self.compositor,
                &content,
                &caption,
                (self.px(ADJUST_W) - caption.width) / 2.0,
                (self.px(ADJUST_H) - caption.height) / 2.0,
            )?;
            labels.push(caption);
            self.modules.Children()?.InsertAtTop(&root)?;
            self.hits.push(Hit {
                rect: r,
                id: Id::Adjust,
            });
        }

        self._labels = labels;
        Ok(())
    }

    /// One glass module: the drop shadow, the tint over the window's backdrop,
    /// an optional hover plate, and a layer for the module's own content.
    fn card(
        &self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        radius: f32,
        hover: bool,
    ) -> Result<(ContainerVisual, VisualCollection, Option<ShapeVisual>)> {
        let c = self.compositor.clone();
        let width = self.px(rect.width());
        let height = self.px(rect.bottom - rect.top);
        let size = Vector2::new(width, height);
        let corner = self.px(radius);

        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(size)?;
        geometry.SetCornerRadius(Vector2::new(corner, corner))?;

        let root = c.CreateContainerVisual()?;
        root.SetSize(size)?;
        root.SetOffset(Vector3::new(self.px(rect.left), self.px(rect.top), 0.0))?;

        // No shadow at all. Every card's drop shadow bleeds past its own corner
        // and, with ten of them eight or ten pixels apart, the bleed overlaps in
        // the gaps: the panel then reads as one translucent plate behind all the
        // modules. That plate is the "transparent frame" the user kept pointing
        // at, and it survives any amount of material tuning — the only way to
        // remove it is to stop drawing shadows we were told not to draw.
        //
        let fill = if self.host_backdrop {
            // Native DWM live host backdrop clipped strictly to this module's
            // rounded geometry (zero gap haze between sibling modules, zero
            // fade-out residue, 100% visible in screenshots).
            let fill = theme.card_fill(gfx, &geometry)?;
            fill.SetSize(size)?;
            fill
        } else {
            let (fill, picture) = theme.card_fill_picture(gfx, &geometry)?;
            fill.SetSize(size)?;
            if let Some(shot) = &self.shot {
                let (x, y) = (self.px(rect.left) as i32, self.px(rect.top) as i32);
                let (w, h) = (width.max(1.0) as i32, height.max(1.0) as i32);
                if let Some(piece) = shot.crop(x, y, w, h) {
                    let brush = gfx.picture_brush(&piece, w as u32, h as u32)?;
                    picture.SetSize(Vector2::new(w as f32, h as f32))?;
                    picture.SetBrush(&brush)?;
                    picture.SetIsVisible(true)?;
                    self._plate_brushes.borrow_mut().push(brush);
                }
            }
            fill
        };
        root.Children()?.InsertAtTop(&fill)?;

        let plate = if hover {
            let plate_geometry = c.CreateRoundedRectangleGeometry()?;
            plate_geometry.SetSize(size)?;
            plate_geometry.SetCornerRadius(Vector2::new(corner, corner))?;
            let brush = c.CreateColorBrushWithColor(self.palette.hover)?;
            let sprite = c.CreateSpriteShapeWithGeometry(&plate_geometry)?;
            sprite.SetFillBrush(&brush)?;
            let visual = c.CreateShapeVisual()?;
            visual.SetSize(size)?;
            visual.Shapes()?.Append(&sprite)?;
            visual.SetIsVisible(false)?;
            root.Children()?.InsertAtTop(&visual)?;
            Some(visual)
        } else {
            None
        };

        let content = c.CreateContainerVisual()?;
        content.SetSize(size)?;
        root.Children()?.InsertAtTop(&content)?;
        Ok((root, content.Children()?, plate))
    }

    /// The circle a module's glyph sits on, and a layer inside it.
    fn dot(
        &self,
        layer: &VisualCollection,
        size: f32,
        x: f32,
        y: f32,
        on: bool,
    ) -> Result<(ShapeVisual, VisualCollection)> {
        let c = self.compositor.clone();
        let side = self.px(size);
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(Vector2::new(side, side))?;
        geometry.SetCornerRadius(Vector2::new(side / 2.0, side / 2.0))?;
        let brush = c.CreateColorBrushWithColor(if on {
            self.palette.dot_on
        } else {
            self.palette.dot_off
        })?;
        let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
        sprite.SetFillBrush(&brush)?;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(side, side))?;
        visual.Shapes()?.Append(&sprite)?;
        visual.SetOffset(Vector3::new(self.px(x), self.px(y), 0.0))?;
        layer.InsertAtTop(&visual)?;

        let content = c.CreateContainerVisual()?;
        content.SetSize(Vector2::new(side, side))?;
        content.SetOffset(Vector3::new(self.px(x), self.px(y), 0.0))?;
        layer.InsertAtTop(&content)?;
        let children = content.Children()?;
        Ok((visual, children))
    }

    fn glyph(
        &self,
        gfx: &Gfx,
        black: &'static [u8],
        white: &'static [u8],
        side: f32,
    ) -> Result<LabelBrush> {
        let data = if self.palette.light { black } else { white };
        gfx.symbol_brush(data, self.px(side).max(1.0) as u32)
    }

    fn module_wifi(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let (root, content, hover) = self.card(gfx, theme, rect, SHEET_RADIUS, true)?;
        // A machine without a wireless radio shows the tile as unavailable:
        // the icon stays, the dot goes out, and the tile is inert — a dead
        // tile that still opens a Wi-Fi list would be the sheet lying about
        // what this machine can do.
        let present = self.radios.wifi != RadioPower::Absent;
        let on = self.radios.wifi.is_on();
        let (_, dot) = self.dot(&content, 32.0, 13.0, 15.0, on)?;
        let icon = if on {
            gfx.symbol_brush_tinted(
                symbol::WIFI_W,
                self.px(17.0) as u32,
                self.palette.accent,
            )?
        } else {
            self.glyph(gfx, symbol::WIFI_B, symbol::WIFI_W, 17.0)?
        };
        put(
            &c,
            &dot,
            &icon,
            (self.px(32.0) - icon.width) / 2.0,
            (self.px(32.0) - icon.height) / 2.0,
        )?;
        labels.push(icon);

        let title = gfx.text_brush_weighted("Wi-Fi", self.scale, CAPTION, Weight::Regular, self.palette.ink)?;
        put(&c, &content, &title, 55.0 * self.scale, 17.0 * self.scale)?;
        let name = if !present {
            crate::strings::text().network_wifi_unavailable.to_string()
        } else if !on {
            crate::strings::text().control_center_off.to_string()
        } else {
            self.networks.connected.clone().unwrap_or_else(|| {
                crate::strings::text().control_center_no_network.to_string()
            })
        };
        let sub = gfx.text_brush_fitted(
            &name,
            self.scale,
            MICRO,
            false,
            self.palette.ink,
            self.px(COLUMN - 55.0 - 12.0),
        )?;
        put(&c, &content, &sub, 55.0 * self.scale, 33.0 * self.scale)?;
        labels.push(title);
        labels.push(sub);

        self.modules.Children()?.InsertAtTop(&root)?;
        if !present {
            return Ok(());
        }
        self.hits.push(Hit { rect, id: Id::Wifi });
        if let Some(hover) = hover {
            self.hovers.push((Id::Wifi, hover));
        }
        Ok(())
    }

    /// A circular button: Bluetooth, Nearby sharing, and the four under the
    /// sliders.
    #[allow(clippy::too_many_arguments)]
    fn module_round(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        id: Id,
        black: &'static [u8],
        white: &'static [u8],
        power: RadioPower,
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let side_logical = rect.width().min(rect.bottom - rect.top);
        let (root, content, hover) = self.card(gfx, theme, rect, side_logical / 2.0, true)?;
        let on = power.is_on();
        if on {
            let side = self.px(side_logical);
            let geometry = c.CreateRoundedRectangleGeometry()?;
            geometry.SetSize(Vector2::new(side, side))?;
            geometry.SetCornerRadius(Vector2::new(side / 2.0, side / 2.0))?;
            let brush = c.CreateColorBrushWithColor(self.palette.dot_on)?;
            let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
            sprite.SetFillBrush(&brush)?;
            let visual = c.CreateShapeVisual()?;
            visual.SetSize(Vector2::new(side, side))?;
            visual.Shapes()?.Append(&sprite)?;
            content.InsertAtBottom(&visual)?;
        }
        let icon = if on {
            gfx.symbol_brush_tinted(white, self.px(24.0) as u32, self.palette.accent)?
        } else {
            self.glyph(gfx, black, white, 24.0)?
        };
        put(
            &c,
            &content,
            &icon,
            (self.px(rect.width()) - icon.width) / 2.0,
            (self.px(rect.bottom - rect.top) - icon.height) / 2.0,
        )?;
        labels.push(icon);
        self.modules.Children()?.InsertAtTop(&root)?;
        self.hits.push(Hit { rect, id });
        if let Some(hover) = hover {
            self.hovers.push((id, hover));
        }
        Ok(())
    }

    /// A square button with one glyph in the middle: screen mirroring and Task
    /// View. Same material as everything else, no state of its own.
    fn module_square(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        id: Id,
        black: &'static [u8],
        white: &'static [u8],
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let (root, content, hover) = self.card(gfx, theme, rect, 20.0, true)?;
        let icon = self.glyph(gfx, black, white, 21.0)?;
        put(
            &c,
            &content,
            &icon,
            (self.px(rect.width()) - icon.width) / 2.0,
            (self.px(rect.bottom - rect.top) - icon.height) / 2.0,
        )?;
        labels.push(icon);
        self.modules.Children()?.InsertAtTop(&root)?;
        self.hits.push(Hit { rect, id });
        if let Some(hover) = hover {
            self.hovers.push((id, hover));
        }
        Ok(())
    }

    fn module_focus(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let h = rect.bottom - rect.top;
        let dot_d = 32.0;
        let dot_y = ((h - dot_d) / 2.0).max(0.0);
        // Full pill corners (`h / 2.0`) and vertically centered icon + label
        // using the module's actual grid height `h` instead of hardcoded 52 px.
        let (root, content, hover) = self.card(gfx, theme, rect, h / 2.0, true)?;
        let (_, plate) = self.dot(&content, dot_d, 13.0, dot_y, self.focus)?;
        let moon = if self.focus {
            gfx.symbol_brush_tinted(
                symbol::MOON_W,
                self.px(16.0) as u32,
                self.palette.accent,
            )?
        } else {
            self.glyph(gfx, symbol::MOON_B, symbol::MOON_W, 16.0)?
        };
        put(
            &c,
            &plate,
            &moon,
            (self.px(dot_d) - moon.width) / 2.0,
            (self.px(dot_d) - moon.height) / 2.0,
        )?;
        labels.push(moon);
        let caption = gfx.text_brush_weighted(
            crate::strings::text().control_center_focus,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(
            &c,
            &content,
            &caption,
            54.0 * self.scale,
            (self.px(h) - caption.height) / 2.0,
        )?;
        labels.push(caption);
        self.modules.Children()?.InsertAtTop(&root)?;
        self.hits.push(Hit {
            rect,
            id: Id::Focus,
        });
        if let Some(hover) = hover {
            self.hovers.push((Id::Focus, hover));
        }
        Ok(())
    }

    /// The media module. It is always drawn: leaving it out when nothing was
    /// playing left a 156×131 hole in the card's grid, and the host backdrop
    /// showed through it as a visible transparent box. The idle state keeps
    /// the same card, with a note and "nothing playing" in place of a track.
    fn module_media(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let (root, content, _) = self.card(gfx, theme, rect, SHEET_RADIUS, true)?;
        let art = self.px(46.0);
        let corner = self.px(13.0);
        let track = self.track.clone();

        let art_geometry = c.CreateRoundedRectangleGeometry()?;
        art_geometry.SetSize(Vector2::new(art, art))?;
        art_geometry.SetCornerRadius(Vector2::new(corner, corner))?;
        let tile = c.CreateSpriteShapeWithGeometry(&art_geometry)?;
        let tile_fill = if track.is_some() {
            rgba(51, 73, 91, 255)
        } else {
            // Idle: a disc of the rail's own grey, so the note on it has
            // something to sit on. `rule` was so faint that the white note
            // disappeared into the card.
            self.palette.rail
        };
        tile.SetFillBrush(&c.CreateColorBrushWithColor(tile_fill)?)?;
        let tile_visual = c.CreateShapeVisual()?;
        tile_visual.SetSize(Vector2::new(art, art))?;
        tile_visual.SetOffset(Vector3::new(self.px(11.0), self.px(11.0), 0.0))?;
        tile_visual.Shapes()?.Append(&tile)?;
        content.InsertAtTop(&tile_visual)?;

        let artwork = track
            .as_ref()
            .filter(|track| track.art != 0)
            .and_then(|track| {
                self.media_watch
                    .as_ref()
                    .and_then(|watch| watch.artwork(track.art))
            });
        match artwork {
            Some(image) => {
                let brush = gfx.icon_brush(&image, art as u32)?;
                let visual = c.CreateSpriteVisual()?;
                visual.SetSize(Vector2::new(art, art))?;
                visual.SetBrush(&brush)?;
                visual.SetOffset(Vector3::new(self.px(11.0), self.px(11.0), 0.0))?;
                let clip = c.CreateRoundedRectangleGeometry()?;
                clip.SetSize(Vector2::new(art, art))?;
                clip.SetCornerRadius(Vector2::new(corner, corner))?;
                visual.SetClip(&c.CreateGeometricClipWithGeometry(&clip)?)?;
                content.InsertAtTop(&visual)?;
            }
            None => {
                // On the dark artwork tile the note is white; on the idle
                // grey plate it has to be the ink, or it is invisible.
                let data = if track.is_some() || !self.palette.light {
                    symbol::NOTE_W
                } else {
                    symbol::NOTE_B
                };
                let note = gfx.symbol_brush(data, self.px(19.0) as u32)?;
                let note_visual = put(
                    &c,
                    &content,
                    &note,
                    self.px(11.0) + (art - note.width) / 2.0,
                    self.px(11.0) + (art - note.height) / 2.0,
                )?;
                note_visual.SetOpacity(if track.is_some() { 1.0 } else { 0.55 })?;
                labels.push(note);
            }
        }

        let title_text = match &track {
            Some(track) => track.title.clone(),
            None => crate::strings::text().media_idle.to_owned(),
        };
        let title = gfx.text_brush_fitted(
            &title_text,
            self.scale,
            CAPTION,
            false,
            self.palette.ink,
            self.px(COLUMN - 22.0),
        )?;
        put(&c, &content, &title, 11.0 * self.scale, 62.0 * self.scale)?;
        labels.push(title);

        // The second line only exists once there is something to describe.
        if let Some(track) = &track {
            let source = if track.artist.is_empty() {
                crate::strings::text().media_title.to_string()
            } else {
                track.artist.clone()
            };
            let artist = gfx.text_brush_colored_fitted(
                &source,
                self.scale,
                MICRO,
                muelle_canvas::Weight::Regular,
                self.palette.sub,
                self.px(COLUMN - 22.0),
            )?;
            // Under the title by the same 1 px the design uses between the two.
            put(
                &c,
                &content,
                &artist,
                (11.0 * self.scale).round(),
                (75.5 * self.scale).round(),
            )?;
            labels.push(artist);
        }

        // Three transport buttons along the bottom. The outer two keep a
        // button's width from the card's edge: centred on the padding they
        // used to sit half outside the card and read as clipped.
        let side = self.px(24.0);
        let row_top = self.px(MEDIA_ROW - 11.0) - side;
        let left = self.px(11.0);
        let width = self.px(COLUMN - 22.0);
        let inset = self.px(11.0);
        let centres = [left + inset, left + width / 2.0, left + width - inset];
        let slots = [Id::MediaPrevious, Id::MediaToggle, Id::MediaNext];
        for (index, id) in slots.into_iter().enumerate() {
            let centre = centres[index];
            // Hit rectangles live in window coordinates. These three used to
            // be module-local, so the transport row was unclickable and stole
            // clicks from the Bluetooth / sharing circles in the left column.
            let hit_rect = Rect {
                left: rect.left + (centre - side / 2.0) / self.scale,
                top: rect.top + row_top / self.scale,
                right: rect.left + (centre + side / 2.0) / self.scale,
                bottom: rect.top + (row_top + side) / self.scale,
            };
            let playing = track.as_ref().is_some_and(|track| track.playing);
            // Solid transport glyphs, one weight family, so the row reads as
            // buttons rather than as three thin outlines.
            let glyph = match index {
                1 if playing => self.glyph(gfx, symbol::PAUSE_FILL_B, symbol::PAUSE_FILL_W, 17.0)?,
                1 => self.glyph(gfx, symbol::PLAY_FILL_B, symbol::PLAY_FILL_W, 17.0)?,
                0 => self.glyph(gfx, symbol::SKIP_PREV_FILL_B, symbol::SKIP_PREV_FILL_W, 16.0)?,
                _ => self.glyph(gfx, symbol::SKIP_NEXT_FILL_B, symbol::SKIP_NEXT_FILL_W, 16.0)?,
            };
            let disabled = match &track {
                None => true,
                Some(track) => match id {
                    Id::MediaPrevious => !track.previous,
                    Id::MediaNext => !track.next,
                    _ => !track.toggle,
                },
            };
            let visual = put(
                &c,
                &content,
                &glyph,
                centre - glyph.width / 2.0,
                row_top + (side - glyph.height) / 2.0,
            )?;
            visual.SetOpacity(if disabled { 0.32 } else { 1.0 })?;
            labels.push(glyph);
            // A button with nothing behind it takes no clicks, so the pointer
            // never lights up a transport control that cannot work.
            if !disabled {
                self.hits.push(Hit {
                    rect: hit_rect,
                    id,
                });
            }
        }

        self.modules.Children()?.InsertAtTop(&root)?;
        Ok(())
    }

    /// One slider module: a name, a rail, a fill, a pill-shaped knob and the
    /// glyphs at both ends. The display one ends with a second sun, the sound
    /// one with the output button.
    fn module_slider(
        &mut self,
        gfx: &Gfx,
        theme: &Theme,
        rect: Rect,
        which: Slider,
        labels: &mut Vec<LabelBrush>,
    ) -> Result<()> {
        let c = self.compositor.clone();
        let (root, content, _) = self.card(gfx, theme, rect, SHEET_RADIUS, false)?;
        // Both sliders are full width, so their width cannot tell them apart.
        // The display one ends with a big sun; the sound one with the 25 px
        // output-device button and a shorter rail.
        let is_display = which == Slider::Brightness;
        let strings = crate::strings::text();

        let name = gfx.text_brush_weighted(
            if which == Slider::Brightness {
                strings.control_center_display
            } else {
                strings.control_center_sound
            },
            self.scale,
            MICRO,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(&c, &content, &name, 14.0 * self.scale, 10.0 * self.scale)?;
        labels.push(name);

        // Both ends carry one glyph of one size, the same distance from the
        // card's edges, with the rail between them: the sound row used to put
        // a 13 px speaker against a 25 px grey disc, so nothing about the two
        // ends matched.
        let edge = 14.0;
        let glyph_side = 14.0;
        let centre = ((SLIDER_H - 20.0) * self.scale).round();
        let rail_left = edge + glyph_side + 8.0;
        let rail_right = rect.width() - edge - glyph_side - 8.0;
        let span = self.px(rail_right - rail_left);

        let start = if is_display {
            self.glyph(gfx, symbol::SUN_LOW_B, symbol::SUN_LOW_W, glyph_side)?
        } else {
            self.glyph(gfx, symbol::VOLUME_LOW_B, symbol::VOLUME_LOW_W, glyph_side)?
        };
        let glyph_y = centre + (self.px(RAIL_H) - start.height) / 2.0;
        put(&c, &content, &start, self.px(edge), glyph_y)?;
        labels.push(start);

        let rail_geometry = c.CreateRoundedRectangleGeometry()?;
        rail_geometry.SetSize(Vector2::new(span, self.px(RAIL_H)))?;
        rail_geometry.SetCornerRadius(Vector2::new(self.px(RAIL_H) / 2.0, self.px(RAIL_H) / 2.0))?;
        let rail_shape = c.CreateSpriteShapeWithGeometry(&rail_geometry)?;
        rail_shape.SetFillBrush(&c.CreateColorBrushWithColor(self.palette.rail)?)?;
        let rail = c.CreateShapeVisual()?;
        rail.SetSize(Vector2::new(span, self.px(RAIL_H)))?;
        rail.SetOffset(Vector3::new(self.px(rail_left), centre, 0.0))?;
        rail.Shapes()?.Append(&rail_shape)?;
        content.InsertAtTop(&rail)?;

        let value = match which {
            Slider::Brightness => self.brightness_value(),
            Slider::Volume => {
                if self.muted {
                    0.0
                } else {
                    self.volume
                }
            }
        };

        let fill_geometry = c.CreateRoundedRectangleGeometry()?;
        fill_geometry.SetSize(Vector2::new(span * value, self.px(RAIL_H)))?;
        fill_geometry.SetCornerRadius(Vector2::new(self.px(RAIL_H) / 2.0, self.px(RAIL_H) / 2.0))?;
        let fill_shape = c.CreateSpriteShapeWithGeometry(&fill_geometry)?;
        fill_shape.SetFillBrush(&c.CreateColorBrushWithColor(self.palette.fill)?)?;
        let fill = c.CreateShapeVisual()?;
        fill.SetSize(Vector2::new(span * value, self.px(RAIL_H)))?;
        fill.SetOffset(Vector3::new(self.px(rail_left), centre, 0.0))?;
        fill.Shapes()?.Append(&fill_shape)?;
        content.InsertAtTop(&fill)?;

        let knob_geometry = c.CreateRoundedRectangleGeometry()?;
        knob_geometry.SetSize(Vector2::new(self.px(KNOB_W), self.px(KNOB_H)))?;
        knob_geometry
            .SetCornerRadius(Vector2::new(self.px(KNOB_H) / 2.0, self.px(KNOB_H) / 2.0))?;
        let knob_shape = c.CreateSpriteShapeWithGeometry(&knob_geometry)?;
        knob_shape.SetFillBrush(&c.CreateColorBrushWithColor(self.palette.knob)?)?;
        let knob = c.CreateShapeVisual()?;
        knob.SetSize(Vector2::new(self.px(KNOB_W), self.px(KNOB_H)))?;
        // The knob rides the end of the fill but never leaves the rail: at
        // zero its left edge is the rail's left edge (it used to hang 13 px
        // over the speaker glyph), at full its right edge is the rail's.
        let knob_travel = (span - self.px(KNOB_W)).max(0.0);
        knob.SetOffset(Vector3::new(
            self.px(rail_left) + (span * value - self.px(KNOB_W) / 2.0).clamp(0.0, knob_travel),
            centre + (self.px(RAIL_H) - self.px(KNOB_H)) / 2.0,
            0.0,
        ))?;
        knob.Shapes()?.Append(&knob_shape)?;
        content.InsertAtTop(&knob)?;

        if is_display {
            let end = self.glyph(gfx, symbol::SUN_HIGH_B, symbol::SUN_HIGH_W, glyph_side)?;
            put(
                &c,
                &content,
                &end,
                self.px(rect.width() - edge) - end.width,
                centre + (self.px(RAIL_H) - end.height) / 2.0,
            )?;
            labels.push(end);
        } else {
            let output = self.glyph(gfx, symbol::VOLUME_HIGH_B, symbol::VOLUME_HIGH_W, glyph_side)?;
            put(
                &c,
                &content,
                &output,
                self.px(rect.width() - edge) - output.width,
                centre + (self.px(RAIL_H) - output.height) / 2.0,
            )?;
            labels.push(output);
            // The speaker glyph is also the way into the output-device list;
            // its target is a button's width so it is not a pixel hunt.
            self.hits.push(Hit {
                rect: Rect::new(
                    rect.left + rect.width() - edge - glyph_side - 5.0,
                    rect.top + 32.0,
                    glyph_side + 10.0,
                    30.0,
                ),
                id: Id::Output,
            });
        }

        self.sliders.push(SliderVisual {
            which,
            fill_geometry,
            fill,
            knob,
            left: self.px(rail_left),
            span,
            top: centre,
        });

        // The draggable part is the rail plus the knob's overhang. It has to
        // cover the knob's real band (y ≈ 40..55 in the module), not the label
        // above it — the old band sat 15 px too high and missed the bottom of
        // the pill.
        self.hits.push(Hit {
            rect: Rect::new(
                rect.left + rail_left - KNOB_W / 2.0,
                rect.top + 32.0,
                rail_right - rail_left + KNOB_W / 2.0,
                32.0,
            ),
            id: if which == Slider::Brightness {
                Id::Brightness
            } else {
                Id::Volume
            },
        });

        self.modules.Children()?.InsertAtTop(&root)?;
        Ok(())
    }

    fn brightness_value(&self) -> f32 {
        self.display
            .as_ref()
            .map_or(0.5, |display| f32::from(display.percent()) / 100.0)
    }

    /// Moves one slider's fill and knob to `value` without rebuilding anything.
    /// This is the path a drag takes, eight times per gesture.
    fn set_slider(&mut self, which: Slider, value: f32) -> Result<()> {
        let value = value.clamp(0.0, 1.0);
        for slider in &self.sliders {
            if slider.which != which {
                continue;
            }
            let width = (slider.span * value).clamp(0.0, slider.span);
            slider
                .fill_geometry
                .SetSize(Vector2::new(width, self.px(RAIL_H)))?;
            slider.fill.SetSize(Vector2::new(width, self.px(RAIL_H)))?;
            // The knob rides the end of the fill but never leaves the rail —
            // the same clamp the module was built with, so a drag cannot push
            // it out past either end the way it used to at the extremes.
            let travel = (slider.span - self.px(KNOB_W)).max(0.0);
            slider.knob.SetOffset(Vector3::new(
                slider.left + (width - self.px(KNOB_W) / 2.0).clamp(0.0, travel),
                slider.top + (self.px(RAIL_H) - self.px(KNOB_H)) / 2.0,
                0.0,
            ))?;
        }
        Ok(())
    }
}

impl Center {
    fn hit_at(&self, x: f32, y: f32) -> Option<Id> {
        if self.sheet_state != Sheet::Closed {
            // While the Wi-Fi panel is up it is the only thing that can be hit,
            // which is what "covers the other buttons" means for the mouse too.
            return self
                .sheet_hits
                .iter()
                .rev()
                .find(|hit| hit.rect.at(x, y))
                .map(|hit| hit.id);
        }
        self.hits
            .iter()
            .rev()
            .find(|hit| hit.rect.at(x, y))
            .map(|hit| hit.id)
    }

    fn press(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        self.left_down = true;
        let Some(id) = self.hit_at(x, y) else {
            return Ok(());
        };
        match id {
            Id::Brightness => {
                self.dragging = Some(Slider::Brightness);
                self.drag_to(x, y);
            }
            Id::Volume => {
                self.dragging = Some(Slider::Volume);
                // The card this level would normally summon belongs to the HUD,
                // and it would slide in over the slider that is being dragged.
                crate::hud::suppress(4000);
                self.drag_to(x, y);
            }
            Id::Bluetooth if !self.editing && self.sheet_state == Sheet::Closed => {
                // Short tap (< 320 ms) toggles Bluetooth on release; holding
                // >= 320 ms morphs out the macOS Bluetooth device detail sheet.
                self.bt_hold_active = true;
                self.bt_hold_opened = false;
                unsafe {
                    SetTimer(Some(self.hwnd), BT_HOLD_TIMER, BT_HOLD_MS, None);
                }
            }
            _ => self.activate(gfx, id)?,
        }
        Ok(())
    }

    fn release(&mut self, gfx: &Gfx) -> Result<()> {
        self.left_down = false;
        if self.bt_hold_active {
            self.bt_hold_active = false;
            unsafe {
                let _ = KillTimer(Some(self.hwnd), BT_HOLD_TIMER);
            }
            if !self.bt_hold_opened {
                self.activate(gfx, Id::Bluetooth)?;
            }
            self.bt_hold_opened = false;
        }
        if let Some(which) = self.dragging.take() {
            // The value is already on screen; this writes it to the machine
            // once, at the end of the gesture, instead of forty times.
            match which {
                Slider::Brightness => {
                    if let Some(display) = &mut self.display {
                        display.set(self.brightness_percent);
                    }
                }
                Slider::Volume => {
                    // Writing the level is what wakes the HUD; keep it down
                    // through the write and the card's own fade-in window.
                    crate::hud::suppress(1200);
                    if let Some(audio) = &mut self._audio {
                        let mute = self.muted.then_some(true);
                        if let Some((level, _)) = audio.set_level(self.volume, mute) {
                            self.volume = level;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        let id = self.hit_at(x, y);
        if id == self.hover {
            return Ok(());
        }
        self.hover = id;
        for (target, visual) in &self.hovers {
            visual.SetIsVisible(Some(*target) == id)?;
        }
        Ok(())
    }

    fn leave(&mut self) -> Result<()> {
        self.hover = None;
        for (_, visual) in &self.hovers {
            visual.SetIsVisible(false)?;
        }
        Ok(())
    }

    /// A drag: the fill and the knob follow the pointer immediately, and the
    /// machine is told when the button comes up.
    fn drag_to(&mut self, x: f32, _y: f32) {
        let Some(which) = self.dragging else {
            return;
        };
        let Some(slider) = self.sliders.iter().find(|slider| slider.which == which) else {
            return;
        };
        let value = ((x * self.scale - slider.left) / slider.span).clamp(0.0, 1.0);
        match which {
            Slider::Brightness => {
                self.brightness_percent = (value * 100.0).round() as u8;
                // The panel takes the nearest step it has; the knob should sit
                // where the panel will actually be.
                if let Some(display) = &mut self.display {
                    let stepped = display.set(self.brightness_percent) as f32 / 100.0;
                    let _ = self.set_slider(Slider::Brightness, stepped);
                    return;
                }
            }
            Slider::Volume => {
                // Keep the HUD down for the whole gesture, however long the
                // pointer is held: a slow drag would otherwise outlive the
                // window `press` opened.
                crate::hud::suppress(1500);
                self.volume = value;
            }
        }
        let _ = self.set_slider(which, value);
    }

    /// Runs what a module does. Everything here is a switch on real system
    /// state, not a local flag that drifts from it.
    fn activate(&mut self, gfx: &Gfx, id: Id) -> Result<()> {
        if self.editing
            && !matches!(
                id,
                Id::Adjust
                    | Id::OpenAddSheet
                    | Id::CloseAddSheet
                    | Id::ResetLayout
                    | Id::RemoveModule(_)
                    | Id::AddModule(_)
            )
        {
            return Ok(());
        }
        match id {
            Id::Wifi => {
                if self.sheet_state == Sheet::Closed {
                    self.open_sheet(gfx)?;
                } else {
                    self.close_sheet()?;
                }
            }
            Id::WifiSwitch => {
                let on = !self.radios.wifi.is_on();
                if radios::set(RadioKind::WiFi, on) {
                    self.radios.wifi = if on { RadioPower::On } else { RadioPower::Off };
                } else {
                    // A Disabled radio is the hardware's, not ours: Settings is
                    // the only place that can turn it back on.
                    let _ = launcher::open("ms-settings:network-wifi");
                }
                self.rebuild(gfx)?;
            }
            Id::Bluetooth => {
                let on = !self.radios.bluetooth.is_on();
                if radios::set(RadioKind::Bluetooth, on) {
                    self.radios.bluetooth = if on { RadioPower::On } else { RadioPower::Off };
                } else {
                    let _ = launcher::open("ms-settings:bluetooth");
                }
                self.rebuild(gfx)?;
            }
            Id::Share => {
                // Nearby sharing has no switch of its own outside Settings.
                let _ = launcher::open("ms-settings:nearby-sharing");
            }
            Id::Focus => {
                self.focus = !self.focus;
                FOCUS_ACTIVE.store(self.focus, Ordering::Release);
                if !set_focus(self.focus) {
                    let _ = launcher::open("ms-settings:quiethours");
                }
                push_focus_toast(self.focus);
                self.rebuild(gfx)?;
            }
            Id::Mirror => {
                let _ = launcher::open("DisplaySwitch.exe");
            }
            Id::TaskView => launcher::open_task_view(),
            Id::DarkMode => app::set_dark(!self.dark),
            Id::Calculator => {
                let _ = launcher::open("calc.exe");
            }
            Id::Timer => {
                let _ = launcher::open("ms-clock:");
            }
            Id::Screenshot => {
                let _ = launcher::open("ms-screenclip:");
            }
            Id::Adjust => {
                self.editing = !self.editing;
                self.add_sheet_open = false;
                self.rebuild(gfx)?;
            }
            Id::OpenAddSheet => {
                self.add_sheet_open = true;
                self.rebuild(gfx)?;
            }
            Id::CloseAddSheet => {
                self.add_sheet_open = false;
                self.rebuild(gfx)?;
            }
            Id::ResetLayout => {
                self.config = crate::control_layout::ControlConfig::default();
                crate::control_layout::save(&self.config);
                self.rebuild(gfx)?;
            }
            Id::RemoveModule(idx) => {
                if idx < self.config.modules.len() && self.config.modules.len() > 1 {
                    self.config.modules.remove(idx);
                    crate::control_layout::save(&self.config);
                    self.rebuild(gfx)?;
                }
            }
            Id::AddModule(avail_idx) => {
                let avail = crate::control_layout::available_to_add(&self.config.modules);
                if let Some(m) = avail.get(avail_idx).copied() {
                    self.config.modules.push(m);
                    crate::control_layout::save(&self.config);
                    self.rebuild(gfx)?;
                }
            }
            Id::MediaPrevious => self.send_media(media::Control::Previous),
            Id::MediaToggle => self.send_media(media::Control::PlayPause),
            Id::MediaNext => self.send_media(media::Control::Next),
            Id::Output => {
                crate::hud::poke();
                self.hide()?;
            }
            Id::Brightness | Id::Volume => {}
            Id::WifiJoin(index) => {
                if let Some(network) = self.networks.list.get(index) {
                    let _ = radios::connect(&network.ssid);
                }
                self.close_sheet()?;
                self.probe();
                self.rebuild(gfx)?;
            }
            Id::MoreNetworks | Id::WifiSettings => {
                let _ = launcher::open("ms-settings:network-wifi");
                self.hide()?;
            }
            Id::BluetoothBack => {
                self.close_sheet()?;
            }
            Id::BluetoothSwitch => {
                let on = !self.radios.bluetooth.is_on();
                if radios::set(RadioKind::Bluetooth, on) {
                    self.radios.bluetooth = if on { RadioPower::On } else { RadioPower::Off };
                    if let Some(w) = &self.bt_watch {
                        w.request_refresh();
                    }
                } else {
                    let _ = launcher::open("ms-settings:bluetooth");
                }
                self.reload_sheet(gfx)?;
                self.rebuild(gfx)?;
            }
            Id::BluetoothDevice(_index) => {
                // Direct user to Windows Bluetooth quick-connect for pairing/connection handoff.
                let _ = launcher::open("ms-settings:bluetooth");
                self.hide()?;
            }
            Id::BluetoothSettings => {
                let _ = launcher::open("ms-settings:bluetooth");
                self.hide()?;
            }
            Id::PhoneSettings => {
                crate::island::open_settings_section("phone");
                self.hide()?;
            }
        }
        Ok(())
    }

    fn send_media(&self, control: media::Control) {
        let (Some(watch), Some(track)) = (&self.media_watch, &self.track) else {
            return;
        };
        watch.send(track, control);
    }

    /// Wi-Fi or Bluetooth grows out into a detail sheet that covers the card.
    fn open_sheet(&mut self, gfx: &Gfx) -> Result<()> {
        self.open_sheet_kind(gfx, SheetKind::Wifi)
    }

    fn open_sheet_kind(&mut self, gfx: &Gfx, kind: SheetKind) -> Result<()> {
        self.sheet_kind = kind;
        if kind == SheetKind::Bluetooth
            && let Some(w) = &self.bt_watch
        {
            self.bt_devices = w.paired_devices();
            w.request_refresh();
        }
        if self.sheet_state == Sheet::Closed {
            self.sheet_state = Sheet::Growing;
            self.sheet_started = Some(Instant::now());
            self.sheet_progress = 0.0;
            self.start_animation(ANIM_TIMER, SHOW_MS);
        }
        self.reload_sheet(gfx)?;
        Ok(())
    }

    fn close_sheet(&mut self) -> Result<()> {
        if self.sheet_state != Sheet::Closed {
            self.sheet_state = Sheet::Closing;
            self.sheet_started = Some(Instant::now());
            self.start_animation(ANIM_TIMER, SHOW_MS);
        }
        Ok(())
    }

    fn dismiss_sheet(&mut self) -> Result<()> {
        self.sheet_state = Sheet::Closed;
        self.sheet_progress = 0.0;
        self.sheet_started = None;
        if let Some(panel) = &self.wifi_panel {
            panel.SetIsVisible(false)?;
        }
        if let Some(goo) = &self.goo_sprite {
            goo.SetIsVisible(false)?;
        }
        self.modules.SetOpacity(1.0)?;
        Ok(())
    }

    fn animate(&mut self) -> Result<()> {
        let now = Instant::now();
        let value = self.clock.advance();
        self.root.SetOpacity(value)?;
        if self.closing && value < 0.04 {
            // Last visible frame. The glass is inside the cards now, so there
            // is nothing window-level to switch off: the window goes and takes
            // the whole panel with it.
            // SAFETY: Timer and window are ours.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.animating = false;
            return Ok(());
        }
        if self.clock.settled()
            && !self.closing
            && matches!(self.sheet_state, Sheet::Closed | Sheet::Open)
        {
            // SAFETY: Our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
            }
            self.animating = false;
        }
        self.animate_sheet(now)?;
        Ok(())
    }

    /// A press anywhere outside closes the card, the way a system flyout does.
    /// The button is only read, never synthesized.
    fn watch_outside(&mut self) -> Result<()> {
        // For as long as this panel is up the volume card has nothing to add:
        // the panel carries the same level on its own slider. Keeping the
        // deadline fresh is what makes a gesture that pauses — or a write that
        // lands outside the press/release brackets — unable to raise it; a
        // one-off deadline set on press was outlived by both.
        crate::hud::suppress(u64::from(WATCH_MS) * 4);
        let down = left_button_down();
        let pressed = down && !self.left_down;
        self.left_down = down;
        if !pressed {
            return Ok(());
        }
        // The gesture that summoned the card ends with a release; ignore it.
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
        // A press on the menu bar is not "outside": the bar's own button
        // decides whether this card closes (§5.5.1 #8).
        if outside && !crate::menubar::bar_contains(point) {
            self.hide()?;
        }
        Ok(())
    }

}

fn left_button_down() -> bool {
    // SAFETY: Reads the state of a mouse button; no handles involved.
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0 }
}

/// Focus assist is one registry value: notifications enabled (`1`) is the
/// ordinary state, `0` is "do not disturb".
fn set_focus(on: bool) -> bool {
    // SAFETY: Opening, writing and closing a key this user owns. The value is
    // a DWORD whose address outlives each call.
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings"),
            Some(0),
            KEY_READ | KEY_SET_VALUE,
            &raw mut key,
        )
        .is_err()
        {
            return false;
        }
        let value = u32::from(!on).to_le_bytes();
        let written = RegSetValueExW(
            key,
            w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
            Some(0),
            REG_DWORD,
            Some(&value),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        written
    }
}

/// Reads focus assist. A missing value means Windows' default, which is on
/// (banners allowed).
fn focus_on() -> bool {
    // SAFETY: Reading a value under a key this user owns.
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings"),
            Some(0),
            KEY_READ,
            &raw mut key,
        )
        .is_err()
        {
            return false;
        }
        let mut kind = REG_VALUE_TYPE::default();
        let mut size = 4u32;
        let mut value = 1u32;
        let read = RegQueryValueExW(
            key,
            w!("NOC_GLOBAL_SETTING_TOASTS_ENABLED"),
            None,
            Some(&raw mut kind),
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
        .is_ok();
        let _ = RegCloseKey(key);
        // "Notifications enabled" is the opposite of focus.
        read && value == 0
    }
}

impl Center {
    fn new(gfx: &Gfx, dark: bool, glass: bool) -> Result<Self> {
        // SAFETY: A window class and a window are created on this UI thread;
        // the window lives until the process exits.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("WinovaControlCenter");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(center_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Winova Control Centre"),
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
        // Square corners, no shadow, no system Mica, plus native live
        // `HostBackdropBrush` enabled before `CreateDesktopWindowTarget`.
        let host_backdrop = window_frame::card_backdrop(hwnd, dark);
        let c = gfx.compositor.clone();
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

        // A machine without a controllable panel gets no display slider at all,
        // which is also 74 px shorter. The probe is two IOCTLs on a device
        // handle, not WMI: it answers in microseconds.
        let display = Display::open();
        let layout = Layout::new(display.is_some());
        // One factor for every internal distance, so the layout cannot drift
        // out of proportion — but it is allowed to go *below* the DPI factor:
        // at 150 % the natural size had every label at 16 px inside a card a
        // fifth of the screen wide, which read as blown up rather than as a
        // control panel. Half the screen's height, slightly under native size.
        // Compute zoom against the base (no-brightness) layout height so adding
        // an optional display slider never shrinks the entire Control Center.
        let screen_height = (screen.bottom - screen.top) as f32 / scale;
        let base_height = Layout::new(false).height;
        let zoom = (screen_height * PANEL_SHARE / base_height).clamp(0.88, 2.0);
        let scale = scale * zoom;
        let brightness_percent = display.as_ref().map_or(60, Display::percent);
        // Two spare pixels: the right-hand column rounds to exactly the
        // window's edge, and the compositor clips that last column.
        let width = (WIDTH * scale).round() + 2.0;
        let height = (layout.height * scale).round() + 2.0;

        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2::new(width, height))?;
        root.SetIsVisible(false)?;

        let modules = c.CreateContainerVisual()?;
        modules.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&modules)?;

        let goo = c.CreateContainerVisual()?;
        goo.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&goo)?;

        let sheet = c.CreateContainerVisual()?;
        sheet.SetSize(Vector2::new(width, height))?;
        root.Children()?.InsertAtTop(&sheet)?;

        target.SetRoot(&root)?;

        let mut center = Self {
            hwnd,
            target,
            compositor: c,
            root,
            modules,
            goo,
            sheet,
            wifi_panel: None,
            goo_sprite: None,
            goo_geometry: None,

            scale,
            dpi: scale / zoom,
            palette: Palette::of(!dark),
            screen,
            glass,
            drawn_glass: glass,
                    width,
            height,
            host_backdrop,

            shot: None,
            _plate_brushes: std::cell::RefCell::new(Vec::new()),

            open: false,
            clock: PanelClock::new(muelle_core::motion::omega::PANEL),
            closing: true,
            shown_at: Instant::now(),
            animating: false,
            sheet_state: Sheet::Closed,
            sheet_kind: SheetKind::Wifi,
            sheet_progress: 0.0,
            sheet_started: None,
            bt_hold_active: false,
            bt_hold_opened: false,
            bt_watch: bluetooth_battery::Watch::start(hwnd, BT_CHANGED),
            bt_devices: Vec::new(),
            bt_seen_initialized: false,
            bt_known_connected: std::collections::HashSet::new(),

            layout,
            config: crate::control_layout::load(),
            editing: false,
            add_sheet_open: false,
            hits: Vec::new(),
            sheet_hits: Vec::new(),
            hovers: Vec::new(),
            hover: None,
            inside: false,
            left_down: false,

            radios: Radios::default(),
            networks: Networks::default(),
            focus: focus_on(),
            dark,
            display,
            brightness_percent,

            volume: 0.0,
            muted: false,
            track: None,
            art_token: 0,

            sliders: Vec::new(),
            dragging: None,
            _audio: AudioWatch::new(hwnd.0 as isize, STATUS_CHANGED),
            media_watch: media::Watch::start(hwnd, MEDIA_CHANGED),
            _labels: Vec::new(),
        };
        center.adopt_radios();
        center.networks = radios::networks();
        if let Some(audio) = &mut center._audio
            && let Some((level, muted)) = audio.level()
        {
            center.volume = level;
            center.muted = muted;
        }
        center.track = center
            .media_watch
            .as_ref()
            .and_then(media::Watch::snapshot);
        Ok(center)
    }

    /// The Wi-Fi panel's height for the state it is about to show.
    ///
    /// It used to be a fixed 250, which left a third of the panel as empty
    /// glass whenever the radio was off or no network was saved. The list is
    /// capped at four rows, so this is bounded too.
    fn sheet_height(&self) -> f32 {
        match self.sheet_kind {
            SheetKind::Wifi => {
                let rows = if self.radios.wifi.is_on() {
                    self.networks.list.len().min(4) as f32
                } else {
                    0.0
                };
                SHEET_H_HEAD + 7.0 + rows * SHEET_ROW + 7.0 + SHEET_FOOT + 10.0
            }
            SheetKind::Bluetooth => {
                if !self.radios.bluetooth.is_on() {
                    return 52.0 + 1.0 + 72.0 + 1.0 + 38.0;
                }
                let count = self.bt_devices.len().min(6);
                let body = if count == 0 {
                    68.0
                } else {
                    24.0 + count as f32 * 40.0 + 6.0
                };
                52.0 + 1.0 + body + 1.0 + 38.0
            }
        }
    }

    /// Rebuilds whichever sub-sheet (Wi-Fi or Bluetooth) is currently active.
    fn reload_sheet(&mut self, gfx: &Gfx) -> Result<()> {
        if self.sheet_kind == SheetKind::Bluetooth {
            return self.reload_bluetooth_sheet(gfx);
        }
        let theme = self.theme();
        let c = self.compositor.clone();
        // The panel is rebuilt on every radio/media/theme change. Without this
        // its hit rectangles accumulated, and the stale ones won every lookup
        // because hits are searched back to front.
        self.sheet_hits.clear();

        // The height follows the list: a fixed 250 left a third of the panel as
        // empty glass whenever the radio was off or nothing was saved.
        let height = self.sheet_height();
        if self.wifi_panel.is_none() {
            let panel = c.CreateContainerVisual()?;
            panel.SetIsVisible(false)?;
            self.sheet.Children()?.InsertAtTop(&panel)?;
            self.wifi_panel = Some(panel);
        }
        let Some(panel) = self.wifi_panel.clone() else {
            return Ok(());
        };
        panel.SetSize(Vector2::new(self.px(WIDTH), self.px(height)))?;

        let rect = Rect::new(0.0, 0.0, WIDTH, height);
        let (card, content, _) = self.card(gfx, &theme, rect, 26.0, false)?;
        panel.Children()?.RemoveAll()?;
        panel.Children()?.InsertAtTop(&card)?;

        let mut labels: Vec<LabelBrush> = Vec::new();
        let on = self.radios.wifi.is_on();

        // Header: the same 34 px circle, the same two lines, and the switch.
        let (_, dot) = self.dot(&content, 34.0, 16.0, 10.0, on)?;
        let icon = if on {
            gfx.symbol_brush_tinted(
                symbol::WIFI_W,
                self.px(18.0) as u32,
                self.palette.accent,
            )?
        } else {
            self.glyph(gfx, symbol::WIFI_B, symbol::WIFI_W, 18.0)?
        };
        put(
            &c,
            &dot,
            &icon,
            (self.px(34.0) - icon.width) / 2.0,
            (self.px(34.0) - icon.height) / 2.0,
        )?;
        labels.push(icon);

        let title = gfx.text_brush_weighted("Wi-Fi", self.scale, LABEL, Weight::Regular, self.palette.ink)?;
        put(&c, &content, &title, 60.0 * self.scale, 14.0 * self.scale)?;
        let subtitle = if !on {
            // The list below repeats "off" when the radio is down; the header
            // is the one place that state belongs.
            crate::strings::text().control_center_off.to_string()
        } else {
            self.networks
                .connected
                .clone()
                .unwrap_or_else(|| crate::strings::text().control_center_no_network.to_string())
        };
        let sub = gfx.text_brush_fitted(
            &subtitle,
            self.scale,
            MICRO,
            false,
            self.palette.ink,
            self.px(150.0),
        )?;
        put(&c, &content, &sub, 60.0 * self.scale, 30.0 * self.scale)?;
        labels.push(title);
        labels.push(sub);

        // The radio switch, drawn as a switch rather than as a button.
        let track_w = self.px(40.0);
        let track_h = self.px(24.0);
        let switch_left = self.px(WIDTH - 16.0) - track_w;
        let switch_top = (self.px(SHEET_H_HEAD).round() - track_h) / 2.0;
        let track_geometry = c.CreateRoundedRectangleGeometry()?;
        track_geometry.SetSize(Vector2::new(track_w, track_h))?;
        track_geometry.SetCornerRadius(Vector2::new(track_h / 2.0, track_h / 2.0))?;
        let track_shape = c.CreateSpriteShapeWithGeometry(&track_geometry)?;
        track_shape.SetFillBrush(&c.CreateColorBrushWithColor(if on {
            self.palette.accent
        } else {
            self.palette.rail
        })?)?;
        let track = c.CreateShapeVisual()?;
        track.SetSize(Vector2::new(track_w, track_h))?;
        track.SetOffset(Vector3::new(switch_left, switch_top, 0.0))?;
        track.Shapes()?.Append(&track_shape)?;
        content.InsertAtTop(&track)?;

        let knob_d = track_h - self.px(4.0);
        let knob_geometry = c.CreateRoundedRectangleGeometry()?;
        knob_geometry.SetSize(Vector2::new(knob_d, knob_d))?;
        knob_geometry.SetCornerRadius(Vector2::new(knob_d / 2.0, knob_d / 2.0))?;
        let knob_shape = c.CreateSpriteShapeWithGeometry(&knob_geometry)?;
        knob_shape.SetFillBrush(&c.CreateColorBrushWithColor(rgb(255, 255, 255))?)?;
        let knob = c.CreateShapeVisual()?;
        knob.SetSize(Vector2::new(knob_d, knob_d))?;
        knob.SetOffset(Vector3::new(
            switch_left + if on { track_w - knob_d - self.px(2.0) } else { self.px(2.0) },
            switch_top + self.px(2.0),
            0.0,
        ))?;
        knob.Shapes()?.Append(&knob_shape)?;
        content.InsertAtTop(&knob)?;
        self.sheet_hits.push(Hit {
            rect: Rect::new((switch_left / self.scale) - 6.0, 0.0, 52.0, SHEET_H_HEAD),
            id: Id::WifiSwitch,
        });
        // The rest of the header closes the flyout, as the design's own panel
        // does. Without it the only way back was a click outside the window.
        self.sheet_hits.push(Hit {
            rect: Rect::new(0.0, 0.0, (switch_left / self.scale) - 6.0, SHEET_H_HEAD),
            id: Id::Wifi,
        });

        // The list.
        let mut y = SHEET_H_HEAD;
        let row_hits = self.sheet_rows(&c, gfx, &content, &mut y, &mut labels, on)?;
        self.sheet_hits.extend(row_hits);

        self._labels.extend(labels);
        Ok(())
    }

    /// macOS Control Center Bluetooth detail sheet (opened by long-pressing
    /// the Bluetooth round toggle >= 320 ms). Shows back chevron + title +
    /// pill switch, paired devices (connected pinned on top with circular blue
    /// medallion, tabular battery %, miniature battery bar & charging bolt),
    /// and footer links to Windows Bluetooth Settings & Winova Phone Sync.
    fn reload_bluetooth_sheet(&mut self, gfx: &Gfx) -> Result<()> {
        let theme = self.theme();
        let c = self.compositor.clone();
        self.sheet_hits.clear();

        let height = self.sheet_height();
        if self.wifi_panel.is_none() {
            let panel = c.CreateContainerVisual()?;
            panel.SetIsVisible(false)?;
            self.sheet.Children()?.InsertAtTop(&panel)?;
            self.wifi_panel = Some(panel);
        }
        let Some(panel) = self.wifi_panel.clone() else {
            return Ok(());
        };
        panel.SetSize(Vector2::new(self.px(WIDTH), self.px(height)))?;

        let rect = Rect::new(0.0, 0.0, WIDTH, height);
        let (card, content, _) = self.card(gfx, &theme, rect, 24.0, false)?;
        panel.Children()?.RemoveAll()?;
        panel.Children()?.InsertAtTop(&card)?;

        let mut labels: Vec<LabelBrush> = Vec::new();
        let on = self.radios.bluetooth.is_on();
        let accent_blue = if self.dark {
            rgb(0x0A, 0x84, 0xFF)
        } else {
            rgb(0x00, 0x7A, 0xFF)
        };
        let sub_ink = self.palette.sub;

        let scale = self.scale;
        let rule_color = self.palette.rule;
        let draw_rule = |at: f32| -> Result<()> {
            let geometry = c.CreateRoundedRectangleGeometry()?;
            geometry.SetSize(Vector2::new(((WIDTH - 24.0) * scale).round(), 1.0))?;
            let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
            sprite.SetFillBrush(&c.CreateColorBrushWithColor(rule_color)?)?;
            let visual = c.CreateShapeVisual()?;
            visual.SetSize(Vector2::new(((WIDTH - 24.0) * scale).round(), 1.0))?;
            visual.SetOffset(Vector3::new((12.0 * scale).round(), (at * scale).round(), 0.0))?;
            visual.Shapes()?.Append(&sprite)?;
            content.InsertAtTop(&visual)?;
            Ok(())
        };

        // Header: `‹  蓝牙` on left + macOS pill switch on right
        let head_h = 52.0;
        let chev = gfx.text_brush_colored(
            "‹",
            self.scale,
            18.0,
            Weight::Semibold,
            sub_ink,
        )?;
        put(
            &c,
            &content,
            &chev,
            self.px(14.0),
            (self.px(head_h) - chev.height) / 2.0 - self.px(1.0),
        )?;
        labels.push(chev);

        let title = gfx.text_brush_weighted(
            "蓝牙",
            self.scale,
            15.0,
            Weight::Semibold,
            self.palette.ink,
        )?;
        put(
            &c,
            &content,
            &title,
            self.px(32.0),
            (self.px(head_h) - title.height) / 2.0,
        )?;
        labels.push(title);

        let track_w = self.px(40.0);
        let track_h = self.px(24.0);
        let switch_left = self.px(WIDTH - 16.0) - track_w;
        let switch_top = (self.px(head_h) - track_h) / 2.0;
        let track_geometry = c.CreateRoundedRectangleGeometry()?;
        track_geometry.SetSize(Vector2::new(track_w, track_h))?;
        track_geometry.SetCornerRadius(Vector2::new(track_h / 2.0, track_h / 2.0))?;
        let track_shape = c.CreateSpriteShapeWithGeometry(&track_geometry)?;
        track_shape.SetFillBrush(&c.CreateColorBrushWithColor(if on {
            accent_blue
        } else {
            self.palette.rail
        })?)?;
        let track = c.CreateShapeVisual()?;
        track.SetSize(Vector2::new(track_w, track_h))?;
        track.SetOffset(Vector3::new(switch_left, switch_top, 0.0))?;
        track.Shapes()?.Append(&track_shape)?;
        content.InsertAtTop(&track)?;

        let knob_d = track_h - self.px(4.0);
        let knob_geometry = c.CreateRoundedRectangleGeometry()?;
        knob_geometry.SetSize(Vector2::new(knob_d, knob_d))?;
        knob_geometry.SetCornerRadius(Vector2::new(knob_d / 2.0, knob_d / 2.0))?;
        let knob_shape = c.CreateSpriteShapeWithGeometry(&knob_geometry)?;
        knob_shape.SetFillBrush(&c.CreateColorBrushWithColor(rgb(255, 255, 255))?)?;
        let knob = c.CreateShapeVisual()?;
        knob.SetSize(Vector2::new(knob_d, knob_d))?;
        knob.SetOffset(Vector3::new(
            switch_left + if on { track_w - knob_d - self.px(2.0) } else { self.px(2.0) },
            switch_top + self.px(2.0),
            0.0,
        ))?;
        knob.Shapes()?.Append(&knob_shape)?;
        content.InsertAtTop(&knob)?;

        self.sheet_hits.push(Hit {
            rect: Rect::new((switch_left / self.scale) - 6.0, 0.0, 56.0, head_h),
            id: Id::BluetoothSwitch,
        });
        self.sheet_hits.push(Hit {
            rect: Rect::new(0.0, 0.0, (switch_left / self.scale) - 6.0, head_h),
            id: Id::BluetoothBack,
        });

        let mut y = head_h;
        draw_rule(y)?;
        y += 1.0;

        if !on {
            let msg = gfx.text_brush_colored(
                "蓝牙已关闭",
                self.scale,
                LABEL,
                Weight::Medium,
                sub_ink,
            )?;
            put(
                &c,
                &content,
                &msg,
                (self.px(WIDTH) - msg.width) / 2.0,
                self.px(y + 18.0),
            )?;
            labels.push(msg);
            let hint = gfx.text_brush_colored(
                "开启后将显示已配对的设备",
                self.scale,
                MICRO,
                Weight::Regular,
                sub_ink,
            )?;
            put(
                &c,
                &content,
                &hint,
                (self.px(WIDTH) - hint.width) / 2.0,
                self.px(y + 40.0),
            )?;
            labels.push(hint);
            y += 72.0;
        } else if self.bt_devices.is_empty() {
            let msg = gfx.text_brush_colored(
                "暂无已配对设备",
                self.scale,
                LABEL,
                Weight::Medium,
                sub_ink,
            )?;
            put(
                &c,
                &content,
                &msg,
                (self.px(WIDTH) - msg.width) / 2.0,
                self.px(y + 24.0),
            )?;
            labels.push(msg);
            y += 68.0;
        } else {
            let sec = gfx.text_brush_colored(
                "设备",
                self.scale,
                11.0,
                Weight::Semibold,
                sub_ink,
            )?;
            put(&c, &content, &sec, self.px(16.0), self.px(y + 6.0))?;
            labels.push(sec);
            y += 24.0;

            let devices = self.bt_devices.clone();
            for (idx, dev) in devices.iter().take(6).enumerate() {
                let row_h = 40.0;
                let row_y = y;

                // Circular medallion: macOS system blue when connected, subtle neutral when paired/offline
                let med = self.px(28.0);
                let med_x = self.px(14.0);
                let med_y = self.px(row_y) + (self.px(row_h) - med) / 2.0;
                let mg = c.CreateRoundedRectangleGeometry()?;
                mg.SetSize(Vector2::new(med, med))?;
                mg.SetCornerRadius(Vector2::new(med / 2.0, med / 2.0))?;
                let ms = c.CreateSpriteShapeWithGeometry(&mg)?;
                ms.SetFillBrush(&c.CreateColorBrushWithColor(if dev.connected {
                    accent_blue
                } else if self.dark {
                    rgba(255, 255, 255, 26)
                } else {
                    rgba(0, 0, 0, 20)
                })?)?;
                let mv = c.CreateShapeVisual()?;
                mv.SetSize(Vector2::new(med, med))?;
                mv.SetOffset(Vector3::new(med_x, med_y, 0.0))?;
                mv.Shapes()?.Append(&ms)?;
                content.InsertAtTop(&mv)?;

                // Device kind glyph inside medallion (Segoe MDL2 / Fluent icons)
                let glyph_char = match dev.kind {
                    DeviceKind::Audio => '\u{E7F6}',
                    DeviceKind::Input => '\u{E962}',
                    DeviceKind::Phone => '\u{E8EA}',
                    DeviceKind::Wearable => '\u{E916}',
                    DeviceKind::Other => '\u{E702}',
                };
                let glyph_ink = if dev.connected {
                    crate::gfx::Ink::Light
                } else {
                    self.palette.ink
                };
                let g_brush = gfx.glyph_brush(&[(glyph_char, 1.0)], self.scale * 0.72, glyph_ink)?;
                put(
                    &c,
                    &content,
                    &g_brush,
                    med_x + (med - g_brush.width) / 2.0,
                    med_y + (med - g_brush.height) / 2.0,
                )?;
                labels.push(g_brush);

                // Right-side telemetry: battery % + miniature battery bar + charging bolt
                let right_edge = self.px(WIDTH - 14.0);
                let text_limit;
                if dev.connected {
                    if let Some(pct) = dev.battery {
                        // Miniature macOS battery outline + fill bar
                        let bw = self.px(21.0);
                        let bh = self.px(10.0);
                        let nub_w = self.px(2.0);
                        let bx = right_edge - bw - nub_w - self.px(1.5);
                        let by = self.px(row_y) + (self.px(row_h) - bh) / 2.0;

                        let body_g = c.CreateRoundedRectangleGeometry()?;
                        body_g.SetSize(Vector2::new(bw, bh))?;
                        body_g.SetCornerRadius(Vector2::new(self.px(3.0), self.px(3.0)))?;
                        let body_s = c.CreateSpriteShapeWithGeometry(&body_g)?;
                        body_s.SetStrokeBrush(&c.CreateColorBrushWithColor(sub_ink)?)?;
                        body_s.SetStrokeThickness(1.0)?;
                        let body_v = c.CreateShapeVisual()?;
                        body_v.SetSize(Vector2::new(bw, bh))?;
                        body_v.SetOffset(Vector3::new(bx, by, 0.0))?;
                        body_v.Shapes()?.Append(&body_s)?;
                        content.InsertAtTop(&body_v)?;

                        // Terminal nub
                        let nub_h = self.px(4.0);
                        let nub_g = c.CreateRoundedRectangleGeometry()?;
                        nub_g.SetSize(Vector2::new(nub_w, nub_h))?;
                        nub_g.SetCornerRadius(Vector2::new(1.0, 1.0))?;
                        let nub_s = c.CreateSpriteShapeWithGeometry(&nub_g)?;
                        nub_s.SetFillBrush(&c.CreateColorBrushWithColor(sub_ink)?)?;
                        let nub_v = c.CreateShapeVisual()?;
                        nub_v.SetSize(Vector2::new(nub_w, nub_h))?;
                        nub_v.SetOffset(Vector3::new(bx + bw + 1.0, by + (bh - nub_h) / 2.0, 0.0))?;
                        nub_v.Shapes()?.Append(&nub_s)?;
                        content.InsertAtTop(&nub_v)?;

                        // Battery fill bar
                        let inner_max = (bw - self.px(3.5)).max(2.0);
                        let fill_w = (inner_max * f32::from(pct.min(100)) / 100.0).max(2.0);
                        let fill_h = (bh - self.px(3.5)).max(2.0);
                        let fill_col = if dev.charging {
                            rgb(0x30, 0xD1, 0x58)
                        } else if pct <= 20 {
                            rgb(0xFF, 0x45, 0x3A)
                        } else {
                            rgb(0x30, 0xD1, 0x58)
                        };
                        let fg = c.CreateRoundedRectangleGeometry()?;
                        fg.SetSize(Vector2::new(fill_w, fill_h))?;
                        fg.SetCornerRadius(Vector2::new(self.px(1.5), self.px(1.5)))?;
                        let fs = c.CreateSpriteShapeWithGeometry(&fg)?;
                        fs.SetFillBrush(&c.CreateColorBrushWithColor(fill_col)?)?;
                        let fv = c.CreateShapeVisual()?;
                        fv.SetSize(Vector2::new(fill_w, fill_h))?;
                        fv.SetOffset(Vector3::new(bx + self.px(1.8), by + (bh - fill_h) / 2.0, 0.0))?;
                        fv.Shapes()?.Append(&fs)?;
                        content.InsertAtTop(&fv)?;

                        let pct_str = if dev.charging {
                            format!("⚡ {pct}%")
                        } else {
                            format!("{pct}%")
                        };
                        let pct_lbl = gfx.text_brush_colored(
                            &pct_str,
                            self.scale,
                            MICRO,
                            Weight::Medium,
                            if dev.charging { rgb(0x30, 0xD1, 0x58) } else { sub_ink },
                        )?;
                        let px_left = bx - self.px(6.0) - pct_lbl.width;
                        put(
                            &c,
                            &content,
                            &pct_lbl,
                            px_left,
                            self.px(row_y) + (self.px(row_h) - pct_lbl.height) / 2.0,
                        )?;
                        text_limit = (px_left - self.px(54.0)).max(self.px(80.0));
                        labels.push(pct_lbl);
                    } else {
                        let st_text = if dev.charging { "充电中 ⚡" } else { "已连接" };
                        let st_lbl = gfx.text_brush_colored(
                            st_text,
                            self.scale,
                            MICRO,
                            Weight::Regular,
                            if dev.charging { rgb(0x30, 0xD1, 0x58) } else { sub_ink },
                        )?;
                        let st_x = right_edge - st_lbl.width;
                        put(
                            &c,
                            &content,
                            &st_lbl,
                            st_x,
                            self.px(row_y) + (self.px(row_h) - st_lbl.height) / 2.0,
                        )?;
                        text_limit = (st_x - self.px(54.0)).max(self.px(80.0));
                        labels.push(st_lbl);
                    }
                } else {
                    let st_lbl = gfx.text_brush_colored(
                        "未连接",
                        self.scale,
                        MICRO,
                        Weight::Regular,
                        sub_ink,
                    )?;
                    let st_x = right_edge - st_lbl.width;
                    put(
                        &c,
                        &content,
                        &st_lbl,
                        st_x,
                        self.px(row_y) + (self.px(row_h) - st_lbl.height) / 2.0,
                    )?;
                    text_limit = (st_x - self.px(54.0)).max(self.px(80.0));
                    labels.push(st_lbl);
                }

                // Device name
                let name_lbl = gfx.text_brush_fitted(
                    &dev.name,
                    self.scale,
                    CAPTION,
                    dev.connected,
                    self.palette.ink,
                    text_limit,
                )?;
                let name_v = put(
                    &c,
                    &content,
                    &name_lbl,
                    self.px(50.0),
                    self.px(row_y) + (self.px(row_h) - name_lbl.height) / 2.0,
                )?;
                if !dev.connected {
                    name_v.SetOpacity(0.65)?;
                }
                labels.push(name_lbl);

                self.sheet_hits.push(Hit {
                    rect: Rect::new(8.0, row_y, WIDTH - 16.0, row_h),
                    id: Id::BluetoothDevice(idx),
                });
                y += row_h;
            }
            y += 6.0;
        }

        draw_rule(y)?;
        y += 1.0;

        // Footer: `蓝牙设置…` (left) & `手机互联…` (right)
        let foot_h = 38.0;
        let bt_set = gfx.text_brush_weighted(
            "蓝牙设置…",
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(
            &c,
            &content,
            &bt_set,
            self.px(16.0),
            self.px(y) + (self.px(foot_h) - bt_set.height) / 2.0,
        )?;
        labels.push(bt_set);
        self.sheet_hits.push(Hit {
            rect: Rect::new(0.0, y, WIDTH / 2.0, foot_h),
            id: Id::BluetoothSettings,
        });

        let phone_set = gfx.text_brush_weighted(
            "手机互联…",
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(
            &c,
            &content,
            &phone_set,
            self.px(WIDTH - 16.0) - phone_set.width,
            self.px(y) + (self.px(foot_h) - phone_set.height) / 2.0,
        )?;
        labels.push(phone_set);
        self.sheet_hits.push(Hit {
            rect: Rect::new(WIDTH / 2.0, y, WIDTH / 2.0, foot_h),
            id: Id::PhoneSettings,
        });

        self._labels.extend(labels);
        Ok(())
    }

    /// The network rows, their separators and the footer.
    fn sheet_rows(
        &self,
        c: &Compositor,
        gfx: &Gfx,
        content: &VisualCollection,
        y: &mut f32,
        labels: &mut Vec<LabelBrush>,
        radio_on: bool,
    ) -> Result<Vec<Hit>> {
        let mut hits: Vec<Hit> = Vec::new();
        let rule = |at: f32| -> Result<()> {
            let geometry = c.CreateRoundedRectangleGeometry()?;
            geometry.SetSize(Vector2::new(self.px(WIDTH - 24.0), 1.0))?;
            let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
            sprite.SetFillBrush(&c.CreateColorBrushWithColor(self.palette.rule)?)?;
            let visual = c.CreateShapeVisual()?;
            visual.SetSize(Vector2::new(self.px(WIDTH - 24.0), 1.0))?;
            visual.SetOffset(Vector3::new(self.px(12.0), self.px(at), 0.0))?;
            visual.Shapes()?.Append(&sprite)?;
            content.InsertAtTop(&visual)?;
            Ok(())
        };
        rule(*y)?;
        *y += 7.0;

        if radio_on {
            let rows = self.networks.list.clone();
            for (index, network) in rows.iter().take(4).enumerate() {
                let row_top = *y;
                let name = gfx.text_brush_fitted(
                    &network.ssid,
                    self.scale,
                    CAPTION,
                    network.connected,
                    self.palette.ink,
                    self.px(200.0),
                )?;
                let bars = self.glyph(gfx, symbol::WIFI_B, symbol::WIFI_W, 14.0)?;
                put(c, content, &bars, 12.0 * self.scale, (row_top + 8.0) * self.scale)?;
                put(c, content, &name, 34.0 * self.scale, (row_top + 7.0) * self.scale)?;
                labels.push(bars);
                labels.push(name);
                if network.connected {
                    let check = gfx.symbol_brush(symbol::CHECK_B, self.px(13.0) as u32)?;
                    put(
                        c,
                        content,
                        &check,
                        self.px(WIDTH - 20.0) - check.width,
                        (row_top + 8.0) * self.scale,
                    )?;
                    labels.push(check);
                } else if network.profile.is_some() {
                    // A profile means it can be joined without a password, so
                    // the row is a button.
                    hits.push(Hit {
                        rect: Rect::new(8.0, row_top, WIDTH - 16.0, 30.0),
                        id: Id::WifiJoin(index),
                    });
                } else {
                    let lock = self.glyph(gfx, symbol::LOCK_B, symbol::LOCK_W, 13.0)?;
                    put(
                        c,
                        content,
                        &lock,
                        self.px(WIDTH - 22.0) - lock.width,
                        (row_top + 8.0) * self.scale,
                    )?;
                    labels.push(lock);
                }
                *y += 30.0;
            }
        }
        rule(*y)?;
        *y += 7.0;

        // Footer: two ways out, both of them Windows' own.
        let more = gfx.text_brush_weighted(
            crate::strings::text().control_center_more_networks,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(c, content, &more, 20.0 * self.scale, y.round() * self.scale)?;
        labels.push(more);
        hits.push(Hit {
            rect: Rect::new(0.0, y.round() - 4.0, WIDTH / 2.0, 22.0),
            id: Id::MoreNetworks,
        });
        let settings = gfx.text_brush_weighted(
            crate::strings::text().control_center_wifi_settings,
            self.scale,
            CAPTION,
            Weight::Regular,
            self.palette.ink,
        )?;
        put(
            c,
            content,
            &settings,
            self.px(WIDTH - 20.0) - settings.width,
            y.round() * self.scale,
        )?;
        labels.push(settings);
        hits.push(Hit {
            // Only the right half of the footer. This used to be the whole
            // panel above the footer, and because hits are searched back to
            // front it swallowed the radio switch and every network row.
            rect: Rect::new(WIDTH / 2.0, y.round() - 4.0, WIDTH / 2.0, 22.0),
            id: Id::WifiSettings,
        });
        Ok(hits)
    }

    /// The grow/shrink pass. One rounded rectangle is all the "goo" needs when
    /// its width, height and corner radius follow the design's own keyframes:
    /// the radius overshoots to 46 in the middle, which is what makes the
    /// shape read as a drop being pulled out of the capsule rather than a
    /// rectangle being scaled.
    fn animate_sheet(&mut self, now: Instant) -> Result<()> {
        if self.sheet_state == Sheet::Closed {
            return Ok(());
        }
        let Some(started) = self.sheet_started else {
            return Ok(());
        };
        let elapsed = now.duration_since(started).as_secs_f32();
        let span = muelle_core::motion::duration::MORPH;
        let going_in = self.sheet_state == Sheet::Growing;
        let t = (elapsed / span).clamp(0.0, 1.0);
        let progress = if going_in { t } else { 1.0 - t };
        self.sheet_progress = progress;

        // A single easing for the whole growth; the keyframes are in the
        // geometry, not in the timing.
        let eased = ease_out(progress);
        let width = lerp(WIFI_GROW_W, WIDTH, eased);
        let height = lerp(WIFI_GROW_H, self.sheet_height(), eased);
        let corner = if eased < 0.45 {
            lerp(22.0, 46.0, eased / 0.45)
        } else {
            lerp(46.0, 26.0, (eased - 0.45) / 0.55)
        };
        if let Some(geometry) = &self.goo_geometry {
            geometry.SetSize(Vector2::new(self.px(width), self.px(height)))?;
            geometry.SetCornerRadius(Vector2::new(self.px(corner), self.px(corner)))?;
        }
        if let Some(goo) = &self.goo_sprite {
            goo.SetSize(Vector2::new(self.px(width), self.px(height)))?;
            // The outline is only the transition: 0 at the start, half-way
            // through the grow, and gone by the time the panel is solid.
            let alpha = if going_in {
                if t < 0.09 {
                    t / 0.09 * 0.55
                } else if t < 0.8 {
                    0.55
                } else {
                    0.55 * (1.0 - (t - 0.8) / 0.2)
                }
            } else {
                0.55 * (1.0 - t)
            };
            goo.SetOpacity(alpha.clamp(0.0, 1.0))?;
            goo.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
        }
        // The modules fade out as the panel grows, and back in as it shrinks.
        self.modules.SetOpacity((1.0 - eased * 1.6).clamp(0.0, 1.0))?;

        if let Some(panel) = &self.wifi_panel {
            let shown = progress >= 0.65;
            panel.SetIsVisible(shown)?;
            if shown {
                let alpha = ((progress - 0.65) / 0.35).clamp(0.0, 1.0);
                panel.SetOpacity(alpha)?;
            }
        }

        if t >= 1.0 {
            match self.sheet_state {
                Sheet::Growing => {
                    self.sheet_state = Sheet::Open;
                    self.sheet_started = None;
                    if let Some(goo) = &self.goo_sprite {
                        goo.SetIsVisible(false)?;
                    }
                }
                Sheet::Closing => {
                    self.dismiss_sheet()?;
                }
                _ => {}
            }
            if self.clock.settled() {
                // SAFETY: Our own timer.
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), ANIM_TIMER);
                }
                self.animating = false;
            }
        }
        Ok(())
    }

    /// Draws the outline layer once: a shape that `animate_sheet` then resizes
    /// and fades. It sits above the modules and below the panel.
    fn ensure_goo(&mut self) -> Result<()> {
        if self.goo_sprite.is_some() {
            return Ok(());
        }
        let c = self.compositor.clone();
        let geometry = c.CreateRoundedRectangleGeometry()?;
        geometry.SetSize(Vector2::new(self.px(WIFI_GROW_W), self.px(WIFI_GROW_H)))?;
        geometry.SetCornerRadius(Vector2::new(self.px(22.0), self.px(22.0)))?;
        let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
        let tint = if self.palette.light {
            rgba(246, 246, 248, 255)
        } else {
            rgba(32, 34, 38, 255)
        };
        shape.SetFillBrush(&c.CreateColorBrushWithColor(tint)?)?;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(Vector2::new(self.px(WIFI_GROW_W), self.px(WIFI_GROW_H)))?;
        visual.Shapes()?.Append(&shape)?;
        visual.SetIsVisible(false)?;
        self.goo.Children()?.InsertAtTop(&visual)?;
        self.goo_sprite = Some(visual);
        self.goo_geometry = Some(geometry);
        Ok(())
    }
}

fn ease_out(t: f32) -> f32 {
    // The design's cubic-bezier(.35,.06,.2,1): fast away from the capsule,
    // long settle at the end.
    1.0 - (1.0 - t).powi(3) * (1.0 - 0.15 * t)
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t.clamp(0.0, 1.0)
}

/// The Wi-Fi panel: its header band, one network row, its footer, and the
/// tallest it ever gets (four networks plus both).
const SHEET_ROW: f32 = 30.0;
const SHEET_FOOT: f32 = 26.0;
const SHEET_H_HEAD: f32 = 44.0;
const WIFI_GROW_W: f32 = 156.0;
const WIFI_GROW_H: f32 = 62.0;

unsafe extern "system" fn center_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let (x, y) = point_of(l);
            with_center(|center, gfx| center.press(gfx, x, y));
            // SAFETY: Captures the pointer for this window while the button is
            // down, so a drag that leaves the card still reports.
            unsafe {
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            with_center(|center, gfx| center.release(gfx));
            // SAFETY: Balances the capture taken on mouse-down.
            unsafe {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_of(l);
            // A drag must follow the pointer; hover only matters when no
            // button is down. This used to call `move_to` alone, so the fill
            // and the knob jumped to the click and then froze: the slider
            // looked like a set of buttons.
            with_center(|center, _| {
                // A release that landed in another window leaves the drag
                // armed; the physical button is the truth.
                if center.dragging.is_some() && !left_button_down() {
                    center.dragging = None;
                }
                if center.dragging.is_some() {
                    center.drag_to(x, y);
                } else {
                    center.move_to(x, y)?;
                }
                Ok(())
            });
            if !CENTER.with(|cell| cell.try_borrow().is_ok_and(|slot| slot.as_ref().is_some_and(|center| center.inside))) {
                track_leave(hwnd);
            }
            with_center(|center, _| {
                center.inside = true;
                Ok(())
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_center(|center, _| {
                center.inside = false;
                center.leave()
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == ANIM_TIMER => {
            CENTER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(center) = slot.as_mut()
                {
                    let _ = center.animate();
                }
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == WATCH_TIMER => {
            CENTER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(center) = slot.as_mut()
                    && center.open
                {
                    let _ = center.watch_outside();
                }
            });
            LRESULT(0)
        }
        WM_TIMER if w.0 == BT_HOLD_TIMER => {
            unsafe {
                let _ = KillTimer(Some(hwnd), BT_HOLD_TIMER);
            }
            with_center(|center, gfx| {
                if center.bt_hold_active && center.left_down && center.open {
                    center.bt_hold_opened = true;
                    center.open_sheet_kind(gfx, SheetKind::Bluetooth)?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        BT_CHANGED => {
            with_center(|center, gfx| {
                let Some(watch) = &center.bt_watch else {
                    return Ok(());
                };
                let paired = watch.paired_devices();
                let current_connected: std::collections::HashSet<String> = paired
                    .iter()
                    .filter(|d| d.connected)
                    .map(|d| d.id.clone())
                    .collect();
                if center.bt_seen_initialized && !crate::sidecars::bt_sync_enabled() {
                    for dev in &paired {
                        if dev.connected
                            && dev.kind == DeviceKind::Phone
                            && !center.bt_known_connected.contains(&dev.id)
                        {
                            crate::island::show_bt_feature_prompt(
                                dev.id.clone(),
                                dev.name.clone(),
                            );
                        }
                    }
                }
                center.bt_seen_initialized = true;
                center.bt_known_connected = current_connected;
                center.bt_devices = paired;
                if center.open
                    && center.sheet_state != Sheet::Closed
                    && center.sheet_kind == SheetKind::Bluetooth
                {
                    center.reload_sheet(gfx)?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        STATUS_CHANGED => {
            with_center(|center, gfx| {
                if let Some(audio) = &mut center._audio
                    && let Some((level, muted)) = audio.level()
                {
                    center.volume = level;
                    center.muted = muted;
                    // Only the slider moves; nothing else depends on the level.
                    let _ = center.set_slider(Slider::Volume, level);
                }
                center.refresh_theme(gfx)
            });
            LRESULT(0)
        }
        MEDIA_CHANGED => {
            with_center(|center, gfx| {
                center.track = center
                    .media_watch
                    .as_ref()
                    .and_then(media::Watch::snapshot);
                if center.open {
                    center.rebuild(gfx)?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        PROBE_DONE => {
            with_center(|center, gfx| {
                center.adopt_radios();
                center.networks = radios::networks();
                if center.open {
                    center.rebuild(gfx)?;
                }
                Ok(())
            });
            LRESULT(0)
        }
        TOGGLE_ASKS => {
            with_center(|center, gfx| {
                if center.open {
                    center.hide()
                } else {
                    let (dark, glass) = app::shell_theme();
                    center.dark = dark;
                    center.glass = glass;
                    center.palette = Palette::of(!dark);
                    center.show(gfx)
                }
            });
            LRESULT(0)
        }
        THEME_ASKS => {
            let packed = THEME.load(Ordering::Acquire);
            with_center(|center, gfx| {
                center.dark = packed & 1 != 0;
                center.glass = packed & 2 != 0;
                center.refresh_theme(gfx)
            });
            LRESULT(0)
        }
        CLOSE_ASKS => {
            with_center(|center, _| center.hide());
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: Our own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn point_of(l: LPARAM) -> (f32, f32) {
    let x = (l.0 & 0xFFFF) as i16 as f32;
    let y = ((l.0 >> 16) & 0xFFFF) as i16 as f32;
    let scale = CENTER.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|slot| slot.as_ref().map(|center| center.scale))
            .unwrap_or(1.0)
    });
    (x / scale, y / scale)
}

fn track_leave(hwnd: HWND) {
    // SAFETY: Asks to be told when the pointer leaves our own window.
    unsafe {
        let mut track = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
            cbSize: size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
            dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&raw mut track);
    }
}

fn with_center(action: impl FnOnce(&mut Center, &Gfx) -> Result<()>) {
    crate::app::with_gfx(|gfx| {
        CENTER.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut()
                && let Some(center) = slot.as_mut()
            {
                let _ = action(center, gfx);
            }
        });
    });
}

impl Center {
    /// Follows the shell's surface choice. Rebuilds only what the colour
    /// touches; the window's own frame is left alone.
    fn refresh_theme(&mut self, gfx: &Gfx) -> Result<()> {
        let dark = self.dark;
        let glass = self.glass;
        let palette = Palette::of(!dark);
        if palette.light == self.palette.light && glass == self.drawn_glass {
            return Ok(());
        }
        self.palette = palette;
        self.glass = glass;
        // Rebuild the goo morph layer on next sheet expand so it picks up the new theme tint.
        if let Some(visual) = self.goo_sprite.take() {
            let _ = self.goo.Children().and_then(|c| c.Remove(&visual));
        }
        self.goo_geometry = None;
        window_frame::card(self.hwnd, dark);
        if self.open {
            self.rebuild(gfx)?;
        }
        Ok(())
    }
}

/// Creates the card. Called once, from the dock's UI thread.
pub fn start(gfx: &Gfx, dark: bool, glass: bool) -> Result<()> {
    let mut center = Center::new(gfx, dark, glass)?;
    center.ensure_goo()?;
    WINDOW.store(center.hwnd.0 as isize, Ordering::Release);
    CENTER.with(|cell| *cell.borrow_mut() = Some(center));
    Ok(())
}

pub fn stop() {
    let taken = CENTER.with(|cell| cell.borrow_mut().take());
    if let Some(center) = taken {
        // SAFETY: A window this module created; destroyed outside the RefCell borrow.
        unsafe {
            let _ = DestroyWindow(center.hwnd);
        }
    }
    WINDOW.store(0, Ordering::Release);
}

/// Shows or hides the card. Posted rather than called: the menu bar dispatches
/// its clicks while the dock's state is borrowed, so the card answers from its
/// own message loop, the way the volume card does.
pub fn toggle() {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            TOGGLE_ASKS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

#[allow(dead_code)]
pub fn is_open() -> bool {
    CENTER.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|slot| slot.as_ref().map(|center| center.open))
            .unwrap_or(false)
    })
}

/// Hides the card, whoever asked.
///
/// Posted, never called: the menu bar dispatches its clicks while the dock's
/// state is mutably borrowed, so `with_gfx` — which the card needs to run its
/// close animation — could not take it a second time and the call was silently
/// dropped. The card stayed on screen, its button read "closed" and reopened it,
/// and the button could never turn the card off (§5.5.1 #8).
pub fn dismiss() {
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            CLOSE_ASKS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// The shell changed its surface. Posted rather than applied: the caller is
/// usually the dock, mid-way through changing its own config, and the card
/// answers from its own message loop.
pub fn set_theme(dark: bool, glass: bool) {
    THEME.store((u32::from(dark)) | (u32::from(glass) << 1), Ordering::Release);
    let hwnd = WINDOW.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    // SAFETY: Posts to a window this module created.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            THEME_ASKS,
            WPARAM(0),
            LPARAM(0),
        );
    }
}
