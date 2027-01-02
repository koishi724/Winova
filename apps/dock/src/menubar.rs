//! Minimal macOS-style menu bar across the top of the screen.
//!
//! Hiding the Windows taskbar also hides its clock and status area; this bar
//! brings them back: the name of the app in front, the battery, a control
//! center button (opens the Windows quick settings: network, volume,
//! brightness) and the date and time (opens the notification center).
//!
//! Cost while idle: one timer that fires once a minute, on the minute, to
//! redraw the clock. Everything else is event-driven.
//!
//! With auto-hide on, the bar reserves no space and stays off screen; a thin
//! strip along the top edge reveals it while the pointer is there.
//!
//! Status items, right to left as on a Mac: clock, control center, search,
//! network, volume, battery, then Task View and Widgets. Search, Task View and
//! Widgets appear only if the user has them on the Windows taskbar. Network
//! and volume changes arrive as `STATUS_CHANGED`; nothing polls.

use crate::type_scale::{BODY, CAPTION, LABEL, NUMBER, STRONG};
use anyhow::Result;
use muelle_shell::{
    appbar::{AppBar, Edge},
    icons::IconImage,
    launcher,
    status::{self, AudioWatch, Network, NetworkWatch, Privacy, TaskbarButtons, Volume},
    system::{self, Battery},
    tray::{Key, TrayIcon},
    watch::RegistryWatch,
};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionBrush, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
            SpriteVisual, VisualCollection,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LBUTTON, VK_MBUTTON,
            VK_RBUTTON,
        },
        UI::WindowsAndMessaging::{
            CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos,
            GetWindowLongW, GetWindowRect, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
            IDC_HAND, KillTimer, LoadCursorW, MSLLHOOKSTRUCT, PostMessageW, RegisterClassW,
            SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetCursor, SetTimer, SetWindowPos, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
            WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_RBUTTONUP,
            WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMECHANGE, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        },
    },
    Foundation::TimeSpan,
    core::{Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    app,
    gfx::{Gfx, Ink, LabelBrush},
    strings,
    top_scrim::TopScrim,
    usage::{
        self, ActiveProviders, Monitor as UsageMonitor, Provider, ProviderUsage, Snapshot, State,
    },
    window_frame,
};
use muelle_canvas::Weight;

// Logical pixels.
const HEIGHT: f32 = 28.0;
const SIDE_MARGIN: f32 = 14.0;
/// Between the brand mark and the app name at the left end.
const MARK_GAP: f32 = 6.0;
const ITEM_GAP: f32 = 16.0;
/// Extra clickable room around an item.
const HIT_SLOP: f32 = 7.0;

/// Notification-area icons: 16 px square, the same distance apart as the
/// status items next to them, so the right end of the bar reads as one row.
const TRAY_ICON: f32 = 16.0;
const TRAY_GAP: f32 = ITEM_GAP;
/// An icon leaving collapses in place while the row closes up behind it.
const TRAY_SHRINK_SECONDS: f32 = 0.16;
/// Keyframes per animation: the compositor interpolates straight lines between
/// them, so a sampled curve needs enough of them to read as a curve.
const TRAY_STEPS: usize = 16;
/// The button that reveals icons that do not fit.
const TRAY_OVERFLOW_WIDTH: f32 = 20.0;
/// The overflow panel is a 4-column grid of 28 px slots.
const TRAY_PANEL_COLUMNS: usize = 4;
const TRAY_PANEL_SLOT: f32 = 28.0;
const TRAY_PANEL_ICON: f32 = 16.0;
const TRAY_PANEL_PADDING: f32 = 8.0;

/// How long the pointer must rest on the top edge before a hidden bar shows.
/// Just passing through, on the way to a window's close button or a browser
/// tab, does not reveal it.
const REVEAL_DWELL_MS: u32 = 250;
const REVEAL_TIMER: usize = 2;
/// Active only while an island dropdown is open, replacing a UI-thread
/// `WH_MOUSE_LL` hook with zero-cost idle behavior.
const ISLAND_OUTSIDE_TIMER: usize = 3;
const ISLAND_OUTSIDE_MS: u32 = 50;
/// Posted by the edge hook when the pointer reaches or leaves the top edge.
const EDGE_ENTER: u32 = WM_APP + 26;
const EDGE_LEAVE: u32 = WM_APP + 27;

const CLOCK_TIMER: usize = 1;
#[allow(dead_code)]
const ISLAND_SINGLE_WIDTH: f32 = 145.0;
#[allow(dead_code)]
const ISLAND_EXPANDED_WIDTH: f32 = 440.0;
const ISLAND_ROW_HEIGHT: f32 = 118.0;
#[allow(dead_code)]
const ISLAND_CARD_HEIGHT: f32 = 108.0;
const WM_POWERBROADCAST: u32 = 0x0218;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// AppBar notifications need a message id; the bar ignores them.
const APPBAR_CALLBACK: u32 = WM_APP + 20;
/// Posted by the network and audio watches.
const STATUS_CHANGED: u32 = WM_APP + 21;
/// Posted by the bar to itself to update from the message loop.
const TICK: u32 = WM_APP + 22;
const USAGE_CHANGED: u32 = WM_APP + 23;
const DISMISS_ISLAND: u32 = WM_APP + 24;
/// The tray host reports a new icon list.
pub(crate) const TRAY_CHANGED: u32 = WM_APP + 29;
/// Posted when an app starts or stops using the microphone or camera.
const PRIVACY_CHANGED: u32 = WM_APP + 25;
/// The volume card closed itself (its timeout, or a click outside it), so the
/// chip it left on the speaker has to go with it.
const HUD_CLOSED: u32 = WM_APP + 30;
/// The network sheet went away on its own (click outside, Settings opened).
const NETWORK_CLOSED: u32 = WM_APP + 32;
/// A card of ours was closed by something other than the bar — the wallpaper
/// was clicked, the foreground changed, a row closed it. `wParam` is the chip
/// code, so the bar can drop the "selected" mark the button left behind.
const CARD_CLOSED: u32 = WM_APP + 33;
/// The chips a card can own: the button that opened it.
pub const CHIP_QUICK_SETTINGS: usize = 1;
pub const CHIP_NOTIFICATIONS: usize = 2;
/// `wParam` of WM_SETTINGCHANGE when the work area changes, which every
/// AppBar reservation (the dock's, this bar's) causes.
const SPI_SETWORKAREA: usize = 0x002F;
/// A `TICK` is already posted.
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static TRIGGERS_LEFT: AtomicI32 = AtomicI32::new(0);
static TRIGGERS_RIGHT: AtomicI32 = AtomicI32::new(0);
static PANEL_LEFT: AtomicI32 = AtomicI32::new(0);
static PANEL_RIGHT: AtomicI32 = AtomicI32::new(0);
static BAR_TOP: AtomicI32 = AtomicI32::new(0);
static BAR_BOTTOM: AtomicI32 = AtomicI32::new(0);
static PANEL_BOTTOM: AtomicI32 = AtomicI32::new(0);
/// The live bar, so the volume card can tell the bar it closed without either
/// one holding a reference to the other.
static BAR_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// The hidden bar's window, for the edge hook; 0 while no hook is installed.
static EDGE_HOOK_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// The row of the top edge and its span, in screen pixels.
static EDGE_TOP: AtomicI32 = AtomicI32::new(0);
static EDGE_LEFT: AtomicI32 = AtomicI32::new(0);
static EDGE_RIGHT: AtomicI32 = AtomicI32::new(0);
/// The pointer is on the edge and `EDGE_ENTER` was posted.
static EDGE_ARMED: AtomicBool = AtomicBool::new(false);

use crate::symbols as symbol;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    /// The name of the app in front, at the left end. Opens the system menu.
    App,
    QuickSettings,
    /// The network glyph: opens the network sheet, which is its own surface
    /// rather than a page of the control centre. They used to share
    /// `QuickSettings`, and since the chip is chosen by action, clicking one
    /// lit the other.
    Network,
    Notifications,
    Sound,
    Search,
    TaskView,
    Widgets,
    InputLanguage,
    Microphone,
    Camera,
    /// A notification-area icon, by index into the bar's snapshot.
    Tray(usize),
    /// Opens the panel with the notification-area icons that do not fit.
    TrayOverflow,
    /// The sliver at the very edge: minimize every app window, or bring back
    /// the ones minimized last (Win+D).
    ShowDesktop,
}

/// Network, volume and taskbar buttons, read only when Windows reports a change.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Status {
    network: Network,
    volume: Option<Volume>,
    buttons: TaskbarButtons,
    privacy: Privacy,
}

/// What the bar was last drawn for.
#[derive(Clone, PartialEq)]
struct Look {
    screen: RECT,
    scale: f32,
    light: bool,
    /// The wallpaper behind the bar is dark, so its labels are white and its
    /// wash is black. Measured from the screen; see
    /// `system::top_backdrop_is_dark`.
    dark_backdrop: bool,
    /// The frosted switch, with `system::transparency_enabled` already
    /// folded in: false means no blur and an opaque island.
    glass: bool,
    app_name: String,
    clock: String,
    /// The input language indicator, when more than one is installed.
    input: Option<String>,
    /// The button the user clicked last; it keeps a rounded chip.
    selected: Option<Action>,
    battery: Option<Battery>,
    status: Status,
    usage: Snapshot,
    usage_enabled: bool,
    active_providers: ActiveProviders,
    panel: Option<Island>,
    usage_refreshing: bool,
    /// The tray overflow panel is open.
    tray_panel: bool,
    /// Bumped when the tray host reports a different icon list; the icons are
    /// not part of `Look` (their pixels are expensive to compare).
    tray_revision: u64,
}

impl Look {
    fn panel_height(&self) -> f32 {
        match self.panel {
            Some(Island::Usage) => 74.0 + self.active_providers.count() as f32 * ISLAND_ROW_HEIGHT,
            None => 0.0,
        }
    }
}

/// The bar has one island: AI usage. Media lives in the HUD, so the bar does
/// not duplicate it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Island {
    Usage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Span {
    left: f32,
    right: f32,
}

/// Which of the bar's own cards (control centre, notifications, network) was up
/// when a press arrived. Their watchers no longer close them for a press on the
/// bar; that press belongs to the button, and this is what it acted on.
#[derive(Clone, Copy, Debug, Default)]
struct Cards {
    settings: bool,
    notifications: bool,
    network: bool,
    sound: bool,
}

impl Span {
    fn width(self) -> f32 {
        self.right - self.left
    }
}

#[derive(Clone, Copy)]
enum IslandAction {
    Toggle(Island),
    Refresh,
}

struct IslandHit {
    bounds: (f32, f32, f32, f32),
    action: IslandAction,
}

impl IslandHit {
    fn at(&self, x: f32, y: f32) -> bool {
        let (left, top, right, bottom) = self.bounds;
        x >= left && x < right && y >= top && y < bottom
    }
}

/// One cell of the overflow panel, keyed by the icon's original index.
struct TrayHit {
    bounds: (f32, f32, f32, f32),
    index: usize,
}

impl TrayHit {
    fn at(&self, x: f32, y: f32) -> bool {
        let (left, top, right, bottom) = self.bounds;
        x >= left && x < right && y >= top && y < bottom
    }
}

pub struct MenuBar {
    hwnd: HWND,
    target: DesktopWindowTarget,
    appbar: Option<AppBar>,
    app_name: String,
    look: Option<Look>,
    /// Dark or light: the bar shares the dock's surface choice.
    dark: bool,
    /// The dock's frosted switch; the bar shares that too.
    glass_blur: bool,
    /// Clickable spans, in window pixels.
    zones: Vec<(f32, f32, Action)>,
    /// The wash under the bar, in a window of its own so that it sits below
    /// the application windows instead of over them.
    scrim: TopScrim,
    /// The button the user clicked last; it keeps a rounded "selected" chip
    /// until another one is clicked.
    selected: Option<Action>,
    visible: bool,
    /// When a fullscreen app owns the screen, the bar stays shown (no
    /// `SWP_HIDEWINDOW` / DWM surface teardown) but drops out of the topmost
    /// band right behind that window so it returns at frame 0 on exit.
    fullscreen_behind: Option<isize>,
    auto_hide: bool,
    /// With auto-hide on: the pointer is at the top edge, so the bar shows.
    revealed: bool,
    /// Current visual tree and where the full bar goes on screen.
    root: Option<ContainerVisual>,
    bounds: RECT,
    status: Status,
    usage: Option<UsageMonitor>,
    panel: Option<Island>,
    visual_height: i32,
    triggers_span: Span,
    panel_span: Span,
    island_hits: Vec<IslandHit>,
    /// True while `ISLAND_OUTSIDE_TIMER` is armed for an open island dropdown.
    outside_watch_active: bool,
    /// Watches the top edge while the bar auto-hides.
    edge_watch: Option<EdgeWatch>,
    /// Held for their callbacks; dropping them unsubscribes.
    _network: Option<NetworkWatch>,
    /// Hears when apps start or stop using the microphone or camera.
    privacy_watch: Option<RegistryWatch>,
    /// Energy saver on or off arrives as `WM_POWERBROADCAST`; glass follows.
    _saver_watch: muelle_shell::power::SaverWatch,
    audio: Option<AudioWatch>,
    /// Notification-area icons, refreshed when the tray host reports a change.
    tray: Vec<TrayIcon>,
    /// Icons that did not fit, by original index into `tray`.
    tray_hidden: Vec<usize>,
    /// Panel cells, in window coordinates.
    tray_hits: Vec<TrayHit>,
    /// The overflow panel is open.
    tray_panel: bool,
    /// Changes whenever `tray` changes, to force a redraw.
    tray_revision: u64,
    /// Where each notification icon stood when the bar last drew it, with the
    /// pixels: an icon that has just gone is drawn once more, shrinking, so the
    /// row closes up behind it instead of jumping (§5.5.1 #7).
    tray_seen: Vec<(Key, f32, IconImage)>,
    /// Screen rectangles of the tray icons drawn this frame, for
    /// `Shell_NotifyIconGetRect`.
    tray_rects: Vec<(Key, RECT)>,
    /// Where a hidden icon's tray entry is (overflow button or tray edge).
    tray_fallback: Option<RECT>,
    /// Tray activation requested by the last click. Forwarded after the click
    /// handler returns, because the app state is already borrowed there.
    pending_tray: Option<(usize, u32)>,
    /// "Show desktop" requested by the last click. Forwarded by the app in the
    /// same borrow, like `pending_tray` (see §10.24).
    pending_desktop: bool,
    /// Whether the bar belongs to the topmost band. Cleared while another
    /// process shows a menu of its own, which would otherwise land under it.
    topmost: bool,
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => launcher::note_menu_bar_press(),
        WM_LBUTTONUP => {
            let x = (l.0 & 0xFFFF) as i16;
            let y = (l.0 >> 16) as i16;
            app::menu_bar_clicked(f32::from(x), f32::from(y));
        }
        WM_MOUSEMOVE => {
            let x = (l.0 & 0xFFFF) as i16;
            let y = (l.0 >> 16) as i16;
            app::menu_bar_pointer_moved(f32::from(x), f32::from(y));
        }
        WM_MOUSELEAVE => app::menu_bar_hover(false),
        DISMISS_ISLAND => app::menu_bar_dismiss_island(),
        PRIVACY_CHANGED => app::menu_bar_privacy_changed(),
        TRAY_CHANGED => app::menu_bar_tray_changed(),
        WM_RBUTTONUP => {
            let x = (l.0 & 0xFFFF) as i16;
            let y = (l.0 >> 16) as i16;
            app::menu_bar_right_clicked(f32::from(x), f32::from(y));
        }
        WM_SETCURSOR => {
            let mut point = POINT::default();
            // SAFETY: The point is a valid output for the current pointer location.
            if unsafe { GetCursorPos(&mut point) }.is_ok() && app::menu_bar_has_action(point) {
                // SAFETY: The stock hand cursor is owned by Windows.
                if let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) } {
                    unsafe { SetCursor(Some(hand)) };
                    return LRESULT(1);
                }
            }
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        WM_NCHITTEST => {
            let x = (l.0 & 0xFFFF) as i16 as i32;
            let y = (l.0 >> 16) as i16 as i32;
            if y >= BAR_BOTTOM.load(Ordering::Relaxed)
                && y < PANEL_BOTTOM.load(Ordering::Relaxed)
                && (x < PANEL_LEFT.load(Ordering::Relaxed)
                    || x >= PANEL_RIGHT.load(Ordering::Relaxed))
            {
                return LRESULT(-1);
            }
            // SAFETY: Default hit testing for the bar and the island.
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        // The minute changed, the charger was plugged or unplugged, the
        // network or volume changed, or a Windows setting (taskbar buttons).
        // Nothing the bar shows depends on the work area.
        WM_SETTINGCHANGE if w.0 == SPI_SETWORKAREA => {}
        EDGE_ENTER => {
            // SAFETY: A timer on our own window; setting it again restarts it.
            unsafe {
                SetTimer(Some(hwnd), REVEAL_TIMER, REVEAL_DWELL_MS, None);
            }
        }
        EDGE_LEAVE => {
            // SAFETY: Our own timer.
            unsafe {
                let _ = KillTimer(Some(hwnd), REVEAL_TIMER);
            }
        }
        WM_TIMER if w.0 == REVEAL_TIMER => app::menu_bar_edge_rested(),
        WM_TIMER if w.0 == ISLAND_OUTSIDE_TIMER => {
            if outside_click_detected() {
                app::menu_bar_dismiss_island();
            }
        }
        HUD_CLOSED => app::menu_bar_hud_closed(),
        NETWORK_CLOSED => app::menu_bar_network_closed(),
        CARD_CLOSED => app::menu_bar_card_closed(w.0 as usize),
        // Some of these are sent while the dock is busy reserving space, and
        // updating then was dropped. From the message loop the dock is never
        // busy, and a burst of them makes a single update.
        // WM_TIMECHANGE: the clock or time zone was changed.
        WM_TIMER | WM_POWERBROADCAST | WM_TIMECHANGE | STATUS_CHANGED | USAGE_CHANGED
        | WM_SETTINGCHANGE => {
            if !TICK_PENDING.swap(true, Ordering::Relaxed) {
                // SAFETY: Posting to our own live window.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), TICK, WPARAM(0), LPARAM(0));
                }
            }
        }
        TICK => {
            TICK_PENDING.store(false, Ordering::Relaxed);
            app::menu_bar_tick();
        }
        // SAFETY: Standard forwarding of unhandled messages.
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

/// The thread that runs `edge_proc`. A low-level mouse hook runs on the
/// thread that installed it, and every pointer movement in the system waits
/// for it: on the dock's thread, a busy moment (loading icons, a Genie
/// flight) would make the whole mouse stutter, and Windows silently removes
/// hooks that answer late. This thread does nothing else.
struct EdgeWatch {
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl EdgeWatch {
    fn start() -> Result<Self> {
        use windows::Win32::{
            System::Threading::{
                GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
            },
            UI::WindowsAndMessaging::{GetMessageW, MSG, PM_NOREMOVE, PeekMessageW},
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("muelle-edge".into())
            .spawn(move || {
                // SAFETY: The hook procedure lives for the whole process; the
                // hook is removed before the thread ends.
                unsafe {
                    let mut msg = MSG::default();
                    // Creates the message queue before anyone posts WM_QUIT.
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    // Input waits for this thread: never let busy apps delay it.
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
                    let hook = GetModuleHandleW(None).and_then(|module| {
                        SetWindowsHookExW(WH_MOUSE_LL, Some(edge_proc), Some(module.into()), 0)
                    });
                    let started = hook
                        .as_ref()
                        .map(|_| GetCurrentThreadId())
                        .map_err(Clone::clone);
                    let _ = sender.send(started);
                    let Ok(hook) = hook else {
                        return;
                    };
                    // Hooks are called from inside GetMessage; nothing else arrives.
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
                    let _ = UnhookWindowsHookEx(hook);
                }
            })?;
        match receiver.recv() {
            Ok(Ok(thread)) => Ok(Self {
                thread,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error.into())
            }
            Err(_) => Err(anyhow::anyhow!("edge thread ended")),
        }
    }
}

impl Drop for EdgeWatch {
    fn drop(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        // SAFETY: Posting to a thread this struct started and still owns.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Low-level mouse hook on the `EdgeWatch` thread: while the bar is hidden,
/// posts when the pointer reaches the top edge and when it leaves it, once
/// each. It never consumes input.
unsafe extern "system" fn edge_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && w.0 as u32 == WM_MOUSEMOVE {
        // SAFETY: Windows provides an MSLLHOOKSTRUCT for mouse hook actions.
        let point = unsafe { (*(l.0 as *const MSLLHOOKSTRUCT)).pt };
        // The exact row: with a monitor above, the pointer only passes through.
        let on_edge = point.y == EDGE_TOP.load(Ordering::Relaxed)
            && point.x >= EDGE_LEFT.load(Ordering::Relaxed)
            && point.x < EDGE_RIGHT.load(Ordering::Relaxed);
        let message = match (on_edge, EDGE_ARMED.load(Ordering::Relaxed)) {
            (true, false) => Some(EDGE_ENTER),
            (false, true) => Some(EDGE_LEAVE),
            _ => None,
        };
        let window = EDGE_HOOK_WINDOW.load(Ordering::Relaxed);
        if let Some(message) = message
            && window != 0
        {
            EDGE_ARMED.store(on_edge, Ordering::Relaxed);
            // SAFETY: The window remains live until the hook is removed.
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
            }
        }
    }
    // SAFETY: Never consume input; the window under the pointer must get it.
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// Checks whether a mouse button is currently pressed outside the open island
/// dropdown and its trigger strip. Only called on `ISLAND_OUTSIDE_TIMER` while
/// the dropdown is open — never installs a `WH_MOUSE_LL` hook on the UI thread.
fn outside_click_detected() -> bool {
    // SAFETY: Read-only Win32 key/cursor queries on the UI thread.
    let pressed = unsafe {
        GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0
            || GetAsyncKeyState(i32::from(VK_RBUTTON.0)) < 0
            || GetAsyncKeyState(i32::from(VK_MBUTTON.0)) < 0
    };
    if !pressed {
        return false;
    }
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return false;
    }
    let in_triggers = point.y >= BAR_TOP.load(Ordering::Relaxed)
        && point.y < BAR_BOTTOM.load(Ordering::Relaxed)
        && point.x >= TRIGGERS_LEFT.load(Ordering::Relaxed)
        && point.x < TRIGGERS_RIGHT.load(Ordering::Relaxed);
    let in_panel = point.y >= BAR_BOTTOM.load(Ordering::Relaxed)
        && point.y < PANEL_BOTTOM.load(Ordering::Relaxed)
        && point.x >= PANEL_LEFT.load(Ordering::Relaxed)
        && point.x < PANEL_RIGHT.load(Ordering::Relaxed);
    !in_triggers && !in_panel
}

pub(crate) fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

pub(crate) fn add_visual(
    compositor: &Compositor,
    layers: &VisualCollection,
    brush: &CompositionBrush,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Result<SpriteVisual> {
    let visual = compositor.CreateSpriteVisual()?;
    visual.SetSize(Vector2 {
        X: width,
        Y: height,
    })?;
    visual.SetOffset(Vector3 {
        X: x.round(),
        Y: y.round(),
        Z: 0.0,
    })?;
    visual.SetBrush(brush)?;
    layers.InsertAtTop(&visual)?;
    Ok(visual)
}

#[expect(
    clippy::too_many_arguments,
    reason = "A rounded shape needs its rectangle, radius and two colors"
)]
pub(crate) fn add_rounded_box(
    compositor: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    border: Option<Color>,
) -> Result<()> {
    let geometry = compositor.CreateRoundedRectangleGeometry()?;
    let inset = if border.is_some() { 0.5 } else { 0.0 };
    geometry.SetOffset(Vector2 { X: inset, Y: inset })?;
    geometry.SetSize(Vector2 {
        X: (width - inset * 2.0).max(0.0),
        Y: (height - inset * 2.0).max(0.0),
    })?;
    geometry.SetCornerRadius(Vector2 {
        X: radius.min(width / 2.0),
        Y: radius.min(height / 2.0),
    })?;
    let shape = compositor.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(&compositor.CreateColorBrushWithColor(fill)?)?;
    if let Some(border) = border {
        shape.SetStrokeBrush(&compositor.CreateColorBrushWithColor(border)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = compositor.CreateShapeVisual()?;
    visual.SetSize(Vector2 {
        X: width,
        Y: height,
    })?;
    visual.SetOffset(Vector3 {
        X: x.round(),
        Y: y.round(),
        Z: 0.0,
    })?;
    visual.Shapes()?.Append(&shape)?;
    layers.InsertAtTop(&visual)?;
    Ok(())
}

/// The rounded chip that marks a bar button as the selected one.
fn selected_chip(
    compositor: &Compositor,
    layers: &VisualCollection,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    dark_backdrop: bool,
) -> Result<()> {
    // Horizontal padding is twice the vertical one: the bar's icons are square,
    // so an even pad turned the chip into a circle. The user wants a rectangle
    // whose left/right ends are full semicircles, hence pad_x > pad_y and a
    // radius of half the total height.
    // Flatter than the icon: the user wants the chip to read as a rectangle,
    // so it is wide and short with fully round left/right ends.
    let pad_x = 9.0 * scale;
    let pad_y = 2.0 * scale;
    add_rounded_box(
        compositor,
        layers,
        x - pad_x,
        y - pad_y,
        width + pad_x * 2.0,
        height + pad_y * 2.0,
        (height + pad_y * 2.0) / 2.0,
        if dark_backdrop {
            rgba(235, 242, 252, 40)
        } else {
            rgba(28, 51, 79, 32)
        },
        Some(if dark_backdrop {
            rgba(226, 237, 251, 64)
        } else {
            rgba(41, 62, 86, 52)
        }),
    )
}

#[allow(dead_code)]
#[expect(
    clippy::too_many_arguments,
    reason = "Typography and placement are chosen together for panel labels"
)]
fn add_panel_text(
    gfx: &Gfx,
    layers: &VisualCollection,
    value: &str,
    x: f32,
    y: f32,
    scale: f32,
    font_size: f32,
    bold: bool,
    ink: Ink,
    opacity: f32,
) -> Result<LabelBrush> {
    let label = gfx.text_brush_sized(value, scale, font_size, bold, ink)?;
    add_visual(
        &gfx.compositor,
        layers,
        &label.brush.cast()?,
        x,
        y,
        label.width,
        label.height,
    )?
    .SetOpacity(opacity)?;
    Ok(label)
}

#[allow(dead_code)]
#[expect(
    clippy::too_many_arguments,
    reason = "Right-aligned panel labels choose typography and placement together"
)]
fn add_panel_text_right(
    gfx: &Gfx,
    layers: &VisualCollection,
    value: &str,
    right: f32,
    y: f32,
    scale: f32,
    font_size: f32,
    bold: bool,
    ink: Ink,
    opacity: f32,
) -> Result<LabelBrush> {
    let label = gfx.text_brush_sized(value, scale, font_size, bold, ink)?;
    add_visual(
        &gfx.compositor,
        layers,
        &label.brush.cast()?,
        right - label.width,
        y,
        label.width,
        label.height,
    )?
    .SetOpacity(opacity)?;
    Ok(label)
}

#[allow(dead_code)]
#[expect(
    clippy::too_many_arguments,
    reason = "Each provider card draws its own colors, data and measured rectangle"
)]
fn draw_usage_card(
    gfx: &Gfx,
    layers: &VisualCollection,
    provider: Provider,
    usage: &ProviderUsage,
    accent: Color,
    scale: f32,
    light: bool,
    island_width: f32,
    y: f32,
) -> Result<()> {
    let c = &gfx.compositor;
    let px = |logical: f32| (logical * scale).round();
    let ink = if light { Ink::Dark } else { Ink::Light };
    let text = strings::text();
    let left = px(23.0);
    let width = island_width - px(46.0);
    let right = left + width;
    let card_fill = if light {
        rgba(32, 52, 77, 13)
    } else {
        rgba(237, 244, 255, 16)
    };
    let card_border = if light {
        rgba(41, 59, 82, 26)
    } else {
        rgba(222, 234, 251, 31)
    };
    add_rounded_box(
        c,
        layers,
        left,
        y,
        width,
        px(ISLAND_CARD_HEIGHT),
        px(13.0),
        card_fill,
        Some(card_border),
    )?;
    add_rounded_box(
        c,
        layers,
        left + px(12.0),
        y + px(11.0),
        px(32.0),
        px(32.0),
        px(10.0),
        rgba(accent.R, accent.G, accent.B, if light { 31 } else { 41 }),
        None,
    )?;
    if let Some(image) = usage::logo(provider) {
        let icon_size = px(20.0) as u32;
        let image_brush = gfx.icon_brush(image, icon_size)?;
        let brush: CompositionBrush =
            if !matches!(provider, Provider::Claude | Provider::Gemini) && light {
                let tinted = c.CreateMaskBrush()?;
                tinted.SetMask(&image_brush)?;
                tinted.SetSource(&c.CreateColorBrushWithColor(rgba(27, 34, 45, 255))?)?;
                tinted.cast()?
            } else {
                image_brush.cast()?
            };
        add_visual(
            c,
            layers,
            &brush,
            left + px(18.0),
            y + px(17.0),
            icon_size as f32,
            icon_size as f32,
        )?;
    }
    add_panel_text(
        gfx,
        layers,
        provider.name(),
        left + px(53.0),
        y + px(10.0),
        scale,
        STRONG,
        true,
        ink,
        1.0,
    )?;
    if let Some(main) = usage.main_window() {
        add_panel_text(
            gfx,
            layers,
            &main.title(),
            left + px(53.0),
            y + px(30.0),
            scale,
            CAPTION,
            false,
            ink,
            0.72,
        )?;
        add_panel_text_right(
            gfx,
            layers,
            &format!("{}%", main.used_percent),
            right - px(14.0),
            y + px(6.0),
            scale,
            NUMBER,
            true,
            ink,
            1.0,
        )?;
        add_panel_text_right(
            gfx,
            layers,
            text.usage_used,
            right - px(15.0),
            y + px(31.0),
            scale,
            CAPTION,
            false,
            ink,
            0.7,
        )?;
        let track_left = left + px(14.0);
        let track_width = width - px(28.0);
        let track_y = y + px(53.0);
        add_rounded_box(
            c,
            layers,
            track_left,
            track_y,
            track_width,
            px(6.0),
            px(3.0),
            if light {
                rgba(54, 73, 95, 43)
            } else {
                rgba(224, 235, 248, 48)
            },
            None,
        )?;
        let fill = track_width * f32::from(main.used_percent) / 100.0;
        if fill > 0.0 {
            add_rounded_box(
                c,
                layers,
                track_left,
                track_y,
                fill,
                px(6.0),
                px(3.0),
                accent,
                None,
            )?;
        }
        if let Some(reset) = main.reset_text() {
            add_panel_text_right(
                gfx,
                layers,
                &format!("{} {reset}", text.usage_resets),
                right - px(14.0),
                y + px(64.0),
                scale,
                CAPTION,
                false,
                ink,
                0.78,
            )?;
        }
        if usage.state == State::Unavailable
            || usage.age_minutes().is_some_and(|minutes| minutes > 5)
        {
            add_panel_text(
                gfx,
                layers,
                text.usage_stale,
                left + px(14.0),
                y + px(64.0),
                scale,
                CAPTION,
                false,
                ink,
                0.7,
            )?;
        }
        if let Some(secondary) = usage.windows.get(1) {
            add_visual(
                c,
                layers,
                &c.CreateColorBrushWithColor(if light {
                    rgba(50, 68, 88, 24)
                } else {
                    rgba(228, 236, 247, 29)
                })?
                .cast()?,
                left + px(14.0),
                y + px(83.0),
                width - px(28.0),
                px(1.0),
            )?;
            add_panel_text(
                gfx,
                layers,
                &format!("{} · {}%", secondary.title(), secondary.used_percent),
                left + px(14.0),
                y + px(87.0),
                scale,
                CAPTION,
                true,
                ink,
                0.94,
            )?;
            if let Some(reset) = secondary.reset_text() {
                add_panel_text_right(
                    gfx,
                    layers,
                    &format!("{} {reset}", text.usage_resets),
                    right - px(14.0),
                    y + px(87.0),
                    scale,
                    CAPTION,
                    false,
                    ink,
                    0.76,
                )?;
            }
        }
    } else {
        let message = match usage.state {
            State::Loading => text.usage_loading,
            State::SignIn => text.usage_sign_in,
            State::Ready | State::Unavailable => text.usage_unavailable,
        };
        add_panel_text(
            gfx,
            layers,
            message,
            left + px(53.0),
            y + px(43.0),
            scale,
            LABEL,
            false,
            ink,
            0.72,
        )?;
    }
    Ok(())
}

#[allow(dead_code)]
#[expect(
    clippy::too_many_arguments,
    reason = "Text placement needs its coordinates and typography at the call site"
)]
fn add_text(
    gfx: &Gfx,
    layers: &VisualCollection,
    value: &str,
    x: f32,
    y: f32,
    scale: f32,
    bold: bool,
    ink: Ink,
) -> Result<LabelBrush> {
    let label = gfx.text_brush(value, scale, bold, ink)?;
    add_visual(
        &gfx.compositor,
        layers,
        &label.brush.cast()?,
        x,
        y,
        label.width,
        label.height,
    )?;
    Ok(label)
}

impl MenuBar {
    pub fn create(
        gfx: &Gfx,
        usage_enabled: bool,
        dark: bool,
        blur: bool,
    ) -> Result<Self> {
        let class = w!("WinovaMenuBar");
        // SAFETY: Standard class registration and window creation on the UI
        // thread; the window is destroyed in `Drop`.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            // Registering an existing class fails harmlessly.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(bar_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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
            // Square corners, and no shadow: the bar is full width and its
            // scrim has to reach nothing on its own, without DWM laying a
            // twelve-pixel grey band under its edge.
            window_frame::apply(hwnd, dark, false);
            window_frame::without_shadow(hwnd);
            // The bar itself is a scrim, not glass: DWM's host backdrop is
            // left off so the wallpaper under the strip keeps its own texture
            // and the strip has no lower edge. The island and its panels carry
            // their own tint instead (see `draw_island`).
            hwnd
        };
        BAR_WINDOW.store(hwnd.0 as isize, Ordering::Release);
        let target = unsafe {
            // SAFETY: `hwnd` is the live window created above.
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let mut bar = Self {
            hwnd,
            target,
            appbar: AppBar::register(hwnd, APPBAR_CALLBACK),
            app_name: String::new(),
            look: None,
            dark,
            glass_blur: blur,
            zones: Vec::new(),
            // The wash lives under the application windows, not in the bar's
            // own window: the bar's window is only as tall as the bar, so it
            // cannot keep the mouse from a window dragged to the top.
            scrim: TopScrim::create(
                system::primary_monitor().map_or(RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080,
                }, |monitor| monitor.screen),
                system::primary_monitor().map_or(1.0, |monitor| monitor.scale),
            )?,
            selected: None,
            visible: true,
            fullscreen_behind: None,
            auto_hide: false,
            revealed: false,
            root: None,
            bounds: RECT::default(),
            status: Status {
                network: Network::Offline,
                volume: None,
                buttons: TaskbarButtons::default(),
                privacy: Privacy::default(),
            },
            usage: usage_enabled.then(|| UsageMonitor::new(hwnd.0 as isize, USAGE_CHANGED)),
            panel: None,
            visual_height: 0,
            triggers_span: Span::default(),
            panel_span: Span::default(),
            island_hits: Vec::new(),
            outside_watch_active: false,
            edge_watch: None,
            _network: NetworkWatch::new(hwnd.0 as isize, STATUS_CHANGED),
            privacy_watch: status::watch_privacy(hwnd.0 as isize, PRIVACY_CHANGED),
            _saver_watch: muelle_shell::power::SaverWatch::new(hwnd.0 as isize),
            audio: AudioWatch::new(hwnd.0 as isize, STATUS_CHANGED),
            tray: Vec::new(),
            tray_hidden: Vec::new(),
            tray_hits: Vec::new(),
            tray_panel: false,
            tray_revision: 0,
            tray_seen: Vec::new(),
            tray_rects: Vec::new(),
            tray_fallback: None,
            pending_tray: None,
            pending_desktop: false,
            topmost: true,
        };
        bar.update_status();
        bar.refresh(gfx)?;
        bar.schedule_next_minute();
        Ok(bar)
    }

    pub fn set_app_name(&mut self, gfx: &Gfx, name: &str) -> Result<()> {
        if self.app_name == name {
            return Ok(());
        }
        name.clone_into(&mut self.app_name);
        self.refresh(gfx)
    }

    /// Steps the bar out of the topmost band, or back into it.
    ///
    /// A tray menu belongs to the application that owns the icon: that process
    /// shows an ordinary popup of its own, which a topmost bar would draw over.
    pub fn set_topmost(&mut self, topmost: bool) -> Result<()> {
        if self.topmost == topmost {
            return Ok(());
        }
        self.topmost = topmost;
        // SAFETY: Our own live window; Z-order only.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )?;
        }
        if topmost {
            crate::island::restack_above();
        }
        Ok(())
    }

    /// Hidden while Explorer owns the shell or the bar is disabled.
    pub fn set_visible(&mut self, visible: bool) -> Result<()> {
        if self.visible == visible {
            return Ok(());
        }
        self.visible = visible;
        // A flyout must not stay open behind a hidden bar and reappear when it
        // is shown again (§5.5.1 #6).
        let (panel, tray_panel) = flyouts_when_visible(self.panel, self.tray_panel, visible);
        self.panel = panel;
        self.tray_panel = tray_panel;
        self.place()
    }

    /// Tucks the bar strictly behind a fullscreen foreground window without
    /// hiding it, so DWM keeps its composition surface alive and it is visible
    /// on the very first frame the fullscreen window exits.
    pub fn set_fullscreen(&mut self, fullscreen: bool, behind: isize) -> Result<()> {
        let next = fullscreen.then_some(behind);
        if self.fullscreen_behind == next {
            return Ok(());
        }
        self.fullscreen_behind = next;
        if fullscreen {
            let (panel, tray_panel) = flyouts_when_visible(self.panel, self.tray_panel, false);
            self.panel = panel;
            self.tray_panel = tray_panel;
        }
        self.place()
    }

    pub fn set_auto_hide(&mut self, auto_hide: bool) -> Result<()> {
        if self.auto_hide == auto_hide {
            return Ok(());
        }
        self.auto_hide = auto_hide;
        self.revealed = false;
        // Turning auto-hide on collapses the bar: close any open flyout so it
        // does not linger until the next reveal (§5.5.1 #6).
        if auto_hide {
            let (panel, tray_panel) = flyouts_when_visible(self.panel, self.tray_panel, false);
            self.panel = panel;
            self.tray_panel = tray_panel;
        }
        self.place()
    }

    pub fn set_usage_enabled(&mut self, gfx: &Gfx, enabled: bool) -> Result<()> {
        if self.usage.is_some() == enabled {
            return Ok(());
        }
        self.usage = enabled.then(|| UsageMonitor::new(self.hwnd.0 as isize, USAGE_CHANGED));
        self.refresh(gfx)
    }

    /// Backdrop shared with the dock; applies on the next refresh.
    pub fn set_surface(&mut self, gfx: &Gfx, dark: bool, blur: bool) -> Result<()> {
        if self.dark == dark && self.glass_blur == blur {
            return Ok(());
        }
        self.dark = dark;
        self.glass_blur = blur;
        self.refresh(gfx)
    }

    /// The pointer reached the top edge or left the bar.
    pub fn hover(&mut self, gfx: &Gfx, inside: bool) -> Result<()> {
        if !inside {
            let island = self.panel.take().is_some();
            let tray = std::mem::take(&mut self.tray_panel);
            if island || tray {
                self.refresh(gfx)?;
            }
        }
        if !self.auto_hide || self.revealed == inside {
            return Ok(());
        }
        self.revealed = inside;
        self.place()?;
        if inside {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: `track` is a valid structure with its size initialized.
            unsafe { TrackMouseEvent(&mut track)? };
        }
        self.refresh(gfx)
    }

    /// Leaving the island sideways still stays inside the full-width bar window.
    pub fn pointer_moved(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        let bar_height = (self.bounds.bottom - self.bounds.top) as f32;
        let span = if y < bar_height {
            self.triggers_span
        } else {
            self.panel_span
        };
        if self.panel.is_some() && (x < span.left || x >= span.right) {
            self.dismiss_island(gfx)?;
        }
        // The overflow panel hangs below its anchor button: leaving the
        // button while still on the bar, or leaving the panel while below it,
        // closes the panel.
        if self.tray_panel && (x < span.left || x >= span.right) {
            self.dismiss_island(gfx)?;
        }
        self.hover(gfx, true)
    }

    /// The bar's window, used by the tray host to post messages.
    #[must_use]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// One icon by index, for click forwarding.
    #[must_use]
    pub fn tray_icon(&self, index: usize) -> Option<&TrayIcon> {
        self.tray.get(index)
    }

    pub fn set_tray(&mut self, gfx: &Gfx, icons: Vec<TrayIcon>) -> Result<()> {
        if self.tray == icons {
            return Ok(());
        }
        self.tray = icons;
        self.tray_panel = false;
        self.tray_revision = self.tray_revision.wrapping_add(1);
        self.refresh(gfx)
    }

    /// Index of the tray icon under a point, for the right-click path. Hidden
    /// icons are only reachable while the overflow panel is open.
    /// Whether `(x, y)` (client pixels) lands on the clock/date island.
    pub fn is_clock_at(&self, x: f32, y: f32) -> bool {
        let scale = self.look.as_ref().map_or(1.0, |l| l.scale);
        let bar_height = (self.bounds.bottom - self.bounds.top) as f32;
        y >= 0.0
            && y <= bar_height.max(HEIGHT * scale)
            && self.zones.iter().any(|&(l, r, action)| {
                action == Action::Notifications && x >= l - HIT_SLOP && x <= r + HIT_SLOP
            })
    }

    pub fn tray_at(&self, x: f32, y: f32) -> Option<usize> {
        // Panel first, then visible icons (§10.21).
        if self.tray_panel
            && let Some(hit) = self.tray_hits.iter().find(|hit| hit.at(x, y))
        {
            return Some(hit.index);
        }
        let bar_height = (self.bounds.bottom - self.bounds.top) as f32;
        visible_tray_at(&self.zones, x, y, bar_height)
    }

    /// The tray activation requested by the last click, consumed by the app.
    pub fn take_pending_tray(&mut self) -> Option<(usize, u32)> {
        consume_pending(&mut self.pending_tray)
    }

    /// The "show desktop" request from the last click, consumed by the app.
    pub fn take_pending_desktop(&mut self) -> bool {
        std::mem::take(&mut self.pending_desktop)
    }

    /// Whether the overflow panel is open.
    #[must_use]
    pub fn tray_panel_open(&self) -> bool {
        self.tray_panel
    }

    pub fn dismiss_island(&mut self, gfx: &Gfx) -> Result<()> {
        let island = self.panel.take().is_some();
        let tray = std::mem::take(&mut self.tray_panel);
        if island || tray {
            self.refresh(gfx)?;
        }
        Ok(())
    }

    /// Puts the bar back on top of the other shell windows.
    pub fn restack(&mut self) {
        let _ = self.place();
    }

    /// Positions the window and reserves (or frees) its strip of the screen.
    fn place(&mut self) -> Result<()> {
        let bounds = self.bounds;
        let bar_height = bounds.bottom - bounds.top;
        if bar_height <= 0 {
            return Ok(());
        }
        let hidden = self.auto_hide && !self.revealed;
        if let Some(appbar) = &mut self.appbar {
            // An auto-hiding bar leaves the whole screen to the windows.
            let strip = if self.auto_hide { 0 } else { bar_height };
            appbar.reserve(Edge::Top, bounds, strip);
        }
        if let Some(root) = &self.root {
            // Hidden: the content sits above the screen edge, and only the
            // reveal strip of the window remains to catch the pointer.
            let lift = if hidden {
                -(self.visual_height as f32)
            } else {
                0.0
            };
            root.SetOffset(Vector3 {
                X: 0.0,
                Y: lift,
                Z: 0.0,
            })?;
        }
        // Hidden, the bar keeps no window on screen, not even a thin strip:
        // a strip along the top edge took the clicks meant for the close
        // button of maximized windows and for browser tabs. The edge hook
        // watches the pointer instead.
        let show = if self.visible && !hidden {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        // The wash belongs to the bar: it goes away with it.
        let wash_visible = self.visible && !hidden && self.look.as_ref().is_some_and(|look| {
            look.glass
        });
        self.scrim.set_visible(wash_visible);
        // A flyout of ours (context menu, control centre, notification panel)
        // is topmost as well, and the bar's own periodic refresh — once a
        // minute for the clock, on every usage change for the meters — used to
        // claim the topmost slot again and push an open menu behind the bar.
        // While one is open the bar only moves and resizes; its Z order stays
        // where it is.
        let mut flags = SWP_NOACTIVATE | show;
        // Another process's menu up over the bar? Then the Z order is left
        // where it is: a topmost menu already sits above the bar and claiming
        // the slot again would push it under, while a menu that is not topmost
        // (an app that draws its own) needs the bar out of the band, which is
        // the `NOTOPMOST` arm below. Native menus never hit this — they are
        // handled by `menu_in_mode` before the bar ever opens one — but an
        // Electron or launcher menu is just a popup window, and re-asserting
        // topmost put the bar on top of it a second after it appeared.
        if let Some(behind) = self.fullscreen_behind {
            // Keep the bar shown with `SWP_SHOWWINDOW` so its DComp surface
            // stays realized, but drop it out of `HWND_TOPMOST` and tuck it
            // directly beneath the fullscreen window (never `HWND_BOTTOM`,
            // which would fall behind desktop icons / wallpaper).
            // SAFETY: Our own live window; read-only style check on `behind`.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    self.visual_height,
                    SWP_NOACTIVATE | show,
                )?;
                if behind != 0 {
                    let target = HWND(behind as *mut core::ffi::c_void);
                    let target_ex = GetWindowLongW(target, GWL_EXSTYLE) as u32;
                    if (target_ex & WS_EX_TOPMOST.0) == 0 {
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(target),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        } else {
            let foreign = muelle_shell::tracker::foreign_popup_over(self.hwnd());
            let insert = if !self.topmost {
                // Out of the band: another process is showing a menu, and a
                // topmost bar would draw over it.
                Some(HWND_NOTOPMOST)
            } else if foreign
                || crate::menu::is_open()
                || crate::control_center::is_open()
                || crate::menu_settings::is_open()
            {
                flags = flags | SWP_NOZORDER;
                None
            } else {
                Some(HWND_TOPMOST)
            };
            // SAFETY: Our own live window.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    insert,
                    bounds.left,
                    bounds.top,
                    bounds.right - bounds.left,
                    self.visual_height,
                    flags,
                )?;
            }
            if insert == Some(HWND_TOPMOST) {
                crate::island::restack_above();
            }
        }
        EDGE_TOP.store(bounds.top, Ordering::Relaxed);
        EDGE_LEFT.store(bounds.left, Ordering::Relaxed);
        EDGE_RIGHT.store(bounds.right, Ordering::Relaxed);
        self.sync_edge_hook()?;
        self.sync_outside_click_hook()
    }

    /// The edge hook runs only while the bar auto-hides and is not covered
    /// by a full-screen app, and reports only while the bar is hidden.
    fn sync_edge_hook(&mut self) -> Result<()> {
        let watching = self.auto_hide && self.visible && self.fullscreen_behind.is_none();
        if !watching {
            self.edge_watch = None;
        } else if self.edge_watch.is_none() {
            self.edge_watch = Some(EdgeWatch::start()?);
        }
        let hidden = watching && !self.revealed;
        EDGE_ARMED.store(false, Ordering::Relaxed);
        EDGE_HOOK_WINDOW.store(
            if hidden { self.hwnd.0 as isize } else { 0 },
            Ordering::Relaxed,
        );
        if !hidden {
            // SAFETY: Our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), REVEAL_TIMER);
            }
        }
        Ok(())
    }

    /// The pointer has rested on the top edge: reveal the bar, unless it is
    /// over a window's minimize, maximize or close button, which the bar
    /// would cover. Then keep checking while the pointer stays on the edge.
    pub fn edge_rested(&mut self, gfx: &Gfx) -> Result<()> {
        let mut point = POINT::default();
        // SAFETY: A valid output for the pointer position.
        let on_edge = unsafe { GetCursorPos(&mut point) }.is_ok()
            && point.y == EDGE_TOP.load(Ordering::Relaxed)
            && EDGE_ARMED.load(Ordering::Relaxed);
        if !on_edge {
            // SAFETY: Our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), REVEAL_TIMER);
            }
            return Ok(());
        }
        let screen = RECT {
            left: EDGE_LEFT.load(Ordering::Relaxed),
            top: EDGE_TOP.load(Ordering::Relaxed),
            right: EDGE_RIGHT.load(Ordering::Relaxed),
            bottom: i32::MAX,
        };
        if muelle_shell::tracker::caption_button_at(point, screen) {
            return Ok(());
        }
        // SAFETY: Our own timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), REVEAL_TIMER);
        }
        EDGE_ARMED.store(false, Ordering::Relaxed);
        self.hover(gfx, true)
    }

    fn sync_outside_click_hook(&mut self) -> Result<()> {
        let needed =
            self.panel_span.width() > 0.0 && self.visible && (!self.auto_hide || self.revealed);
        if needed && !self.outside_watch_active {
            // SAFETY: Our own window on its owning UI thread.
            unsafe {
                SetTimer(Some(self.hwnd), ISLAND_OUTSIDE_TIMER, ISLAND_OUTSIDE_MS, None);
            }
            self.outside_watch_active = true;
        } else if !needed && self.outside_watch_active {
            // SAFETY: Our own window on its owning UI thread.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ISLAND_OUTSIDE_TIMER);
            }
            self.outside_watch_active = false;
        }
        Ok(())
    }

    /// The volume card went away on its own, so the speaker must stop looking
    /// selected. It is the same chip a click puts there, and only the card can
    /// tell us it is gone: the card closes itself on a timeout or on a click
    /// outside, and neither of those reaches the bar.
    pub fn clear_sound_chip(&mut self, gfx: &Gfx) -> Result<()> {
        if self.selected != Some(Action::Sound) || crate::hud::visible() {
            return Ok(());
        }
        self.selected = None;
        self.refresh(gfx)
    }

    /// The network sheet closed itself: drop the chip under its glyph. The bar
    /// cannot see that close, since a click outside lands in another window.
    pub fn clear_network_chip(&mut self, gfx: &Gfx) -> Result<()> {
        if self.selected != Some(Action::Network) {
            return Ok(());
        }
        self.selected = None;
        self.refresh(gfx)
    }

    /// Drops the chip the input-method picker leaves under the language
    /// button.
    ///
    /// The chip marks "this button's panel is up". A picker dismissed by a
    /// click on the desktop never comes back through this module — the
    /// desktop's poll closes it — so the app tells the bar when a menu of its
    /// own has gone away, and the mark goes with the menu.
    pub fn clear_menu_chip(&mut self, gfx: &Gfx) -> Result<()> {
        crate::app::trace(
            "menu.log",
            &format!("chip clear menu: selected={:?}", self.selected),
        );
        if !matches!(self.selected, Some(Action::InputLanguage) | Some(Action::App)) {
            return Ok(());
        }
        self.selected = None;
        self.refresh(gfx)
    }

    /// Drops the chip of a card that closed on its own.
    ///
    /// The quick settings card and the notification list are dismissed by the
    /// wallpaper, by an application taking the foreground, by their own
    /// timers — none of which passes through the bar. The chip they left under
    /// their button said "this is open" long after it was not.
    pub fn clear_card_chip(&mut self, gfx: &Gfx, chip: usize) -> Result<()> {
        let action = match chip {
            CHIP_QUICK_SETTINGS => Action::QuickSettings,
            CHIP_NOTIFICATIONS => Action::Notifications,
            _ => return Ok(()),
        };
        if self.selected != Some(action) {
            return Ok(());
        }
        self.selected = None;
        self.refresh(gfx)
    }

    /// The minute changed, or something the bar shows did: redraw what differs.
    /// An app started or stopped using the microphone or camera.
    pub fn privacy_changed(&mut self, gfx: &Gfx) -> Result<()> {
        if let Some(watch) = &mut self.privacy_watch {
            watch.arm();
        }
        self.tick(gfx)
    }

    pub fn tick(&mut self, gfx: &Gfx) -> Result<()> {
        self.update_status();
        self.schedule_next_minute();
        self.refresh(gfx)
    }

    fn update_status(&mut self) {
        self.status = Status {
            network: status::network(),
            volume: self.audio.as_mut().and_then(AudioWatch::volume),
            buttons: status::taskbar_buttons(),
            privacy: status::privacy(),
        };
    }

    /// One wake-up per minute, aligned to the minute, instead of polling.
    fn schedule_next_minute(&self) {
        // SAFETY: Read-only query, then a timer on our own window (setting an
        // existing timer id replaces it).
        unsafe {
            let now: SYSTEMTIME = system::display_system_time();
            let elapsed = u32::from(now.wSecond) * 1000 + u32::from(now.wMilliseconds);
            SetTimer(
                Some(self.hwnd),
                CLOCK_TIMER,
                60_000 - elapsed.min(59_900) + 50,
                None,
            );
        }
    }

    pub fn click(&mut self, gfx: &Gfx, x: f32, y: f32) -> Result<()> {
        // Each click starts fresh: a request left over from a previous click
        // whose refresh failed must never be forwarded again (§5.5.1 #5).
        self.pending_tray = None;
        self.pending_desktop = false;
        // A hidden icon in the overflow panel. Forward the click with the
        // icon's original index, then put the panel away.
        if self.tray_panel
            && let Some(index) = self
                .tray_hits
                .iter()
                .find(|hit| hit.at(x, y))
                .map(|hit| hit.index)
        {
            self.pending_tray = Some((index, WM_LBUTTONUP));
            self.tray_panel = false;
            return self.refresh(gfx);
        }
        if let Some(hit) = self.island_hits.iter().find(|hit| hit.at(x, y)) {
            self.tray_panel = false;
            match hit.action {
                IslandAction::Toggle(island) => {
                    self.panel = toggle_panel(self.panel, island);
                    if self.panel.is_some() {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            dwHoverTime: 0,
                        };
                        // SAFETY: `track` describes our live window.
                        unsafe { TrackMouseEvent(&mut track)? };
                    }
                }
                IslandAction::Refresh => {
                    if let Some(usage) = &mut self.usage {
                        usage.refresh(true);
                    }
                }
            }
            return self.refresh(gfx);
        }
        if y >= (self.bounds.bottom - self.bounds.top) as f32 {
            // A click below the bar is outside the open overflow panel too.
            if self.tray_panel {
                self.tray_panel = false;
                return self.refresh(gfx);
            }
            return Ok(());
        }
        let hit = zone_hit_preferring_overflow(&self.zones, x);
        // A menu of ours belongs to the button that opened it, and a click on
        // the bar always takes it down first. The button that owns the picker
        // is a switch, not a trigger: pressing it again closes the panel
        // instead of asking for a second one — before this, the click went
        // straight to `request_input_picker` and the picker was replaced by an
        // identical copy, which the user reads as "it opens again, it never
        // closes".
        let menu_was_open = crate::menu::open_kind();
        let picker_was_open = menu_was_open == Some(crate::menu::Kind::InputPicker);
        // Which card was up before this press. Pressing its own button closes
        // it; pressing any other one takes it down and puts that one up, the way
        // a system flyout behaves. The cards used to be closed by their own
        // "press outside" watcher the moment the bar was pressed, so their
        // button always found them shut and opened a second copy — the button
        // only ever opened (§5.5.1 #8).
        let cards = Cards {
            settings: crate::control_center::is_open(),
            notifications: crate::notification_panel::visible(),
            network: crate::network_panel::visible(),
            sound: crate::hud::visible(),
        };
        crate::app::trace(
            "menu.log",
            &format!(
                "bar click x={x:.0} kind={menu_was_open:?} picker_open={picker_was_open} cards={cards:?} selected={:?}",
                self.selected
            ),
        );
        if crate::menu::is_open() {
            crate::menu::dismiss();
        }
        crate::control_center::dismiss();
        crate::notification_panel::hide();
        crate::network_panel::hide();
        crate::hud::dismiss_from_bar();
        // The button that was clicked keeps a rounded "selected" chip until
        // another one is clicked. The overflow button follows its own panel
        // instead, and the tray icons are not buttons at all.
        if let Some((_, _, action)) = hit
            && !matches!(action, Action::TrayOverflow | Action::Tray(_))
        {
            self.selected = if self.selected == Some(action) {
                None
            } else {
                Some(action)
            };
        }
        if let Some((_, _, Action::TrayOverflow)) = hit {
            // The two flyouts share the window strip below the bar.
            self.panel = None;
            self.tray_panel = !self.tray_panel;
            if self.tray_panel {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: `track` describes our live window.
                unsafe { TrackMouseEvent(&mut track)? };
            }
            return self.refresh(gfx);
        }
        self.dismiss_island(gfx)?;
        // Where a flyout opened from this item should hang: under its centre.
        // The system menu is the exception — it hangs from the name's left
        // edge, as a Mac's does, and the zone starts one slop before that.
        let anchor = hit.map_or((0, 0), |(left, right, action)| {
            let x = if action == Action::App {
                left + HIT_SLOP
            } else {
                (left + right) / 2.0
            };
            (self.bounds.left + x as i32, self.bounds.bottom)
        });
        match hit.map(|(_, _, action)| action) {
            Some(Action::App) => {
                // The button is a switch: with its own menu up, the press that
                // takes it down is the press that closes it, not one that asks
                // for it again.
                if menu_was_open != Some(crate::menu::Kind::AppMenu) {
                    crate::app::request_app_menu(anchor);
                }
            }
            Some(Action::Tray(index)) => self.pending_tray = Some((index, WM_LBUTTONUP)),
            Some(Action::TrayOverflow) => {}
            Some(Action::ShowDesktop) => self.pending_desktop = true,
            // Our own card takes the place of Windows' quick settings: it sits
            // under this very button, reads the same radios and has the dock's
            // material rather than the system flyout's.
            Some(Action::QuickSettings) => {
                if !cards.settings {
                    crate::control_center::toggle();
                }
            }
            Some(Action::Network) => {
                if !cards.network {
                    crate::network_panel::toggle(anchor.0);
                }
            }
            // Our own card: with Explorer gone `Win+N` lands nowhere, and the
            // clock is the item that asks for notifications.
            Some(Action::Notifications) => {
                if !cards.notifications {
                    crate::notification_panel::toggle(anchor.0);
                }
            }
            Some(Action::Sound) => {
                if !cards.sound {
                    crate::hud::poke();
                }
            }
            Some(Action::Search) => crate::app::request_launchpad(),
            Some(Action::TaskView) => launcher::open_task_view(),
            Some(Action::Widgets) => launcher::open_widgets(),
            // Our own picker: lists the installed input methods and switches
            // the one on the window the user was typing in. Win+Space (the old
            // path) did nothing here because it acted on the bar's own thread.
            Some(Action::InputLanguage) => {
                // Only when it was closed above: the press that dismisses the
                // picker is a press that closes it, not one that reopens it.
                if !picker_was_open {
                    crate::app::request_input_picker(anchor);
                }
            }
            // Windows' own pages list which apps use each device.
            Some(Action::Microphone) => {
                let _ = launcher::open("ms-settings:privacy-microphone");
            }
            Some(Action::Camera) => {
                let _ = launcher::open("ms-settings:privacy-webcam");
            }
            None => {}
        }
        // The chip is part of the bar's picture: redraw the bar so the button
        // that was clicked shows it.
        self.refresh(gfx)?;
        Ok(())
    }

    pub fn has_island_action(&self, point: POINT) -> bool {
        let x = (point.x - self.bounds.left) as f32;
        let y = (point.y - self.bounds.top) as f32;
        self.island_hits.iter().any(|hit| hit.at(x, y))
            || (self.tray_panel && self.tray_hits.iter().any(|hit| hit.at(x, y)))
            || self.zones.iter().any(|(left, right, action)| {
                matches!(action, Action::TrayOverflow) && x >= *left && x < *right
            })
    }

    /// Redraws the bar if anything it shows has changed.
    pub fn refresh(&mut self, gfx: &Gfx) -> Result<()> {
        let _perf = crate::perf::Guard::new("bar-look", 6.0);
        let Some(monitor) = system::primary_monitor() else {
            return Ok(());
        };
        let _perf_providers = crate::perf::Guard::new("bar-providers", 4.0);
        let active_providers = if self.usage.is_some() {
            usage::active_providers()
        } else {
            ActiveProviders::default()
        };
        drop(_perf_providers);
        self.panel = available_panel(self.panel, active_providers.any());
        if !active_providers.any() {
            if let Some(usage) = &mut self.usage {
                usage.mark_inactive();
            }
        } else if self.visible
            && (!self.auto_hide || self.revealed)
            && let Some(usage) = &mut self.usage
        {
            usage.refresh(false);
        }
        let _perf_look = crate::perf::Guard::new("bar-snapshot", 4.0);
        let look = Look {
            screen: monitor.screen,
            scale: monitor.scale,
            light: !self.dark,
            dark_backdrop: system::top_backdrop_is_dark(),
            glass: self.glass_blur && system::transparency_enabled(),
            app_name: self.app_name.clone(),
            clock: system::clock_text(),
            input: system::input_language(),
            selected: self.selected,
            battery: system::battery(),
            status: self.status,
            usage: self
                .usage
                .as_ref()
                .map_or_else(Snapshot::default, UsageMonitor::snapshot),
            usage_enabled: self.usage.is_some() && active_providers.any(),
            active_providers,
            panel: self.panel,
            usage_refreshing: self.usage.as_ref().is_some_and(UsageMonitor::is_refreshing),
            tray_panel: self.tray_panel,
            tray_revision: self.tray_revision,
        };
        drop(_perf_look);
        self.apply_look(gfx, look)
    }

    fn apply_look(&mut self, gfx: &Gfx, look: Look) -> Result<()> {
        if self.look.as_ref() == Some(&look) {
            return Ok(());
        }
        // The window stays alive across theme changes; reapply its frame only
        // when the light/dark decision actually changes.
        if self
            .look
            .as_ref()
            .is_none_or(|previous| previous.light != look.light)
        {
            window_frame::apply(self.hwnd, !look.light, false);
        }
        self.build(gfx, &look)?;
        self.look = Some(look);
        Ok(())
    }

    fn build(&mut self, gfx: &Gfx, look: &Look) -> Result<()> {
        let c = &gfx.compositor;
        let scale = look.scale;
        let px = |logical: f32| (logical * scale).round();
        let screen = look.screen;
        let (width, height) = ((screen.right - screen.left) as f32, px(HEIGHT));
        let glass = look.glass;
        // The wash used to be painted here, in the bar's own window, which
        // made that window a full-width, 72 px tall, topmost surface: it
        // covered the top of every application window and took the mouse
        // before them. The wash has a window of its own now, below the
        // application windows, and this window is only as tall as the bar.
        let visual_height = height + px(look.panel_height());
        // Labels and wash are one decision, taken from the wallpaper: white
        // labels go on a black wash, dark labels on a white one. Deciding them
        // apart is how a white wash ended up under white labels.
        let ink = if look.dark_backdrop {
            Ink::Light
        } else {
            Ink::Dark
        };

        let root = c.CreateContainerVisual()?;
        root.SetSize(Vector2 {
            X: width,
            Y: visual_height,
        })?;
        let layers = root.Children()?;
        // No body and no blur: a blur at DWM's one radius smears the wallpaper
        // into a flat patch and its edge shows as a step in sharpness. What the
        // bar has is a scrim that fades to nothing, dark under white labels and
        // light under dark ones — the wash is there for legibility, so it goes
        // the other way from the ink.
        let mut fills: Vec<windows::UI::Composition::CompositionBrush> = Vec::new();
        if !glass {
            // "Reduce transparency": the bar is solid, as macOS draws it then.
            let tint = if look.light {
                rgba(236, 236, 238, 255)
            } else {
                rgba(36, 36, 38, 255)
            };
            fills.push(c.CreateColorBrushWithColor(tint)?.cast()?);
        }
        if glass {
            // Told before it is drawn, so the next measurement can take it back
            // out of the screen read.
            system::note_wash(!look.dark_backdrop);
            if std::env::var_os("WINOVA_SCRIM_DEBUG").is_some() {
                eprintln!(
                    "[scrim] dark={} alpha0={}",
                    look.dark_backdrop,
                    muelle_shell::system::top_scrim_alpha(0.0)
                );
            }
            // The wash goes into its own window, under the desktop layer and
            // so under every application window.
            self.scrim.paint(!look.dark_backdrop)?;
            self.scrim.place_below(app::desktop_window());
        }
        for brush in &fills {
            let fill = c.CreateSpriteVisual()?;
            fill.SetSize(Vector2 {
                X: width,
                Y: height,
            })?;
            fill.SetBrush(brush)?;
            layers.InsertAtTop(&fill)?;
        }

        let place = |layers: &windows::UI::Composition::VisualCollection,
                     item: &LabelBrush,
                     left: f32|
         -> Result<SpriteVisual> {
            let visual = c.CreateSpriteVisual()?;
            visual.SetSize(Vector2 {
                X: item.width,
                Y: item.height,
            })?;
            visual.SetOffset(Vector3 {
                X: left.round(),
                Y: ((height - item.height) / 2.0).round(),
                Z: 0.0,
            })?;
            visual.SetBrush(&item.brush)?;
            layers.InsertAtTop(&visual)?;
            Ok(visual)
        };

        self.zones.clear();
        let slop = px(HIT_SLOP);
        let mut left_end = px(SIDE_MARGIN);
        // Baked per-theme bitmaps; `sym` picks the shade and rasterises at the
        // same size the font glyphs used, so spacing/alignment stay put.
        let sym_side = (18.0 * scale).round() as u32;
        // The shade follows the bar's ink, not the theme: on a dark wallpaper
        // the black bitmaps would disappear into the wash.
        let sym = |white: &'static [u8], black: &'static [u8]| {
            gfx.symbol_brush(if look.dark_backdrop { white } else { black }, sym_side)
        };
        if !look.app_name.is_empty() {
            // The mark and the name are one button: the mark is where the eye
            // lands, the name says what the menu behind it belongs to. The
            // mark gets two pixels more than a status glyph: it is a block of
            // ink, and at the status size it reads as a smudge.
            let mark_side = (20.0 * scale).round();
            let mark_left = px(SIDE_MARGIN);
            let mark = gfx.symbol_brush(
                if look.dark_backdrop {
                    symbol::WINOVA_W
                } else {
                    symbol::WINOVA_B
                },
                mark_side as u32,
            )?;
            let name_left = mark_left + mark_side + px(MARK_GAP);
            let name = gfx.text_brush_fitted(
                &look.app_name,
                scale,
                BODY,
                true,
                ink,
                px(220.0).min(width * 0.22),
            )?;
            // The button is a button: it opens the one menu that always
            // exists, whoever is in front, and wears the same chip as the
            // status items while that menu is up.
            if self.selected == Some(Action::App) {
                selected_chip(
                    c,
                    &layers,
                    mark_left,
                    (height - mark_side) / 2.0,
                    name_left + name.width - mark_left,
                    mark_side,
                    scale,
                    look.dark_backdrop,
                )?;
            }
            place(&layers, &mark, mark_left)?;
            place(&layers, &name, name_left)?;
            self.zones.push((
                mark_left - slop,
                name_left + name.width + slop,
                Action::App,
            ));
            left_end = name_left + name.width;
        }

        // Right side, from the edge inward. The status items (clock, network,
        // ...) keep the edge; the tray sits to their left and may never push
        // them off the bar (§5.5.1 #1).
        let mut right = width - px(SIDE_MARGIN);
        let status = look.status;
        // "Show desktop": a thin sliver at the very edge, as Windows 11 draws
        // it. Its colour follows the bar's ink, which comes from the theme.
        let sd_slot = px(10.0);
        let sd_bar_width = px(2.0).max(1.0);
        let sd_bar_height = px(14.0);
        let sd_left = right - sd_slot;
        let sd_color = if look.dark_backdrop {
            rgba(255, 255, 255, 235)
        } else {
            rgba(0, 0, 0, 210)
        };
        if self.selected == Some(Action::ShowDesktop) {
            selected_chip(
                c,
                &layers,
                sd_left,
                (height - sd_bar_height) / 2.0,
                sd_slot,
                sd_bar_height,
                scale,
                look.dark_backdrop,
            )?;
        }
        add_rounded_box(
            c,
            &layers,
            sd_left + (sd_slot - sd_bar_width) / 2.0,
            (height - sd_bar_height) / 2.0,
            sd_bar_width,
            sd_bar_height,
            px(1.0),
            sd_color,
            None,
        )?;
        self.zones
            .push((sd_left - slop, right + slop, Action::ShowDesktop));
        right = sd_left - px(ITEM_GAP);

        let mut status_items: Vec<(LabelBrush, Action)> = vec![
            (
                // The date and time are the bar's only always-visible text. One
                // brush, one family, one weight: the time used to be drawn from
                // a Latin face and the date from a substituted CJK one, and the
                // CJK face has no semibold, so "7:48" came out lighter than the
                // date next to it. PingFang holds both scripts, so 500 is 500
                // everywhere — and lighter than the semibold the substitution
                // used to produce by accident.
                gfx.ui_text_brush(&look.clock, scale, LABEL, Weight::Medium, ink, None)?,
                Action::Notifications,
            ),
            (
                sym(symbol::SETTINGS_W, symbol::SETTINGS_B)?,
                Action::QuickSettings,
            ),
        ];
        // Privacy indicators, as the Windows tray shows them: something is
        // using the microphone or camera right now.
        let privacy = status.privacy;
        for (on, white, black, action) in [
            (
                privacy.microphone,
                symbol::MIC_W,
                symbol::MIC_B,
                Action::Microphone,
            ),
            (
                privacy.camera,
                symbol::CAMERA_W,
                symbol::CAMERA_B,
                Action::Camera,
            ),
        ] {
            if on {
                status_items.push((sym(white, black)?, action));
            }
        }
        if status.buttons.search {
            status_items.push((sym(symbol::SEARCH_W, symbol::SEARCH_B)?, Action::Search));
        }
        let network = match status.network {
            Network::Wifi { .. } => sym(symbol::NET_W, symbol::NET_B)?,
            Network::Ethernet => sym(symbol::ETHERNET_W, symbol::ETHERNET_B)?,
            Network::Offline => sym(symbol::NET_OFF_W, symbol::NET_OFF_B)?,
        };
        status_items.push((network, Action::Network));
        if let Some(volume) = status.volume {
            let speaker = if volume.muted || volume.level == 0 {
                sym(symbol::MUTE_W, symbol::MUTE_B)?
            } else if volume.level <= 1 {
                sym(symbol::VOLUME_LOW_W, symbol::VOLUME_LOW_B)?
            } else {
                sym(symbol::VOLUME_HIGH_W, symbol::VOLUME_HIGH_B)?
            };
            status_items.push((speaker, Action::Sound));
        }
        if let Some(battery) = look.battery {
            status_items.push((
                gfx.battery_brush(battery.percent, battery.charging, scale, ink)?,
                Action::QuickSettings,
            ));
        }
        // A glyph, not the "EN"/"ZH" text it used to be: the picker opens on
        // click and shows which layout is active.
        if look.input.is_some() {
            status_items.push((sym(symbol::LANG_W, symbol::LANG_B)?, Action::InputLanguage));
        }
        // Place the status items first, from the edge inward. The right edge
        // they leave is all the tray may use.
        for (item, action) in &status_items {
            let left = right - item.width;
            if self.selected == Some(*action) {
                selected_chip(
                    c,
                    &layers,
                    left,
                    (height - item.height) / 2.0,
                    item.width,
                    item.height,
                    scale,
                    look.dark_backdrop,
                )?;
            }
            place(&layers, item, left)?;
            self.zones.push((left - slop, right + slop, *action));
            right = left - px(ITEM_GAP);
        }

        // Notification-area icons, in the order the apps added them, just left
        // of the status items. They only exist when Explorer is not running
        // (the tray host refuses to steal them otherwise).
        self.tray_hits.clear();
        self.tray_hidden.clear();
        let (tray_right, overflow) = self.draw_tray(gfx, look, &layers, left_end, right, height)?;
        right = tray_right;

        // Left of the tray: Task View and Widgets, when the user has them on.
        // Windows puts a "show hidden icons" arrow here; it opened a panel of
        // its own that nothing needed — the tray's own overflow button covers
        // the icons that do not fit — so the bar does not draw one.
        let mut left_items: Vec<(LabelBrush, Action)> = Vec::new();
        if status.buttons.task_view {
            left_items.push((
                sym(symbol::TASKVIEW_W, symbol::TASKVIEW_B)?,
                Action::TaskView,
            ));
        }
        if status.buttons.widgets {
            left_items.push((sym(symbol::WIDGETS_W, symbol::WIDGETS_B)?, Action::Widgets));
        }
        for (item, action) in &left_items {
            let left = right - item.width;
            place(&layers, item, left)?;
            self.zones.push((left - slop, right + slop, *action));
            right = left - px(ITEM_GAP);
        }

        self.island_hits.clear();
        self.triggers_span = Span::default();
        self.panel_span = Span::default();
        self.draw_island(gfx, look, &layers, width, height, left_end, right)?;
        let mut tray_panel_height = 0.0;
        if look.tray_panel
            && let Some(anchor) = overflow
        {
            tray_panel_height = self.draw_tray_panel(gfx, look, &layers, anchor, width, height)?;
            if tray_panel_height > 0.0 {
                // The overflow button itself is part of the open flyout, as
                // far as the outside-click hook is concerned. Use the same
                // slop-expanded span as its click zone, so an edge click is
                // not "outside" to the hook yet "on the button" to the bar
                // (§5.5.1 #7).
                self.triggers_span = slop_span(anchor, slop);
            }
        }
        let visual_height = visual_height + tray_panel_height;
        // The tray panel height is only known after laying the icons out.
        if tray_panel_height > 0.0 {
            root.SetSize(Vector2 {
                X: width,
                Y: visual_height,
            })?;
        }

        self.target.SetRoot(&root)?;
        self.root = Some(root);
        self.visual_height = if self.panel_span.width() > 0.0 {
            visual_height
        } else {
            // The bar itself, and nothing else: the window must not reach
            // down over the application windows.
            height
        } as i32;
        self.bounds = RECT {
            bottom: screen.top + height as i32,
            ..screen
        };
        // Visible icon rectangles come from the tray draw; hidden icons from
        // the open overflow panel's hit cells, in window coordinates.
        let mut rects = self.tray_rects.clone();
        for hit in &self.tray_hits {
            if let Some(icon) = self.tray.get(hit.index) {
                let (left, top, right, bottom) = hit.bounds;
                rects.push((
                    icon.key.clone(),
                    RECT {
                        left: screen.left + left.round() as i32,
                        top: screen.top + top.round() as i32,
                        right: screen.left + right.round() as i32,
                        bottom: screen.top + bottom.round() as i32,
                    },
                ));
            }
        }
        muelle_shell::tray::set_icon_rects(rects, self.tray_fallback);
        TRIGGERS_LEFT.store(
            screen.left + self.triggers_span.left as i32,
            Ordering::Relaxed,
        );
        TRIGGERS_RIGHT.store(
            screen.left + self.triggers_span.right as i32,
            Ordering::Relaxed,
        );
        PANEL_LEFT.store(screen.left + self.panel_span.left as i32, Ordering::Relaxed);
        PANEL_RIGHT.store(
            screen.left + self.panel_span.right as i32,
            Ordering::Relaxed,
        );
        BAR_TOP.store(screen.top, Ordering::Relaxed);
        BAR_BOTTOM.store(screen.top + height as i32, Ordering::Relaxed);
        PANEL_BOTTOM.store(screen.top + self.visual_height, Ordering::Relaxed);
        self.place()
    }

    /// Draws the icons that fit, right to left, then the overflow button when
    /// some do not. Returns the new right edge, and the button's span so its
    /// panel can be anchored under it.
    fn draw_tray(
        &mut self,
        gfx: &Gfx,
        look: &Look,
        layers: &VisualCollection,
        left_end: f32,
        right: f32,
        bar_height: f32,
    ) -> Result<(f32, Option<Span>)> {
        let c = &gfx.compositor;
        let scale = look.scale;
        let px = |logical: f32| (logical * scale).round();
        let slop = px(HIT_SLOP);
        let side = px(TRAY_ICON).max(1.0);
        let gap = px(TRAY_GAP);
        let overflow_width = px(TRAY_OVERFLOW_WIDTH);
        let drawable: Vec<usize> = self
            .tray
            .iter()
            .enumerate()
            .filter(|(_, icon)| icon.visible && icon.image.is_some())
            .map(|(index, _)| index)
            .collect();
        // Reserve the center Dynamic Island zone so tray icons never slide
        // under the centered pill, and cap inline tray icons at 6 so busy
        // desktops automatically tuck excess icons into the overflow drawer.
        const MAX_INLINE_TRAY: usize = 6;
        let bar_w = (look.screen.right - look.screen.left) as f32;
        let island_guard_left = if crate::island::is_enabled() {
            (bar_w / 2.0) + px(192.0)
        } else {
            left_end
        };
        let tray_left_limit = left_end.max(island_guard_left);
        let max_width_for_cap =
            MAX_INLINE_TRAY as f32 * side + (MAX_INLINE_TRAY.saturating_sub(1)) as f32 * gap;
        let available = (right - tray_left_limit).max(0.0).min(max_width_for_cap);
        let mut layout = tray_layout(drawable.len(), available, side, gap);
        if !layout.hidden.is_empty() {
            // Keep room for the overflow drawer toggle button when icons fold.
            let room = ((right - tray_left_limit).max(0.0) - overflow_width - gap)
                .max(0.0)
                .min(max_width_for_cap);
            layout = tray_layout(drawable.len(), room, side, gap);
        }
        let mut tray_right = right;
        let mut placed: Vec<(usize, f32, SpriteVisual)> = Vec::new();
        for &slot_index in &layout.visible {
            let index = drawable[slot_index];
            let brush = if let Some(image) = self.tray[index].image.as_ref() {
                gfx.icon_brush(image, side as u32)?
            } else {
                continue;
            };
            let visual = c.CreateSpriteVisual()?;
            visual.SetSize(Vector2 { X: side, Y: side })?;
            visual.SetOffset(Vector3 {
                X: (tray_right - side).round(),
                Y: ((bar_height - side) / 2.0).round(),
                Z: 0.0,
            })?;
            visual.SetBrush(&brush)?;
            layers.InsertAtTop(&visual)?;
            placed.push((index, tray_right - side, visual));
            self.zones.push((
                tray_right - side - slop,
                tray_right + slop,
                Action::Tray(index),
            ));
            tray_right -= side + gap;
        }
        // An icon that has gone collapses where it stood, and the row closes up
        // behind it. Both are compositor animations: the bar is still built
        // once per change, never once per frame.
        let before = std::mem::take(&mut self.tray_seen);
        for (index, left, visual) in &placed {
            let key = &self.tray[*index].key;
            let Some((_, from, _)) = before.iter().find(|(seen, _, _)| seen == key) else {
                continue;
            };
            if (from - left).abs() < 0.5 {
                continue;
            }
            slide_icon(gfx, visual, *from, *left, (bar_height - side) / 2.0)?;
        }
        for (key, left, image) in &before {
            if placed
                .iter()
                .any(|(index, _, _)| &self.tray[*index].key == key)
            {
                continue;
            }
            shrink_icon(gfx, layers, image, *left, (bar_height - side) / 2.0, side)?;
        }
        let seen: Vec<(Key, f32, IconImage)> = placed
            .iter()
            .filter_map(|(index, left, _)| {
                let icon = &self.tray[*index];
                Some((icon.key.clone(), *left, icon.image.clone()?))
            })
            .collect();
        self.tray_seen = seen;
        // Publish where the icons actually sit so Shell_NotifyIconGetRect
        // answers with the same geometry the bar draws.
        let sx = look.screen.left;
        let sy = look.screen.top;
        let icon_top = ((bar_height - side) / 2.0).round();
        let icon_rects: Vec<(Key, RECT)> = placed
            .iter()
            .filter_map(|(index, left, _)| {
                let icon = self.tray.get(*index)?;
                Some((
                    icon.key.clone(),
                    RECT {
                        left: sx + left.round() as i32,
                        top: sy + icon_top as i32,
                        right: sx + (left + side).round() as i32,
                        bottom: sy + (icon_top + side).round() as i32,
                    },
                ))
            })
            .collect();
        self.tray_rects = icon_rects;
        self.tray_hidden = layout
            .hidden
            .iter()
            .map(|&slot_index| drawable[slot_index])
            .collect();
        let mut overflow = None;
        if !layout.hidden.is_empty() {
            let dots = gfx.symbol_brush(
                if look.dark_backdrop {
                    symbol::OVERFLOW_W
                } else {
                    symbol::OVERFLOW_B
                },
                (18.0 * scale).round() as u32,
            )?;
            let button_left = tray_right - overflow_width;
            if self.tray_panel {
                selected_chip(
                    c,
                    layers,
                    button_left + (overflow_width - dots.width) / 2.0,
                    ((bar_height - dots.height) / 2.0).round(),
                    dots.width,
                    dots.height,
                    scale,
                    look.dark_backdrop,
                )?;
            }
            let visual = c.CreateSpriteVisual()?;
            visual.SetSize(Vector2 {
                X: dots.width,
                Y: dots.height,
            })?;
            visual.SetOffset(Vector3 {
                X: (button_left + (overflow_width - dots.width) / 2.0).round(),
                Y: ((bar_height - dots.height) / 2.0).round(),
                Z: 0.0,
            })?;
            visual.SetBrush(&dots.brush)?;
            layers.InsertAtTop(&visual)?;
            let span = Span {
                left: button_left,
                right: button_left + overflow_width,
            };
            let hit_span = slop_span(span, slop);
            self.zones
                .push((hit_span.left, hit_span.right, Action::TrayOverflow));
            overflow = Some(span);
            tray_right = button_left - gap;
        }
        // Hidden icons (and unknown lookups) answer with the overflow button
        // while it exists, otherwise with the right end of the tray strip.
        let fallback = match overflow {
            Some(span) => RECT {
                left: sx + span.left.round() as i32,
                top: sy + icon_top as i32,
                right: sx + span.right.round() as i32,
                bottom: sy + (icon_top + side).round() as i32,
            },
            None => RECT {
                left: sx + (right - side).round() as i32,
                top: sy + icon_top as i32,
                right: sx + right.round() as i32,
                bottom: sy + (icon_top + side).round() as i32,
            },
        };
        self.tray_fallback = Some(fallback);
        Ok((tray_right, overflow))
    }

    /// The panel with the icons that did not fit. Returns its height in
    /// window pixels, or zero when there is nothing to show.
    fn draw_tray_panel(
        &mut self,
        gfx: &Gfx,
        look: &Look,
        layers: &VisualCollection,
        anchor: Span,
        screen_width: f32,
        bar_height: f32,
    ) -> Result<f32> {
        let Some(grid) = tray_panel_grid(
            self.tray_hidden.len(),
            anchor.right,
            screen_width,
            look.scale,
        ) else {
            return Ok(0.0);
        };
        let geometry = IslandGeometry::new(grid.span, bar_height, look);
        let content = island_surface(gfx, look, layers, geometry, grid.height)?;
        let c = &gfx.compositor;
        let icon_side = grid.icon as u32;
        for (slot, &index) in self.tray_hidden.iter().enumerate() {
            let column = slot % grid.columns;
            let row = slot / grid.columns;
            let slot_left = grid.padding + column as f32 * grid.slot;
            let slot_top = grid.padding + row as f32 * grid.slot;
            let brush =
                if let Some(image) = self.tray.get(index).and_then(|icon| icon.image.as_ref()) {
                    gfx.icon_brush(image, icon_side)?
                } else {
                    continue;
                };
            add_visual(
                c,
                &content,
                &brush.cast()?,
                slot_left + (grid.slot - grid.icon) / 2.0,
                slot_top + (grid.slot - grid.icon) / 2.0,
                grid.icon,
                grid.icon,
            )?;
            self.tray_hits.push(TrayHit {
                bounds: (
                    grid.span.left + slot_left,
                    bar_height + slot_top,
                    grid.span.left + slot_left + grid.slot,
                    bar_height + slot_top + grid.slot,
                ),
                index,
            });
        }
        self.panel_span = grid.span;
        Ok(grid.height)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The island is laid out between the measured bar items"
    )]
    fn draw_island(
        &mut self,
        _gfx: &Gfx,
        _look: &Look,
        _layers: &VisualCollection,
        _width: f32,
        _bar_height: f32,
        _left_end: f32,
        _right_start: f32,
    ) -> Result<()> {
        // Replaced by the dedicated Apple-physics Dynamic Island window
        // (`crate::island`), which renders centered on top without triggering
        // full MenuBar visual rebuilds.
        Ok(())
    }

    #[allow(dead_code)]
    fn draw_usage_panel(
        &mut self,
        gfx: &Gfx,
        content: &VisualCollection,
        geometry: IslandGeometry,
        island_height: f32,
        look: &Look,
        providers: &[IslandProvider<'_>],
    ) -> Result<()> {
        let c = &gfx.compositor;
        let scale = geometry.scale;
        let px = |v| geometry.px(v);
        let island_width = geometry.width;
        let ink = geometry.ink();
        let title = strings::text();
        add_panel_text(
            gfx,
            content,
            title.usage_title,
            px(28.0),
            px(15.0),
            scale,
            BODY,
            true,
            ink,
            0.94,
        )?;
        let button_text = if look.usage_refreshing {
            title.usage_refreshing
        } else {
            title.usage_refresh
        };
        let button_label = gfx.text_brush_sized(button_text, scale, CAPTION, true, ink)?;
        let button_width = button_label.width + px(20.0);
        let button_height = px(27.0);
        let button_left = island_width - px(23.0) - button_width;
        let button_top = px(8.0);
        add_rounded_box(
            c,
            content,
            button_left,
            button_top,
            button_width,
            button_height,
            px(13.5),
            if look.dark_backdrop {
                rgba(235, 242, 252, 26)
            } else {
                rgba(28, 51, 79, 18)
            },
            Some(if look.dark_backdrop {
                rgba(226, 237, 251, 43)
            } else {
                rgba(41, 62, 86, 36)
            }),
        )?;
        add_visual(
            c,
            content,
            &button_label.brush.cast()?,
            button_left + px(10.0),
            button_top + (button_height - button_label.height) / 2.0,
            button_label.width,
            button_label.height,
        )?;
        self.island_hits.push(geometry.hit(
            button_left,
            button_top,
            button_width,
            button_height,
            IslandAction::Refresh,
        ));
        for (index, (provider, usage, accent)) in providers.iter().enumerate() {
            draw_usage_card(
                gfx,
                content,
                *provider,
                usage,
                *accent,
                scale,
                !look.dark_backdrop,
                island_width,
                px(53.0 + index as f32 * ISLAND_ROW_HEIGHT),
            )?;
        }
        let newest_age = providers
            .iter()
            .filter_map(|provider| provider.1.age_minutes())
            .min();
        if let Some(minutes) = newest_age {
            let status = format!("{} {minutes} min", title.usage_updated);
            let label = gfx.text_brush_sized(&status, scale, CAPTION, false, ink)?;
            add_visual(
                c,
                content,
                &label.brush.cast()?,
                (island_width - label.width) / 2.0,
                island_height - px(21.0),
                label.width,
                label.height,
            )?
            .SetOpacity(0.53)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct IslandGeometry {
    left: f32,
    top: f32,
    width: f32,
    scale: f32,
    light: bool,
}

impl IslandGeometry {
    fn new(span: Span, top: f32, look: &Look) -> Self {
        Self {
            left: span.left,
            top,
            width: span.width(),
            scale: look.scale,
            light: !look.dark_backdrop,
        }
    }

    fn hit(self, x: f32, y: f32, width: f32, height: f32, action: IslandAction) -> IslandHit {
        let left = self.left + x;
        let top = self.top + y;
        IslandHit {
            bounds: (left, top, left + width, top + height),
            action,
        }
    }

    fn px(self, logical: f32) -> f32 {
        (logical * self.scale).round()
    }
    fn ink(self) -> Ink {
        if self.light { Ink::Dark } else { Ink::Light }
    }
}

/// Tells the bar the volume card closed itself. Posts rather than calls: this
/// runs inside the card's own message handler, and the bar has to repaint from
/// the message loop instead of re-entering the dock here.
/// Whether a screen point is on the menu bar.
///
/// A press there belongs to the bar: its own click handler decides whether the
/// button's card closes. A card that also counted that press as "outside" would
/// hide itself a tick before the button's toggle ran, and the toggle would find
/// it shut and open a second copy — the button then only ever opened
/// (§5.5.1 #8).
#[must_use]
pub fn bar_contains(point: POINT) -> bool {
    let raw = BAR_WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    let mut rect = RECT::default();
    // SAFETY: read-only rect query on our own live window.
    if unsafe { GetWindowRect(HWND(raw as *mut _), &raw mut rect) }.is_err() {
        return false;
    }
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

pub fn note_network_closed() {
    let raw = BAR_WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    // SAFETY: Posts to our own live window; the message carries no references.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            NETWORK_CLOSED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub fn note_hud_closed() {
    let raw = BAR_WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    // SAFETY: Posts to our own live window; the message carries no references.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            HUD_CLOSED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// Tells the bar a card of its own has gone away, so the chip under the button
/// that opened it goes too. Posted for the same reason as `note_hud_closed`.
pub fn note_card_closed(chip: usize) {
    let raw = BAR_WINDOW.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    // SAFETY: Posts to our own live window; the message carries no references.
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut _)),
            CARD_CLOSED,
            WPARAM(chip),
            LPARAM(0),
        );
    }
}

fn toggle_panel(open: Option<Island>, clicked: Island) -> Option<Island> {    (open != Some(clicked)).then_some(clicked)
}

fn available_panel(open: Option<Island>, usage: bool) -> Option<Island> {
    open.filter(|island| match island {
        Island::Usage => usage,
    })
}

/// The usage island sits in the middle of the bar. `None` when there are no
/// active providers or the free span is too narrow to be useful.
#[allow(dead_code)]
fn usage_trigger(bounds: Span, center: f32, scale: f32, providers: usize) -> Option<Span> {
    let px = |v: f32| (v * scale).round();
    let usage_width = match providers {
        0 => return None,
        1 => px(ISLAND_SINGLE_WIDTH),
        count => px(134.0 * count as f32),
    };
    let available = bounds.width().min(usage_width);
    if available < px(42.0) {
        return None;
    }
    let left = (center - available / 2.0)
        .clamp(bounds.left, (bounds.right - available).max(bounds.left))
        .round();
    Some(Span {
        left,
        right: left + available,
    })
}

/// Slides a notification icon from where it stood to where it belongs now.
///
/// The visual is put back at its old spot and the compositor carries it to the
/// new one, so the row closes up smoothly when an icon next to it goes away.
fn slide_icon(gfx: &Gfx, visual: &SpriteVisual, from: f32, to: f32, y: f32) -> Result<()> {
    let compositor = &gfx.compositor;
    let animation = compositor.CreateVector3KeyFrameAnimation()?;
    animation.SetDuration(TimeSpan {
        Duration: (muelle_core::motion::duration::OPEN * 1e7) as i64,
    })?;
    let linear = compositor.CreateLinearEasingFunction()?;
    for step in 0..=TRAY_STEPS {
        let t = step as f32 / TRAY_STEPS as f32;
        let x = from + (to - from) * muelle_core::motion::ease_out_cubic(t);
        animation.InsertKeyFrameWithEasingFunction(
            t,
            Vector3 {
                X: x.round(),
                Y: y.round(),
                Z: 0.0,
            },
            &linear,
        )?;
    }
    visual.SetOffset(Vector3 {
        X: from.round(),
        Y: y.round(),
        Z: 0.0,
    })?;
    visual.StartAnimation(h!("Offset"), &animation)?;
    Ok(())
}

/// Draws an icon that has just left, once more: it collapses into its own
/// middle, so the row closes over a space that is already empty.
fn shrink_icon(
    gfx: &Gfx,
    layers: &VisualCollection,
    image: &IconImage,
    left: f32,
    y: f32,
    side: f32,
) -> Result<()> {
    let compositor = &gfx.compositor;
    let visual = compositor.CreateSpriteVisual()?;
    visual.SetSize(Vector2 { X: side, Y: side })?;
    visual.SetOffset(Vector3 {
        X: left.round(),
        Y: y.round(),
        Z: 0.0,
    })?;
    // Scale acts around the centre point, which is the top-left corner by
    // default: without this the icon would shrink into its corner instead.
    visual.SetCenterPoint(Vector3 {
        X: side / 2.0,
        Y: side / 2.0,
        Z: 0.0,
    })?;
    visual.SetBrush(&gfx.icon_brush(image, side as u32)?)?;
    layers.InsertAtTop(&visual)?;
    let duration = TimeSpan {
        Duration: (TRAY_SHRINK_SECONDS * 1e7) as i64,
    };
    let linear = compositor.CreateLinearEasingFunction()?;
    let scale = compositor.CreateVector3KeyFrameAnimation()?;
    scale.SetDuration(duration)?;
    let fade = compositor.CreateScalarKeyFrameAnimation()?;
    fade.SetDuration(duration)?;
    for step in 0..=TRAY_STEPS {
        let t = step as f32 / TRAY_STEPS as f32;
        // Leaving accelerates: it starts from rest and is gone.
        let k = 1.0 - muelle_core::motion::ease_in_cubic(t);
        scale.InsertKeyFrameWithEasingFunction(
            t,
            Vector3 { X: k, Y: k, Z: 1.0 },
            &linear,
        )?;
        fade.InsertKeyFrameWithEasingFunction(t, 1.0 - t * t, &linear)?;
    }
    visual.StartAnimation(h!("Scale"), &scale)?;
    visual.StartAnimation(h!("Opacity"), &fade)?;
    Ok(())
}

/// Which notification-area icons fit and which have to go in the overflow
/// panel. Indices are positions in the drawable list, which the caller maps
/// back to the original tray indices.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrayLayout {
    visible: Vec<usize>,
    hidden: Vec<usize>,
}

/// Packs `total` icons of `side` px, separated by `gap`, into `available` px.
/// Icons are added right to left, so the first icons in the list are the ones
/// kept next to the clock. The caller reserves room for the overflow button
/// and calls again when the first call reports hidden icons.
fn tray_layout(total: usize, available: f32, side: f32, gap: f32) -> TrayLayout {
    let mut visible = Vec::new();
    let mut used = 0.0;
    for index in 0..total {
        let needed = if visible.is_empty() { side } else { side + gap };
        if used + needed > available + 0.001 {
            break;
        }
        used += needed;
        visible.push(index);
    }
    let hidden = (visible.len()..total).collect();
    TrayLayout { visible, hidden }
}

/// A span grown by the click slop on both sides. The overflow button's click
/// zone and the outside-click hook's "trigger" span must use the same one, so
/// an edge click is treated identically by both (§5.5.1 #7).
fn slop_span(span: Span, slop: f32) -> Span {
    Span {
        left: span.left - slop,
        right: span.right + slop,
    }
}

/// The right edge left to the tray once the status items (clock, network, ...)
/// have been placed from `start` inward, each followed by a gap. The tray's
/// available width is this edge minus the left end; it never depends on how
/// many tray icons there are, so the tray can never push the status items off
/// the bar (§5.5.1 #1).
#[cfg(test)]
fn status_right_edge(start: f32, status_widths: &[f32], gap: f32) -> f32 {
    let mut right = start;
    for width in status_widths {
        right -= width + gap;
    }
    right
}

/// Width the tray may use: the status items keep the edge, the tray takes only
/// what is left between them and the app name on the left.
#[cfg(test)]
fn tray_available(left_end: f32, start: f32, status_widths: &[f32], gap: f32) -> f32 {
    (status_right_edge(start, status_widths, gap) - left_end).max(0.0)
}

/// The visible tray icon under a point. A visible icon only counts inside the
/// bar's height: the open overflow panel hangs below the bar, and a click down
/// there must not hit a visible icon by its x alone (§5.5.1 #2).
fn visible_tray_at(zones: &[(f32, f32, Action)], x: f32, y: f32, bar_height: f32) -> Option<usize> {
    if y < 0.0 || y >= bar_height {
        return None;
    }
    zones
        .iter()
        .find(|(left, right, action)| matches!(action, Action::Tray(_)) && x >= *left && x < *right)
        .and_then(|(_, _, action)| match action {
            Action::Tray(index) => Some(*index),
            _ => None,
        })
}

/// The bar zone under `x`, with the overflow button winning over an adjacent
/// tray icon where their slop overlaps (§5.5.1 #8). The panel itself is still
/// checked before this by the caller (§10.21).
fn zone_hit_preferring_overflow(
    zones: &[(f32, f32, Action)],
    x: f32,
) -> Option<(f32, f32, Action)> {
    zones
        .iter()
        .find(|(left, right, action)| {
            matches!(action, Action::TrayOverflow) && x >= *left && x < *right
        })
        .or_else(|| {
            zones
                .iter()
                .find(|(left, right, _)| x >= *left && x < *right)
        })
        .map(|(left, right, action)| (*left, *right, *action))
}

/// Flyout state after a visibility change: a hidden bar keeps no open island
/// or overflow panel, so nothing lingers to reappear on the next show
/// (§5.5.1 #6).
fn flyouts_when_visible(
    panel: Option<Island>,
    tray_panel: bool,
    visible: bool,
) -> (Option<Island>, bool) {
    if visible {
        (panel, tray_panel)
    } else {
        (None, false)
    }
}

/// Consumes a pending tray activation, clearing it unconditionally. The app
/// calls this after every click — even one whose refresh failed — so a stale
/// index is never forwarded by the next click (§5.5.1 #5).
fn consume_pending(pending: &mut Option<(usize, u32)>) -> Option<(usize, u32)> {
    pending.take()
}

/// Geometry of the overflow panel: four columns, one row per four icons,
/// right edge aligned with the overflow button and clamped to the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TrayPanelGrid {
    span: Span,
    columns: usize,
    rows: usize,
    slot: f32,
    icon: f32,
    padding: f32,
    height: f32,
}

fn tray_panel_grid(
    count: usize,
    anchor_right: f32,
    screen_width: f32,
    scale: f32,
) -> Option<TrayPanelGrid> {
    if count == 0 {
        return None;
    }
    let px = |logical: f32| (logical * scale).round();
    let padding = px(TRAY_PANEL_PADDING);
    let slot = px(TRAY_PANEL_SLOT);
    let icon = px(TRAY_PANEL_ICON);
    let columns = TRAY_PANEL_COLUMNS;
    let rows = count.div_ceil(columns);
    let width = padding * 2.0 + columns as f32 * slot;
    let left = (anchor_right - width)
        .clamp(0.0, (screen_width - width).max(0.0))
        .round();
    Some(TrayPanelGrid {
        span: Span {
            left,
            right: left + width,
        },
        columns,
        rows,
        slot,
        icon,
        padding,
        height: padding * 2.0 + rows as f32 * slot,
    })
}

#[allow(dead_code)]
fn panel_span(trigger: Span, screen_width: f32, desired: f32) -> Span {
    let width = desired.max(trigger.width()).min(screen_width);
    let left = ((trigger.left + trigger.right - width) / 2.0)
        .clamp(0.0, screen_width - width)
        .round();
    Span {
        left,
        right: left + width,
    }
}

#[allow(dead_code)]
type IslandProvider<'a> = (Provider, &'a ProviderUsage, Color);

#[allow(dead_code)]
fn island_providers(look: &Look) -> Vec<IslandProvider<'_>> {
    Provider::ALL
        .into_iter()
        .filter(|provider| look.active_providers.has(*provider))
        .map(|provider| {
            let accent = match provider {
                Provider::Claude => rgba(217, 119, 87, 255),
                Provider::Codex => rgba(135, 190, 245, 255),
                Provider::OpenCode => rgba(132, 196, 166, 255),
                Provider::Gemini => rgba(111, 146, 255, 255),
                Provider::Antigravity => rgba(66, 133, 244, 255),
                Provider::WorkBuddy => rgba(99, 102, 241, 255),
            };
            (provider, look.usage.get(provider), accent)
        })
        .collect()
}

fn island_surface(
    gfx: &Gfx,
    look: &Look,
    layers: &VisualCollection,
    geometry: IslandGeometry,
    island_height: f32,
) -> Result<VisualCollection> {
    let c = &gfx.compositor;
    let px = |v| geometry.px(v);
    let island_left = geometry.left;
    let island_width = geometry.width;
    let scale = geometry.scale;
    let island = c.CreateContainerVisual()?;
    island.SetSize(Vector2 {
        X: island_width,
        Y: island_height,
    })?;
    island.SetOffset(Vector3 {
        X: island_left.round(),
        Y: geometry.top,
        Z: 0.0,
    })?;
    let content = island.Children()?;
    let attached = geometry.top == 0.0;
    let silhouette = gfx.island_mask(island_width, island_height, scale, attached)?;
    let shadow = c.CreateDropShadow()?;
    shadow.SetMask(&silhouette)?;
    shadow.SetBlurRadius(px(12.0))?;
    shadow.SetOffset(Vector3 {
        X: 0.0,
        Y: px(5.0),
        Z: 0.0,
    })?;
    shadow.SetColor(rgba(0, 0, 0, 92))?;
    let shadow_host = c.CreateSpriteVisual()?;
    shadow_host.SetSize(Vector2 {
        X: island_width,
        Y: island_height,
    })?;
    shadow_host.SetShadow(&shadow)?;
    content.InsertAtTop(&shadow_host)?;

    // The island hangs off the bar, so it takes the bar's material: on a dark
    // backdrop it is dark, whatever the theme says.
    let light = !look.dark_backdrop;
    // Colour and thickness from the one recipe, same as every other surface.
    let tone = crate::glass::Tone::of(!light);
    let tint = if look.glass {
        crate::glass::tint(tone)
    } else {
        crate::glass::opaque(tone)
    };
    if look.glass {
        // The backdrop cannot be used as a mask-brush source. Inset its
        // rounded clip so it stays entirely inside the curved silhouette.
        let inset = if attached {
            (12.0 * scale)
                .min(island_width / 5.0)
                .min(island_height / 2.0)
        } else {
            0.0
        };
        let glass_width = island_width - inset * 2.0;
        let glass = c.CreateContainerVisual()?;
        glass.SetSize(Vector2 {
            X: glass_width,
            Y: island_height,
        })?;
        glass.SetOffset(Vector3 {
            X: inset,
            Y: 0.0,
            Z: 0.0,
        })?;
        let outline = c.CreateRoundedRectangleGeometry()?;
        let lift = if attached { px(22.0) } else { 0.0 };
        let radius = if attached { px(22.0) } else { px(18.0) };
        outline.SetSize(Vector2 {
            X: glass_width,
            Y: island_height + lift,
        })?;
        outline.SetOffset(Vector2 { X: 0.0, Y: -lift })?;
        outline.SetCornerRadius(Vector2 {
            X: radius,
            Y: radius,
        })?;
        glass.SetClip(&c.CreateGeometricClipWithGeometry(&outline)?)?;
        add_visual(
            c,
            &glass.Children()?,
            &c.CreateHostBackdropBrush()?.cast()?,
            0.0,
            0.0,
            glass_width,
            island_height,
        )?;
        content.InsertAtTop(&glass)?;
    }
    let masked = c.CreateMaskBrush()?;
    masked.SetSource(&c.CreateColorBrushWithColor(tint)?)?;
    masked.SetMask(&silhouette)?;
    add_visual(
        c,
        &content,
        &masked.cast()?,
        0.0,
        0.0,
        island_width,
        island_height,
    )?;

    layers.InsertAtTop(&island)?;
    Ok(content)
}

#[allow(dead_code)]
fn draw_compact_usage(
    gfx: &Gfx,
    content: &VisualCollection,
    geometry: IslandGeometry,
    bar_height: f32,
    providers: &[IslandProvider<'_>],
) -> Result<()> {
    let c = &gfx.compositor;
    let px = |v| geometry.px(v);
    let ink = geometry.ink();
    let scale = geometry.scale;
    let inset = px(13.0);
    let half = (geometry.width - 2.0 * inset) / providers.len().max(1) as f32;
    if half < px(20.0) {
        let icon = gfx.glyph_brush(&[('\u{E9D9}', 1.0)], scale, ink)?;
        add_visual(
            c,
            content,
            &icon.brush.cast()?,
            (geometry.width - icon.width) / 2.0,
            (bar_height - icon.height) / 2.0,
            icon.width,
            icon.height,
        )?;
        return Ok(());
    }
    for (index, (provider, usage, accent)) in providers.iter().enumerate() {
        // When space is tight the full list is still available in the panel.
        if half < px(20.0) {
            break;
        }
        let icon_size = px(18.0) as u32;
        let start = inset
            + index as f32 * half
            + if half < px(84.0) {
                (half - icon_size as f32) / 2.0
            } else {
                px(21.0)
            };
        if let Some(image) = usage::logo(*provider) {
            let image_brush = gfx.icon_brush(image, icon_size)?;
            let brush: CompositionBrush =
                if !matches!(provider, Provider::Claude | Provider::Gemini) && geometry.light {
                    let tinted = c.CreateMaskBrush()?;
                    tinted.SetMask(&image_brush)?;
                    tinted.SetSource(&c.CreateColorBrushWithColor(rgba(27, 34, 45, 255))?)?;
                    tinted.cast()?
                } else {
                    image_brush.cast()?
                };
            add_visual(
                c,
                content,
                &brush,
                start,
                (bar_height - icon_size as f32) / 2.0,
                icon_size as f32,
                icon_size as f32,
            )?;
        }
        let percent = usage.main_window().map_or("—".to_owned(), |window| {
            format!("{}%", window.used_percent)
        });
        if half > px(106.0) {
            add_text(
                gfx,
                content,
                &percent,
                start + px(25.0),
                px(6.0),
                scale,
                true,
                ink,
            )?;
        }
        if half >= px(84.0) {
            let ring = gfx.usage_ring(
                usage.main_window().map(|window| window.used_percent),
                scale,
                *accent,
            )?;
            add_visual(
                c,
                content,
                &ring.brush.cast()?,
                inset + (index + 1) as f32 * half - px(16.0) - ring.width,
                (bar_height - ring.height) / 2.0,
                ring.width,
                ring.height,
            )?;
        }
    }
    Ok(())
}

impl Drop for MenuBar {
    fn drop(&mut self) {
        EDGE_HOOK_WINDOW.store(0, Ordering::Relaxed);
        BAR_WINDOW.store(0, Ordering::Release);
        self.edge_watch = None;
        if self.outside_watch_active {
            // SAFETY: Our own window; stop timer before destroying it.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ISLAND_OUTSIDE_TIMER);
            }
            self.outside_watch_active = false;
        }
        // Give the reserved strip back before the window goes away.
        self.appbar = None;
        // SAFETY: Our own window, destroyed once.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod island_tests {
    use super::*;

    #[test]
    fn clicking_the_island_toggles_its_panel() {
        let open = toggle_panel(None, Island::Usage);
        assert_eq!(open, Some(Island::Usage));
        assert_eq!(toggle_panel(open, Island::Usage), None);
    }

    #[test]
    fn usage_panel_covers_the_last_provider_even_when_the_trigger_is_wide() {
        let screen = 1920.0;
        let Some(usage) = usage_trigger(
            Span {
                left: 210.0,
                right: 1540.0,
            },
            screen / 2.0,
            1.25,
            5,
        ) else {
            panic!("Usage trigger should fit");
        };
        let panel = panel_span(usage, screen, 550.0);
        assert!(panel.left <= usage.left && panel.right >= usage.right);
    }

    #[test]
    fn narrow_bar_keeps_the_usage_trigger_inside() {
        let bounds = Span {
            left: 200.0,
            right: 390.0,
        };
        let usage = usage_trigger(bounds, 300.0, 1.5, 3).expect("Usage trigger should fit");
        assert!(usage.left >= bounds.left && usage.right <= bounds.right);
    }

    #[test]
    fn losing_the_session_closes_the_panel() {
        assert_eq!(available_panel(Some(Island::Usage), false), None);
        assert_eq!(
            available_panel(Some(Island::Usage), true),
            Some(Island::Usage)
        );
    }

    const SIDE: f32 = 16.0;
    const GAP: f32 = 6.0;
    /// Five 16 px icons with four 6 px gaps.
    const FIVE: f32 = 5.0 * SIDE + 4.0 * GAP;

    fn every_index_is_accounted_for(total: usize, layout: &TrayLayout) {
        let mut indices: Vec<usize> = layout
            .visible
            .iter()
            .chain(&layout.hidden)
            .copied()
            .collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..total).collect::<Vec<_>>());
        assert_eq!(layout.visible.len() + layout.hidden.len(), total);
    }

    #[test]
    fn exactly_fitting_icons_do_not_overflow() {
        let layout = tray_layout(5, FIVE, SIDE, GAP);
        assert_eq!(layout.visible, vec![0, 1, 2, 3, 4]);
        assert!(layout.hidden.is_empty());
        every_index_is_accounted_for(5, &layout);
    }

    #[test]
    fn one_icon_too_many_is_hidden() {
        let layout = tray_layout(6, FIVE, SIDE, GAP);
        assert_eq!(layout.visible, vec![0, 1, 2, 3, 4]);
        assert_eq!(layout.hidden, vec![5]);
        every_index_is_accounted_for(6, &layout);
    }

    #[test]
    fn many_icons_keep_the_first_and_hide_the_rest_by_original_index() {
        let layout = tray_layout(23, FIVE, SIDE, GAP);
        assert_eq!(layout.visible, vec![0, 1, 2, 3, 4]);
        assert_eq!(layout.hidden, (5..23).collect::<Vec<_>>());
        every_index_is_accounted_for(23, &layout);
    }

    #[test]
    fn no_icons_means_no_visible_and_no_hidden() {
        let layout = tray_layout(0, FIVE, SIDE, GAP);
        assert!(layout.visible.is_empty());
        assert!(layout.hidden.is_empty());
    }

    #[test]
    fn no_room_hides_every_icon_without_losing_one() {
        let layout = tray_layout(4, 0.0, SIDE, GAP);
        assert!(layout.visible.is_empty());
        assert_eq!(layout.hidden, vec![0, 1, 2, 3]);
        every_index_is_accounted_for(4, &layout);
    }

    #[test]
    fn hidden_positions_map_back_to_the_original_tray_indices() {
        // Hidden icons can sit between visible ones in the host's list:
        // positions 3.. map to 7, 8, 9, never to a renumbered 3, 4, 5.
        let drawable = [0, 2, 5, 7, 8, 9];
        let layout = tray_layout(drawable.len(), FIVE, SIDE, GAP);
        let original: Vec<usize> = layout.hidden.iter().map(|&slot| drawable[slot]).collect();
        assert_eq!(layout.visible.len(), 5);
        assert_eq!(original, vec![9]);
    }

    #[test]
    fn overflow_panel_is_four_columns_and_one_row_per_four_icons() {
        let one = tray_panel_grid(1, 1000.0, 1920.0, 1.0).expect("one cell");
        assert_eq!((one.columns, one.rows), (4, 1));
        let four = tray_panel_grid(4, 1000.0, 1920.0, 1.0).expect("one row");
        assert_eq!((four.columns, four.rows), (4, 1));
        let five = tray_panel_grid(5, 1000.0, 1920.0, 1.0).expect("two rows");
        assert_eq!((five.columns, five.rows), (4, 2));
        let nine = tray_panel_grid(9, 1000.0, 1920.0, 1.0).expect("three rows");
        assert_eq!((nine.columns, nine.rows), (4, 3));
        assert_eq!(tray_panel_grid(0, 1000.0, 1920.0, 1.0), None);
    }

    #[test]
    fn overflow_panel_is_right_aligned_to_its_button_and_clamped_to_the_screen() {
        let middle = tray_panel_grid(9, 1000.0, 1920.0, 1.0).expect("panel");
        assert_eq!(middle.span.right, 1000.0);
        assert_eq!(middle.span.width(), 128.0);
        assert_eq!(middle.height, 16.0 + 3.0 * 28.0);

        let left = tray_panel_grid(9, 50.0, 1920.0, 1.0).expect("panel");
        assert_eq!(left.span.left, 0.0);

        let right = tray_panel_grid(9, 2000.0, 1920.0, 1.0).expect("panel");
        assert_eq!(right.span.right, 1920.0);
        assert_eq!(right.span.left, 1792.0);
    }

    #[test]
    fn overflow_panel_scales_its_slots_with_the_screen() {
        let grid = tray_panel_grid(5, 1000.0, 1920.0, 1.25).expect("panel");
        assert_eq!(grid.padding, 10.0);
        assert_eq!(grid.slot, 35.0);
        assert_eq!(grid.icon, 20.0);
        assert_eq!(grid.span.width(), 160.0);
        assert_eq!(grid.height, 90.0);
    }

    // §5.5.1 #1: the tray's room is what the status items leave, never more.
    #[test]
    fn tray_available_excludes_the_status_items() {
        let start = 1906.0; // screen width minus the side margin
        let status = [70.0, 19.0, 18.0, 18.0]; // clock, control center, network, volume
        let gap = 16.0;
        let left_end = 200.0;
        let edge = status_right_edge(start, &status, gap);
        assert_eq!(edge, start - (70.0 + 19.0 + 18.0 + 18.0) - 4.0 * gap);
        assert_eq!(
            tray_available(left_end, start, &status, gap),
            edge - left_end
        );
    }

    #[test]
    fn tray_room_does_not_shrink_the_status_items_however_many_icons_there_are() {
        let start = 1906.0;
        let status = [70.0, 19.0, 18.0];
        let gap = 16.0;
        let left_end = 200.0;
        // The available width is a property of the status items alone: packing
        // 2 or 200 tray icons into it changes nothing about the edge they keep.
        let room = tray_available(left_end, start, &status, gap);
        for total in [2usize, 20, 200] {
            let layout = tray_layout(total, room, SIDE, GAP);
            let used: f32 = layout
                .visible
                .iter()
                .enumerate()
                .map(|(i, _)| if i == 0 { SIDE } else { SIDE + GAP })
                .sum();
            assert!(used <= room + 0.001);
            assert_eq!(
                status_right_edge(start, &status, gap),
                start - 107.0 - 3.0 * gap
            );
        }
    }

    // §5.5.1 #2: a visible icon needs a y inside the bar, not just an x.
    #[test]
    fn visible_tray_icon_needs_a_y_inside_the_bar() {
        let zones = [(100.0, 122.0, Action::Tray(3))];
        let bar_height = 28.0;
        assert_eq!(visible_tray_at(&zones, 110.0, 10.0, bar_height), Some(3));
        // Below the bar (the open panel hangs there) must not hit the icon.
        assert_eq!(visible_tray_at(&zones, 110.0, 40.0, bar_height), None);
        assert_eq!(visible_tray_at(&zones, 110.0, 28.0, bar_height), None);
        assert_eq!(visible_tray_at(&zones, 110.0, -1.0, bar_height), None);
        assert_eq!(visible_tray_at(&zones, 99.0, 10.0, bar_height), None);
    }

    // §5.5.1 #5: consuming a pending request clears it, success or failure.
    #[test]
    fn consuming_a_pending_tray_clears_it_even_after_a_failed_refresh() {
        let mut pending = Some((7usize, WM_LBUTTONUP));
        assert_eq!(consume_pending(&mut pending), Some((7, WM_LBUTTONUP)));
        assert_eq!(pending, None);
        // A second consume (the next click) forwards nothing stale.
        assert_eq!(consume_pending(&mut pending), None);
        // The same holds when the click that recorded it failed to refresh.
        let mut failed = Some((2usize, WM_RBUTTONUP));
        let _forwarded = consume_pending(&mut failed);
        assert_eq!(failed, None);
    }

    // §5.5.1 #6: hiding the bar closes its flyouts.
    #[test]
    fn hiding_the_bar_closes_the_island_and_the_overflow_panel() {
        assert_eq!(
            flyouts_when_visible(Some(Island::Usage), true, false),
            (None, false)
        );
        assert_eq!(
            flyouts_when_visible(Some(Island::Usage), true, true),
            (Some(Island::Usage), true)
        );
        assert_eq!(flyouts_when_visible(None, false, false), (None, false));
    }

    // §5.5.1 #7: the button's click zone and the hook span use the same slop.
    #[test]
    fn overflow_button_zone_and_hook_span_share_the_same_slop() {
        let button = Span {
            left: 500.0,
            right: 520.0,
        };
        let slop = 7.0;
        let zone = slop_span(button, slop);
        let hook = slop_span(button, slop);
        assert_eq!(zone, hook);
        assert_eq!(zone.left, 493.0);
        assert_eq!(zone.right, 527.0);
    }

    // §5.5.1 #8: the overflow button wins over an adjacent icon at shared slop.
    #[test]
    fn overflow_button_wins_over_an_adjacent_tray_icon_at_the_shared_edge() {
        // Icon zone 100..122 and button zone 115..142 overlap at 115..122.
        let zones = [
            (100.0, 122.0, Action::Tray(0)),
            (115.0, 142.0, Action::TrayOverflow),
        ];
        // In the overlap the button must win, even though the icon is first.
        let hit = zone_hit_preferring_overflow(&zones, 118.0).expect("a hit");
        assert_eq!(hit.2, Action::TrayOverflow);
        // Left of the overlap the icon still wins.
        let hit = zone_hit_preferring_overflow(&zones, 105.0).expect("a hit");
        assert_eq!(hit.2, Action::Tray(0));
        // Right of the icon, only the button.
        let hit = zone_hit_preferring_overflow(&zones, 130.0).expect("a hit");
        assert_eq!(hit.2, Action::TrayOverflow);
        assert!(zone_hit_preferring_overflow(&zones, 90.0).is_none());
    }

    #[test]
    fn zone_hit_without_an_overflow_button_falls_back_to_the_first_match() {
        let zones = [
            (100.0, 122.0, Action::Tray(0)),
            (130.0, 152.0, Action::Tray(1)),
        ];
        assert_eq!(
            zone_hit_preferring_overflow(&zones, 135.0).unwrap().2,
            Action::Tray(1)
        );
    }
}
