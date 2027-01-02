//! Dock windows and lifecycle.
//!
//! There are two windows:
//! - the **visual** window draws everything and passes through clicks; it is
//!   larger than the dock to fit the shadow, magnified icons, and labels;
//! - the invisible **input** window covers only the area where the dock receives
//!   mouse input. It expands while the cursor is over the dock (hysteresis).
//!
//! While the dock is running, the Windows taskbar is hidden and the dock is
//! registered as an AppBar, reserving a strip along the bottom of the screen.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    env,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use muelle_config::{Config, DockRadius, MAX_MAGNIFIED_SIZE};
use muelle_core::{
    bounce,
    layout::{ItemKind, Layout, Metrics, Rect, layout},
    magnify::{Magnifier, magnify},
    roster::Roster,
    spring::Spring,
};
use muelle_shell::{
    appbar::{ABN_FULLSCREENAPP, AppBar, Edge},
    files,
    icons::IconImage,
    launcher,
    pins::{app_exists, link_target, taskbar_pins, taskbar_pins_if_readable},
    power,
    recycle_bin::{self, BinWatch},
    status,
    system::{
        downloads_folder, motion_enabled, primary_monitor,
        set_reduce_motion, set_window_transitions, transparency_enabled,
    },
    taskbar,
    tracker::{self, TrackedWindow, WindowTracker, normalize_id},
    tray,
    work_area::WorkArea,
};
use windows::{
    UI::Composition::{
        CompositionSurfaceBrush, Desktop::DesktopWindowTarget,
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::DwmFlush,
        Graphics::Gdi::{CreateRectRgn, SetWindowRgn},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Console::{CTRL_C_EVENT, SetConsoleCtrlHandler},
            LibraryLoader::GetModuleHandleW,
            Ole::{
                DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
                IDropTarget, OleInitialize, OleUninitialize, RegisterDragDrop, RevokeDragDrop,
            },
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE,
                TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_END,
                VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, EVENT_OBJECT_CLOAKED,
                EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
                EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW,
                EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
                EVENT_SYSTEM_MINIMIZESTART,
                FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetCursorPos,
                GetForegroundWindow, GetMessageW, GetWindowLongW,
                GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, HTTRANSPARENT,
                HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
                KillTimer, LoadCursorW,
                MSG,
                OBJID_WINDOW, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage,
                RegisterClassW, RegisterShellHookWindow, RegisterWindowMessageW, SM_CXDRAG,
                SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
                SetTimer, SetWindowPos,
                TranslateMessage, WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
                WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED,
                WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE,
                WM_NCHITTEST, WM_QUIT,
                WM_RBUTTONUP,
                WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE,
                WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
                WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR, w},
};

use windows::Win32::System::SystemInformation::GetTickCount64;

use crate::{
    assets::{Visuals, fallback_name},
    drop::DropTarget,
    flight::{Flight, FlightStage, Snapshot},
    gfx::{Gfx, LabelBrush},
    hotkeys, hud,
    menu::{self, MenuItem},
    menubar::MenuBar,
    multi_window_view::MultiWindowView,
    scene::{Backdrop, Drag, Frame, Scene, SceneInput, SlotContent, Theme},
    shell_work::{self, Action as ShellAction},
    strings::{self, text},
};

/// Sent to the focused window when a keyboard media key or a mouse app button
/// is used. Handled here too: our own window is the one in front whenever the
/// desktop has the focus, and that is still a volume key press.
const WM_APPCOMMAND: u32 = 0x0319;
/// These constants are not named in the `windows` crate.
const WM_MOUSELEAVE: u32 = 0x02A3;
const HSHELL_WINDOWACTIVATED: usize = 4;
const HSHELL_RUDEAPPACTIVATED: usize = 0x8004;
const HSHELL_FLASH: usize = 0x8006;
/// A window's title or icon changed.
const HSHELL_REDRAW: usize = 6;
/// The keyboard language changed.
const HSHELL_LANGUAGE: usize = 8;
/// An app command the application in front did not handle — a media key, a
/// volume key, a browser button. `lParam`'s high word is the `APPCOMMAND_*`
/// code. This is the route Explorer used for its volume keys: the key reaches
/// the focused window as `WM_APPCOMMAND`, `DefWindowProc` hands it to the
/// shell, and the shell acts on it. With Explorer gone the shell is us.
const HSHELL_APPCOMMAND: usize = 12;
/// `APPCOMMAND_*`: the three that belong to the speakers.
const APPCOMMAND_VOLUME_MUTE: u16 = 8;
const APPCOMMAND_VOLUME_DOWN: u16 = 9;
const APPCOMMAND_VOLUME_UP: u16 = 10;
/// `wParam` of WM_SETTINGCHANGE when the work area changes. The dock's own
/// reservation causes this, so handling it would create a loop.
const SPI_SETWORKAREA: usize = 0x002F;
/// `wParam` of WM_SETTINGCHANGE when the wallpaper changed.
const SPI_SETDESKWALLPAPER: usize = 0x0014;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_APMSUSPEND: usize = 0x0004;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
const WM_NOTIF_CHANGED: u32 = WM_APP + 86;
/// Sent when the charger is plugged in or out, and when energy saver turns
/// on or off.
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;

const WINDOW_CLASS: PCWSTR = muelle_shell::dock_link::DOCK_WINDOW_CLASS;
const APPBAR_CALLBACK: u32 = WM_APP + 1;
const TASKBAR_TAKEN: u32 = WM_APP + 2;
const BIN_CHANGED: u32 = WM_APP + 3;
/// Result of checking the recycle bin in the background (`wParam` = 1 if non-empty).
const BIN_STATE: u32 = WM_APP + 4;
/// Posted (not sent) when mouse capture is lost, so it is handled outside the
/// call that released it.
const DRAG_CANCELLED: u32 = WM_APP + 5;
/// Runs a file drop after OLE's `Drop` returns, so the drag source is not
/// blocked while files are copied or an app starts.
const DROP_RUN: u32 = WM_APP + 6;
/// Posted when apps are pinned to or unpinned from the Windows taskbar.
const PINS_CHANGED: u32 = WM_APP + 7;
const ASSETS_READY: u32 = WM_APP + 8;
const OPEN_LAUNCHPAD: u32 = WM_APP + 9;
/// A genie's screen copy has landed (see `flight`).
pub(crate) const FLIGHT_SHOT: u32 = WM_APP + 10;
/// Posted by the Win+D hook and the menu bar's "show desktop" sliver: minimize
/// every app window, or bring back the ones minimized last.
const SHOW_DESKTOP: u32 = WM_APP + 11;
/// Posted by the Win+E hook: open the file manager.
const OPEN_FILEMAN: u32 = WM_APP + 12;
/// The menu bar's language button: open the input-method picker.
const OPEN_INPUT_PICKER: u32 = WM_APP + 13;
const OPEN_SEARCH: u32 = WM_APP + 14;
/// `Win+V`. Opens the same panel in clipboard mode — AGENTS §2.2 puts the
/// clipboard history inside the smart search panel rather than a second
/// floating window.
const OPEN_CLIPBOARD: u32 = WM_APP + 30;
/// `Alt+V`: paste the head of the clipboard queue into the focused window.
const PASTE_QUEUED: u32 = WM_APP + 31;
/// One press of a volume key, posted by the keyboard hook. Numbers 32 and 33
/// are the menu bar's; they belong to another window but a duplicate would be
/// a trap for the next reader.
const VOLUME_KEY: u32 = WM_APP + 34;
/// Toggles whether the bar can be photographed: the diagnostic switch behind
/// `WDA_EXCLUDEFROMCAPTURE`, which is otherwise only settable at launch.
const CAPTURE_TOGGLE: u32 = WM_APP + 40;
/// The name at the left end of the bar: open the system menu.
///
/// Posted rather than built in place, for the same reason as the language
/// picker: the menu needs the dock's window list and roster, and must not be
/// built while the bar's own state is borrowed.
const OPEN_APP_MENU: u32 = WM_APP + 41;
/// Posted from `on_win_event` when a Win32 `#32768` popup menu appears so a
/// short 60 ms / 120 ms async `RedrawWindow` timer clears Windows 11's
/// `SPI_GETMENUFADE` blank-white initial paint artifact.
const MENU_REDRAW_SCHEDULE: u32 = WM_APP + 42;
/// Posted when the shell took the foreground from the open Launchpad; only the
/// UI thread can move it back.
const PAD_TAKE_FRONT: u32 = WM_APP + 15;
/// The exit code used when the graphics device is gone.
///
/// Nothing branches on it — the watcher restarts any exit it did not ask for —
/// but a crash dump or a task manager should tell this apart from a fault.
const DEVICE_LOST_EXIT: i32 = 76;
/// Posted by the Win-key hook for the actions that must not run inside a
/// Windows callback. `wParam` says which; see the `WIN_*` codes.
const WIN_ACTION: u32 = WM_APP + 16;
/// `Win+A`: the control centre.
pub(crate) const WIN_CONTROL_CENTER: usize = 1;
/// `Win+I`: the Settings app.
pub(crate) const WIN_SETTINGS: usize = 2;
/// `Win+Shift+S`: the snipping overlay.
pub(crate) const WIN_SNIPPING: usize = 3;
/// `Win+L`: lock the session.
pub(crate) const WIN_LOCK: usize = 4;
/// `Win+Space`: the input-method picker.
pub(crate) const WIN_INPUT_SWITCHER: usize = 5;
/// A background capture of a minimized window's bitmap has landed.
const WINDOW_THUMB_READY: u32 = WM_APP + 17;
/// A new GPU desktop frame arrived from `Windows.Graphics.Capture` for the
/// live frosted dock plate.
const WGC_PLATE_FRAME: u32 = WM_APP + 18;
/// Gaussian blur sigma (physical px) matching the legacy 4×-downscaled 2-pass
/// radius-3 box blur (`sqrt((4²-1)/12 + 2·16·(7²-1)/12) ≈ 11.37`).
const WGC_GLASS_SIGMA: f32 = 11.4;
/// `WM_DWMCOLORIZATIONCOLORCHANGED`: the accent colour or light/dark changed.
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;

/// Magnification range, in icons on either side of the cursor.
const RANGE_IN_ICONS: f32 = 3.0;
/// Speed of magnification entry and exit (about 200 ms).
const HOVER_OMEGA: f32 = 28.0;
/// Speed of the icon shift when entries appear or disappear (about 200 ms).
const LAYOUT_OMEGA: f32 = 30.0;
/// How long a new minimized window waits for its genie before the dock makes
/// room anyway. The genie is the short path; this only covers a flight that
/// never starts (Win+D, a window minimized by something else).
const LAYOUT_WAIT: std::time::Duration = std::time::Duration::from_millis(500);
/// The dock never grows past the screen minus this margin, in logical pixels.
const DOCK_SCREEN_MARGIN: f32 = 24.0;
/// The configured icon size is a maximum; the dock shrinks to this floor to
/// fit. Thumbnails are not capped, so this is the last line of defence.
const MIN_FIT_ICON: f32 = 20.0;
/// Bounce height as a fraction of the icon size.
const BOUNCE_HEIGHT: f32 = 0.5;
const LAUNCH_BOUNCE_LIMIT: f32 = 4.0;
const ATTENTION_HOPS: f32 = 3.0;

// Dimensions are in logical pixels and are multiplied by the display scale.
/// Gap between the dock and the bottom screen edge, and between the dock and
/// maximized windows.
const FLOAT_MARGIN: f32 = 8.0;
const SHADOW_ROOM: f32 = 44.0;
const LABEL_ROOM: f32 = 60.0;
/// Hysteresis distances: the effect starts at the first distance and ends at the second.
const ENTER_HALO: f32 = 5.0;
const LEAVE_HALO: f32 = 15.0;

/// Windows sends settings changes in bursts; coalesce them into one recomposition.
const REFRESH_TIMER: usize = 1;
const REFRESH_DELAY_MS: u32 = 120;
/// Window notifications also arrive in bursts when an app opens.
const SYNC_TIMER: usize = 2;
const SYNC_DELAY_MS: u32 = 40;
/// Minimized windows whose snapshot is kept to fly them back out of the dock.
/// Each costs a quarter of the window's pixels; older ones restore without
/// the genie.
const MAX_SNAPSHOTS: usize = 4;
/// How many windows can be flying at once. A quick burst of minimizes needs
/// more than one stage, or the later ones lose their animation entirely.
const MAX_FLIGHTS: usize = 4;
/// After Explorer restarts or the system resumes, the new taskbar needs time
/// to apply its initial state before it can be taken over again.
const TASKBAR_TIMER: usize = 3;
const TASKBAR_DELAY_MS: u32 = 600;
const TRIM_TIMER: usize = 4;
const TRIM_DELAY_MS: u32 = 3000;
const BIN_TIMER: usize = 5;
const BIN_DELAY_MS: u32 = 300;
const HIDE_TIMER: usize = 6;
const HIDE_DELAY_MS: u32 = 300;
/// Explorer writes a pin change in a few steps; read it once they settle.
const PINS_TIMER: usize = 7;
const PINS_DELAY_MS: u32 = 400;
/// Holding a drag over an open app brings its window to the front after this
/// long, so the drop can land in it: the Windows taskbar's drag-hover, and
/// macOS's spring-loaded Dock icons. Passing over icons does not.
const SPRING_TIMER: usize = 8;
const SPRING_DELAY_MS: u32 = 600;
/// While the Alt+Tab switcher is open, checks how long it stays: Windows
/// reports when it comes to the front, but not reliably when it closes.
/// A duration as timer milliseconds; Windows caps timers at about 24 days.
fn millis(duration: std::time::Duration) -> u32 {
    duration.as_millis().min(0x7FFF_FFFF) as u32
}

/// The background update runs once a day: a single timer, aimed at the
/// moment the next look is due (see `schedule_update`).
const UPDATE_TIMER: usize = 12;
const PREVIEW_TIMER: usize = 13;
/// Polls for the tray app's menu to close; see `menu_bar_right_clicked`.
const TRAY_MENU_TIMER: usize = 14;
/// Drops the icons of applications that quit without telling the shell. The
/// notification area is only told about icons being added, changed and
/// removed by their owner, and a program that is closed — or that crashes —
/// sends nothing, so its icon would stay in the bar and answer no click for
/// the rest of the session.
/// How tall a strip of desktop is taken under the bar at start-up, in DIPs. The
/// bar plus the gap under it plus room for the shake while an app launches.
const PLATE_BAND: f32 = 260.0;

/// One-shot: the wallpaper changed, so the bar is rebuilt against the new
/// colours (its rim is the one part of it that is not read from the screen).
const PLATE_TIMER: usize = 17;
const PLATE_DELAY_MS: u32 = 250;
/// Reads the strip behind the bar again.
///
/// The glass is a picture of what is *behind* the bar, and Windows' own frosted
/// material cannot be it: Mica and Acrylic sample the wallpaper, not the windows
/// on top of it — measured with a window filling the screen, the bar's backdrop
/// stayed wallpaper-coloured while every pixel above it was white. macOS blurs
/// whatever is behind; Windows does not.
///
/// So the picture is taken here, and it costs nothing to hide: the bar's window
/// carries `WDA_EXCLUDEFROMCAPTURE`, which keeps it on screen and leaves it out
/// of every capture. A screen copy of the bar's own rectangle therefore holds
/// what is behind the bar and never the bar itself — no hiding, no blink, no
/// stale frame, which is what every earlier attempt at this got wrong.
const PLATE_LIVE_TIMER: usize = 19;
const PLATE_LIVE_MS: u32 = 60;
/// Guards against missed `WM_MOUSELEAVE`: only armed while `hovering == true`.
const HOVER_WATCH_TIMER: usize = 20;
/// Short 2-tick (60 ms, 120 ms) async redraw timer for Win32 `#32768` popup
/// menus whose initial `SPI_GETMENUFADE` frame lands blank white.
const MENU_REDRAW_TIMER: usize = 21;
const MENU_REDRAW_MS: u32 = 60;
const HOVER_WATCH_MS: u32 = 80;

const TRAY_SWEEP_TIMER: usize = 15;
const TRAY_SWEEP_MS: u32 = 2_500;
const TRAY_ANNOUNCE_TIMER: usize = 22;
const TRAY_ANNOUNCE_MS: u32 = 150;
const TRAY_REANNOUNCE_TIMER: usize = 23;
const TRAY_REANNOUNCE_MS: u32 = 1_500;
/// Checks that what the dock is drawing still matches the windows that exist.
///
/// The window events are the fast path and they are not a guarantee. A program
/// that is killed — or that dies while the dock is busy laying out — can take
/// its windows with it and send nothing, and a rebuild that fails is dropped
/// while the roster has already moved on. Both leave the same symptom: a closed
/// app keeps its running dot until some unrelated event happens to force a
/// rebuild. The notification area is swept for exactly this reason; here the
/// check runs on handles the dock already holds, so it costs two calls per
/// window and never touches another process.
const RECONCILE_TIMER: usize = 16;
const RECONCILE_MS: u32 = 1_500;
const TRAY_MENU_POLL_MS: u32 = 50;
/// Grace period for slow Electron/Tauri menus (e.g. ~260 ms cold spawn) to
/// appear before the bar restores topmost when no popup has appeared yet.
const TRAY_MENU_GRACE_MS: u64 = 450;
/// Longest the bar stays out of the topmost band for one menu, in ms. A menu
/// this long means the poll missed the end; the bar must not stay behind.
const TRAY_MENU_LIMIT_MS: u64 = 15_000;
const UPDATE_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
/// After the dock starts, the look waits this long, so it never slows signing in.
const UPDATE_AFTER_START: std::time::Duration = std::time::Duration::from_secs(2 * 60);
/// While a full-screen app (a game, a presentation) is in front, try later.
const UPDATE_RETRY: std::time::Duration = std::time::Duration::from_secs(60 * 60);
const SWITCHER_TIMER: usize = 9;
/// Short enough to see every Tab press (a key stays down 50-100 ms).
const SWITCHER_POLL_MS: u32 = 16;
/// How long the switcher may take to show after coming to the front.
const SWITCHER_APPEAR: std::time::Duration = std::time::Duration::from_millis(400);
/// How soon after closing the switcher's window coming back means nothing.
const SWITCHER_ECHO: std::time::Duration = std::time::Duration::from_millis(150);
/// Recheck full-screen state while hidden in case Windows drops the exit event.
const FULLSCREEN_TIMER: usize = 10;
const FULLSCREEN_RECHECK_MS: u32 = 400;
/// How long a full-screen window may stay at the wrong size before the shell
/// asks it for the display again. Long enough that the game's own restore is
/// not cut in on, short enough to be over before the first shot.
const REPAIR_AFTER: std::time::Duration = std::time::Duration::from_millis(1_200);
/// One nudge per window per mode. A window that comes back the same way after
/// that wants to be that way, and being flickered at again is worse than the
/// offset.
const REPAIR_TRIES: u8 = 1;
/// How long the shell ignores game entries after a repair, so the blank screen
/// it causes is not read as the game leaving and coming back. Short: a user who
/// alt-tabs out and straight back has to get a repair of its own.
const REPAIR_QUIET: std::time::Duration = std::time::Duration::from_secs(2);
/// Wait after a game comes back before the repair switches the display, so it
/// does not race the switch the game is making itself.
const REPAIR_SETTLE: std::time::Duration = std::time::Duration::from_millis(450);
/// Shell results arriving together cause one scene rebuild.
const ASSETS_TIMER: usize = 11;
const ASSETS_DELAY_MS: u32 = 16;

/// Auto-hide slide speed (about 250 ms).
const SLIDE_OMEGA: f32 = 24.0;
/// Screen-edge strip that reveals a hidden dock, in physical pixels.
const REVEAL_STRIP: i32 = 2;
/// An icon released this far above the magnified dock, in icon heights, leaves it.
const REMOVE_DISTANCE: f32 = 0.8;

const START_ID: &str = "muelle:start";
const WINDOW_ID_PREFIX: &str = "muelle:window:";
const WINDOW_TITLE_CHARS: usize = 40;
const CMD_CLOSE_WINDOW: u32 = 8;
const CMD_SETTINGS: u32 = 9;

/// Context menu commands. Window commands start at `CMD_WINDOW`.
const CMD_OPEN: u32 = 1;
const CMD_TOGGLE_PIN: u32 = 2;
const CMD_REVEAL: u32 = 3;
const CMD_QUIT_APP: u32 = 4;
const CMD_EMPTY_BIN: u32 = 5;
const CMD_QUIT_DOCK: u32 = 6;
const CMD_TOGGLE_HIDING: u32 = 7;
const CMD_IMPORT_PINS: u32 = 10;
const CMD_RUN_AS_ADMIN: u32 = 11;
const CMD_SHOW_DESKTOP: u32 = 12;
const CMD_TASK_MANAGER: u32 = 13;
const CMD_TASKBAR_SETTINGS: u32 = 14;
const CMD_LAUNCHPAD_ADD_APP: u32 = 15;
const CMD_WINDOW: u32 = 100;
const MENU_WINDOWS: usize = 12;
const MENU_TITLE_CHARS: usize = 60;

/// Commands of the system menu (the name at the left end of the bar). They
/// live above the dock's own numbers so a row can never be mistaken for a
/// tile's: the app rows in that menu reuse `CMD_OPEN`, `CMD_REVEAL`,
/// `CMD_TOGGLE_PIN` and `CMD_QUIT_APP`, and only the rest are new.
const CMD_ABOUT: u32 = 200;
const CMD_POWER_SLEEP: u32 = 201;
const CMD_POWER_RESTART: u32 = 202;
const CMD_POWER_SHUTDOWN: u32 = 203;
const CMD_POWER_LOCK: u32 = 204;
/// The app rows of the same menu. They carry their own numbers rather than
/// reusing the dock's: the menu draws a shortcut letter for any command the
/// desktop's table knows, and `CMD_QUIT_APP` is 4 — the desktop's rename — so a
/// reused number put an "R" beside "Quit".
const CMD_APP_OPEN: u32 = 210;
const CMD_APP_REVEAL: u32 = 211;
const CMD_APP_PIN: u32 = 212;
const CMD_APP_QUIT: u32 = 213;
/// Per-app icon style override submenu rows (kept above desktop shortcut IDs).
const CMD_ICON_PLATE_AUTO: u32 = 220;
const CMD_ICON_PLATE_ON: u32 = 221;
const CMD_ICON_PLATE_MASK: u32 = 222;
const CMD_ICON_PLATE_OFF: u32 = 223;

static SHELL_HOOK: OnceLock<u32> = OnceLock::new();
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
/// Set only by intentional user/OS quit paths (menu Quit, `--quit`, `--restore`,
/// Ctrl+C, `WM_ENDSESSION`) so Task Manager "End Task" (`WM_CLOSE`) is treated
/// as a crash/kill and restarted by `--guard-shell`.
static INTENTIONAL_QUIT: AtomicBool = AtomicBool::new(false);
/// Broadcast by the settings app after it saves the configuration.
static CONFIG_CHANGED: OnceLock<u32> = OnceLock::new();
/// Dock visual window, used to close it from the Ctrl+C handler running on
/// another thread.
static MAIN_WINDOW: AtomicIsize = AtomicIsize::new(0);
static DROP_WINDOW: AtomicIsize = AtomicIsize::new(0);
static MINIMIZE_HOOK: AtomicIsize = AtomicIsize::new(0);
static CLOAK_HOOK: AtomicIsize = AtomicIsize::new(0);
static FOREGROUND_HOOK: AtomicIsize = AtomicIsize::new(0);
/// Top-level window appearing or going away: the shell hook that would say so
/// only exists while Explorer runs, and this shell has to work without it.
static WINDOW_HOOK: AtomicIsize = AtomicIsize::new(0);
/// A window getting its title. WPF and WinUI create the window without one and
/// set it a frame later, so the create/show events see a window the list has to
/// ignore; this is the event that says it is an app window at last.
static NAME_HOOK: AtomicIsize = AtomicIsize::new(0);
/// A window event arrived while the dock state was borrowed. The message loop
/// picks it up as soon as the borrow is released, so no event is ever lost.
static SYNC_PENDING: AtomicBool = AtomicBool::new(false);
/// The window in front before the Alt+Tab switcher opened.
static LAST_FRONT: AtomicIsize = AtomicIsize::new(0);
/// Currently tracked fullscreen foreground window (0 when not fullscreen), used
/// to O(1)-filter `EVENT_OBJECT_LOCATIONCHANGE` and synchronize HUD/Island
/// suppression for non-native-resolution exclusive fullscreen games.
static FULLSCREEN_FRONT: AtomicIsize = AtomicIsize::new(0);

/// Returns `true` when the dock is currently yielding the screen to a
/// fullscreen application or game (including pre-handoff before mode switch).
pub(crate) fn is_fullscreen_active() -> bool {
    FULLSCREEN_FRONT.load(Ordering::Acquire) != 0
}
/// When the menu bar may rejoin the topmost band at the latest, in
/// `GetTickCount64` milliseconds.
/// Snapshot of the tray icon process right-clicked most recently so
/// `TRAY_MENU_TIMER` tracks *that* process's popup rather than any unrelated
/// topmost window on the desktop (e.g. IME status bars).
struct TrayMenuWatch {
    pid: u32,
    pre_visible: Vec<isize>,
    started_ms: u64,
    seen_popup: bool,
    /// Previous tick's mouse-button state for rising-edge outside clicks.
    mouse_was_down: bool,
}

static TRAY_MENU_DEADLINE: AtomicIsize = AtomicIsize::new(0);
/// Remaining ticks for `MENU_REDRAW_TIMER` (counts down from 2 to 0).
static MENU_REDRAW_TICKS: AtomicU8 = AtomicU8::new(0);

/// One drive scan at a time; changes during a scan request one more pass.
struct BinQueryGate(AtomicU8);

impl BinQueryGate {
    const RUNNING: u8 = 1;
    const DIRTY: u8 = 2;

    const fn new() -> Self {
        Self(AtomicU8::new(0))
    }

    fn request(&self) -> bool {
        if self.0.fetch_or(Self::DIRTY, Ordering::AcqRel) & Self::RUNNING != 0 {
            return false;
        }
        self.0
            .compare_exchange(
                Self::DIRTY,
                Self::RUNNING | Self::DIRTY,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn begin_pass(&self) {
        self.0.fetch_and(!Self::DIRTY, Ordering::AcqRel);
    }

    fn needs_another_pass(&self) -> bool {
        self.0
            .compare_exchange(Self::RUNNING, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    }
}

static BIN_QUERY: BinQueryGate = BinQueryGate::new();

#[derive(Clone, PartialEq)]
struct Entry {
    kind: ItemKind,
    id: Option<String>,
    role: Role,
    running: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    App,
    Start,
    /// A minimized window, shown as a live thumbnail.
    Window,
    Folder,
    Trash,
    /// Winova's own file manager: a permanent dock tile with its own artwork.
    FileManager,
}

fn window_id(hwnd: isize) -> String {
    format!("{WINDOW_ID_PREFIX}{hwnd}")
}

fn window_of(id: &str) -> Option<isize> {
    id.strip_prefix(WINDOW_ID_PREFIX)?.parse().ok()
}

/// Work deferred until the app state is released. These calls may open a modal
/// loop (a menu, shell error dialog, or recycle bin confirmation) that dispatches
/// messages back to the dock.
enum Outside {
    Open(String),
    OpenStart,
    /// Launch (or focus) Winova's file manager rather than a shell parsing name.
    OpenFileManager,
    Activate(Vec<isize>),
    /// Activates a fullscreen / display-sized game via the native Alt+Tab
    /// kernel switch path after Winova's shell surfaces have already yielded.
    ActivateFullscreen(Vec<isize>),
    /// Restores a window after its genie; keep DWM's transition disabled.
    ActivateAfterGenie(Vec<isize>),
    Minimize(Vec<isize>),
    Reveal(String),
    EmptyBin,
    OpenWith(String, Vec<String>),
    Recycle(Vec<String>),
    Transfer {
        folder: String,
        files: Vec<String>,
        copy: bool,
    },
    Menu(MenuRequest),
    QuitDock,
    OpenSettings,
    OpenAsAdmin(String),
    /// Unpin from the Windows taskbar too (see `pins::unpin_from_taskbar`).
    UnpinFromTaskbar(String),
    ShowDesktop,
}

struct MenuRequest {
    gfx: Gfx,
    target: MenuTarget,
    items: Vec<MenuItem>,
    anchor: POINT,
    dark: bool,
}

enum MenuTarget {
    Entry {
        id: String,
        role: Role,
        windows: Vec<isize>,
    },
    Dock,
}

struct Asset {
    icon: Option<CompositionSurfaceBrush>,
    label: Option<LabelBrush>,
}

struct Press {
    id: String,
    at: POINT,
}

struct Dragging {
    id: String,
    point: POINT,
    removing: bool,
    /// Destination held locally during the drag; persisted only on release.
    pin_on_drop: bool,
    before: Option<String>,
}

/// What dropping the dragged files at a given place would do.
enum DropAction {
    Nothing,
    /// The app is already running and has no direct `.exe` path (e.g. UWP):
    /// bring its window up.
    Focus(String),
    OpenWith(String),
    AddToLaunchpad,
    Recycle,
    Transfer { folder: String, copy: bool },
    Pin { id: String, before: Option<String> },
}

impl DropAction {
    fn effect(&self) -> DROPEFFECT {
        match self {
            Self::Nothing => DROPEFFECT_NONE,
            Self::OpenWith(_) | Self::AddToLaunchpad => DROPEFFECT_COPY,
            Self::Focus(_) => DROPEFFECT_LINK,
            Self::Recycle => DROPEFFECT_MOVE,
            Self::Transfer { copy, .. } => {
                if *copy {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_MOVE
                }
            }
            Self::Pin { .. } => DROPEFFECT_LINK,
        }
    }
}

struct Bounce {
    start: Instant,
    /// Seconds after `start` when bouncing ends. `None` means until the app opens a window.
    until: Option<f32>,
}

/// State that determines the scene; recomposition is unnecessary if it is unchanged.
#[derive(PartialEq)]
struct StageKey {
    screen: RECT,
    scale: f32,
    /// The user's dark/light pick for the shell's surfaces.
    light: bool,
    /// Windows transparency is on; the blur brush has to be rebuilt when it
    /// flips, even if the frosted switch did not move.
    glass: bool,
    /// The frosted switch: blur behind the surface, or a flat opaque tint.
    blur: bool,
    dock_radius: DockRadius,
    dock_outline: bool,
    bin_tier: u8,
    auto_hide: bool,
    icon_size: u32,
    dock_bottom_gap: u32,
    indicators: bool,
    entries: Vec<Entry>,
}

impl StageKey {
    /// Which field differs, for the `WINOVA_PERF_PROBE` log. A rebuild that
    /// repeats every tick has to name the field that keeps changing.
    fn diff(&self, other: &Self) -> String {
        let mut names: Vec<&str> = Vec::new();
        macro_rules! same {
            ($($field:ident),*) => {
                $(if self.$field != other.$field { names.push(stringify!($field)); })*
            };
        }
        same!(
            screen,
            scale,
            light,
            glass,
            blur,
            dock_radius,
            dock_outline,
            bin_tier,
            auto_hide,
            icon_size,
            dock_bottom_gap,
            indicators
        );
        if self.entries != other.entries {
            names.push("entries");
            if self.entries.len() != other.entries.len() {
                names.push(if self.entries.len() > other.entries.len() {
                    "entries+"
                } else {
                    "entries-"
                });
            }
        }
        names.join(",")
    }
}

/// Where the switcher's selection lands once the windows marked `false` in
/// `alive` close: it stays at the same place in the list (the next window
/// takes the closed one's place), or on the new last one. `None` if none is
/// left.
fn selection_after_closing(index: usize, alive: &[bool]) -> Option<usize> {
    let left = alive.iter().filter(|&&on| on).count();
    if left == 0 {
        return None;
    }
    let closed_before = alive[..index.min(alive.len())]
        .iter()
        .filter(|&&on| !on)
        .count();
    Some((index - closed_before).min(left - 1))
}

/// Windows of our own file manager belong to the permanent dock tile, not to
/// a second "running app" entry keyed by the executable's path. Folding the id
/// here keeps window activation, the running indicator and the tile in sync.
fn fold_fileman(mut windows: Vec<TrackedWindow>) -> Vec<TrackedWindow> {
    for window in &mut windows {
        let file = std::path::Path::new(&window.app_id)
            .file_name()
            .and_then(|name| name.to_str());
        if file == Some("winova-fileman.exe") {
            window.app_id = crate::file_manager::DOCK_ID.to_owned();
        }
    }
    windows
}

/// Win+E opens Winova's own file manager when it is installed beside the
/// shell, and Explorer otherwise.
#[cfg(test)]
fn file_manager_path(exists: bool) -> &'static str {
    if exists {
        "winova-fileman"
    } else {
        "explorer.exe"
    }
}

/// Whether Winova takes the desktop over when Explorer is gone. Enabled by
/// default (user decision 2026-11-19). `WINOVA_NO_TAKEOVER=1` turns it off
/// for a safe session without touching the `Progman`/`Shell_TrayWnd` names.
fn takeover_enabled() -> bool {
    std::env::var_os("WINOVA_NO_TAKEOVER").is_none()
}

/// Windows Terminal paints its own minimize/restore animation even with the
/// DWM transition hint off, so the genie strips and the real window show at
/// the same time (reported as "two windows"). Leave it to the system.
fn genie_exempt(hwnd: isize) -> bool {
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::GetClassNameW};
    let mut buffer = [0u16; 64];
    // SAFETY: Read-only class query on a live handle; the buffer is sized.
    let length = unsafe { GetClassNameW(HWND(hwnd as *mut _), &mut buffer) };
    if length <= 0 {
        return false;
    }
    matches!(
        String::from_utf16_lossy(&buffer[..length as usize]).as_str(),
        "CASCADIA_HOSTING_WINDOW_CLASS"
    )
}

/// Windows the dock itself owns.
///
/// A minimize hands the foreground to one of them — the desktop, when there is
/// no taskbar to take it. A flight reads "the foreground changed" as the user
/// moving on and cancels itself on its first frame, so the dock's own windows
/// have to be told apart from someone else's.
fn shell_window(hwnd: isize) -> bool {
    use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::GetClassNameW};
    let mut buffer = [0u16; 128];
    // SAFETY: Read-only class query on a live handle; the buffer is sized.
    let length = unsafe { GetClassNameW(HWND(hwnd as *mut _), &mut buffer) };
    if length <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buffer[..length as usize]);
    class.starts_with("Winova") || class == "Progman"
}

/// Explorer's `Progman`, if it owns the desktop right now.
fn foreign_progman_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    // SAFETY: Read-only lookup and pid query; the found window is untouched.
    unsafe {
        let progman = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
            windows::core::w!("Progman"),
            None,
        )
        .ok()?;
        let mut pid = 0u32;
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(progman, Some(&mut pid));
        (pid != 0 && pid != std::process::id()).then_some(progman)
    }
}

fn foreign_progman() -> bool {
    foreign_progman_hwnd().is_some()
}

/// Whether the tray watcher and host must be rebound: the menu bar they post
/// to was rebuilt and its HWND changed (§5.5.1 #3).
fn tray_needs_rebind(bound: isize, current: isize) -> bool {
    bound != current
}

/// Whether the HUD must be rebuilt: any theme input differs from the one it
/// was last drawn for. A system transparency change flips `glass` even when
/// the Winova config is untouched (§5.5.1 #4).
fn needs_hud_restart(previous: (bool, bool, bool), light: bool, glass: bool, blur: bool) -> bool {
    previous != (light, glass, blur)
}

/// What "show desktop" does next. With no saved set it minimizes the live
/// windows; with one it restores exactly that set, then forgets it.
#[derive(Debug, PartialEq, Eq)]
enum DesktopStep {
    Minimize(Vec<isize>),
    Restore(Vec<isize>),
}

fn desktop_step(saved: Option<&[isize]>, live: &[isize]) -> DesktopStep {
    match saved {
        Some(set) => DesktopStep::Restore(set.to_vec()),
        None => DesktopStep::Minimize(live.to_vec()),
    }
}

/// Whether a `WM_SETTINGCHANGE` announces the immersive colour set: the system
/// light/dark mode or accent colour changed, outside any Winova config.
fn immersive_color_set(l: LPARAM) -> bool {
    use windows::Win32::System::Memory::IsBadStringPtrW;
    if l.0 == 0 {
        return false;
    }
    let ptr = l.0 as *const u16;
    // SAFETY: `lParam` of WM_SETTINGCHANGE is either null or a string pointer;
    // the guard rejects anything that is not a readable null-terminated string.
    if unsafe { IsBadStringPtrW(windows::core::PCWSTR(ptr), 32) }.as_bool() {
        return false;
    }
    let mut buffer = [0u16; 32];
    let mut len = 0;
    // SAFETY: The pointer passed the readability guard above; stop at the null
    // terminator or the buffer cap, whichever comes first.
    unsafe {
        while len < buffer.len() {
            let unit = *ptr.add(len);
            if unit == 0 {
                break;
            }
            buffer[len] = unit;
            len += 1;
        }
    }
    is_immersive_color_set(&String::from_utf16_lossy(&buffer[..len]))
}

/// The name Windows passes for a system light/dark or accent change.
fn is_immersive_color_set(name: &str) -> bool {
    name == "ImmersiveColorSet"
}

/// Where the Alt+Tab selection is believed to be.
struct SwitcherFollow {
    /// The windows the switcher lists, in its order.
    order: Vec<isize>,
    index: usize,
    tab_down: bool,
}

/// Carries the dock from its old slot geometry to the new one when entries
/// appear or disappear: each icon and separator slides to its new place while
/// the background width follows the rightmost slot. A new minimized window is
/// held until its genie is about to land, then grows out of the slot and the
/// neighbours make room, exactly as asked for.
struct SlotAnim {
    x: Vec<Spring>,
    w: Vec<Spring>,
    /// Held until the minimize flight is nearly finished (see `armed`).
    armed: bool,
    created: Instant,
}

impl SlotAnim {
    fn settled(&self) -> bool {
        self.armed && self.x.iter().chain(&self.w).all(Spring::is_settled)
    }

    fn step(&mut self, dt: f32, instant: bool) {
        if !self.armed {
            return;
        }
        for spring in self.x.iter_mut().chain(self.w.iter_mut()) {
            if instant {
                spring.snap();
            } else {
                spring.step(dt);
            }
        }
    }
}

/// The previous stage's geometry, kept just long enough to start the springs.
struct OldStage {
    dock_x: f32,
    window_zone: RECT,
    slots: HashMap<String, Rect>,
    /// Separators carry no id, so they are matched by order.
    separators: Vec<Rect>,
}

fn spring_to(value: f32, target: f32) -> Spring {
    Spring {
        target,
        ..Spring::at(value, LAYOUT_OMEGA)
    }
}

/// Starts a transition from `old` to `layout`. `None` when nothing moves.
fn slot_anim(
    old: Option<&OldStage>,
    layout: &Layout,
    entries: &[Entry],
    dock_x: f32,
    landing_pending: &HashSet<String>,
) -> Option<SlotAnim> {
    let old = old?;
    let mut x = Vec::with_capacity(layout.slots.len());
    let mut w = Vec::with_capacity(layout.slots.len());
    let mut waiting_for_landing = false;
    let mut separator = 0;
    for (slot, entry) in layout.slots.iter().zip(entries) {
        let target_x = slot.rect.x;
        let target_w = slot.rect.width;
        let previous = entry
            .id
            .as_ref()
            .and_then(|id| old.slots.get(id))
            .or_else(|| {
                if entry.kind != ItemKind::Separator {
                    return None;
                }
                let rect = old.separators.get(separator);
                separator += 1;
                rect
            });
        if let Some(rect) = previous {
            x.push(spring_to(old.dock_x + rect.x - dock_x, target_x));
            w.push(spring_to(rect.width, target_w));
        } else {
            // A window minimized outside "show minimized windows" arrives as
            // its app's id — often a brand-new recent entry. Check the app as
            // well, or the dock grows before the window has reached the slot.
            if entry.id.as_deref().and_then(window_of).is_some()
                || entry
                    .id
                    .as_deref()
                    .is_some_and(|id| landing_pending.contains(id))
            {
                waiting_for_landing = true;
            }
            // Grow out of the slot's centre. Both springs share omega, so the
            // centre stays put while the sides open.
            x.push(spring_to(target_x + target_w / 2.0, target_x));
            w.push(spring_to(0.0, target_w));
        }
    }
    if x.iter().chain(&w).all(Spring::is_settled) {
        return None;
    }
    Some(SlotAnim {
        x,
        w,
        armed: !waiting_for_landing,
        created: Instant::now(),
    })
}

/// Largest icon size at or below `configured` (and clamped magnification ratio)
/// that keeps both the resting dock AND its full magnified expansion on screen.
fn fit_icon_size(
    configured: u32,
    magnified: u32,
    magnification: bool,
    entries: &[Entry],
    screen: RECT,
    scale: f32,
) -> (u32, f32) {
    let available_px =
        ((screen.right - screen.left) as f32 - 2.0 * DOCK_SCREEN_MARGIN * scale).max(1.0);
    let kinds: Vec<ItemKind> = entries.iter().map(|entry| entry.kind).collect();
    let desired_scale = if magnification {
        (magnified as f32 / configured.max(1) as f32).max(1.0)
    } else {
        1.0
    };
    let metrics_for = |icon: f32| {
        let shrink = icon / configured.max(1) as f32;
        Metrics {
            icon,
            gap: Metrics::DEFAULT.gap * shrink,
            padding: Metrics::DEFAULT.padding * shrink,
            separator_width: Metrics::DEFAULT.separator_width * shrink,
            separator_margin: Metrics::DEFAULT.separator_margin * shrink,
        }
        .scaled(scale)
    };
    let mut icon = configured as f32;
    while icon > MIN_FIT_ICON {
        let metrics = metrics_for(icon);
        let rest_w = layout(&kinds, &metrics).width;
        let range = RANGE_IN_ICONS * (metrics.icon + metrics.gap);
        let growth = (desired_scale - 1.0) * range;
        if rest_w + growth <= available_px {
            return (icon.round() as u32, desired_scale);
        }
        icon -= 1.0;
    }
    let floor_metrics = metrics_for(MIN_FIT_ICON);
    let rest_w = layout(&kinds, &floor_metrics).width;
    let range = (RANGE_IN_ICONS * (floor_metrics.icon + floor_metrics.gap)).max(1.0);
    let max_scale = (1.0 + ((available_px - rest_w).max(0.0) / range))
        .min(desired_scale)
        .max(1.0);
    (MIN_FIT_ICON as u32, max_scale)
}

struct Stage {
    key: StageKey,
    window_zone: RECT,
    scene: Scene,
    layout: Layout,
    /// Slot geometry while entries are changing; `None` once everything rests.
    anim: Option<SlotAnim>,
    magnifier: Magnifier,
    icon: f32,
    gap: f32,
    scale: f32,
    dock_origin: POINT,
    /// Position of the resting dock inside the visual window.
    origin: (f32, f32),
    rest_zone: RECT,
    hover_zone: RECT,
    /// Thin strip at the screen edge that reveals the dock when auto-hide is on.
    edge_zone: RECT,
    /// How far the dock slides down to hide completely.
    slide_distance: f32,
    /// Cursor halo around the dock, in physical pixels.
    leave: f32,
    screen_bottom: i32,
    screen_available_px: f32,
}

impl Stage {
    /// Replaces the plate's picture with a newer one.
    ///
    /// The scene is not rebuilt for this: the picture is one sprite inside the
    /// glass, and swapping its brush is what makes the bar live rather than
    /// rebuilt — during a drag this runs on every frame, and a rebuild would
    /// recreate every icon on the bar at that rate.
    fn set_backdrop(&mut self, brush: &CompositionSurfaceBrush) -> Result<bool> {
        self.scene.set_backdrop(brush)
    }

    /// Applies a new magnification without rebuilding the scene. Clamped to the
    /// remaining screen width so the magnified dock never overflows left/right.
    fn set_max_scale(&mut self, max_scale: f32) -> bool {
        let range = self.magnifier.range.max(1.0);
        let headroom = (self.screen_available_px - self.layout.width).max(0.0);
        let clamped = max_scale.min(1.0 + headroom / range).max(1.0);
        if (self.magnifier.max_scale - clamped).abs() <= f32::EPSILON {
            return false;
        }
        self.magnifier.max_scale = clamped;
        let side_growth = (self.magnifier.max_growth() / 2.0).ceil();
        let rise = (self.icon * (clamped - 1.0)).ceil();
        let (dock_x, dock_y) = (self.dock_origin.x as f32, self.dock_origin.y as f32);
        let dock_right = dock_x + self.layout.width;
        let dock_bottom = dock_y + self.layout.height;
        let leave = self.leave;
        self.hover_zone = RECT {
            left: (dock_x - (side_growth + leave)) as i32,
            top: (dock_y - (rise + leave)) as i32,
            right: (dock_right + side_growth + leave) as i32,
            bottom: (dock_bottom + leave) as i32,
        };
        self.edge_zone = RECT {
            left: (dock_x - side_growth) as i32,
            top: self.screen_bottom - REVEAL_STRIP,
            right: (dock_right + side_growth) as i32,
            bottom: self.screen_bottom,
        };
        true
    }
}

struct App {
    visual: HWND,
    input: HWND,
    gfx: Gfx,
    target: DesktopWindowTarget,
    _input_target: DesktopWindowTarget,
    appbar: Option<AppBar>,
    /// Owns the reserved strips while Explorer is not around to publish them
    /// through the AppBar service (see `muelle_shell::work_area`).
    work_area: WorkArea,
    fullscreen: bool,
    /// Current fullscreen foreground HWND (`0` when not fullscreen).
    fullscreen_front: isize,
    /// Brief grace window after clicking a fullscreen game on the Dock so an
    /// intermediate foreground event during `SwitchToThisWindow` never pops
    /// the Dock/MenuBar/Island back over the restoring swap chain.
    fullscreen_handoff: Option<(isize, Instant)>,
    /// Scoped `EVENT_OBJECT_LOCATIONCHANGE` hook attached only while a
    /// fullscreen app owns the screen so Esc/F11 exits return on the first frame.
    fullscreen_loc_hook: HWINEVENTHOOK,
    fullscreen_loc_target: (u32, u32),
    /// A full-screen window seen at a size that is not its display mode, and
    /// since when. After `REPAIR_AFTER` the shell takes the display through
    /// another mode and back, which is the one thing that makes the game
    /// re-create what it draws against the screen; resizing the window from
    /// outside does not survive the game's next restore.
    repair: Option<(isize, i32, i32, Instant)>,
    /// Repairs made since the desktop was last in front.
    repairs: u8,
    /// A game window seen off the screen since it was last in front, which is
    /// what makes its next full-screen entry worth watching: the first one, on
    /// launch, is fine.
    away: Option<isize>,
    /// The display size the game was running at while it was healthy. A game
    /// that plays smaller than the desktop and lets the GPU stretch it — 1280
    /// wide on a 1920 panel, say — needs the screen back at *that* size after
    /// Alt+Tab; handing it the desktop's leaves it drawing one size and
    /// hit-testing another, and the pointer lands short of where it is drawn.
    game_mode: Option<(i32, i32)>,
    /// Ignore game-entry logic until then. A repair takes the display away for
    /// a moment, and the game losing the focus because of it must not be taken
    /// for the game going away and coming back — that would repair in a loop.
    settled: Option<Instant>,
    roster: Roster,
    tracker: WindowTracker,
    windows: Vec<TrackedWindow>,
    /// The blurred strip of desktop the bar's glass is made of. Kept alive for
    /// as long as the scene holds it, and replaced whenever the bar is rebuilt.
    /// The picture on the plate right now, kept so the bar can be rebuilt
    /// around it without taking another one.
    plate_brush: Option<CompositionSurfaceBrush>,
    /// True when the Dock uses Windows 11 native DWM `CreateHostBackdropBrush()`
    /// directly (`window_frame::card_backdrop` + `Backdrop::Host`), giving
    /// real-time GPU blur at monitor refresh rate while keeping the Dock visible
    /// in every screenshot tool (no `WDA_EXCLUDEFROMCAPTURE`, no WGC/BitBlt loop).
    dock_host_backdrop: bool,
    /// Whether the bar is left out of screen captures. With native host
    /// backdrop (`dock_host_backdrop == true`) this stays `true` permanently.
    capture_visible: bool,
    /// The surface that picture is drawn into, kept between frames: the plate
    /// is refreshed sixteen times a second, and a fresh surface each time is
    /// an allocation each time.
    plate_canvas: Option<muelle_canvas::Canvas>,
    /// The bar's rectangle on screen, in physical pixels: the piece of desktop
    /// the glass is a picture of.
    plate_bar: (i32, i32, i32, i32),
    /// Event-driven zero-copy GPU monitor capture backing the frosted plate.
    /// When `Some`, replaces the 16 Hz GDI `BitBlt` + CPU blur timer.
    plate_capture: Option<muelle_canvas::MonitorCapture>,
    /// Primary monitor top-left origin in virtual screen coordinates, matching
    /// `plate_capture`.
    plate_monitor_origin: (i32, i32),
    /// How many app windows the last reconcile saw, counted the cheap way. A
    /// different number means one appeared or went without the dock being told.
    census: usize,
    /// Active PID-scoped watch while a foreign tray context menu is open.
    tray_menu_watch: Option<TrayMenuWatch>,
    /// Set when the start-up probe found the screen still black, which means
    /// the host backdrop was sampled from nothing. See `heal_backdrop`.
    backdrop_dark: bool,
    backdrop_tries: u8,
    /// Where the probe reads: the same patch the start-up decision used.
    backdrop_spot: (i32, i32),
    /// Which title bar each tracked window has already been given, so the
    /// attributes are set once per window per theme instead of every sync.
    chromed: HashMap<isize, bool>,
    /// Where each window was last seen on screen while not maximized, for
    /// the genie of snapped windows (see `tracker::rect_before_minimize`).
    last_rects: HashMap<isize, RECT>,
    entries: Vec<Entry>,
    icons: Visuals,
    downloads: Option<String>,
    /// How full the recycle bin's artwork should read: 0 empty … 4 overflowing.
    bin_tier: u8,
    _bin_watch: Option<BinWatch>,
    /// Energy saver on or off: glass follows (see `system::transparency_enabled`).
    _saver_watch: power::SaverWatch,
    /// Hears pins and unpins on the Windows taskbar.
    pin_watch: Option<muelle_shell::watch::RegistryWatch>,
    assets: HashMap<String, Asset>,
    /// Scale, theme and icon pixel size the cached assets were drawn for.
    assets_for: (f32, bool, u32),
    placeholder: Option<CompositionSurfaceBrush>,
    remove_label: Option<LabelBrush>,
    /// What the drop under the pointer would do, as a pill above the icon. The
    /// text is kept with the brush: rebuilding a brush per drag-over frame would
    /// re-rasterise the same words sixty times a second.
    drop_hint: Option<(String, LabelBrush)>,
    config: Config,
    /// 0 = shown, 1 = hidden (auto-hide).
    slide: Spring,
    press: Option<Press>,
    drag: Option<Dragging>,
    /// Files being dragged over the dock from another app.
    incoming: Vec<String>,
    /// Something (files, text, an image) is being dragged over the dock.
    drag_over: bool,
    /// The entry a drag is resting on, which springs open on `SPRING_TIMER`.
    spring: Option<String>,
    /// The Alt+Tab switcher is open; an auto-hidden dock shows meanwhile.
    switching: bool,
    switch_started: Instant,
    switch_ended: Option<Instant>,
    /// When the dock started (the update waits a little after it).
    launched: Instant,
    /// When this dock last started a background update.
    update_tried: Option<Instant>,
    /// The selection in the switcher, as far as it can be followed.
    follow: Option<SwitcherFollow>,
    /// The magnifier rests on the icon selected in Alt+Tab, not the pointer.
    pointed: bool,
    pending_drop: Option<Outside>,
    bounces: HashMap<String, Bounce>,
    /// When the window re-read was first asked for, while it is still pending.
    /// See [`App::request_sync`]: a burst of shell messages must not postpone
    /// it past a ceiling.
    sync_since: Option<Instant>,
    /// Notification-area host; only exists while Explorer is gone.
    tray: Option<tray::TrayHost>,
    /// Hears Explorer's notification area being destroyed, so the host can
    /// take over without waiting for a restart.
    tray_watch: Option<tray::Watcher>,
    /// The menu bar HWND the watcher and host are bound to. When the bar is
    /// rebuilt this differs from its new HWND, so both are rebound (§5.5.1 #3).
    tray_notify: isize,
    /// True while a deferred `TaskbarCreated` broadcast is queued on
    /// `TRAY_ANNOUNCE_TIMER` so the message loop is live before apps reply.
    tray_announce_pending: bool,
    /// The windows "show desktop" minimized last; `None` while the desktop is
    /// not shown. The next click restores exactly this set (Win+D semantics).
    desktop_minimized: Option<Vec<isize>>,
    /// The theme inputs the HUD was last built for: light, Windows
    /// transparency, frosted switch. Rebuilt only when these differ (§5.5.1 #4).
    hud_theme_key: (bool, bool, bool),
    /// The WPE-compatible desktop host; only exists while Explorer is gone
    /// and it owns the `Progman`/`WorkerW` pair, so the icon layer can sit
    /// directly above the wallpaper and below every app window.
    desktop_host: Option<muelle_shell::desktop_host::DesktopHost>,
    /// Set once `ShellAppRuntime.exe` has been started, or found already
    /// running, while we own the shell. It creates its own `Progman` when the
    /// desktop has no owner (measured 2026-11-30), so it may only be started
    /// after our host and tray exist.
    runtime_started: bool,
    /// Set when taking the desktop class back from the runtime failed, so a
    /// stuck process does not freeze a frame every sync trying again.
    runtime_reclaim_failed: bool,
    /// Minimized windows, in the order they were minimized.
    minimized: Vec<isize>,
    /// DComp thumbnail surfaces for minimized windows, keyed by HWND.
    window_thumbs: HashMap<isize, (IconImage, CompositionSurfaceBrush)>,
    window_thumb_pending: HashSet<isize>,
    window_thumb_tx: Sender<(isize, IconImage)>,
    window_thumb_rx: Receiver<(isize, IconImage)>,
    /// The window region last handed to the visual window, so a relayout that
    /// does not move anything skips the call.
    hit_region: Option<RECT>,
    /// Genie animations in progress.
    flights: Vec<Flight>,
    /// Pre-built composition stages, one per concurrent genie. Building them
    /// during a minimize costs a frame the window spends off screen; keeping
    /// several lets a burst of minimizes all animate at once.
    flight_stages: Vec<FlightStage>,
    /// Indices of stages not in use: one flight must never clear another's
    /// strips off a shared visual tree.
    free_stages: Vec<usize>,
    /// What the windows minimized with the genie looked like, oldest first.
    snapshots: Vec<(isize, Snapshot)>,
    menubar: Option<MenuBar>,
    /// Display names already looked up, by app id.
    names: HashMap<String, String>,
    /// Windows whose system transitions are turned off (see `calm_windows`).
    calmed: Vec<isize>,
    /// Windows already minimized when the dock starts get no animation.
    started: bool,
    stage: Option<Stage>,
    hovering: bool,
    hovered: Option<usize>,
    preview_candidate: Option<String>,
    preview: Option<MultiWindowView>,
    /// The entry whose click just opened or restored a window. Its preview
    /// stays shut until the pointer picks another icon or leaves the dock:
    /// a click must not cover the app it just brought up with its own
    /// preview cards.
    preview_hushed: Option<usize>,
    /// A context menu is up over the bar: the label above the tile would sit
    /// behind it, so it is hidden. Nothing else changes — the pointer is still
    /// on the tile and the dock stays magnified.
    menu_hush: bool,
    /// Horizontal cursor position relative to the resting dock.
    cursor: f32,
    /// 0 = resting, 1 = full magnification.
    amount: Spring,
    last_frame: Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Cloned graphics handle decoupled from `APP`'s `RefCell` so nested
    /// `with_gfx` calls from panels or callbacks running inside `with_app`
    /// never conflict or silently drop draws.
    static GFX: RefCell<Option<Gfx>> = const { RefCell::new(None) };
    /// The tile of the dock menu that is open, if any. `menu::open` returns
    /// before a row is picked, so the target waits here for the message.
    static PENDING_MENU: RefCell<Option<MenuTarget>> = const { RefCell::new(None) };
}

/// Windows a preview card can show: those of `id` that are on screen. DWM
/// keeps no picture of a minimized window, and a card without a picture is
/// just an empty translucent frame.
fn previewable_windows(windows: &[TrackedWindow], id: &str) -> Vec<isize> {
    windows
        .iter()
        .filter(|window| window.app_id == id && !window.minimized)
        .map(|window| window.hwnd)
        .collect()
}

fn explorer_id() -> String {
    normalize_id(&format!(
        "{}\\explorer.exe",
        env::var("WINDIR").unwrap_or_default()
    ))
}

/// Saved settings or, on first launch, the defaults with the apps pinned to
/// the Windows taskbar.
fn load_config() -> Config {
    let path = muelle_config::default_path();
    match muelle_config::load(&path) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let pins = taskbar_pins();
            let config = Config {
                pinned: pins.clone(),
                taskbar_pins: Some(pins),
                ..Config::default()
            };
            if let Err(error) = muelle_config::save(&path, &config) {
                eprintln!("muelle: {error}");
            }
            config
        }
        Err(error) => {
            // Do not overwrite it; the user may want to repair the file.
            eprintln!("muelle: {error}; se usan los valores por defecto");
            Config::default()
        }
    }
}

/// The dock's tiles come from the roster alone. Explorer used to be pinned to
/// the front like Finder; the shell ships its own file manager (寻访) now, and
/// an id left over in `config.json` from before must not bring the tile back.
fn roster_from(config: &Config) -> Roster {
    let explorer = explorer_id();
    let mut pinned = config.pinned.clone();
    pinned.retain(|id| *id != explorer);
    Roster::new(pinned, config.recent.clone())
}

fn save_settings(roster: &Roster, config: &Config) {
    let path = muelle_config::default_path();
    // The settings app may have saved newer appearance values since this
    // process last reloaded. Only the roster fields belong to the dock, so
    // merge them onto the file instead of writing the stale in-memory copy.
    let disk = match muelle_config::load(&path) {
        Ok(Some(disk)) => disk,
        Ok(None) => config.clone(),
        Err(error) => {
            // Do not overwrite a corrupted file; report it and skip saving.
            eprintln!("muelle: {error}; no se guardan los cambios del dock");
            return;
        }
    };
    let config = Config {
        pinned: roster.pinned().to_vec(),
        recent: roster.recent().to_vec(),
        taskbar_pins: config.taskbar_pins.clone(),
        ..disk
    };
    if let Err(error) = muelle_config::save(&path, &config) {
        eprintln!("muelle: {error}");
    }
}

/// Persists just the two appearance fields. `save_settings` deliberately
/// leaves them to the settings app (`..disk`), so a theme or glass switch made
/// from the shell would otherwise be undone the next time settings saves. Read
/// the file after `save_settings` has written the roster, then overwrite only
/// these two fields: no other value is dropped or taken from stale memory.
fn save_appearance(dark: Option<bool>, glass_blur: Option<bool>) {
    let path = muelle_config::default_path();
    let Ok(Some(mut disk)) = muelle_config::load(&path) else {
        return;
    };
    if let Some(dark) = dark {
        disk.dark = dark;
    }
    if let Some(glass_blur) = glass_blur {
        disk.glass_blur = glass_blur;
    }
    if let Err(error) = muelle_config::save(&path, &disk) {
        eprintln!("winova: no se pudo guardar la apariencia: {error}");
    }
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let cut: String = text.chars().take(max - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Where a window is on screen right now.
fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: a read-only query on one of our own windows.
    unsafe { GetWindowRect(hwnd, &raw mut rect) }.ok()?;
    Some(rect)
}

fn place(hwnd: HWND, zone: &RECT, visible: bool) -> Result<()> {
    let (after, show) = if visible {
        // The Dock floats over the launcher, as it does on a Mac: the launcher
        // blurs what is behind it and the Dock is in front, not part of the
        // backdrop. Both are topmost, so raising the Dock puts it above the
        // launcher whenever the shell is restacked.
        (HWND_TOPMOST, SWP_SHOWWINDOW)
    } else {
        // Never poke `HWND_TOPMOST` when hiding a shell surface (especially
        // when yielding to an exclusive-fullscreen game).
        (HWND_NOTOPMOST, SWP_HIDEWINDOW)
    };
    // SAFETY: `hwnd` is one of our live windows.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(after),
            zone.left,
            zone.top,
            zone.right - zone.left,
            zone.bottom - zone.top,
            SWP_NOACTIVATE | show,
        )?;
    }
    Ok(())
}

/// Keeps a shell window shown (`SWP_SHOWWINDOW`) so its DirectComposition
/// surface stays realized, while dropping out of `HWND_TOPMOST` and tucking it
/// directly beneath the fullscreen window `behind` (never `HWND_BOTTOM`, which
/// would fall behind desktop icons / wallpaper).
fn place_behind(hwnd: HWND, zone: &RECT, behind: isize) -> Result<()> {
    // SAFETY: `hwnd` is one of our live windows; read-only style check on `behind`.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            zone.left,
            zone.top,
            zone.right - zone.left,
            zone.bottom - zone.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )?;
        if behind != 0 {
            let target = HWND(behind as *mut core::ffi::c_void);
            let target_ex = GetWindowLongW(target, GWL_EXSTYLE) as u32;
            if (target_ex & WS_EX_TOPMOST.0) == 0 {
                let _ = SetWindowPos(
                    hwnd,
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
    Ok(())
}

/// Asks a game window to take `w` x `h` at the top-left corner, and keeps
/// asking while a game that is still settling ignores the first request. A game
/// that has just been Alt+Tabbed answers these asynchronously, so the size is
/// read back rather than assumed. `false` when it never took it.
fn resize_window(hwnd: isize, w: i32, h: i32) -> bool {
    for _ in 0..8 {
        if tracker::window_size(hwnd) == Some((w, h)) {
            return true;
        }
        if !tracker::set_window_rect(hwnd, 0, 0, w, h) {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(90));
    }
    tracker::window_size(hwnd) == Some((w, h))
}

/// Computes how many physical pixels above `bar.top` `self.visual`'s
/// `SetWindowRgn` needs to reach.
///
/// Tight by design: `self.visual` is non-layered so every pixel inside its
/// region intercepts mouse input from underlying windows.
/// - While actively hovering/dragging: room for labels + magnification + bounce
///   (no extra `SHADOW_ROOM` stacked above the label).
/// - While collapsing or bouncing without hover: NO label room — only the
///   actual icon rise or bounce height plus a small 8 px antialias pad.
/// - At rest: `0` (strictly flush with the top edge of the dock pill).
fn visual_region_above(
    hovering: bool,
    open: bool,
    label_room: i32,
    max_rise: i32,
    current_rise: i32,
    bounce_lift: i32,
    pad: i32,
) -> i32 {
    if hovering {
        label_room + max_rise.max(0) + bounce_lift.max(0)
    } else if open || bounce_lift > 0 {
        current_rise.max(0).max(bounce_lift.max(0)) + pad.max(0)
    } else {
        0
    }
}

/// The shell's windows in their Z order: the menu bar on top, the Dock just
/// under it and in front of the launcher.
///
/// The Dock is a topmost window like the others, so without this a full-screen
/// launcher ends up over it instead of behind it.
pub fn restack_shell() {
    with_app("orden de las ventanas", |app| {
        app.place_windows()?;
        if let Some(bar) = &mut app.menubar {
            bar.restack();
        }
        Ok(())
    });
}

/// The control centre's dark-mode button (and the search panel's switch):
/// flips the shell's surface and mirrors it into the Windows light/dark mode,
/// so the two can never disagree about which theme is on.
pub fn set_dark(dark: bool) {
    with_app("tema", |app| {
        if app.config.dark == dark {
            return Ok(());
        }
        app.config.dark = dark;
        save_settings(&app.roster, &app.config);
        save_appearance(Some(dark), None);
        // Winova -> system: write the two registry DWORDs and broadcast
        // ImmersiveColorSet. A policy can deny the registry write; that must
        // never disable Winova's own theme button, so only report the error
        // and let the local switch finish. The broadcast bounces back to
        // `panel_proc`, which compares `darkmode::is_dark()` with `config.dark`
        // first: they now match, so the arm does nothing. That compare-first
        // guard plus the "same value returns" above is the whole loop breaker —
        // no extra flag, timer or mutex is needed, because a bounced broadcast
        // can never produce another write.
        if let Err(error) = muelle_shell::darkmode::set_dark(dark) {
            eprintln!("winova: no se pudo escribir el tema del sistema: {error:#}");
        }
        crate::desktop::set_theme(dark);
        crate::control_center::set_theme(dark, crate::effects::blur(app.config.glass_blur));
        crate::search_panel::set_theme(dark);
        app.stage = None;
        app.sync_hud_theme();
        app.refresh()
    });
}

/// Whether the search panel's frosted-glass switch is on. This is the saved
/// preference, not `effects::blur`, which also accounts for the effects tier.
pub fn glass_blur() -> bool {
    APP.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|app| app.as_ref().map(|app| app.config.glass_blur))
            // Matches `Config::default().glass_blur` when the state is busy.
            .unwrap_or(true)
    })
}

/// The search panel's frosted-glass switch. Follows `set_dark`'s shape: save,
/// tell the surfaces that draw glass, then rebuild the scene.
pub fn set_glass_blur(on: bool) {
    with_app("cristal esmerilado", |app| {
        if app.config.glass_blur == on {
            return Ok(());
        }
        app.config.glass_blur = on;
        save_settings(&app.roster, &app.config);
        save_appearance(None, Some(on));
        crate::control_center::set_theme(
            app.config.dark,
            crate::effects::blur(app.config.glass_blur),
        );
        app.stage = None;
        app.sync_hud_theme();
        app.refresh()
    });
}

/// Opens the settings app on a specific section (`--section <id>`), falling
/// back to the running instance's `navigate-section` event.
pub fn open_settings_section(section: Option<&str>) {
    let Some(path) = env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("winova-settings.exe"))
        .filter(|path| path.exists())
    else {
        eprintln!("muelle: no se encontró winova-settings.exe junto al dock");
        return;
    };
    let mut command = std::process::Command::new(path);
    if let Some(section) = section {
        command.arg("--section").arg(section);
    }
    if let Err(error) = command.spawn() {
        eprintln!("muelle: ajustes: {error}");
    }
}

/// Pushes the configured display clock into the shared shell time source.
fn apply_display_clock(config: &Config) {
    let clock = if config.clock_sync_system {
        muelle_shell::system::DisplayClock::System
    } else {
        match config.clock_mode {
            muelle_config::ClockOverrideMode::Timezone => {
                muelle_shell::system::DisplayClock::UtcOffsetMinutes(config.clock_utc_offset_minutes)
            }
            muelle_config::ClockOverrideMode::Custom => {
                muelle_shell::system::DisplayClock::CustomDeltaMinutes(
                    config.clock_custom_offset_minutes,
                )
            }
        }
    };
    muelle_shell::system::set_display_clock(clock);
}

/// The surface the shell is currently wearing, for a surface that draws with
/// it and is built outside the dock's own state.
pub fn shell_theme() -> (bool, bool) {
    APP.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|app| {
                app.as_ref().map(|app| {
                    (app.config.dark, crate::effects::blur(app.config.glass_blur))
                })
            })
            .unwrap_or((true, true))
    })
}

/// Bottom edge of our menu bar in screen pixels, 0 when it is not up.
///
/// Read from the window instead of a constant so a disabled menu bar, a
/// different scale and a fresh start all answer correctly.
fn menu_bar_inset() -> i32 {
    // SAFETY: class-name lookup for a window this process owns, then a rect
    // read; both are read-only and tolerate a missing window.
    unsafe {
        FindWindowW(windows::core::w!("WinovaMenuBar"), None)
            .ok()
            .and_then(|bar| {
                let mut rect = RECT::default();
                GetWindowRect(bar, &mut rect).ok().map(|_| rect.bottom)
            })
            .unwrap_or(0)
    }
}

/// Marks that the current exit was requested on purpose so `run_dock` writes
/// the `quit` marker and `--guard-shell` does not restart Winova.
pub fn mark_intentional_quit() {
    INTENTIONAL_QUIT.store(true, Ordering::Release);
}

#[must_use]
pub fn was_intentional_quit() -> bool {
    INTENTIONAL_QUIT.load(Ordering::Acquire)
}

pub fn request_quit() {
    crate::screen_time::flush_now();
    mark_intentional_quit();
    muelle_shell::boot_guard::note_quit();
    // SAFETY: Searches for the window and posts a message with no associated data.
    unsafe {
        if let Ok(hwnd) = FindWindowW(WINDOW_CLASS, None) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn on_console_ctrl(event: u32) -> BOOL {
    let hwnd = MAIN_WINDOW.load(Ordering::Relaxed);
    if event == CTRL_C_EVENT && hwnd != 0 {
        mark_intentional_quit();
        // SAFETY: Only a message is sent; if the window no longer exists, the call has no effect.
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        return true.into();
    }
    false.into()
}

impl App {
    /// One line per running-set change, always on.
    ///
    /// The running dot is the one thing the user reports by its absence, and
    /// this is the only record that outlives however the shell was started: a
    /// guard restart sends `stderr` nowhere. Fires on changes only, so the log
    /// stays readable and a steady desktop pays nothing.
    fn note_running(&self) {
        let running: Vec<String> = self
            .roster
            .apps()
            .iter()
            .filter(|app| app.running)
            .map(|app| app.id.clone())
            .collect();
        crate::trace::trace!("dock: correr={running:?}");
    }

    /// The list of items: apps, recents, Downloads, and recycle bin, separated into
    /// sections as in macOS.
    fn current_entries(&self) -> Vec<Entry> {
        let separator = || Entry {
            kind: ItemKind::Separator,
            id: None,
            role: Role::Folder,
            running: false,
        };
        let icon = |id: &str, role: Role, running: bool| Entry {
            kind: ItemKind::Icon,
            id: Some(id.to_owned()),
            role,
            running,
        };

        let mut entries: Vec<Entry> = self
            .roster
            .apps()
            .iter()
            .filter(|app| app.id != crate::file_manager::DOCK_ID)
            .map(|app| icon(&app.id, Role::App, app.running))
            .collect();
        entries.insert(0, icon(START_ID, Role::Start, false));
        // The file manager sits beside Start the way Finder sits at the left of
        // the macOS Dock. Its running windows are folded onto the same id, so
        // opening it never produces a second tile.
        let fileman_running = self
            .windows
            .iter()
            .any(|window| window.app_id == crate::file_manager::DOCK_ID);
        entries.insert(
            1,
            icon(
                crate::file_manager::DOCK_ID,
                Role::FileManager,
                fileman_running,
            ),
        );
        if self.config.show_recents && !self.roster.recent().is_empty() {
            entries.push(separator());
            entries.extend(
                self.roster
                    .recent()
                    .iter()
                    .map(|id| icon(id, Role::App, false)),
            );
        }
        entries.push(separator());
        // Unless "show minimized windows" is on, minimized windows hide in
        // their app's icon instead of getting a thumbnail here.
        if self.config.show_minimized {
            entries.extend(
                self.minimized
                    .iter()
                    .map(|&hwnd| icon(&window_id(hwnd), Role::Window, false)),
            );
        }
        if let Some(downloads) = &self.downloads {
            entries.push(icon(downloads, Role::Folder, false));
        }
        entries.push(icon(recycle_bin::PARSING_NAME, Role::Trash, false));
        entries
    }

    /// `wanted` is the pixel side icons are drawn at: their magnified size.
    fn prepare_assets(&mut self, wanted: u32, scale: f32, light: bool) {
        if self.assets_for != (scale, light, wanted) {
            self.assets.clear();
            self.remove_label = None;
            self.placeholder = None;
            self.assets_for = (scale, light, wanted);
            let hwnds: Vec<isize> = self.window_thumbs.keys().copied().collect();
            for hwnd in hwnds {
                if let Some((image, brush)) = self.window_thumbs.get_mut(&hwnd)
                    && let Ok(next) = self.gfx.window_thumbnail_brush(image, wanted, light)
                {
                    *brush = next;
                }
            }
        }
        if self.remove_label.is_none() {
            self.remove_label = self.gfx.label_brush(text().remove, scale, light).ok();
        }
        if self.placeholder.is_none() {
            self.placeholder = self.gfx.placeholder_brush(wanted, light).ok();
        }
        for entry in &self.entries {
            let Some(id) = entry.id.as_ref() else {
                continue;
            };
            let role = entry.role;
            // The file manager's artwork is baked into the binary; asking the
            // shell icon cache for a synthetic id would only produce a missing
            // icon request on a worker thread.
            if id == crate::file_manager::DOCK_ID {
                if !self.assets.contains_key(id) {
                    let icon = crate::file_manager::app_icon().and_then(|image| {
                        self.gfx
                            .trimmed_artwork_brush(image, wanted)
                            .inspect_err(|error| eprintln!("winova: icono de `{id}`: {error:#}"))
                            .ok()
                    });
                    let label = self
                        .gfx
                        .label_brush(text().file_manager, scale, light)
                        .ok();
                    self.assets.insert(id.clone(), Asset { icon, label });
                }
                continue;
            }
            if id == recycle_bin::PARSING_NAME {
                if !self.assets.contains_key(id) {
                    let icon = crate::trash::icon(usize::from(self.bin_tier)).and_then(|image| {
                        let side = wanted.min(image.width);
                        self.gfx
                            .icon_brush(image, side)
                            .inspect_err(|error| eprintln!("winova: icono de papelera: {error:#}"))
                            .ok()
                    });
                    let label = self
                        .gfx
                        .label_brush(crate::trash::NAME, scale, light)
                        .ok();
                    self.assets.insert(id.clone(), Asset { icon, label });
                }
                continue;
            }
            let variant = "";
            let visual = if id == START_ID || window_of(id).is_some() {
                None
            } else {
                self.icons.get(id, variant)
            };
            if self.assets.contains_key(id) {
                continue;
            }
            if let Some(hwnd) = window_of(id) {
                let title = shorten(&tracker::title(hwnd), WINDOW_TITLE_CHARS);
                let label = self.gfx.label_brush(&title, scale, light).ok();
                self.assets.insert(id.clone(), Asset { icon: None, label });
                continue;
            }
            if id == START_ID {
                let icon = self.gfx.start_brush(wanted).ok();
                let label = self.gfx.label_brush(text().start, scale, light).ok();
                self.assets.insert(id.clone(), Asset { icon, label });
                continue;
            }
            // A missing icon should not prevent the rest of the dock from rendering.
            let icon = visual
                .and_then(|visual| {
                    let side = wanted.min(visual.icon.width);
                    let result = if role == Role::App {
                        self.gfx.app_icon_brush(id, &visual.icon, side)
                    } else {
                        self.gfx.icon_brush(&visual.icon, side)
                    };
                    result
                        .inspect_err(|error| eprintln!("muelle: icono de `{id}`: {error:#}"))
                        .ok()
                })
                .or_else(|| self.placeholder.clone());
            let name = visual.map_or_else(|| fallback_name(id), |visual| visual.name.clone());
            let label = self
                .gfx
                .label_brush(&name, scale, light)
                .inspect_err(|error| eprintln!("muelle: etiqueta de `{id}`: {error:#}"))
                .ok();
            self.assets.insert(id.clone(), Asset { icon, label });
        }
        let entries = &self.entries;
        self.assets
            .retain(|id, _| entries.iter().any(|entry| entry.id.as_ref() == Some(id)));
        let windows = &self.windows;
        let explorer = explorer_id();
        self.icons.retain(|id| {
            id == explorer
                || entries.iter().any(|entry| entry.id.as_deref() == Some(id))
                || windows.iter().any(|window| window.app_id == id)
        });
    }

    fn assets_ready(&mut self) -> Result<()> {
        let loaded = self.icons.collect();
        if loaded.is_empty() {
            return Ok(());
        }
        for id in &loaded {
            self.assets.remove(id);
            self.names.remove(id);
        }
        self.stage = None;
        self.refresh()?;
        if self.prune_recent_installers() {
            save_settings(&self.roster, &self.config);
            self.apply_dock()?;
        }
        self.update_menu_bar_app()
    }

    /// Recalculates sizes, positions, and scene for the current state. Does
    /// nothing if the scene inputs are unchanged, since many Windows notifications
    /// do not affect the dock.
    fn refresh(&mut self) -> Result<()> {
        let _perf = crate::perf::Guard::new("refresh", 8.0);
        self.refresh_surfaces()?;
        self.rebuild_dock()
    }

    /// Everything that is not the dock itself: the HUD and the menu bar. They
    /// read the same theme and clock, but a window list change does not need
    /// them rebuilt, and each one already short-circuits on unchanged input.
    fn refresh_surfaces(&mut self) -> Result<()> {
        // The HUD is another surface of this shell: a system light/dark or
        // transparency change must rebuild it from the same theme, not only a
        // Winova config change (§5.5.1 #4). Cheap unless the inputs differ.
        self.sync_hud_theme();
        if let Some(bar) = &mut self.menubar {
            let _perf = crate::perf::Guard::new("bar-refresh", 8.0);
            bar.refresh(&self.gfx)?;
        }
        Ok(())
    }

    /// Rebuilds the dock's own surface from the current state. Split out of
    /// [`App::refresh`] so a window-list sync does not also redo the menu bar.
    /// Rebuilds the dock and does not let a failure strand it.
    ///
    /// `roster.sync` has already moved on by the time this runs, so an error
    /// here used to be the end of it: the delta test (roster or minimized
    /// changed) would be false on the next pass, no rebuild would be asked for,
    /// and the dock would keep the previous frame — a closed app keeping its
    /// running dot — until some unrelated change forced one. Report it as a
    /// failure instead of an abort, and let the reconcile timer pick it up.
    fn apply_dock(&mut self) -> Result<()> {
        match self.rebuild_dock() {
            Ok(()) => Ok(()),
            Err(error) => {
                if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
                    trace("sync.log", &format!("reconstrucción: {error:#}"));
                }
                eprintln!("muelle: reconstrucción del dock: {error:#}");
                Ok(())
            }
        }
    }

    /// Takes the frosted-glass backdrop again when start-up found the screen
    /// black.
    ///
    /// The host backdrop is sampled when the window takes it, and at a log-in
    /// or a wake that can be a moment when the screen has not been drawn yet:
    /// measured 2026-12-06, the probe read `max=0` for a full twenty seconds and
    /// the bar then rendered the flat grey tint over nothing — the "dock turned
    /// grey" that only a restart cleared. The tint over an unsampled backdrop
    /// *is* that grey, so the cure is to ask for the backdrop again once there
    /// is something to sample.
    ///
    /// Deliberately bounded: a few tries, and a line in `glass.log` either way.
    /// Nothing here runs unless start-up said the screen was dark, so an
    /// ordinary launch pays nothing but the flag.
    fn heal_backdrop(&mut self) -> Result<()> {
        const TRIES: u8 = 30;
        let (x, y) = self.backdrop_spot;
        let lit = crate::backdrop::capture(x, y, 320, 180).is_some_and(|glass| {
            glass
                .bgra
                .chunks_exact(4)
                .any(|pixel| pixel[..3].iter().copied().max().unwrap_or(0) > 8)
        });
        if !lit {
            self.backdrop_tries = self.backdrop_tries.saturating_add(1);
            if self.backdrop_tries >= TRIES {
                self.backdrop_dark = false;
                trace(
                    "glass.log",
                    "backdrop_retry: la pantalla sigue negra, se deja",
                );
            }
            return Ok(());
        }
        let enable = BOOL::from(true);
        // SAFETY: A window attribute with a value of the size the API expects;
        // nothing is retained past the call.
        let applied = unsafe {
            windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                self.visual,
                windows::Win32::Graphics::Dwm::DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            )
        };
        trace(
            "glass.log",
            &format!(
                "backdrop_retry: aplicado={applied:?} tras {} lecturas",
                self.backdrop_tries
            ),
        );
        self.backdrop_dark = false;
        self.refresh()
    }

    /// Asks for a re-read when the dock is showing something that is no longer
    /// true: a window that appeared or died without a notification, or a
    /// rebuild that never landed. See [`RECONCILE_TIMER`].
    fn reconcile(&mut self) -> Result<()> {
        // Self-heal Dock hit-test bounds: if `WM_MOUSELEAVE` or capture-end was
        // ever dropped while hovering, or `self.visual`'s `SetWindowRgn` stayed
        // expanded above the resting pill after an animation/bounce settled,
        // snap both windows back immediately so the lower area of app windows
        // can never stay blocked.
        self.ensure_hit_bounds()?;

        // The check that runs every time. Window events are not reliable on
        // every machine: the same binary gets notifications from one run and
        // silence from the next, and the user sees a closed app keeping its
        // dot or a fresh one never getting it. The count of app windows is the
        // cheapest true statement about the desktop — no titles are asked for,
        // nothing leaves this process — and a window opening or closing moves
        // it by one.
        if self.backdrop_dark {
            self.heal_backdrop()?;
        }
        let census = tracker::app_window_census();
        let appeared = census != self.census;
        self.census = census;
        // A window the dock still lists stops being one in three ways: it is
        // destroyed, it is hidden, or it is cloaked — a suspended Store app
        // keeps its frame window flagged visible while DWM takes it off the
        // screen. The last one is what a closed Settings window looks like,
        // and it is why the dot stayed: the list skips cloaked windows, but
        // nothing told the dock to read the list again, so the cached entry
        // outlived the window.
        let vanished = self.windows.iter().any(|window| {
            !tracker::is_live_window(HWND(window.hwnd as *mut _))
        });
        // A handle Windows has already handed to somebody else: `IsWindow` and
        // the visible flag both say yes, so nothing above notices, and the
        // closed app keeps the dot while the window that took its handle is
        // filed under the wrong name. The process is the only cheap tell.
        let recycled = self.windows.iter().any(|window| {
            tracker::window_pid(HWND(window.hwnd as *mut _)) != window.pid
        });
        let painted = self
            .stage
            .as_ref()
            .is_none_or(|stage| stage.key.entries != self.current_entries());
        // The third statement, and the one that matters after a window dies:
        // what the roster calls running has to be what the window list holds.
        // A pass that stopped between the two — a rebuild that failed, a list
        // replaced from somewhere else — leaves a closed app with its dot
        // while the window list is already right, and no later pass has a
        // reason to look: the list does not change, so `sync` returns before
        // it ever re-reads the roster.
        let diverged = self.roster_disagrees();
        if !appeared && !vanished && !recycled && !painted && !diverged {
            return Ok(());
        }
        if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace(
                "sync.log",
                &format!(
                    "reconcile: aparece={appeared} gone={vanished} reciclado={recycled} pintado={painted} roster={diverged}"
                ),
            );
        }
        // A window that came, went or changed owner needs the full read. A
        // scene that no longer matches the roster does not: the roster is the
        // truth here, and `sync` would take the "same list as last time" exit
        // and do nothing about it. This is the repair for exactly that state.
        if appeared || vanished || recycled {
            return self.sync();
        }
        self.reconcile_roster()
    }

    /// `true` when the roster's running set is not what the window list holds.
    ///
    /// The one cheap statement that ties the two halves together. `sync` keeps
    /// them in step, but a list replaced from elsewhere (`on_foreground_changed`
    /// reads it for z-order) left the roster a read behind, and every later
    /// pass then compared the list with itself and did nothing.
    fn roster_disagrees(&self) -> bool {
        let live: HashSet<&str> = self
            .windows
            .iter()
            .map(|window| window.app_id.as_str())
            .filter(|id| *id != crate::file_manager::DOCK_ID)
            .collect();
        self.roster
            .apps()
            .iter()
            .any(|app| app.running != live.contains(app.id.as_str()))
    }

    /// Brings the roster back in line with the windows the dock already holds,
    /// and the scene back in line with the roster.
    ///
    /// No window walk, no chrome, no desktop layer: everything here reads the
    /// list `sync` left behind. Cheap enough for the reconcile timer, and the
    /// only thing that can clear a dot whose window is long gone.
    /// Drops any recent-slot entry that turns out to be an installer/uninstaller
    /// (by path heuristics, resolved PE display name, or a deleted Win32 exe).
    fn prune_recent_installers(&mut self) -> bool {
        let names = &self.names;
        self.roster.prune_recent(|id| {
            if muelle_core::roster::is_transient_installer(id) {
                return true;
            }
            if names
                .get(id)
                .is_some_and(|label| muelle_core::roster::is_installer_label(label))
            {
                return true;
            }
            // A closed local Win32 executable that was already deleted from disk
            // (self-deleting uninstaller or cleaned-up installer) cannot be
            // relaunched from Recents anyway.
            let lower = id.to_ascii_lowercase();
            let is_local_exe = !lower.starts_with("shell:")
                && lower.ends_with(".exe")
                && lower.as_bytes().get(1) == Some(&b':');
            is_local_exe && !std::path::Path::new(id).exists()
        })
    }

    fn reconcile_roster(&mut self) -> Result<()> {
        let recent_before = self.roster.recent().to_vec();
        let mut changed = self.roster.sync(
            self.windows
                .iter()
                .map(|window| window.app_id.as_str())
                .filter(|id| *id != crate::file_manager::DOCK_ID),
        );
        if self.prune_recent_installers() {
            changed = true;
        }
        if self.roster.recent() != recent_before.as_slice() {
            save_settings(&self.roster, &self.config);
        }
        if changed {
            self.note_running();
        }
        if changed || self.stage.as_ref().is_none_or(|stage| {
            stage.key.entries != self.current_entries()
        }) {
            self.apply_dock()?;
        }
        Ok(())
    }

    fn glass_blur_active(&self) -> bool {
        crate::effects::blur(self.config.glass_blur) && transparency_enabled()
    }

    fn sync_plate_capture_pause(&self) {
        if let Some(capture) = &self.plate_capture {
            let pause = self.fullscreen
                || self.capture_visible
                || !self.glass_blur_active()
                || self.slide.value >= 0.99;
            capture.set_paused(pause);
        }
    }

    /// Starts (or restarts after a display mode change) event-driven borderless
    /// GPU desktop capture for the Dock glass. Falls back to the legacy
    /// `PLATE_LIVE_TIMER` only if hardware WGC is unavailable or cannot hide
    /// the capture border.
    fn setup_plate_capture(&mut self) {
        self.plate_capture = None;
        if self.dock_host_backdrop {
            // SAFETY: `self.visual` owns `PLATE_LIVE_TIMER` on this UI thread.
            unsafe {
                let _ = KillTimer(Some(self.visual), PLATE_LIVE_TIMER);
            }
            trace("glass.log", "plate_wgc=skip(native_host_backdrop)");
            return;
        }
        if let Some(mon) = primary_monitor() {
            self.plate_monitor_origin = (mon.screen.left, mon.screen.top);
        }
        if !self.gfx.hardware() {
            let armed = unsafe { SetTimer(Some(self.visual), PLATE_LIVE_TIMER, PLATE_LIVE_MS, None) };
            trace("glass.log", &format!("plate_wgc=skip(software) plate_live_timer={armed}"));
            return;
        }
        match muelle_canvas::MonitorCapture::start(
            self.gfx.device().d3d(),
            self.visual.0 as isize,
            WGC_PLATE_FRAME,
            66,
        ) {
            Ok(capture) => {
                // SAFETY: `self.visual` owns `PLATE_LIVE_TIMER` on this UI thread.
                unsafe {
                    let _ = KillTimer(Some(self.visual), PLATE_LIVE_TIMER);
                }
                self.plate_capture = Some(capture);
                self.sync_plate_capture_pause();
                trace("glass.log", "plate_wgc=ok (borderless GPU, timer off)");
            }
            Err(error) => {
                let armed =
                    unsafe { SetTimer(Some(self.visual), PLATE_LIVE_TIMER, PLATE_LIVE_MS, None) };
                trace(
                    "glass.log",
                    &format!("plate_wgc=fallback({error:#}) plate_live_timer={armed}"),
                );
            }
        }
    }

    /// Consumes the latest GPU monitor frame from WGC, crops the Dock strip,
    /// and applies Direct2D GPU Gaussian blur directly into `plate_canvas`
    /// with zero CPU copies.
    fn refresh_plate_wgc(&mut self) -> Result<()> {
        self.sync_plate_capture_pause();
        let Some(capture) = &self.plate_capture else {
            return Ok(());
        };
        if self.fullscreen
            || self.capture_visible
            || !self.glass_blur_active()
            || self.slide.value >= 0.99
        {
            let _ = capture.take_frame();
            return Ok(());
        }
        if self.plate_brush.is_some() && crate::flight::is_capturing() {
            let _ = capture.take_frame();
            return Ok(());
        }
        let Some(frame) = capture.take_frame() else {
            return Ok(());
        };
        let (left, top, width, height) = self.plate_bar;
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let (mon_x, mon_y) = self.plate_monitor_origin;
        let (frame_w, frame_h) = frame.size();
        let fw = frame_w as i32;
        let fh = frame_h as i32;
        if fw <= 0 || fh <= 0 {
            return Ok(());
        }
        let texture = frame.texture()?;
        let src_x = (left - mon_x).clamp(0, fw - 1);
        let src_y = (top - mon_y).clamp(0, fh - 1);
        let src_w = width.min(fw - src_x).max(1) as u32;
        let src_h = height.min(fh - src_y).max(1) as u32;
        // Half-resolution surface cuts GPU/D2D GaussianBlur pixel work by 4×
        // while staying visually identical at sigma = 11.4 px.
        let canvas_w = src_w.div_ceil(2).max(1);
        let canvas_h = src_h.div_ceil(2).max(1);
        let resized = match &mut self.plate_canvas {
            Some(canvas) => canvas.resize(self.gfx.device(), canvas_w, canvas_h)?,
            None => {
                self.plate_canvas = Some(self.gfx.device().canvas(canvas_w, canvas_h)?);
                true
            }
        };
        let Some(canvas) = &self.plate_canvas else {
            return Ok(());
        };
        canvas.draw_blurred_texture(
            &texture,
            src_x as f32,
            src_y as f32,
            src_w as f32,
            src_h as f32,
            WGC_GLASS_SIGMA,
        )?;
        if resized || self.plate_brush.is_none() {
            let brush = canvas.brush(self.gfx.device())?;
            if let Some(stage) = &mut self.stage {
                let _ = stage.set_backdrop(&brush)?;
            }
            self.plate_brush = Some(brush);
        }
        Ok(())
    }

    /// Fallback CPU path: takes the bar's picture of what is behind it via GDI
    /// `BitBlt`, blurs on CPU, and puts it on the glass. Only runs when WGC
    /// GPU capture is unavailable (or once on startup before the first WGC
    /// frame lands).
    fn refresh_plate(&mut self) -> Result<()> {
        let (left, top, width, height) = self.plate_bar;
        if width <= 0 || height <= 0 {
            // The bar has not been laid out yet.
            return Ok(());
        }
        // Skip capturing while hidden, fullscreen, or blur is off.
        if self.capture_visible
            || self.fullscreen
            || !self.glass_blur_active()
            || self.slide.value >= 0.99
        {
            return Ok(());
        }
        // Keep the existing frosted plate while a flight stand-in is capturing
        // a minimized window: running `backdrop::Hidden` here toggles
        // `WDA_EXCLUDEFROMCAPTURE` and flushes DWM right across the stand-in's
        // `BitBlt`, making the stand-in disappear so the capture photographs
        // whatever app sits behind it.
        if self.plate_brush.is_some() && crate::flight::is_capturing() {
            return Ok(());
        }
        // SAFETY: a screen read of a rectangle; the buffer is dropped after.
        let Some(shot) = crate::backdrop::grab(left, top, width, height) else {
            return Ok(());
        };
        // Blur after the read, never a screen-sized copy: the strip is exactly
        // the bar, so the blur has no neighbour to drag in.
        let glass = crate::backdrop::blur(&shot.bgra, shot.width, shot.height);
        let (w, h) = (glass.width, glass.height);
        let (sw, sh) = (w as f32, h as f32);
        let resized = match &mut self.plate_canvas {
            Some(canvas) => canvas.resize(self.gfx.device(), w, h)?,
            None => {
                self.plate_canvas = Some(self.gfx.device().canvas(w, h)?);
                true
            }
        };
        let Some(canvas) = &self.plate_canvas else {
            return Ok(());
        };
        canvas.draw(self.gfx.device(), |target| {
            target.image(
                &glass.bgra,
                w,
                h,
                muelle_canvas::Rect::new(0.0, 0.0, sw, sh),
                muelle_canvas::Quality::Cubic,
            )
        })?;
        if resized || self.plate_brush.is_none() {
            let brush = canvas.brush(self.gfx.device())?;
            if let Some(stage) = &mut self.stage {
                let _ = stage.set_backdrop(&brush)?;
            }
            self.plate_brush = Some(brush);
        }
        Ok(())
    }

    /// Leaves the bar in, or out of, every screen capture.
    ///
    /// With it visible the plate cannot be read from the screen — the strip
    /// would be a picture of the bar — so the glass keeps the tint it has and
    /// stops updating until the switch is turned back.
    fn set_capture_visible(&mut self, visible: bool) {
        if self.dock_host_backdrop {
            self.capture_visible = true;
            return;
        }
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        };
        self.capture_visible = visible;
        let affinity = if self.capture_visible {
            WDA_NONE
        } else {
            WDA_EXCLUDEFROMCAPTURE
        };
        // SAFETY: both windows belong to this process and this thread.
        let (painted, mouse) = unsafe {
            (
                SetWindowDisplayAffinity(self.visual, affinity),
                SetWindowDisplayAffinity(self.input, affinity),
            )
        };
        trace(
            "glass.log",
            &format!(
                "capture_visible={} visual={painted:?} input={mouse:?}",
                self.capture_visible
            ),
        );
        self.sync_plate_capture_pause();
    }

    fn rebuild_dock(&mut self) -> Result<()> {
        let _perf = crate::perf::Guard::new("dock-scene", 8.0);
        let monitor = primary_monitor().context("no se pudo consultar el monitor principal")?;
        let max_scale = self.config.max_scale();
        let key = StageKey {
            screen: monitor.screen,
            scale: monitor.scale,
            light: !self.config.dark,
            // A backdrop brush made while Windows had transparency off stays
            // black after it comes back, so this rebuilds the dock both ways.
            glass: transparency_enabled(),
            blur: crate::effects::blur(self.config.glass_blur),
            dock_radius: self.config.dock_radius,
            dock_outline: self.config.dock_outline,
            bin_tier: self.bin_tier,
            auto_hide: self.config.auto_hide,
            icon_size: self.config.icon_size,
            dock_bottom_gap: self.config.dock_bottom_gap,
            indicators: self.config.show_indicators,
            entries: self.current_entries(),
        };
        if let Some(stage) = &self.stage
            && stage.key != key
        {
            crate::perf::note("refresh-key", &key.diff(&stage.key));
        }
        if self.stage.as_ref().is_some_and(|stage| stage.key == key) {
            // Magnification is deliberately not part of the key: the scene is
            // built with room for the largest possible icons and the assets
            // are drawn at that size, so dragging the slider never resizes
            // or rebuilds the dock.
            let changed = self
                .stage
                .as_mut()
                .is_some_and(|stage| stage.set_max_scale(max_scale));
            if changed {
                self.close_preview();
                self.place_windows()?;
                self.render()?;
            }
            return Ok(());
        }
        self.close_preview();

        // The geometry the dock had before this rebuild, so the icons can
        // animate from it instead of jumping.
        let old = self.stage.as_ref().map(|stage| {
            // Read the *displayed* rects, not the target ones: a second entry
            // change mid-transition must continue from where the icons are.
            let rects: Vec<Rect> = stage
                .layout
                .slots
                .iter()
                .enumerate()
                .map(|(index, slot)| {
                    let mut rect = slot.rect;
                    if let Some(anim) = &stage.anim
                        && let (Some(x), Some(w)) = (anim.x.get(index), anim.w.get(index))
                    {
                        rect.x = x.value;
                        rect.width = w.value;
                    }
                    rect
                })
                .collect();
            OldStage {
                dock_x: stage.dock_origin.x as f32,
                window_zone: stage.window_zone,
                slots: stage
                    .key
                    .entries
                    .iter()
                    .zip(&rects)
                    .filter_map(|(entry, rect)| entry.id.as_ref().map(|id| (id.clone(), *rect)))
                    .collect(),
                separators: stage
                    .layout
                    .slots
                    .iter()
                    .zip(&rects)
                    .filter(|(slot, _)| slot.kind == ItemKind::Separator)
                    .map(|(_, rect)| *rect)
                    .collect(),
            }
        });

        let scale = monitor.scale;
        // The configured size is a maximum. Once the dock would run off the
        // screen, every icon, gap and padding shrinks together; when entries
        // leave it grows back. Nothing changes while everything still fits.
        let (fit, max_scale) = fit_icon_size(
            key.icon_size,
            self.config.magnified_size,
            self.config.magnification,
            &key.entries,
            monitor.screen,
            scale,
        );
        let shrink = fit as f32 / key.icon_size.max(1) as f32;
        let metrics = Metrics {
            icon: fit as f32,
            gap: Metrics::DEFAULT.gap * shrink,
            padding: Metrics::DEFAULT.padding * shrink,
            separator_width: Metrics::DEFAULT.separator_width * shrink,
            separator_margin: Metrics::DEFAULT.separator_margin * shrink,
        }
        .scaled(scale);
        let theme = Theme::for_config(key.light, key.blur && key.glass);
        let px = |logical: f32| (logical * scale).round();

        self.entries = key.entries.clone();
        // Icons are drawn at the size they are shown at, not at the magnification
        // ceiling. DirectComposition shrinks a surface with a 2×2 bilinear tap
        // and keeps no mipmaps, so a 160 px brush shown at 48 px turns the
        // corner's two-pixel antialiasing into a staircase — every tile looked
        // jagged, and so did the thumbnails beside them. At the magnified size
        // the only scaling left is 77 → 48 on the resting dock, which keeps the
        // edge intact; the magnified tile is drawn 1:1.
        let wanted = ((fit as f32 * max_scale).max(fit as f32) * scale).round() as u32;
        self.prepare_assets(wanted, scale, theme.light);

        let kinds: Vec<ItemKind> = self.entries.iter().map(|entry| entry.kind).collect();
        let mut dock = layout(&kinds, &metrics);
        dock.width = dock.width.round();
        dock.height = dock.height.round();
        let radius =
            (dock.height * key.dock_radius.factor()).clamp(0.0, dock.width.min(dock.height) / 2.0);
        let range = RANGE_IN_ICONS * (metrics.icon + metrics.gap);
        let magnifier = Magnifier { range, max_scale };
        // The visual window and the input windows get room for the largest
        // icon size the settings allow, not the current one. This is what
        // keeps a magnification change from resizing anything.
        let max_possible_scale = (MAX_MAGNIFIED_SIZE as f32 / key.icon_size as f32).max(1.0);
        let room_magnifier = Magnifier {
            range,
            max_scale: max_possible_scale,
        };
        let side_growth = (room_magnifier.max_growth() / 2.0).ceil();
        let room_rise = (metrics.icon * (max_possible_scale - 1.0)).ceil();
        let rise = (metrics.icon * (max_scale - 1.0)).ceil();
        let hover_side_growth = (magnifier.max_growth() / 2.0).ceil();

        // Position relative to the screen, not the work area; the work area
        // already excludes the strip reserved by the dock.
        let screen = monitor.screen;
        let screen_width = (screen.right - screen.left) as f32;
        let dock_x = screen.left as f32 + ((screen_width - dock.width) / 2.0).round();
        let bottom_gap = px(key.dock_bottom_gap as f32);
        let dock_y = screen.bottom as f32 - bottom_gap - dock.height;
        // A hidden dock leaves the whole screen to maximized windows.
        let strip = if self.config.auto_hide {
            0
        } else {
            (dock.height + bottom_gap + px(FLOAT_MARGIN)) as i32
        };
        let (dock_right, dock_bottom) = (dock_x + dock.width, dock_y + dock.height);
        let zone = move |left: f32, top: f32, right: f32, bottom: f32| RECT {
            left: (dock_x - left) as i32,
            top: (dock_y - top) as i32,
            right: (dock_right + right) as i32,
            bottom: (dock_bottom + bottom) as i32,
        };

        let room = px(SHADOW_ROOM);
        let (room_x, room_top) = (room + side_growth, room_rise + px(LABEL_ROOM));
        let final_zone = zone(room_x, room_top, room_x, room);
        // Keep the visual window at least as large as it was during this
        // transition: a removed icon has to keep drawing while the dock
        // narrows past it. The origin moves with the window, so the dock's
        // final place on screen does not change.
        let union_zone = old.as_ref().map_or(final_zone, |old| RECT {
            left: final_zone.left.min(old.window_zone.left),
            top: final_zone.top.min(old.window_zone.top),
            right: final_zone.right.max(old.window_zone.right),
            bottom: final_zone.bottom.max(old.window_zone.bottom),
        });
        let origin_x = room_x + (final_zone.left - union_zone.left) as f32;
        let origin_y = room_top + (final_zone.top - union_zone.top) as f32;
        // Where the bar is, before anything reads it: the plate's picture is
        // the screen at this rectangle, and a rebuild on a bar that has not
        // been placed yet would take a picture of nothing and then build a
        // scene with no slot to put one in — which is how the plate went flat
        // and stayed flat.
        // Wide enough for the bar at its widest: a magnified dock grows at both
        // ends, and a picture taken of the resting bar leaves those ends with
        // nothing to show — which is what "the sides are not blurred" is.
        self.plate_bar = (
            (dock_x - side_growth) as i32,
            dock_y as i32,
            (dock.width + side_growth * 2.0).round().max(1.0) as i32,
            dock.height.round().max(1.0) as i32,
        );
        // Seed or refresh the plate picture only on the legacy fallback path
        // where native DWM `HostBackdropBrush` is unavailable.
        if !self.dock_host_backdrop {
            if self.plate_capture.is_some() {
                let _ = self.refresh_plate_wgc();
                if self.plate_brush.is_none() {
                    self.refresh_plate()?;
                }
            } else {
                self.refresh_plate()?;
            }
        }
        let contents: Vec<SlotContent<'_>> = self
            .entries
            .iter()
            .map(|entry| {
                let asset = entry.id.as_ref().and_then(|id| self.assets.get(id));
                let (icon, badge) = if let Some(hwnd) = entry.id.as_deref().and_then(window_of) {
                    let app_icon = self
                        .windows
                        .iter()
                        .find(|window| window.hwnd == hwnd)
                        .and_then(|window| self.assets.get(&window.app_id))
                        .and_then(|asset| asset.icon.as_ref());
                    if let Some((_, thumb)) = self.window_thumbs.get(&hwnd) {
                        (Some(thumb), app_icon)
                    } else {
                        (app_icon, None)
                    }
                } else {
                    (asset.and_then(|asset| asset.icon.as_ref()), None)
                };
                SlotContent {
                    icon,
                    label: asset.and_then(|asset| asset.label.as_ref()),
                    running: entry.running && self.config.show_indicators,
                    badge,
                }
            })
            .collect();
        let backdrop_brush = self.plate_brush.clone();
        let scene = Scene::build(
            &self.gfx,
            &SceneInput {
                layout: &dock,
                contents: &contents,
                theme,
                scale,
                origin: (origin_x, origin_y),
                radius,
                outline: key.dock_outline,
                remove_label: self.remove_label.as_ref(),
                drop_hint: self.drop_hint.as_ref().map(|(_, label)| label),
                backdrop: if self.dock_host_backdrop {
                    if theme.frosted() {
                        Backdrop::Host
                    } else {
                        Backdrop::None
                    }
                } else {
                    backdrop_brush
                        .as_ref()
                        .map_or(Backdrop::None, Backdrop::Shot)
                },
                plate: (-side_growth, 0.0, dock.width + side_growth * 2.0, dock.height),
            },
        )?;
        self.target.SetRoot(&scene.root)?;

        let (enter, leave) = (px(ENTER_HALO), px(LEAVE_HALO));
        // Apps with a window still flying into the dock: a new entry for one
        // of them must wait for the landing instead of growing the bar early.
        let landing_pending: HashSet<String> = self
            .flights
            .iter()
            .filter(|flight| flight.is_minimizing())
            .filter_map(|flight| {
                self.windows
                    .iter()
                    .find(|window| window.hwnd == flight.hwnd)
                    .map(|window| window.app_id.clone())
            })
            .collect();
        let anim = slot_anim(old.as_ref(), &dock, &self.entries, dock_x, &landing_pending);
        let stage = Stage {
            key,
            window_zone: union_zone,
            scene,
            layout: dock.clone(),
            anim,
            magnifier,
            icon: metrics.icon,
            gap: metrics.gap,
            scale,
            origin: (origin_x, origin_y),
            dock_origin: POINT {
                x: dock_x as i32,
                y: dock_y as i32,
            },
            rest_zone: zone(enter, enter, enter, enter),
            hover_zone: zone(
                hover_side_growth + leave,
                rise + leave,
                hover_side_growth + leave,
                leave,
            ),
            edge_zone: RECT {
                left: (dock_x - hover_side_growth) as i32,
                top: screen.bottom - REVEAL_STRIP,
                right: (dock_right + hover_side_growth) as i32,
                bottom: screen.bottom,
            },
            slide_distance: dock.height + bottom_gap + room,
            leave,
            screen_bottom: screen.bottom,
            screen_available_px: (screen_width - 2.0 * DOCK_SCREEN_MARGIN * scale).max(1.0),
        };
        self.stage = Some(stage);
        // Force `fit_hit_region` to re-apply `SetWindowRgn` for the freshly
        // rebuilt stage geometry instead of trusting a stale cached rect.
        self.hit_region = None;
        self.place_windows()?;
        self.schedule_trim();
        self.render()?;
        // Last: reserving space is a synchronous call to Explorer (40-60 ms
        // measured), and the dock is already on screen meanwhile.
        if let Some(appbar) = &mut self.appbar {
            appbar.reserve(Edge::Bottom, screen, strip);
        }
        self.reserve_work_area(screen, strip);
        Ok(())
    }

    /// Publishes the work area when Explorer is not around to do it.
    ///
    /// The AppBar service lives in Explorer: `SHAppBarMessage` keeps answering
    /// after it is gone (measured), but nothing translates a reservation into a
    /// new work area, so a maximized window would cover the dock and the menu
    /// bar. `SPI_SETWORKAREA` still works there, so the two strips are written
    /// directly — and only then: with Explorer running the same value is
    /// already published, and a second writer would fight it on every refresh.
    fn reserve_work_area(&mut self, screen: RECT, dock_strip: i32) {
        if muelle_shell::shell_startup::explorer_running() {
            self.work_area.forget();
            return;
        }
        self.work_area
            .reserve(screen, menu_bar_inset(), dock_strip);
    }

    fn place_windows(&mut self) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let visible = !self.fullscreen;
        let zone = stage.window_zone;
        // Shrink `self.input` immediately when hovering ends so clicks above the
        // bar reach the underlying app window right away instead of waiting for
        // the magnifier spring to settle. Keep `self.visual`'s region open
        // until the shrink finishes so icons are not clipped mid-animation.
        let input_open = self.hovering || self.drag.is_some();
        let visual_open = input_open || !self.amount.is_settled();
        let input_zone = if input_open {
            stage.hover_zone
        } else if self.config.auto_hide {
            stage.edge_zone
        } else {
            stage.rest_zone
        };
        let rise = (stage.icon * (stage.magnifier.max_scale - 1.0)).ceil();
        let current_rise = (stage.icon * (stage.magnifier.max_scale - 1.0) * self.amount.value).ceil();
        let icon = stage.icon;
        let grow = (stage.magnifier.max_growth() / 2.0).ceil();
        let bar = RECT {
            left: stage.dock_origin.x,
            top: stage.dock_origin.y,
            right: stage.dock_origin.x + stage.layout.width.round() as i32,
            bottom: stage.dock_origin.y + stage.layout.height.round() as i32,
        };
        let scale = stage.scale;
        if self.fullscreen {
            // Keep the Dock visual realized underneath the fullscreen app so
            // exiting fullscreen shows it at frame 0; hide only the input
            // overlay so bottom-edge clicks inside a game/video pass through.
            place_behind(self.visual, &zone, self.fullscreen_front)?;
            place(self.input, &input_zone, false)?;
        } else {
            place(self.visual, &zone, visible)?;
            place(self.input, &input_zone, visible)?;
        }
        self.fit_hit_region(
            zone,
            bar,
            icon,
            rise,
            current_rise,
            grow,
            scale,
            input_open,
            visual_open,
        );
        Ok(())
    }

    /// Ensures neither `self.input` nor `self.visual`'s `SetWindowRgn` stays
    /// expanded above the resting Dock pill when the cursor is no longer over
    /// the Dock or animations have settled.
    fn ensure_hit_bounds(&mut self) -> Result<()> {
        if self.hovering && self.drag.is_none() && !self.drag_over {
            self.check_hover_watch()?;
        }
        if self.fullscreen || self.hovering || self.drag.is_some() {
            return Ok(());
        }
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let settled_idle = self.amount.is_settled() && self.bounces.is_empty();
        if !settled_idle {
            return Ok(());
        }
        let expected_input = if self.config.auto_hide {
            stage.edge_zone
        } else {
            stage.rest_zone
        };
        let mut actual_input = RECT::default();
        // SAFETY: read-only query on our own window.
        let input_mismatched = unsafe { GetWindowRect(self.input, &mut actual_input) }.is_ok()
            && (actual_input.left != expected_input.left
                || actual_input.top != expected_input.top
                || actual_input.right != expected_input.right
                || actual_input.bottom != expected_input.bottom);
        let rest_top = (stage.dock_origin.y - stage.window_zone.top).max(0);
        let visual_expanded = self
            .hit_region
            .is_none_or(|r| r.top < rest_top);
        if input_mismatched || visual_expanded {
            self.hit_region = None;
            self.place_windows()?;
        }
        Ok(())
    }

    fn arm_hover_watch(&self) {
        // SAFETY: Timer on our own input window.
        unsafe {
            SetTimer(Some(self.input), HOVER_WATCH_TIMER, HOVER_WATCH_MS, None);
        }
    }

    /// The bar's window owns its clicks, and that is what makes the glass work.
    ///
    /// The visual window is deliberately larger than the bar: it reserves room
    /// for the largest icon size and magnification the settings allow, so
    /// changing either never resizes the window. Those pixels are empty but a
    /// window still owns them, and `HTTRANSPARENT` only hands a click to the
    /// next window *of the same thread* — it never reaches the app behind the
    /// dock, which is why the whole strip around the bar swallowed clicks. A
    /// layered window passes clicks through and loses the host backdrop (the
    /// glass turns flat grey, measured twice). The window region is the
    /// remaining knob, and it is also the only window the glass can be built
    /// from: DWM samples whatever sits behind the bar, so the bar must be the
    /// thing that answers for it. Painting is clipped by the region too, hence
    /// the shadow allowance; hovering opens it for the magnified icons.
    fn fit_hit_region(
        &mut self,
        zone: RECT,
        bar: RECT,
        icon: f32,
        rise: f32,
        current_rise: f32,
        grow: f32,
        scale: f32,
        hovering: bool,
        open: bool,
    ) {
        let px = |logical: f32| (logical * scale).round() as i32;
        let room = px(SHADOW_ROOM);
        // Only the bar and what is actively drawn above it may own a click.
        // Because `self.visual` is non-layered (`WS_EX_NOREDIRECTIONBITMAP` so
        // `HostBackdropBrush` works), every pixel inside its `SetWindowRgn`
        // intercepts clicks from apps behind it (`HTTRANSPARENT` never crosses
        // processes). Keep `above` strictly tight to active labels/icons/bounces.
        let side = room
            + px(icon) / 2
            + if open { grow.ceil() as i32 } else { 0 };
        let bounce_lift = if self.bounces.is_empty() {
            0
        } else {
            (icon * BOUNCE_HEIGHT).ceil() as i32
        };
        let above = visual_region_above(
            hovering,
            open,
            px(LABEL_ROOM),
            rise.ceil() as i32,
            current_rise.ceil() as i32,
            bounce_lift,
            px(8.0),
        );
        let rect = RECT {
            left: (bar.left - side - zone.left).max(0),
            top: (bar.top - above - zone.top).max(0),
            right: (bar.right + side - zone.left).min(zone.right - zone.left),
            bottom: (bar.bottom + room - zone.top).min(zone.bottom - zone.top),
        };
        if rect.top >= rect.bottom || rect.right <= rect.left {
            return;
        }
        if self.hit_region.is_some_and(|last| {
            last.left == rect.left
                && last.top == rect.top
                && last.right == rect.right
                && last.bottom == rect.bottom
        }) {
            return;
        }
        // The collapse used to close this region on the frame the pointer left,
        // which clipped the tops off the shrunk icons; the region now stays
        // open while `amount` runs. `WINOVA_REGION_DUMP=1` keeps the evidence
        // available without writing a log on every hover in normal use.
        if std::env::var_os("WINOVA_REGION_DUMP").is_some() {
            trace(
                "region.log",
                &format!(
                    "open={open} amount={:.2} settled={} top={} above={}",
                    self.amount.value,
                    self.amount.is_settled(),
                    rect.top,
                    above
                ),
            );
        }
        // SAFETY: `self.visual` is this thread's window; the region is a plain
        // GDI object and `SetWindowRgn` takes ownership of it on success.
        unsafe {
            let region = CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom);
            if !region.is_invalid() && SetWindowRgn(self.visual, Some(region), false) != 0 {
                self.hit_region = Some(rect);
            }
        }
    }

    fn schedule_trim(&self) {
        // SAFETY: `self.input` is this live window, and this call runs on its UI thread.
        unsafe { SetTimer(Some(self.input), TRIM_TIMER, TRIM_DELAY_MS, None) };
    }

    fn trim_if_idle(&self) {
        if !self.hovering && !self.is_animating() {
            power::trim_memory();
        }
    }

    /// The layout as drawn. While entries change, each slot follows its spring
    /// and the right edge follows the rightmost slot, so the glass grows and
    /// shrinks with the icons. Hit testing keeps using the final layout; a
    /// click during the ~200 ms transition can be off by a few pixels.
    fn display_layout(&self) -> Layout {
        let Some(stage) = &self.stage else {
            return Layout {
                width: 0.0,
                height: 0.0,
                slots: Vec::new(),
            };
        };
        let Some(anim) = &stage.anim else {
            return stage.layout.clone();
        };
        let mut layout = stage.layout.clone();
        let mut right = 0.0_f32;
        for (index, slot) in layout.slots.iter_mut().enumerate() {
            if let (Some(x), Some(w)) = (anim.x.get(index), anim.w.get(index)) {
                slot.rect.x = x.value;
                slot.rect.width = w.value;
            }
            right = right.max(slot.rect.x + slot.rect.width);
        }
        let padding = stage
            .layout
            .slots
            .first()
            .map_or(stage.layout.width / 2.0, |slot| slot.rect.x);
        layout.width = if layout.slots.is_empty() {
            stage.layout.width
        } else {
            right + padding
        };
        layout
    }

    fn render(&mut self) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let display = self.display_layout();
        let mut state = magnify(&display, self.cursor, self.amount.value, &stage.magnifier);
        if let Some(anim) = &stage.anim {
            // The dock window is centred on the final width, so a still
            // narrower (or wider) dock has to be shifted back to the screen
            // centre; the slots already carry their absolute positions.
            let _ = anim;
            let edge = (stage.layout.width - display.width) / 2.0;
            state.left += edge;
            state.right += edge;
        }
        self.hovered = (self.hovering || self.pointed)
            .then(|| state.icon_at(&stage.layout, self.cursor, stage.gap))
            .flatten();

        let now = Instant::now();
        let lifts: Vec<f32> = self
            .entries
            .iter()
            .map(|entry| {
                entry
                    .id
                    .as_ref()
                    .and_then(|id| self.bounces.get(id))
                    .map_or(0.0, |bounce| {
                        let elapsed = now.duration_since(bounce.start).as_secs_f32();
                        bounce::lift(elapsed, stage.icon * BOUNCE_HEIGHT)
                    })
            })
            .collect();

        let drag = self.drag.as_ref().and_then(|drag| {
            Some(Drag {
                index: self
                    .entries
                    .iter()
                    .position(|entry| entry.id.as_deref() == Some(drag.id.as_str()))?,
                center: (
                    (drag.point.x - stage.dock_origin.x) as f32,
                    (drag.point.y - stage.dock_origin.y) as f32,
                ),
                removing: drag.removing,
            })
        });
        if drag.is_some() {
            self.hovered = None;
        }
        let at_rest = self.amount.value == 0.0
            && self.bounces.is_empty()
            && self.slide.is_settled()
            && drag.is_none()
            && stage.anim.is_none();
        let slide = self.slide.value * stage.slide_distance;
        let visible = !self.fullscreen;
        let opacities: Vec<f32> = self
            .entries
            .iter()
            .map(|entry| {
                if !visible {
                    return 0.0;
                }
                let Some(hwnd) = entry.id.as_deref().and_then(window_of) else {
                    return 1.0;
                };
                self.flights
                    .iter()
                    .find(|flight| flight.hwnd == hwnd)
                    .map_or(1.0, |flight| f32::from(flight.landing_opacity(now)) / 255.0)
            })
            .collect();
        stage.scene.apply(&Frame {
            state: &state,
            hovered: self
                .hovered
                .filter(|_| self.preview.is_none() && !self.menu_hush),
            lifts: &lifts,
            drag,
            slide,
            snap: at_rest,
            opacities: &opacities,
        })?;
        Ok(())
    }

    /// Screen rectangle, at rest and with the window's aspect ratio, where a
    /// minimized window lives in the dock: its app's icon, or its own
    /// thumbnail slot with "show minimized windows". The genie flies into it
    /// and back out of it.
    fn minimized_slot(&self, hwnd: isize, aspect: f32) -> Option<RECT> {
        let stage = self.stage.as_ref()?;
        let id = if !self.config.show_minimized {
            self.windows
                .iter()
                .find(|window| window.hwnd == hwnd)?
                .app_id
                .clone()
        } else {
            window_id(hwnd)
        };
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id.as_deref() == Some(id.as_str()))?;
        let rect = stage.layout.slots.get(index)?.rect;
        let (width, height) = if aspect >= 1.0 {
            (rect.width, rect.width / aspect)
        } else {
            (rect.height * aspect, rect.height)
        };
        let left = stage.dock_origin.x as f32 + rect.x + (rect.width - width) / 2.0;
        let top = stage.dock_origin.y as f32 + rect.y + (rect.height - height) / 2.0;
        Some(RECT {
            left: left as i32,
            top: top as i32,
            right: (left + width) as i32,
            bottom: (top + height) as i32,
        })
    }

    /// A window starts minimizing: put it in the dock right away and fly it there.
    fn on_minimize_start(&mut self, hwnd: isize) -> Result<()> {
        trace_genie(&format!(
            "start {hwnd}: fullscreen={} known={} done={} genie={} motion={} stages={}",
            self.fullscreen,
            self.windows.iter().any(|window| window.hwnd == hwnd),
            self.minimized.contains(&hwnd),
            self.config.genie,
            motion_enabled(),
            self.free_stages.len()
        ));
        if self.fullscreen
            || self.display_sized(hwnd)
            || self.minimized.contains(&hwnd)
            || !self.windows.iter().any(|window| window.hwnd == hwnd)
        {
            return Ok(());
        }
        // The window has already vanished (its system transition is off):
        // the stand-in goes up before anything else, or the desktop shows.
        self.show_stand_ins(&[hwnd]);
        self.minimized.push(hwnd);
        self.sync_window_thumbs();
        self.refresh()?;
        self.aim_flights();
        // Only park immediately when no flight took ownership of this window.
        // While a flight is still capturing its stand-in, parking moves the
        // window to (-32000, -32000) before the copy lands; `take_picture_handover`
        // parks it as soon as the strips take over.
        if self.desktop_host.is_some()
            && !self.flights.iter().any(|flight| flight.hwnd == hwnd)
        {
            tracker::park_iconic_window(hwnd);
        }
        trace_genie(&format!("  flights={}", self.flights.len()));
        Ok(())
    }

    /// DComp thumbnails exist only for minimized windows shown in the dock:
    /// none while they hide in their app's icon, so nothing extra is kept.
    fn sync_window_thumbs(&mut self) {
        let shown: Vec<isize> = if self.config.show_minimized {
            self.minimized
                .iter()
                .copied()
                .filter(|hwnd| !self.display_sized(*hwnd))
                .collect()
        } else {
            Vec::new()
        };
        self.window_thumbs.retain(|hwnd, _| shown.contains(hwnd));
        self.window_thumb_pending.retain(|hwnd| shown.contains(hwnd));
        for hwnd in shown {
            if self.window_thumbs.contains_key(&hwnd)
                || self.window_thumb_pending.contains(&hwnd)
                || self.flights.iter().any(|flight| flight.hwnd == hwnd)
            {
                continue;
            }
            self.window_thumb_pending.insert(hwnd);
            let tx = self.window_thumb_tx.clone();
            let target = self.visual.0 as isize;
            std::thread::spawn(move || {
                if let Some(image) = crate::flight::capture_window_preview(hwnd)
                    && tx.send((hwnd, image)).is_ok()
                {
                    // SAFETY: Plain notification message carrying no pointers.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(target as *mut _)),
                            WINDOW_THUMB_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            });
        }
    }

    /// Swaps a minimized-window slot's thumbnail brush and corner badge in
    /// place without invalidating `self.stage`.
    fn apply_window_thumb(&mut self, hwnd: isize) -> Result<bool> {
        let Some((_, thumb)) = self.window_thumbs.get(&hwnd) else {
            return Ok(false);
        };
        let app_icon = self
            .windows
            .iter()
            .find(|window| window.hwnd == hwnd)
            .and_then(|window| self.assets.get(&window.app_id))
            .and_then(|asset| asset.icon.as_ref());
        let Some(stage) = &mut self.stage else {
            return Ok(false);
        };
        let Some(index) = stage
            .key
            .entries
            .iter()
            .position(|entry| entry.id.as_deref().and_then(window_of) == Some(hwnd))
        else {
            return Ok(false);
        };
        stage
            .scene
            .set_slot_thumbnail(&self.gfx, index, thumb, app_icon)?;
        Ok(true)
    }

    fn receive_window_thumbs(&mut self) -> Result<()> {
        let wanted = self.assets_for.2.max(128);
        let light = !self.config.dark;
        let mut updated = Vec::new();
        while let Ok((hwnd, image)) = self.window_thumb_rx.try_recv() {
            self.window_thumb_pending.remove(&hwnd);
            if !self.config.show_minimized || !self.minimized.contains(&hwnd) {
                continue;
            }
            if let Ok(brush) = self.gfx.window_thumbnail_brush(&image, wanted, light) {
                self.window_thumbs.insert(hwnd, (image, brush));
                updated.push(hwnd);
            }
        }
        if !updated.is_empty() {
            if self.stage.is_none() {
                self.rebuild_dock()?;
            } else {
                let mut applied_any = false;
                for hwnd in updated {
                    if self.apply_window_thumb(hwnd)? {
                        applied_any = true;
                    }
                }
                if applied_any {
                    self.render()?;
                }
            }
        }
        Ok(())
    }

    /// A window that took the screen for itself: a game in full screen.
    ///
    /// The shell leaves these alone. Every write it makes to an app window —
    /// DWM transitions off for the genie, a thumbnail for the dock preview, a
    /// stand-in for the flight — is a write to the state the game restores
    /// into, and a full-screen game that comes back composed while its display
    /// is switched to its own resolution draws its own menu pointer through
    /// the wrong one of the two sizes.
    fn display_sized(&self, hwnd: isize) -> bool {
        tracker::display_sized_window(hwnd)
            || self
                .last_rects
                .get(&hwnd)
                .is_some_and(|rect| tracker::is_display_sized(*rect))
    }

    /// The tracked window that has taken the screen, if a game is running in
    /// full screen — including while it is behind the desktop.
    ///
    /// The shell stays out of the way for as long as this exists. Windows
    /// decides between a game's exclusive full screen and a composed window at
    /// the moment the game asks, and it will not hand the screen over while
    /// another visible window is over it; the dock and the bar are exactly
    /// that window when the game is not in front.
    fn game_window(&self) -> Option<isize> {
        let sizes = tracker::display_sizes();
        self.windows
            .iter()
            .map(|window| window.hwnd)
            .find(|hwnd| {
                // A framed window is never the game, whatever its size: a photo
                // editor restored at exactly the screen size and dragged aside
                // used to pass the size test and send the shell into a display
                // "repair" on every return to the front — a mode switch that
                // blanks the screen twice per pass.
                !tracker::has_window_frame(*hwnd)
                    && tracker::resting_rect(*hwnd)
                        .is_some_and(|rect| tracker::display_sized_rect(rect, &sizes))
            })
    }

    /// Turns off the system's transitions for every tracked window. Windows
    /// starts its own minimize animation before the dock hears about the
    /// minimize, and it cannot be cancelled afterwards, so it has to be off in
    /// advance for the genie to be the only animation. The cost: those windows
    /// also lose the system's maximize and close animations while the dock runs.
    fn calm_windows(&mut self) {
        if !self.config.genie || !motion_enabled() {
            return;
        }
        let windows = &self.windows;
        self.calmed
            .retain(|hwnd| windows.iter().any(|window| window.hwnd == *hwnd));
        for window in windows {
            // A full-screen window keeps its transitions: handing them back is
            // the one write here that would still be in place when the game
            // restores itself, and it also un-calms a window that went full
            // screen after it was calmed.
            if self.display_sized(window.hwnd) {
                if self.calmed.contains(&window.hwnd) {
                    set_window_transitions(window.hwnd, true);
                    self.calmed.retain(|calmed| *calmed != window.hwnd);
                }
                continue;
            }
            if !self.calmed.contains(&window.hwnd) {
                set_window_transitions(window.hwnd, false);
                self.calmed.push(window.hwnd);
            }
        }
    }

    fn restore_transitions(&mut self) {
        for hwnd in self.calmed.drain(..) {
            set_window_transitions(hwnd, true);
        }
    }

    /// Brings windows to the front. A minimized one flies out of the dock if
    /// it flew in; otherwise it gets its system transitions back first, so it
    /// returns with the system's restore animation (the next `sync` turns
    /// them off again).
    fn activating(&mut self, windows: Vec<isize>) -> Option<Outside> {
        // If we are switching into a fullscreen / exclusive-display game (such
        // as CS2), yield every topmost shell surface (Dynamic Island, MenuBar,
        // Dock) *before* handing foreground to the game so DXGI never sees a
        // topmost overlay mid-`SetFullscreenState(TRUE)` and bounces back to
        // the desktop.
        let game = self.game_window();
        if let Some(fs_hwnd) = windows
            .iter()
            .copied()
            .find(|&hwnd| self.display_sized(hwnd) || game == Some(hwnd))
        {
            self.prepare_fullscreen_handoff(fs_hwnd);
            return Some(Outside::ActivateFullscreen(windows));
        }
        if self.start_restore_flight(&windows) {
            // `tick` restores the window when the genie reaches full size.
            return None;
        }
        for hwnd in &windows {
            if self.minimized.contains(hwnd) {
                set_window_transitions(*hwnd, true);
                self.calmed.retain(|calmed| calmed != hwnd);
            }
        }
        Some(Outside::Activate(windows))
    }

    /// Drops all topmost Winova shell surfaces out of the way immediately
    /// before activating a fullscreen game from the Dock.
    fn prepare_fullscreen_handoff(&mut self, target: isize) {
        self.close_preview();
        self.fullscreen = true;
        self.fullscreen_front = target;
        self.fullscreen_handoff = Some((target, Instant::now() + Duration::from_millis(650)));
        FULLSCREEN_FRONT.store(target, Ordering::Release);
        self.hovering = false;
        self.amount = Spring::at(0.0, HOVER_OMEGA);
        self.press = None;
        self.drag = None;
        // SAFETY: Killing/starting timers on our own live UI window.
        unsafe {
            let _ = KillTimer(Some(self.input), HOVER_WATCH_TIMER);
            SetTimer(Some(self.input), FULLSCREEN_TIMER, FULLSCREEN_RECHECK_MS, None);
        }
        crate::island::set_fullscreen(true);
        if let Some(bar) = &mut self.menubar {
            let _ = bar.set_fullscreen(true, target);
        }
        let _ = self.place_windows();
        self.sync_plate_capture_pause();
    }

    /// The activation has been carried out: retire the window's dock entry
    /// now, so the bar shrinks with a spring while the window settles and its
    /// thumbnail is not left to flash as the restore flight is dropped.
    fn after_activate(&mut self, windows: &[isize]) {
        use windows::Win32::UI::WindowsAndMessaging::IsIconic;
        let before = self.minimized.len();
        self.minimized.retain(|hwnd| {
            !windows.contains(hwnd) || unsafe { IsIconic(HWND(*hwnd as *mut _)).as_bool() }
        });
        // Never rebuild the dock or republish `SPI_SETWORKAREA` while yielding
        // to a fullscreen game: both disturb an in-progress exclusive swap chain.
        if self.fullscreen || self.minimized.len() == before {
            return;
        }
        self.sync_window_thumbs();
        if let Err(error) = self.refresh() {
            eprintln!("winova: activate layout: {error:#}");
        }
    }

    /// Flies out of the dock the window that activating `windows` would
    /// restore. `false` if the genie does not apply and the caller must
    /// restore it directly.
    fn start_restore_flight(&mut self, windows: &[isize]) -> bool {
        if !self.config.genie || !motion_enabled() {
            return false;
        }
        // Activation restores a window only when all of them are minimized,
        // and then only the first.
        let Some(&hwnd) = windows.first() else {
            return false;
        };
        if genie_exempt(hwnd) || self.display_sized(hwnd) {
            return false;
        }
        if !windows.iter().all(|window| self.minimized.contains(window)) {
            return false;
        }
        // Reassert this at the restore boundary. Some apps or shell paths
        // reset DWM's transition hint while the window is minimized.
        for &window in windows {
            set_window_transitions(window, false);
            if !self.calmed.contains(&window) {
                self.calmed.push(window);
            }
        }
        let Some(screen) = primary_monitor().map(|monitor| monitor.screen) else {
            return false;
        };
        // A window minimized by Win+D or the taskbar has no genie snapshot.
        // Keep the rectangle it will return to so the restore can capture the
        // real window instead of flying the app icon in its place.
        let position = self.snapshots.iter().position(|(owner, _)| *owner == hwnd);
        let live = if position.is_some() {
            None
        } else {
            let rects = tracker::rect_before_minimize(hwnd, self.last_rects.get(&hwnd).copied());
            if rects.is_none() {
                return false;
            }
            rects
        };
        let aspect = match position {
            Some(position) => self.snapshots[position].1.aspect(),
            None => {
                let Some((whole, _)) = live else {
                    return false;
                };
                (whole.right - whole.left) as f32 / (whole.bottom - whole.top).max(1) as f32
            }
        };
        let Some(slot) = self.minimized_slot(hwnd, aspect) else {
            return false;
        };
        let Some(index) = self.free_stages.pop() else {
            return false;
        };
        let stage = &mut self.flight_stages[index];
        let flight = match position {
            Some(position) => Flight::restore(
                &self.gfx,
                stage,
                hwnd,
                &self.snapshots[position].1,
                slot,
                screen,
            ),
            None => {
                let Some((whole, frame)) = live else {
                    return false;
                };
                Flight::restore_live(stage, hwnd, whole, frame, slot, screen, self.input)
            }
        };
        let Some(mut flight) = flight else {
            self.free_stages.push(index);
            return false;
        };
        flight.bind_stage(index);
        if !self.config.show_minimized {
            flight.tuck_under(self.visual);
        }
        if let Some(position) = position {
            self.snapshots.remove(position);
        }
        self.flights.push(flight);
        self.last_frame = Instant::now();
        // The window is already flying out: retire its dock entry in this
        // turn. Waiting for the actual restore is what left the thumbnail to
        // flash and the icon behind after the window had finished opening.
        self.minimized.retain(|entry| *entry != hwnd);
        self.sync_window_thumbs();
        if let Err(error) = self.refresh() {
            eprintln!("winova: restore layout: {error:#}");
        }
        true
    }

    fn start_flights(&mut self, windows: &[isize]) {
        // A window that is flying has no picture for a card, and the panel
        // would sit on top of the animation.
        self.close_preview();
        self.show_stand_ins(windows);
        self.aim_flights();
    }

    /// Gives each new minimize flight its slot, now that the dock shows it.
    fn aim_flights(&mut self) {
        let slots: Vec<(usize, Option<RECT>)> = self
            .flights
            .iter()
            .enumerate()
            .filter(|(_, flight)| flight.needs_aim())
            .map(|(index, flight)| (index, self.minimized_slot(flight.hwnd, flight.aspect())))
            .collect();
        for (index, slot) in slots {
            if let (Some(slot), Some(flight)) = (slot, self.flights.get_mut(index)) {
                flight.aim(&self.gfx, slot);
            }
        }
    }

    fn show_stand_ins(&mut self, windows: &[isize]) {
        // Respect "Animation effects" being turned off in Windows settings.
        // One genie at a time: minimizing everything at once (Win+D) would
        // otherwise take a screen snapshot per window.
        if !self.config.genie || !motion_enabled() {
            return;
        }
        let Some(screen) = primary_monitor().map(|monitor| monitor.screen) else {
            return;
        };
        for &hwnd in windows {
            if genie_exempt(hwnd) || self.display_sized(hwnd) {
                trace_genie(&format!("  {hwnd}: exempt"));
                continue;
            }
            let last_seen = self.last_rects.get(&hwnd).copied();
            let Some((from, frame)) = tracker::rect_before_minimize(hwnd, last_seen) else {
                trace_genie(&format!(
                    "  {hwnd}: no rect (seen={})",
                    last_seen.is_some()
                ));
                continue;
            };
            let Some(index) = self.free_stages.pop() else {
                trace_genie("  no stage");
                break;
            };
            let stage = &mut self.flight_stages[index];
            if let Some(mut flight) = Flight::start(stage, hwnd, from, frame, screen, self.input) {
                flight.bind_stage(index);
                self.flights.push(flight);
                self.last_frame = Instant::now();
                trace_genie(&format!("  {hwnd}: flying from {:?}", from));
            } else {
                trace_genie(&format!("  {hwnd}: flight refused"));
                self.free_stages.push(index);
            }
        }
    }

    fn on_mouse_move(&mut self) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let mut point = POINT::default();
        // SAFETY: `point` remains alive for the duration of the call.
        unsafe { GetCursorPos(&mut point)? };

        let origin_x = stage.dock_origin.x;
        if self.update_drag(point) {
            self.cursor = (point.x - origin_x) as f32;
            if let Some(drag) = &mut self.drag {
                drag.point = point;
            }
            return Ok(());
        }
        let Some(stage) = &self.stage else {
            return Ok(());
        };

        // Keep the active-area boundary aligned with the icons as they grow;
        // when at rest, require entering the bar itself so lingering near the
        // collapsed top edge never re-arms hover.
        let rise = stage.icon * (stage.magnifier.max_scale - 1.0) * self.amount.value;
        let ceiling = if self.hovering {
            stage.dock_origin.y as f32 - rise - LEAVE_HALO * stage.scale
        } else {
            stage.dock_origin.y as f32 - ENTER_HALO * stage.scale
        };
        if (point.y as f32) < ceiling {
            if self.hovering {
                return self.on_mouse_leave();
            }
            return Ok(());
        }

        self.cursor = (point.x - stage.dock_origin.x) as f32;
        if !self.hovering {
            self.hovering = true;
            self.amount.target = 1.0;
            self.slide.target = 0.0;
            self.last_frame = Instant::now();
            // SAFETY: Timer on our own window; killing a timer that is not set is harmless.
            unsafe {
                let _ = KillTimer(Some(self.input), HIDE_TIMER);
                SetTimer(Some(self.input), HOVER_WATCH_TIMER, HOVER_WATCH_MS, None);
            }
            self.place_windows()?;
        }
        // Every move, not only on entering: a menu or a drag that captures
        // the mouse cancels the request, and without it the dock would
        // never hear the pointer leave and stay magnified.
        self.track_leave()?;
        self.render()?;
        self.aim_preview();
        Ok(())
    }

    fn preview_target(&self) -> Option<(&str, usize)> {
        if !self.hovering
            || self.press.is_some()
            || self.drag.is_some()
            || self.drag_over
            || self.fullscreen
            || self.switching
            // A genie is on screen: its stand-in and strips belong to a window
            // that is opening or closing, and cards on top of them read as a
            // second copy of that window.
            || !self.flights.is_empty()
        {
            return None;
        }
        let index = self.hovered?;
        if self.preview_hushed == Some(index) {
            return None;
        }
        let entry = self.entries.get(index)?;
        let id = entry.id.as_deref()?;
        (entry.role == Role::App && entry.running && self.preview_windows(id).len() >= 2)
            .then_some((id, index))
    }

    /// The windows a preview can actually draw. DWM keeps no picture for a
    /// minimized window, so including one only adds an empty card: the panel
    /// then shows a translucent frame with nothing in it.
    fn preview_windows(&self, id: &str) -> Vec<isize> {
        previewable_windows(&self.windows, id)
    }

    fn aim_preview(&mut self) {
        // The hover window-picker was disabled: with a real multi-window app
        // it popped a large empty glass panel over the dock (reported three
        // times: empty cards, blank frames). Clicking a dock icon already
        // switches or minimizes its windows, so the dock no longer opens it.
        self.close_preview();
    }

    fn close_preview(&mut self) {
        if self.preview_candidate.take().is_none() && self.preview.is_none() {
            return;
        }
        // SAFETY: The timer belongs to our UI window.
        unsafe {
            let _ = KillTimer(Some(self.input), PREVIEW_TIMER);
        }
        if self.preview.take().is_some() && self.config.auto_hide && !self.hovering {
            unsafe { SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None) };
        }
    }

    fn preview_tick(&mut self) -> Result<()> {
        let mut point = POINT::default();
        // SAFETY: Read-only pointer and window queries on the UI thread.
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            self.close_preview();
            return Ok(());
        }
        if self.preview.is_some() {
            return Ok(());
        }
        // SAFETY: End the one-shot dwell before creating the preview.
        unsafe {
            let _ = KillTimer(Some(self.input), PREVIEW_TIMER);
        }
        let Some(candidate) = self.preview_candidate.take() else {
            return Ok(());
        };
        let Some((id, index)) = self.preview_target() else {
            return Ok(());
        };
        if id != candidate
            || unsafe { windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(point) }
                != self.input
        {
            return Ok(());
        }
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let state = magnify(
            &stage.layout,
            self.cursor,
            self.amount.value,
            &stage.magnifier,
        );
        let rect = &state.rects[index];
        let anchor = RECT {
            left: stage.dock_origin.x + rect.x.round() as i32,
            top: stage.dock_origin.y + rect.y.round() as i32,
            right: stage.dock_origin.x + (rect.x + rect.width).round() as i32,
            bottom: stage.dock_origin.y + (rect.y + rect.height).round() as i32,
        };
        let Some(monitor) = primary_monitor() else {
            return Ok(());
        };
        let windows = self.preview_windows(&candidate);
        if windows.len() < 2 {
            // Nothing to choose between any more: a card per window with no
            // picture in it is worse than no panel.
            return Ok(());
        }
        self.preview = Some(MultiWindowView::show(
            &self.gfx,
            candidate,
            windows,
            anchor,
            monitor.screen,
            monitor.scale,
            Theme::for_config(stage.key.light, stage.key.blur && stage.key.glass),
        )?);
        // The view owns its animation and dismissal timer while it is open.
        self.render()?;
        Ok(())
    }

    fn track_leave(&self) -> Result<()> {
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.input,
            dwHoverTime: 0,
        };
        // SAFETY: `track` is a valid structure with its size initialized.
        unsafe { TrackMouseEvent(&mut track)? };
        Ok(())
    }

    /// A menu closed: it held the mouse, so the dock heard nothing of where
    /// the pointer went meanwhile. Settle the magnifier on where it is now.
    fn after_menu(&mut self) -> Result<()> {
        self.menu_hush = false;
        let mut point = POINT::default();
        // SAFETY: Read-only queries.
        let over = unsafe {
            GetCursorPos(&mut point).is_ok()
                && windows::Win32::UI::WindowsAndMessaging::WindowFromPoint(point) == self.input
        };
        if over {
            self.track_leave()?;
            self.arm_hover_watch();
            // The pointer never left, so nothing else will repaint: the label
            // comes back here or not until the next move.
            self.render()
        } else {
            self.on_mouse_leave()
        }
    }

    fn on_mouse_leave(&mut self) -> Result<()> {
        if !self.hovering || self.drag.is_some() {
            return Ok(());
        }
        self.hovering = false;
        self.preview_hushed = None;
        if self.preview.is_none() {
            self.close_preview();
        }
        self.amount.target = 0.0;
        self.last_frame = Instant::now();
        // SAFETY: Timer on our own window.
        unsafe {
            let _ = KillTimer(Some(self.input), HOVER_WATCH_TIMER);
        }
        if self.config.auto_hide {
            // SAFETY: Timer on our own window.
            unsafe { SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None) };
        }
        self.place_windows()?;
        self.render()
    }

    /// Collapses a stuck hover state if `WM_MOUSELEAVE` was dropped (fast moves,
    /// focus handoffs, elevated windows). Runs only while `self.hovering == true`.
    fn check_hover_watch(&mut self) -> Result<()> {
        if !self.hovering || self.drag.is_some() {
            // SAFETY: Timer on our own window.
            unsafe {
                let _ = KillTimer(Some(self.input), HOVER_WATCH_TIMER);
            }
            return Ok(());
        }
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let mut point = POINT::default();
        // SAFETY: Writes into stack POINT.
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            return Ok(());
        }
        let rise = stage.icon * (stage.magnifier.max_scale - 1.0) * self.amount.value;
        let ceiling = stage.dock_origin.y as f32 - rise - LEAVE_HALO * stage.scale;
        let zone = stage.hover_zone;
        let outside = point.x < zone.left
            || point.x >= zone.right
            || (point.y as f32) < ceiling
            || point.y >= zone.bottom;
        if outside {
            return self.on_mouse_leave();
        }
        Ok(())
    }

    /// Alt+Tab (or Task View) opened: an auto-hidden dock comes up to show
    /// the open apps until the switcher closes. It cannot follow the
    /// selection: Windows 11's switcher reports it to no one (no accessible
    /// focus, selection or name on its items; checked with MSAA and UIA).
    fn task_switcher_opened(&mut self) -> Result<()> {
        // Only Alt+Tab (and Ctrl+Alt+Tab). Task View shares the switcher's
        // window, and on Windows 11 its virtual desktops sit along the
        // bottom edge, where the dock would cover them.
        // SAFETY: Read-only keyboard state query.
        let alt = unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 };
        // After it closes, Windows sometimes hands the focus back to the
        // switcher's hidden window for a moment: not a new Alt+Tab.
        let echo = self
            .switch_ended
            .is_some_and(|ended| ended.elapsed() < SWITCHER_ECHO)
            && tracker::task_switcher_state() != Some(true);
        if self.switching || !alt || echo {
            return Ok(());
        }
        self.switching = true;
        self.close_preview();
        self.free_stages
            .extend(self.flights.iter().map(|flight| flight.stage()));
        self.flights.clear();
        self.switch_started = Instant::now();
        // SAFETY: Timers on our own window.
        unsafe {
            SetTimer(Some(self.input), SWITCHER_TIMER, SWITCHER_POLL_MS, None);
            let _ = KillTimer(Some(self.input), HIDE_TIMER);
        }
        if self.config.auto_hide && !self.fullscreen {
            self.slide.target = 0.0;
            self.last_frame = Instant::now();
            self.place_windows()?;
            self.render()?;
        }
        if let Err(error) = self.start_following() {
            eprintln!("muelle: Alt+Tab: {error:#}");
        }
        Ok(())
    }

    fn check_task_switcher(&mut self) -> Result<()> {
        let open = match tracker::task_switcher_state() {
            Some(shown) => shown || self.switch_started.elapsed() < SWITCHER_APPEAR,
            None => false,
        };
        if open {
            return self.follow_selection();
        }
        self.switching = false;
        self.switch_ended = Some(Instant::now());
        // SAFETY: Our own timer.
        unsafe {
            let _ = KillTimer(Some(self.input), SWITCHER_TIMER);
        }
        self.stop_following()?;
        self.hide_if_unused()
    }

    /// Starts following the switcher's selection, when it can be known:
    /// opened with Alt+Tab, and listing exactly this desktop's windows.
    ///
    /// Windows does not say which item is selected, so it is worked out the
    /// way the switcher moves: it lists the windows from the most recently
    /// used, starts on the second (the last with Alt+Shift+Tab), and each Tab
    /// moves one ahead, Shift+Tab one back.
    fn start_following(&mut self) -> Result<()> {
        // SAFETY: Read-only keyboard state queries.
        let (alt, win, shift) = unsafe {
            (
                GetAsyncKeyState(i32::from(VK_MENU.0)) < 0,
                GetAsyncKeyState(i32::from(VK_LWIN.0)) < 0
                    || GetAsyncKeyState(i32::from(VK_RWIN.0)) < 0,
                GetAsyncKeyState(i32::from(VK_SHIFT.0)) < 0,
            )
        };
        if !alt || win {
            return Ok(());
        }
        // Topmost first, which is the order of last use.
        let order: Vec<isize> = self
            .tracker
            .list()
            .iter()
            .map(|window| window.hwnd)
            .collect();
        let edge_open = self
            .windows
            .iter()
            .any(|window| window.app_id.ends_with("\\msedge.exe"));
        if order.len() < 2 || status::alt_tab_lists_more_than_windows(edge_open) {
            return Ok(());
        }
        // Opened from the desktop or another unlisted window, the switcher
        // starts on the first window rather than the second.
        let from_listed = order.first() == Some(&LAST_FRONT.load(Ordering::Relaxed));
        let index = match (shift, from_listed) {
            (true, _) => order.len() - 1,
            (false, true) => 1,
            (false, false) => 0,
        };
        self.follow = Some(SwitcherFollow {
            order,
            index,
            // The Tab that opened the switcher is still down: not a new press.
            tab_down: true,
        });
        self.point_at_selection()
    }

    /// Moves the selection with each Tab press. Arrow keys can change it in
    /// ways that cannot be followed: the highlight then goes away rather
    /// than point at the wrong app.
    fn follow_selection(&mut self) -> Result<()> {
        let Some(follow) = &mut self.follow else {
            return Ok(());
        };
        let down = |key: VIRTUAL_KEY| {
            // SAFETY: Read-only keyboard state query.
            unsafe { GetAsyncKeyState(i32::from(key.0)) < 0 }
        };
        // Only these move the selection in ways that cannot be followed. A
        // click on an item switches to it and closes the switcher; a click
        // anywhere else, or moving the pointer, leaves the selection alone.
        let lost = [VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END]
            .into_iter()
            .any(down);
        if lost {
            return self.stop_following();
        }
        // A window closed from the switcher (its "x", or Delete) leaves the
        // list, and the switcher keeps the selection on the same place.
        let before = follow.order.len();
        let index = follow.index;
        let alive: Vec<bool> = follow
            .order
            .iter()
            .map(|&hwnd| {
                let window = HWND(hwnd as *mut _);
                // SAFETY: Read-only queries; a closed window simply fails them.
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(window)).as_bool()
                        && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(window)
                            .as_bool()
                }
            })
            .collect();
        let mut position = 0;
        follow.order.retain(|_| {
            position += 1;
            alive[position - 1]
        });
        let closed = follow.order.len() != before;
        let Some(selected) = selection_after_closing(index, &alive) else {
            return self.stop_following();
        };
        follow.index = selected;
        let tab = down(VK_TAB);
        let pressed = tab && !follow.tab_down;
        follow.tab_down = tab;
        if !pressed {
            return if closed {
                self.point_at_selection()
            } else {
                Ok(())
            };
        }
        let count = follow.order.len();
        follow.index = if down(VK_SHIFT) {
            (follow.index + count - 1) % count
        } else {
            (follow.index + 1) % count
        };
        self.point_at_selection()
    }

    /// Magnifies the dock icon of the selected window, as if the pointer
    /// rested on it, and shows its name.
    fn point_at_selection(&mut self) -> Result<()> {
        let Some(follow) = &self.follow else {
            return Ok(());
        };
        let selected = follow.order[follow.index];
        let window_entry = window_id(selected);
        let app = self
            .windows
            .iter()
            .find(|window| window.hwnd == selected)
            .map(|window| window.app_id.clone());
        let index = self
            .entries
            .iter()
            .position(|entry| entry.id.as_deref() == Some(window_entry.as_str()))
            .or_else(|| {
                let app = app?;
                self.entries
                    .iter()
                    .position(|entry| entry.role == Role::App && entry.id.as_ref() == Some(&app))
            });
        let (Some(index), Some(stage)) = (index, &self.stage) else {
            return self.stop_following();
        };
        let Some(slot) = stage.layout.slots.get(index) else {
            return self.stop_following();
        };
        if self.hovering {
            return Ok(());
        }
        self.cursor = slot.rect.x + slot.rect.width / 2.0;
        self.pointed = true;
        self.amount.target = 1.0;
        self.last_frame = Instant::now();
        self.render()
    }

    fn stop_following(&mut self) -> Result<()> {
        self.follow = None;
        if !self.pointed {
            return Ok(());
        }
        self.pointed = false;
        if !self.hovering {
            self.amount.target = 0.0;
            self.last_frame = Instant::now();
        }
        self.render()
    }

    /// Aims the update timer at the next look: a day after the last one,
    /// which survives restarts, and never sooner than two minutes after the
    /// dock starts. So the dock wakes for it once a day, not on a schedule.
    fn schedule_update(&self) {
        // SAFETY: Timers on our own window; setting one again replaces it.
        unsafe {
            if !self.config.check_updates || !self.config.auto_update {
                let _ = KillTimer(Some(self.input), UPDATE_TIMER);
                return;
            }
            // Also counted from the last try in this session: if the date
            // could not be saved, the registry would call it due again at
            // once, and the dock would start one update after another.
            let since_try = self
                .update_tried
                .map_or(std::time::Duration::ZERO, |tried| {
                    UPDATE_EVERY.saturating_sub(tried.elapsed())
                });
            let wait = muelle_shell::updates::due_in(UPDATE_EVERY)
                .max(UPDATE_AFTER_START.saturating_sub(self.launched.elapsed()))
                .max(since_try);
            SetTimer(Some(self.input), UPDATE_TIMER, millis(wait), None);
        }
    }

    /// Starts the background update: Settings without a window, which does
    /// the network part and exits when there is nothing to install. The
    /// dock itself never touches the network.
    fn update_now(&mut self) {
        // SAFETY: Our own timer.
        unsafe {
            let _ = KillTimer(Some(self.input), UPDATE_TIMER);
        }
        if !self.config.check_updates || !self.config.auto_update {
            return;
        }
        // Installing restarts the dock: not in the middle of a game.
        if self.fullscreen {
            // SAFETY: Our own timer.
            unsafe { SetTimer(Some(self.input), UPDATE_TIMER, millis(UPDATE_RETRY), None) };
            return;
        }
        // Recorded first: whatever happens, the next look is tomorrow.
        muelle_shell::updates::mark_checked();
        self.update_tried = Some(Instant::now());
        self.schedule_update();
        let settings = env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name("winova-settings.exe"))
            .filter(|path| path.exists());
        if let Some(settings) = settings
            && let Err(error) = std::process::Command::new(settings).arg("--update").spawn()
        {
            eprintln!("muelle: actualización: {error}");
        }
    }

    fn hide_if_unused(&mut self) -> Result<()> {
        if !self.config.auto_hide
            || self.hovering
            || self.drag.is_some()
            || self.switching
            || self.preview.is_some()
        {
            return Ok(());
        }
        self.slide.target = 1.0;
        self.last_frame = Instant::now();
        self.place_windows()
    }

    /// Only running or pinned apps can be dragged; the Explorer, Start,
    /// recent apps, Downloads, and the recycle bin stay in place.
    fn is_draggable(&self, entry: &Entry) -> bool {
        entry.role == Role::App
            && entry.id.as_ref().is_some_and(|id| {
                *id != explorer_id() && (self.roster.is_pinned(id) || self.roster.is_running(id))
            })
    }

    fn on_press(&mut self) -> Result<()> {
        // The dock is `WS_EX_NOACTIVATE`, so pressing it leaves the search
        // panel's activation alone; close it here.
        crate::search_panel::hide();
        self.close_preview();
        let Some(entry) = self.hovered.and_then(|index| self.entries.get(index)) else {
            return Ok(());
        };
        if !self.is_draggable(entry) {
            return Ok(());
        }
        let mut at = POINT::default();
        // SAFETY: `at` lives for the call; capture keeps mouse input while dragging
        // outside the input window.
        unsafe {
            GetCursorPos(&mut at)?;
            SetCapture(self.input);
        }
        self.press = entry.id.clone().map(|id| Press { id, at });
        Ok(())
    }

    /// Starts a drag once the cursor moves past the system drag threshold.
    /// Returns `true` while a drag is in progress.
    fn update_drag(&mut self, point: POINT) -> bool {
        if self.drag.is_none()
            && let Some(press) = &self.press
        {
            // SAFETY: Read-only query.
            let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(1);
            if (point.x - press.at.x).abs() > threshold || (point.y - press.at.y).abs() > threshold
            {
                self.drag = Some(Dragging {
                    id: press.id.clone(),
                    point,
                    removing: false,
                    pin_on_drop: false,
                    before: None,
                });
            }
        }
        self.drag.is_some()
    }

    /// Moves the icon and records its intended order without rebuilding the dock.
    fn drag_to(&mut self, point: POINT) -> Result<()> {
        let (Some(stage), Some(drag)) = (&self.stage, &mut self.drag) else {
            return Ok(());
        };
        drag.point = point;
        let id = drag.id.clone();
        let pinned = self.roster.is_pinned(&id);
        let top = stage.dock_origin.y as f32
            - stage.icon * (stage.magnifier.max_scale - 1.0 + REMOVE_DISTANCE);
        drag.removing = pinned && (point.y as f32) < top;
        if drag.removing {
            drag.pin_on_drop = false;
            drag.before = None;
            return Ok(());
        }

        let state = magnify(
            &stage.layout,
            self.cursor,
            self.amount.value,
            &stage.magnifier,
        );
        let explorer = explorer_id();
        let mut before: Option<String> = None;
        let mut pinned_end = f32::MIN;
        for (entry, rect) in self.entries.iter().zip(&state.rects) {
            let Some(other) = entry.id.as_ref() else {
                continue;
            };
            if entry.role != Role::App
                || *other == id
                || *other == explorer
                || !self.roster.is_pinned(other)
            {
                continue;
            }
            pinned_end = rect.x + rect.width;
            if before.is_none() && rect.x + rect.width / 2.0 > self.cursor {
                before = Some(other.clone());
            }
        }
        // An unpinned app is pinned only when dropped among the pinned ones.
        if !pinned && before.is_none() && self.cursor > pinned_end + stage.gap {
            drag.pin_on_drop = false;
            drag.before = None;
            return Ok(());
        }
        drag.pin_on_drop = true;
        drag.before = before;
        Ok(())
    }

    /// Commits one pin/order change after the pointer is released.
    fn commit_drag(&mut self, drag: &Dragging) -> bool {
        if drag.removing {
            if self.roster.is_pinned(&drag.id) {
                self.roster.unpin(&drag.id);
                return true;
            }
            return false;
        }
        if !drag.pin_on_drop {
            return false;
        }
        let current = self
            .roster
            .pinned()
            .iter()
            .position(|pinned| pinned == &drag.id)
            .map(|index| self.roster.pinned().get(index + 1).cloned());
        if current == Some(drag.before.clone()) {
            return false;
        }
        self.roster.pin_before(&drag.id, drag.before.as_deref());
        true
    }

    /// Hover driven by a drag from another app: OLE takes the mouse, so the
    /// dock gets no WM_MOUSEMOVE meanwhile.
    fn hover_at(&mut self, x: i32) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        self.cursor = (x - stage.dock_origin.x) as f32;
        if !self.hovering {
            self.hovering = true;
            self.amount.target = 1.0;
            self.slide.target = 0.0;
            self.last_frame = Instant::now();
            self.arm_hover_watch();
            self.place_windows()?;
        }
        self.render()
    }

    fn drop_action(&self) -> DropAction {
        let Some(stage) = &self.stage else {
            return DropAction::Nothing;
        };
        let state = magnify(
            &stage.layout,
            self.cursor,
            self.amount.value,
            &stage.magnifier,
        );
        let target = state
            .icon_at(&stage.layout, self.cursor, stage.gap)
            .and_then(|index| self.entries.get(index));
        let Some(entry) = target else {
            return self.pin_action(&state);
        };
        let Some(id) = entry.id.clone() else {
            return DropAction::Nothing;
        };
        match entry.role {
            // Releasing a file on any `.exe` Dock app opens the file with that
            // app; hovering over a running app for `SPRING_DELAY_MS` (600 ms)
            // brings its window to the front via `spring_open` so the user can
            // drop straight into the app window itself.
            Role::App if id.to_ascii_lowercase().ends_with(".exe") => DropAction::OpenWith(id),
            Role::App if !self.windows_of(&id).is_empty() => DropAction::Focus(id),
            Role::Start
                if self.incoming.iter().any(|f| {
                    let lower = f.to_ascii_lowercase();
                    lower.ends_with(".exe")
                        || lower.ends_with(".lnk")
                        || lower.ends_with(".bat")
                        || lower.ends_with(".cmd")
                        || lower.ends_with(".url")
                }) =>
            {
                DropAction::AddToLaunchpad
            }
            Role::Trash => DropAction::Recycle,
            Role::Folder => DropAction::Transfer {
                copy: !self
                    .incoming
                    .iter()
                    .all(|file| files::same_volume(file, &id)),
                folder: id,
            },
            Role::App | Role::Start | Role::Window | Role::FileManager => DropAction::Nothing,
        }
    }

    /// A single app or shortcut dropped between icons is pinned there.
    fn pin_action(&self, state: &muelle_core::magnify::Magnified) -> DropAction {
        let [file] = self.incoming.as_slice() else {
            return DropAction::Nothing;
        };
        let lower = file.to_lowercase();
        let target = if lower.ends_with(".lnk") {
            link_target(std::path::Path::new(file))
        } else {
            Some(file.clone())
        };
        let Some(id) = target
            .map(|target| normalize_id(&target))
            .filter(|id| id.ends_with(".exe"))
        else {
            return DropAction::Nothing;
        };
        let explorer = explorer_id();
        let before = self
            .entries
            .iter()
            .zip(&state.rects)
            .find(|(entry, rect)| {
                entry.role == Role::App
                    && entry.id.as_ref().is_some_and(|other| {
                        *other != explorer && *other != id && self.roster.is_pinned(other)
                    })
                    && rect.x + rect.width / 2.0 > self.cursor
            })
            .and_then(|(entry, _)| entry.id.clone());
        DropAction::Pin { id, before }
    }

    fn on_drag_enter(&mut self, incoming: Vec<String>, x: i32) -> Result<DROPEFFECT> {
        self.close_preview();
        self.incoming = incoming;
        self.drag_over = true;
        self.on_drag_over(x)
    }

    fn on_drag_over(&mut self, x: i32) -> Result<DROPEFFECT> {
        self.hover_at(x)?;
        self.aim_spring();
        let action = self.drop_action();
        self.set_drop_hint(&action);
        Ok(action.effect())
    }

    /// The pill above the icon under the pointer, saying what letting go does.
    fn set_drop_hint(&mut self, action: &DropAction) {
        let (text, name) = match action {
            DropAction::Focus(id) => (text().drop_switch, self.entry_name(id)),
            DropAction::OpenWith(id) => (text().drop_open_with, self.entry_name(id)),
            DropAction::AddToLaunchpad => ("添加到启动台", String::new()),
            DropAction::Recycle => (text().drop_recycle, String::new()),
            DropAction::Transfer { folder, copy } => (
                if *copy { text().drop_copy_to } else { text().drop_move_to },
                self.entry_name(folder),
            ),
            DropAction::Pin { .. } => (text().drop_pin, String::new()),
            DropAction::Nothing => {
                self.drop_hint = None;
                return;
            }
        };
        let line = format!("{text}{name}");
        if self.drop_hint.as_ref().is_some_and(|(current, _)| *current == line) {
            return;
        }
        // A hair smaller than the icon labels: it is an aside, not a name.
        self.drop_hint = self
            .gfx
            .label_brush(&line, self.stage.as_ref().map_or(1.0, |stage| stage.scale) * 0.92, !self.config.dark)
            .ok()
            .map(|brush| (line, brush));
    }

    /// The name a person knows an entry by: the one the icon cache picked, or
    /// the same fallback the bar uses when there is no icon yet.
    fn entry_name(&self, id: &str) -> String {
        self.names
            .get(id)
            .cloned()
            .unwrap_or_else(|| crate::assets::fallback_name(id))
    }

    fn on_drag_leave(&mut self) -> Result<()> {
        self.incoming.clear();
        self.drop_hint = None;
        self.end_drag_over();
        self.on_mouse_leave()
    }

    fn end_drag_over(&mut self) {
        self.drag_over = false;
        if self.spring.take().is_some() {
            // SAFETY: Our own timer on our own window.
            unsafe {
                let _ = KillTimer(Some(self.input), SPRING_TIMER);
            }
        }
    }

    /// The entry under a drag that can spring open: an app with windows, or
    /// a minimized window's thumbnail.
    fn spring_target(&self) -> Option<String> {
        let entry = self.hovered.and_then(|index| self.entries.get(index))?;
        let id = entry.id.clone()?;
        match entry.role {
            Role::App if !self.windows_of(&id).is_empty() => Some(id),
            Role::Window => Some(id),
            _ => None,
        }
    }

    /// Starts the spring delay when the drag moves onto another entry; the
    /// delay restarts on each new entry, so sweeping across the dock opens
    /// nothing.
    fn aim_spring(&mut self) {
        let target = self.spring_target();
        if target == self.spring {
            return;
        }
        // SAFETY: Our own timer on our own window; setting it again restarts it.
        unsafe {
            if target.is_some() {
                SetTimer(Some(self.input), SPRING_TIMER, SPRING_DELAY_MS, None);
            } else {
                let _ = KillTimer(Some(self.input), SPRING_TIMER);
            }
        }
        self.spring = target;
    }

    /// The drag rested on an app: bring its windows to the front, under the
    /// pointer, so the drop lands in the app.
    fn spring_open(&mut self) -> Result<Option<Outside>> {
        // SAFETY: Our own timer on our own window.
        unsafe {
            let _ = KillTimer(Some(self.input), SPRING_TIMER);
        }
        if !self.drag_over || self.spring_target() != self.spring {
            return Ok(None);
        }
        let Some(id) = self.spring.clone() else {
            return Ok(None);
        };
        let windows = match self.hovered.and_then(|index| self.entries.get(index)) {
            Some(entry) if entry.role == Role::Window => window_of(&id).into_iter().collect(),
            _ => self.windows_of(&id),
        };
        if windows.is_empty() || windows.contains(&tracker::foreground_window()) {
            return Ok(None);
        }
        Ok(self.activating(windows))
    }

    fn on_drop(&mut self, x: i32) -> Result<DROPEFFECT> {
        self.drop_hint = None;
        self.end_drag_over();
        self.hover_at(x)?;
        let action = self.drop_action();
        let effect = action.effect();
        let files = std::mem::take(&mut self.incoming);
        self.pending_drop = match action {
            DropAction::Nothing => None,
            DropAction::OpenWith(app) => {
                self.start_bounce(app.clone(), None);
                Some(Outside::OpenWith(app, files))
            }
            DropAction::AddToLaunchpad => {
                for f in files {
                    let _ = crate::launchpad::add_app_from_path(std::path::Path::new(&f));
                }
                None
            }
            DropAction::Focus(app) => {
                // The files are deliberately not opened: the drop is a request
                // to see the window, and guessing which document inside it the
                // user meant would be worse than showing the window and letting
                // them drop it there again.
                self.start_bounce(app.clone(), None);
                self.activating(self.windows_of(&app))
            }
            DropAction::Recycle => Some(Outside::Recycle(files)),
            DropAction::Transfer { folder, copy } => Some(Outside::Transfer {
                folder,
                files,
                copy,
            }),
            DropAction::Pin { id, before } => {
                self.roster.pin_before(&id, before.as_deref());
                save_settings(&self.roster, &self.config);
                self.refresh()?;
                None
            }
        };
        if self.pending_drop.is_some() {
            // SAFETY: Posting a message to our own window.
            unsafe {
                let _ = PostMessageW(Some(self.input), DROP_RUN, WPARAM(0), LPARAM(0));
            }
        }
        // The mouse is still over the dock; the next WM_MOUSEMOVE starts a
        // tracked hover again.
        self.on_mouse_leave()?;
        Ok(effect)
    }

    fn on_release(&mut self) -> Result<Option<Outside>> {
        self.press = None;
        // Apply the latest pointer position before committing the order.
        if let Some(point) = self.drag.as_ref().map(|drag| drag.point) {
            self.drag_to(point)?;
        }
        let Some(drag) = self.drag.take() else {
            // SAFETY: Releasing capture we may not hold is harmless.
            unsafe {
                let _ = ReleaseCapture();
            }
            // Dispatch the click first while `self.hovered` still reflects the
            // pressed tile, then re-arm leave tracking (`SetCapture` cancelled
            // `TrackMouseEvent`) or collapse immediately if the pointer already
            // left the hover zone.
            let result = self.on_click()?;
            if !self.fullscreen {
                let mut point = POINT::default();
                if unsafe { GetCursorPos(&mut point) }.is_ok() {
                    self.leave_if_outside(point)?;
                }
                if self.hovering {
                    let _ = self.track_leave();
                    self.arm_hover_watch();
                }
            }
            return Ok(result);
        };
        // SAFETY: Same as above.
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.commit_drag(&drag) {
            save_settings(&self.roster, &self.config);
            self.refresh()?;
        } else {
            self.render()?;
        }
        self.leave_if_outside(drag.point)?;
        if self.hovering {
            let _ = self.track_leave();
            self.arm_hover_watch();
        }
        Ok(None)
    }

    /// Capture can be lost mid-drag (Alt+Tab, a system dialog): keep the order
    /// reached so far.
    fn cancel_drag(&mut self) -> Result<()> {
        self.press = None;
        let Some(drag) = self.drag.take() else {
            // Capture was lost before crossing the drag threshold; `SetCapture`
            // already cancelled `TrackMouseEvent`, so re-check cursor position.
            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) }.is_ok() {
                self.leave_if_outside(point)?;
            }
            if self.hovering {
                let _ = self.track_leave();
                self.arm_hover_watch();
            }
            return Ok(());
        };
        if self.commit_drag(&drag) {
            save_settings(&self.roster, &self.config);
            self.refresh()?;
        }
        self.leave_if_outside(drag.point)?;
        if self.hovering {
            let _ = self.track_leave();
            self.arm_hover_watch();
        }
        self.render()
    }

    fn leave_if_outside(&mut self, point: POINT) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let zone = stage.hover_zone;
        let inside = point.x >= zone.left
            && point.x < zone.right
            && point.y >= zone.top
            && point.y < zone.bottom;
        if inside {
            Ok(())
        } else {
            self.on_mouse_leave()
        }
    }

    fn windows_of(&self, id: &str) -> Vec<isize> {
        self.windows
            .iter()
            .filter(|window| window.app_id == id)
            .map(|window| window.hwnd)
            .collect()
    }

    /// On icon click, launches a closed app or brings its windows to the
    /// foreground. Clicking the app that is already in front minimizes it, as
    /// the Windows taskbar does; the next click brings it back.
    fn on_click(&mut self) -> Result<Option<Outside>> {
        // The click is the user's answer: whatever preview was open goes, and
        // this icon stays quiet while the pointer rests on it, so the window
        // that is about to open is not covered by its own cards a moment later.
        self.preview_hushed = self.hovered;
        self.close_preview();
        let Some(entry) = self.hovered.and_then(|index| self.entries.get(index)) else {
            return Ok(None);
        };
        let (Some(id), role) = (entry.id.clone(), entry.role) else {
            return Ok(None);
        };
        let windows = self.windows_of(&id);

        // As on the Windows taskbar: Shift+click opens another window of the
        // app, Ctrl+Shift+click opens it as administrator.
        if role == Role::App {
            // SAFETY: Read-only keyboard state queries.
            let (shift, ctrl) = unsafe {
                (
                    GetKeyState(i32::from(VK_SHIFT.0)) < 0,
                    GetKeyState(i32::from(VK_CONTROL.0)) < 0,
                )
            };
            if shift {
                self.start_bounce(id.clone(), None);
                return Ok(Some(if ctrl {
                    Outside::OpenAsAdmin(id)
                } else {
                    Outside::Open(id)
                }));
            }
        }

        Ok(match role {
            Role::App if windows.is_empty() => {
                self.start_bounce(id.clone(), None);
                Some(Outside::Open(id))
            }
            Role::App if windows.contains(&tracker::foreground_window()) => {
                Some(Outside::Minimize(windows))
            }
            Role::App => self.activating(windows),
            Role::Start => Some(Outside::OpenStart),
            Role::Window => window_of(&id).and_then(|hwnd| self.activating(vec![hwnd])),
            Role::FileManager => {
                if windows.is_empty() {
                    Some(Outside::OpenFileManager)
                } else if windows.contains(&tracker::foreground_window()) {
                    Some(Outside::Minimize(windows))
                } else {
                    self.activating(windows)
                }
            }
            Role::Folder | Role::Trash => Some(Outside::Open(id)),
        })
    }

    /// Middle click on an app opens another window of it, as on the Windows
    /// taskbar.
    fn on_middle_click(&mut self) -> Result<Option<Outside>> {
        self.close_preview();
        let Some(entry) = self.hovered.and_then(|index| self.entries.get(index)) else {
            return Ok(None);
        };
        let (Some(id), Role::App) = (entry.id.clone(), entry.role) else {
            return Ok(None);
        };
        self.start_bounce(id.clone(), None);
        Ok(Some(Outside::Open(id)))
    }

    /// Right-click prepares the menu for the item under the cursor, or the dock
    /// menu when over empty space or a divider.
    fn on_right_click(&mut self) -> Result<Option<Outside>> {
        self.close_preview();
        let Some(stage) = &self.stage else {
            return Ok(None);
        };
        let state = magnify(
            &stage.layout,
            self.cursor,
            self.amount.value,
            &stage.magnifier,
        );
        let target_entry = self.hovered.and_then(|index| {
            let entry = self.entries.get(index)?;
            Some((entry.id.clone()?, entry.role, *state.rects.get(index)?))
        });
        let gap = (stage.gap / 2.0).round() as i32;

        let (target, items, anchor) = match target_entry {
            Some((id, role, rect)) => {
                let windows = self.windows_of(&id);
                let anchor = POINT {
                    x: stage.dock_origin.x + (rect.x + rect.width / 2.0).round() as i32,
                    y: stage.dock_origin.y + rect.y.round() as i32 - gap,
                };
                let items = self.entry_menu(&id, role, &windows);
                (MenuTarget::Entry { id, role, windows }, items, anchor)
            }
            None => {
                let anchor = POINT {
                    x: stage.dock_origin.x + self.cursor.round() as i32,
                    y: stage.dock_origin.y - gap,
                };
                let hiding = if self.config.auto_hide {
                    text().turn_hiding_off
                } else {
                    text().turn_hiding_on
                };
                let items = vec![
                    MenuItem::action(CMD_TOGGLE_HIDING, hiding),
                    MenuItem::action(CMD_SHOW_DESKTOP, text().show_desktop),
                    MenuItem::Separator,
                    MenuItem::action(CMD_TASK_MANAGER, text().task_manager),
                    MenuItem::action(CMD_TASKBAR_SETTINGS, text().taskbar_settings),
                    MenuItem::Separator,
                    MenuItem::action(CMD_IMPORT_PINS, text().import_pins),
                    MenuItem::action(CMD_SETTINGS, text().settings),
                    MenuItem::Separator,
                    MenuItem::action(CMD_QUIT_DOCK, text().quit_dock),
                ];
                (MenuTarget::Dock, items, anchor)
            }
        };

        // Hide the label while the menu is open, as in macOS — and only the
        // label. The pointer is still on the tile and the 16 ms hover poll
        // keeps saying so, so dropping the magnifier here does not even hold:
        // the region snaps back to the bar for the frame that still paints the
        // lifted icons (heads cut off), and the next poll lifts them again.
        // Leaving the magnifier alone keeps "what this frame paints" and "what
        // this frame may paint" in agreement, and the label is the only thing
        // the menu would actually cover.
        self.menu_hush = true;
        self.render()?;
        Ok(Some(Outside::Menu(MenuRequest {
            gfx: self.gfx.clone(),
            target,
            items,
            anchor,
            dark: self.config.dark,
        })))
    }

    fn entry_menu(&mut self, id: &str, role: Role, windows: &[isize]) -> Vec<MenuItem> {
        let is_file = !id.starts_with("shell:") && !id.starts_with("::");
        let t = text();
        let mut items = Vec::new();
        match role {
            Role::App => {
                for (index, &hwnd) in windows.iter().take(MENU_WINDOWS).enumerate() {
                    let title = tracker::title(hwnd);
                    if !title.is_empty() {
                        items.push(MenuItem::action(
                            CMD_WINDOW + index as u32,
                            shorten(&title, MENU_TITLE_CHARS).replace('&', "&&"),
                        ));
                    }
                }
                if !items.is_empty() {
                    items.push(MenuItem::Separator);
                }
                let open = if windows.is_empty() {
                    t.open
                } else {
                    t.new_window
                };
                items.push(MenuItem::action(CMD_OPEN, open));
                if id != explorer_id() {
                    items.push(MenuItem::Action {
                        command: CMD_TOGGLE_PIN,
                        label: t.keep_in_dock.into(),
                        checked: self.roster.is_pinned(id),
                        enabled: true,
                        icon: None,
                    });
                }
                if self.config.icon_backplate && id != explorer_id() && id != crate::file_manager::DOCK_ID {
                    let key = id.trim().to_ascii_lowercase();
                    let current = self.config.icon_plate_overrides.get(&key).copied();
                    items.push(MenuItem::Submenu {
                        label: t.icon_style.into(),
                        items: vec![
                            MenuItem::Action {
                                command: CMD_ICON_PLATE_AUTO,
                                label: t.icon_style_auto.into(),
                                checked: current.is_none(),
                                enabled: true,
                                icon: None,
                            },
                            MenuItem::Action {
                                command: CMD_ICON_PLATE_ON,
                                label: t.icon_backplate.into(),
                                checked: current == Some(muelle_config::IconPlateOverride::On),
                                enabled: true,
                                icon: None,
                            },
                            MenuItem::Action {
                                command: CMD_ICON_PLATE_MASK,
                                label: t.icon_style_mask.into(),
                                checked: current == Some(muelle_config::IconPlateOverride::Mask),
                                enabled: true,
                                icon: None,
                            },
                            MenuItem::Action {
                                command: CMD_ICON_PLATE_OFF,
                                label: t.icon_style_off.into(),
                                checked: current == Some(muelle_config::IconPlateOverride::Off),
                                enabled: true,
                                icon: None,
                            },
                        ],
                        enabled: true,
                        icon: None,
                    });
                }
                if is_file {
                    items.push(MenuItem::action(CMD_RUN_AS_ADMIN, t.run_as_admin));
                    items.push(MenuItem::action(CMD_REVEAL, t.show_in_explorer));
                }
                if !windows.is_empty() {
                    items.push(MenuItem::Separator);
                    items.push(MenuItem::action(CMD_QUIT_APP, t.quit_app));
                }
            }
            Role::Start => {
                items.push(MenuItem::action(CMD_OPEN, t.open));
                items.push(MenuItem::Separator);
                items.push(MenuItem::action(
                    CMD_LAUNCHPAD_ADD_APP,
                    "添加应用到启动台…",
                ));
            }
            Role::FileManager => items.push(MenuItem::action(CMD_OPEN, t.open)),
            Role::Window => {
                items.push(MenuItem::action(CMD_OPEN, t.open));
                items.push(MenuItem::Separator);
                items.push(MenuItem::action(CMD_CLOSE_WINDOW, t.close_window));
            }
            Role::Folder => {
                items.push(MenuItem::action(CMD_OPEN, t.open));
                items.push(MenuItem::action(CMD_REVEAL, t.show_in_explorer));
            }
            Role::Trash => {
                items.push(MenuItem::action(CMD_OPEN, t.open));
                items.push(MenuItem::Separator);
                items.push(MenuItem::Action {
                    command: CMD_EMPTY_BIN,
                    label: t.empty_bin.into(),
                    checked: false,
                    enabled: self.bin_tier > 0,
                    icon: None,
                });
            }
        }
        items
    }

    /// The menu behind the name at the left end of the bar.
    ///
    /// Two shapes, as designed (docs/design/menubar-control-center-v1.html):
    /// on the desktop it is Winova's own menu; with an app in front it is that
    /// app's, reusing the same rows as its dock tile so the two can never
    /// disagree, with the power group folded into a submenu.
    fn open_app_menu(&mut self) -> Result<Option<Outside>> {
        let front = tracker::foreground_window();
        // The desktop has the foreground when there is no app, when Explorer's
        // desktop or our own desktop layer holds it, and after a minimize.
        let on_desktop = front == 0
            || shell_window(front)
            || tracker::is_desktop(HWND(front as *mut core::ffi::c_void));
        let t = text();
        let mut items = Vec::new();
        let target = if on_desktop {
            items.push(MenuItem::action(CMD_ABOUT, t.about));
            items.push(MenuItem::action(CMD_SETTINGS, t.settings));
            items.push(MenuItem::Separator);
            items.push(MenuItem::action(CMD_POWER_SLEEP, t.power_sleep));
            items.push(MenuItem::action(CMD_POWER_RESTART, t.power_restart));
            items.push(MenuItem::action(CMD_POWER_SHUTDOWN, t.power_shutdown));
            items.push(MenuItem::Separator);
            items.push(MenuItem::action(CMD_TASK_MANAGER, t.task_manager));
            items.push(MenuItem::action(CMD_POWER_LOCK, t.lock_screen));
            MenuTarget::Dock
        } else {
            let id = self
                .windows
                .iter()
                .find(|window| window.hwnd == front)
                .map_or_else(explorer_id, |window| window.app_id.clone());
            let name = self.names.get(&id).map_or("", String::as_str).to_owned();
            let windows = self.windows_of(&id);
            let is_file = !id.starts_with("shell:") && !id.starts_with("::");
            items.push(MenuItem::action(CMD_APP_OPEN, t.open));
            if is_file {
                items.push(MenuItem::action(CMD_APP_REVEAL, t.show_in_explorer));
            }
            items.push(MenuItem::Separator);
            if id != explorer_id() {
                items.push(MenuItem::Action {
                    command: CMD_APP_PIN,
                    label: t.keep_in_dock.into(),
                    checked: self.roster.is_pinned(&id),
                    enabled: true,
                    icon: None,
                });
            }
            items.push(MenuItem::action(
                CMD_APP_QUIT,
                format!("{} {name}", t.quit_app),
            ));
            items.push(MenuItem::Separator);
            items.push(MenuItem::submenu(
                t.power,
                vec![
                    MenuItem::action(CMD_POWER_SLEEP, t.power_sleep),
                    MenuItem::action(CMD_POWER_RESTART, t.power_restart),
                    MenuItem::action(CMD_POWER_SHUTDOWN, t.power_shutdown),
                ],
            ));
            items.push(MenuItem::action(CMD_POWER_LOCK, t.lock_screen));
            MenuTarget::Entry {
                id,
                role: Role::App,
                windows,
            }
        };
        let anchor = POINT {
            x: APP_MENU_ANCHOR.0.load(Ordering::Relaxed),
            y: APP_MENU_ANCHOR.1.load(Ordering::Relaxed),
        };
        // The choice arrives later, as a message; the target waits here.
        PENDING_MENU.with(|slot| *slot.borrow_mut() = Some(target));
        if let Err(error) = menu::open(
            &self.gfx,
            main_window(),
            &items,
            anchor,
            menu::Place::Below,
            self.config.dark,
            menu::Kind::AppMenu,
        ) {
            eprintln!("muelle: menú de la barra: {error:#}");
            PENDING_MENU.with(|slot| slot.borrow_mut().take());
        }
        Ok(None)
    }

    /// Applies a row of the system menu: the power verbs are the menu's own,
    /// everything else is the row the app's dock tile would have run.
    fn on_app_menu_command(
        &mut self,
        command: u32,
        target: Option<MenuTarget>,
    ) -> Result<Option<Outside>> {
        match command {
            // The settings app shows the version and the update state, which is
            // what "About" is for; the dedicated panel can come later.
            CMD_ABOUT => return Ok(Some(Outside::OpenSettings)),
            CMD_POWER_SLEEP => {
                spawn_power(muelle_shell::search::Action::Sleep);
                return Ok(None);
            }
            CMD_POWER_RESTART => {
                spawn_power(muelle_shell::search::Action::Restart);
                return Ok(None);
            }
            CMD_POWER_SHUTDOWN => {
                spawn_power(muelle_shell::search::Action::Shutdown);
                return Ok(None);
            }
            CMD_POWER_LOCK => {
                spawn_power(muelle_shell::search::Action::Lock);
                return Ok(None);
            }
            _ => {}
        }
        // The app rows map back onto the dock's own commands, so the two
        // menus keep running the same code.
        let command = match command {
            CMD_APP_OPEN => CMD_OPEN,
            CMD_APP_REVEAL => CMD_REVEAL,
            CMD_APP_PIN => CMD_TOGGLE_PIN,
            CMD_APP_QUIT => CMD_QUIT_APP,
            other => other,
        };
        match target {
            Some(target) => self.on_command(target, command),
            None => Ok(None),
        }
    }

    fn on_command(&mut self, target: MenuTarget, command: u32) -> Result<Option<Outside>> {
        let MenuTarget::Entry { id, role, windows } = target else {
            return match command {
                CMD_QUIT_DOCK => Ok(Some(Outside::QuitDock)),
                CMD_TOGGLE_HIDING => self.toggle_hiding().map(|()| None),
                CMD_IMPORT_PINS => self.import_taskbar_pins().map(|()| None),
                CMD_SHOW_DESKTOP => Ok(Some(Outside::ShowDesktop)),
                CMD_TASK_MANAGER => Ok(Some(Outside::Open("taskmgr.exe".into()))),
                CMD_TASKBAR_SETTINGS => Ok(Some(Outside::Open("ms-settings:taskbar".into()))),
                CMD_SETTINGS => Ok(Some(Outside::OpenSettings)),
                _ => Ok(None),
            };
        };
        Ok(match command {
            CMD_OPEN if role == Role::Start => Some(Outside::OpenStart),
            CMD_LAUNCHPAD_ADD_APP if role == Role::Start => {
                crate::launchpad::pick_and_add_app();
                None
            }
            CMD_OPEN if role == Role::FileManager => Some(Outside::OpenFileManager),
            CMD_OPEN if role == Role::Window => {
                window_of(&id).and_then(|hwnd| self.activating(vec![hwnd]))
            }
            CMD_CLOSE_WINDOW => {
                launcher::close(&window_of(&id).into_iter().collect::<Vec<_>>());
                None
            }
            CMD_OPEN => {
                if role == Role::App {
                    self.start_bounce(id.clone(), None);
                }
                Some(Outside::Open(id))
            }
            CMD_TOGGLE_PIN => {
                // Unpinning here also unpins on the Windows taskbar, as there is
                // only one taskbar for the user. Pinning cannot go the other way.
                let on_taskbar = self
                    .config
                    .taskbar_pins
                    .as_ref()
                    .is_some_and(|pins| pins.contains(&id));
                let unpinning = self.roster.is_pinned(&id);
                if unpinning {
                    self.roster.unpin(&id);
                } else {
                    self.roster.pin(&id);
                }
                save_settings(&self.roster, &self.config);
                self.refresh()?;
                (unpinning && on_taskbar).then_some(Outside::UnpinFromTaskbar(id))
            }
            CMD_ICON_PLATE_AUTO
            | CMD_ICON_PLATE_ON
            | CMD_ICON_PLATE_MASK
            | CMD_ICON_PLATE_OFF => {
                let key = id.trim().to_ascii_lowercase();
                let next = match command {
                    CMD_ICON_PLATE_ON => Some(muelle_config::IconPlateOverride::On),
                    CMD_ICON_PLATE_MASK => Some(muelle_config::IconPlateOverride::Mask),
                    CMD_ICON_PLATE_OFF => Some(muelle_config::IconPlateOverride::Off),
                    _ => None,
                };
                match next {
                    Some(mode) => {
                        self.config.icon_plate_overrides.insert(key, mode);
                    }
                    None => {
                        self.config.icon_plate_overrides.remove(&key);
                    }
                }
                crate::gfx::set_icon_plate_policy(
                    self.config.icon_backplate,
                    &self.config.icon_plate_overrides,
                );
                save_settings(&self.roster, &self.config);
                self.assets.remove(&id);
                self.stage = None;
                crate::launchpad::invalidate_icons();
                self.refresh()?;
                None
            }
            CMD_RUN_AS_ADMIN => Some(Outside::OpenAsAdmin(id)),
            CMD_REVEAL => Some(Outside::Reveal(id)),
            CMD_QUIT_APP => {
                launcher::close(&windows);
                None
            }
            CMD_EMPTY_BIN => Some(Outside::EmptyBin),
            window => {
                let index = window.checked_sub(CMD_WINDOW).map(|index| index as usize);
                index
                    .and_then(|index| windows.get(index))
                    .and_then(|&hwnd| self.activating(vec![hwnd]))
            }
        })
    }

    /// Rebuilds the HUD when the theme it is drawn from changes — including a
    /// system light/dark or transparency change, not just a Winova config
    /// change. The colour always comes from the same `Theme` as the dock and
    /// the menu bar (§5.4 / §7).
    fn sync_hud_theme(&mut self) {
        let light = !self.config.dark;
        let glass = transparency_enabled();
        let blur = crate::effects::blur(self.config.glass_blur);
        if !needs_hud_restart(self.hud_theme_key, light, glass, blur) {
            return;
        }
        self.hud_theme_key = (light, glass, blur);
        crate::window_frame::card(self.visual, self.config.dark);
        crate::window_frame::card(self.input, self.config.dark);
        crate::control_center::set_theme(self.config.dark, blur && glass);
        crate::search_panel::set_theme(self.config.dark);
        let theme = Theme::for_config(light, blur && glass);
        if let Err(error) = hud::restart(&self.gfx, &theme) {
            eprintln!("winova: HUD: {error:#}");
        }
        if let Err(error) = crate::notification_panel::restart(&self.gfx, &theme) {
            eprintln!("muelle: panel de notificaciones: {error:#}");
        }
        if let Err(error) = crate::notification_banner::restart(&self.gfx, &theme) {
            eprintln!("muelle: banner de notificaciones: {error:#}");
        }
        if let Err(error) = crate::network_panel::restart(&self.gfx, &theme) {
            eprintln!("winova: network: {error:#}");
        }
        if let Err(error) = crate::widgets::restart(&self.gfx, &theme) {
            eprintln!("winova: widgets: {error:#}");
        }
    }

    /// "Show desktop" (Win+D): the first click minimizes every visible app
    /// window and remembers the set; the next brings exactly those back.
    fn toggle_show_desktop(&mut self) {
        let live = tracker::minimizable_windows();
        match desktop_step(self.desktop_minimized.as_deref(), &live) {
            DesktopStep::Minimize(windows) => {
                launcher::minimize(&windows);
                self.desktop_minimized = Some(windows);
            }
            DesktopStep::Restore(windows) => {
                tracker::restore_minimized(&windows);
                self.desktop_minimized = None;
            }
        }
    }

    /// Win+E: Winova's file manager when it is installed, Explorer otherwise.
    fn open_file_manager(&self) {
        if crate::file_manager::available() {
            if let Err(error) = crate::file_manager::open(None) {
                eprintln!("winova: administrador de archivos: {error:#}");
            }
        } else if let Err(error) = launcher::open("explorer.exe") {
            eprintln!("winova: administrador de archivos: {error:?}");
        }
    }

    /// The settings app saved a change: read it and apply what differs.
    fn reload_config(&mut self) -> Result<()> {
        self.close_preview();
        let Ok(Some(saved)) = muelle_config::load(&muelle_config::default_path()) else {
            return Ok(());
        };
        // Pinned and recent apps belong to the dock; the settings app only
        // changes the rest. Preserve per-app icon overrides if an older
        // settings binary saved `config.json` without that optional field.
        let icon_plate_overrides = if saved.icon_plate_overrides.is_empty()
            && !self.config.icon_plate_overrides.is_empty()
        {
            self.config.icon_plate_overrides.clone()
        } else {
            saved.icon_plate_overrides.clone()
        };
        let config = Config {
            pinned: self.config.pinned.clone(),
            recent: self.config.recent.clone(),
            taskbar_pins: self.config.taskbar_pins.clone(),
            icon_plate_overrides,
            ..saved
        };
        if config == self.config {
            return Ok(());
        }
        // A surface or frosted change rebuilds the HUD through `sync_hud_theme`
        // in the refresh below, from the same theme as the dock (§5.5.1 #4).
        if config.language != self.config.language {
            strings::set_language(config.language);
            // Labels are drawn text: drop the scene so the next refresh
            // redraws them in the new language.
            self.assets_for = (0.0, false, 0);
            self.stage = None;
        }
        if !config.genie {
            self.restore_transitions();
            self.snapshots.clear();
        }
        let icon_policy_changed = config.icon_backplate != self.config.icon_backplate
            || config.icon_plate_overrides != self.config.icon_plate_overrides
            || config.effects != self.config.effects;
        if config.auto_hide != self.config.auto_hide {
            self.slide.target = if config.auto_hide { 1.0 } else { 0.0 };
            self.last_frame = Instant::now();
        }
        let clock_changed = config.clock_sync_system != self.config.clock_sync_system
            || config.clock_mode != self.config.clock_mode
            || config.clock_utc_offset_minutes != self.config.clock_utc_offset_minutes
            || config.clock_custom_offset_minutes != self.config.clock_custom_offset_minutes;
        let ext_changed = config.extensions_enabled != self.config.extensions_enabled;
        self.config = config;
        if ext_changed {
            crate::ext_runtime::sync(self.config.extensions_enabled, self.config.dark);
            let light = !self.config.dark;
            let blur = crate::effects::blur(self.config.glass_blur) && transparency_enabled();
            let theme = Theme::for_config(light, blur);
            if let Err(error) = crate::widgets::restart(&self.gfx, &theme) {
                eprintln!("winova: widgets restart on ext toggle: {error:#}");
            }
        }
        crate::ext_runtime::notify_theme_changed(self.config.dark);
        if clock_changed {
            apply_display_clock(&self.config);
            if let Some(bar) = &mut self.menubar {
                let _ = bar.tick(&self.gfx);
            }
            crate::widgets::sync_clock_widgets();
        }
        if icon_policy_changed {
            crate::gfx::set_icon_plate_policy(
                self.config.icon_backplate,
                &self.config.icon_plate_overrides,
            );
            self.assets.clear();
            self.stage = None;
            crate::launchpad::invalidate_icons();
        }
        self.sync_plate_capture_pause();
        // Settings is a separate process: it writes config.json and posts
        // CONFIG_CHANGED without going through `set_dark`, so mirror its saved
        // surface into Windows as well. Assign `self.config` *first*: the
        // registry write bounces an ImmersiveColorSet back to `panel_proc`,
        // which compares `config.dark` with `is_dark()`; after the assignment
        // the two already agree, so that arm is a no-op and never tries to
        // re-enter `set_dark` while this call still holds the app borrow. A
        // denied registry write must not stop the UI refresh below.
        if muelle_shell::darkmode::is_dark() != self.config.dark {
            if let Err(error) = muelle_shell::darkmode::set_dark(self.config.dark) {
                eprintln!("winova: no se pudo escribir el tema del sistema: {error:#}");
            }
        }
        // A new budget means new surfaces: the refreshed theme carries it, and
        // the stage key below turns it into a rebuild.
        crate::effects::set(crate::effects::resolve(self.config.effects, self.gfx.hardware()));
        // The desktop layer reads the shell's theme when it opens a menu; it is
        // a window of its own and does not see this config unless told.
        crate::desktop::set_theme(self.config.dark);
        // Updates may have been turned on or off.
        self.schedule_update();
        self.sync_window_thumbs();
        self.apply_menu_bar_setting();
        crate::island::sync_config(
            &self.gfx,
            self.config.dynamic_island,
            self.config.phone_sync.enabled,
            self.config.phone_sync.port,
        );
        crate::file_shelf::sync_phone_config(
            self.config.phone_sync.enabled,
            self.config.phone_sync.port,
        );
        crate::sidecars::sync(&self.config);
        self.update_menu_bar_app()?;
        self.calm_windows();
        self.refresh()
    }

    /// Adds the apps pinned to the Windows taskbar that the dock does not
    /// have yet, in the taskbar's order, after the dock's own pins. Nothing is
    /// removed or reordered: the dock imports them by itself only the first
    /// time it runs, and pins the user removed since then stay removed until
    /// they ask for this.
    /// Brings pins and unpins made on the Windows taskbar to the dock, as if
    /// it were the taskbar: what was pinned there is pinned here, what was
    /// unpinned there is unpinned here. Apps pinned only in the dock stay.
    /// Windows offers no way to do the reverse (pin to the taskbar).
    fn sync_taskbar_pins(&mut self) -> Result<()> {
        let pruned = self.prune_missing_pins();
        let Some(current) = taskbar_pins_if_readable() else {
            if pruned {
                save_settings(&self.roster, &self.config);
                return self.refresh();
            }
            return Ok(());
        };
        let Some(previous) = self.config.taskbar_pins.replace(current.clone()) else {
            // First look since this feature: keep the dock as the user left it,
            // but add the Store apps pinned in Windows. Versions before 0.1.7
            // could not import them, so their absence was never a choice; on
            // Windows 10 most default pins (Store, Mail) are Store apps.
            for id in current
                .iter()
                .filter(|id| id.starts_with("shell:AppsFolder\\"))
            {
                self.roster.pin(id);
            }
            save_settings(&self.roster, &self.config);
            return self.refresh();
        };
        if previous == current {
            if pruned {
                save_settings(&self.roster, &self.config);
                return self.refresh();
            }
            return Ok(());
        }
        for id in current.iter().filter(|id| !previous.contains(id)) {
            self.roster.pin(id);
        }
        for id in previous.iter().filter(|id| !current.contains(id)) {
            self.roster.unpin(id);
        }
        save_settings(&self.roster, &self.config);
        self.refresh()
    }

    /// Unpins apps that were uninstalled, so no broken icon stays behind, as
    /// the Windows taskbar drops them. Returns whether anything changed.
    fn prune_missing_pins(&mut self) -> bool {
        let missing: Vec<String> = self
            .roster
            .pinned()
            .iter()
            .filter(|id| !app_exists(id))
            .cloned()
            .collect();
        for id in &missing {
            self.roster.unpin(id);
        }
        !missing.is_empty()
    }

    fn import_taskbar_pins(&mut self) -> Result<()> {
        for id in taskbar_pins() {
            self.roster.pin(&id);
        }
        save_settings(&self.roster, &self.config);
        self.refresh()
    }

    fn toggle_hiding(&mut self) -> Result<()> {
        self.config.auto_hide = !self.config.auto_hide;
        save_settings(&self.roster, &self.config);
        self.slide.target = if self.config.auto_hide { 1.0 } else { 0.0 };
        self.last_frame = Instant::now();
        self.refresh()
    }

    fn set_bin_tier(&mut self, tier: u8) -> Result<()> {
        let tier = tier.min(crate::trash::MAX_TIER as u8);
        // Always forward to the desktop layer: it shares this single BinWatch
        // and swaps only its Recycle Bin sprite in place (no full reload).
        crate::desktop::set_bin_tier(tier);
        if tier == self.bin_tier {
            return Ok(());
        }
        self.bin_tier = tier;
        self.assets.remove(recycle_bin::PARSING_NAME);
        // Invalidate the cached Dock stage so the Recycle Bin sprite immediately
        // rebinds to the new fill-tier brush on the very next paint.
        self.stage = None;
        self.refresh()
    }

    /// `until: None` is the bounce of an app being opened, which the user can
    /// turn off; a request for attention always bounces.
    fn start_bounce(&mut self, id: String, until: Option<f32>) {
        if until.is_none() && !self.config.bounce_on_open {
            return;
        }
        self.bounces.entry(id).or_insert(Bounce {
            start: Instant::now(),
            until,
        });
        // The hit region opens above the bar while a bounce is in flight (see
        // `fit_hit_region`), and it is only ever set here and in `place_windows`
        // — the frames of the hop itself move the scene, not the window.
        if let Err(error) = self.place_windows() {
            eprintln!("winova: rebote: {error:#}");
        }
        self.last_frame = Instant::now();
    }

    fn on_attention(&mut self, hwnd: isize) {
        if hwnd == tracker::foreground_window() {
            return;
        }
        if let Some(window) = self.windows.iter().find(|window| window.hwnd == hwnd) {
            self.start_bounce(
                window.app_id.clone(),
                Some(ATTENTION_HOPS * bounce::HOP_SECONDS),
            );
        }
    }

    /// Gives every tracked window Winova's title bar.
    ///
    /// DWM keeps these attributes per window and an app is free to reset them,
    /// so the map holds what each window was last given: a write only happens
    /// for a new window or when the theme moved. Doing it on every sync would
    /// cost two DWM calls per window per tick and change nothing on screen.
    fn chrome_windows(&mut self) {
        let dark = self.config.dark;
        let chrome = muelle_shell::caption::Chrome::new(dark);
        let live: Vec<isize> = self.windows.iter().map(|window| window.hwnd).collect();
        self.chromed
            .retain(|hwnd, _| live.iter().any(|open| open == hwnd));
        for hwnd in live {
            if self.chromed.get(&hwnd) != Some(&dark) {
                muelle_shell::caption::apply(hwnd, chrome);
                self.chromed.insert(hwnd, dark);
            }
        }
    }

    /// Asks for a window re-read, without letting a burst of shell messages
    /// postpone it forever.
    ///
    /// An app opening or closing sends several notifications in a row
    /// (created, redraw, activated), and each one used to reset the single
    /// `SYNC_TIMER`. That is a debounce with no ceiling: measured on
    /// 2026-12-03, opening Notepad took a full second before the dock re-read
    /// the window list, and for that second the tile was still bouncing and
    /// the running dot was wrong. Past `SYNC_CEILING` the re-read runs now
    /// instead of being postponed again.
    fn request_sync(&mut self, delay_ms: u32) {
        const SYNC_CEILING: std::time::Duration = std::time::Duration::from_millis(120);
        let now = Instant::now();
        if let Some(first) = self.sync_since {
            if now.duration_since(first) >= SYNC_CEILING {
                self.sync_since = None;
                if let Err(error) = self.sync() {
                    eprintln!("muelle: lectura de ventanas: {error:#}");
                }
                return;
            }
        } else {
            self.sync_since = Some(now);
        }
        if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace("sync.log", &format!("request_sync delay={delay_ms}"));
        }
        // SAFETY: A timer on our own window; setting one again replaces it.
        let armed = unsafe { SetTimer(Some(self.input), SYNC_TIMER, delay_ms, None) };
        if armed == 0 {
            trace("sync.log", "request_sync: SetTimer falló");
        }
    }

    /// Refreshes open windows and recomposes the dock if anything changed.
    fn sync(&mut self) -> Result<()> {
        let _perf = crate::perf::Guard::new("sync", 8.0);
        let _perf_list = crate::perf::Guard::new("sync-list", 4.0);
        if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace("sync.log", "sync: inicio");
        }
        let fresh = fold_fileman(self.tracker.list());
        drop(_perf_list);
        // Windows reports a burst of shell events for a single action (an app
        // opening sends several), and each one schedules this pass 40 ms later.
        // Everything below walks every window with cross-process calls, so the
        // same list twice in a row costs a quarter of a second to learn nothing.
        let unchanged = fresh == self.windows;
        if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace("sync.log", &format!("sync: {} ventanas", fresh.len()));
        }
        self.windows = fresh;
        // "The same list as last time" is only cheap news when the roster
        // already agreed with it. A pass that replaced the list and died
        // before the roster — or one that was cut short — leaves this read
        // equal to the last one while the dock is still drawing the previous
        // state, so the exit below is taken only when both agree.
        let settled = unchanged && !self.roster_disagrees();
        // `WINOVA_SYNC_DUMP=1`: one line per change, so a missing tile can be
        // told apart from a read that never saw the window.
        if !unchanged && std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace(
                "sync.log",
                &format!(
                    "sync: ventanas={} -> {:?}",
                    self.windows.len(),
                    self.windows
                        .iter()
                        .map(|window| window.app_id.as_str())
                        .collect::<Vec<_>>()
                ),
            );
        }
        let _perf_chrome = crate::perf::Guard::new("sync-chrome", 4.0);
        if !unchanged {
            self.chrome_windows();
        }
        drop(_perf_chrome);
        if settled && self.started {
            // A window can still have moved without the list changing; keep
            // its remembered rectangle right for a later minimize, and let the
            // foreground question be answered. Nothing else here is about
            // windows that were already listed.
            let tracked: Vec<isize> = self.windows.iter().map(|window| window.hwnd).collect();
            let _perf_rects = crate::perf::Guard::new("sync-rects", 4.0);
            for hwnd in tracked {
                self.remember_rect(hwnd);
            }
            drop(_perf_rects);
            return self.update_fullscreen();
        }
        // Explorer can vanish without its destroy event reaching us (a killed
        // process does not always report it), and Windows can bring it back
        // later. This is the same event-driven sync that already tracks
        // windows. Taking the shell over hangs the dock today (the guard has
        // to kill it), so it stays opt-in via `WINOVA_TAKEOVER=1` until that
        // is fixed; stepping aside is always live.
        if takeover_enabled() {
            let _perf_desk = crate::perf::Guard::new("sync-desk", 4.0);
            if self.tray.is_none() && !tray::foreign_tray_present() {
                self.sync_tray();
            } else {
                self.sync_desktop_layer();
            }
            drop(_perf_desk);
        } else {
            let _perf_desk = crate::perf::Guard::new("sync-desk", 4.0);
            self.sync_desktop_layer();
            drop(_perf_desk);
        }
        self.warm_runtime();
        // The panel shows the live windows of one app. The moment one of them
        // minimizes, DWM has no picture for it and the card would go blank, so
        // the panel goes with it instead of leaving an empty frame on screen.
        let stale = self.preview.as_ref().is_some_and(|view| {
            let live = previewable_windows(&self.windows, &view.app_id);
            !view.matches(&live) || live.len() < 2
        });
        if stale {
            self.close_preview();
        }
        let windows = &self.windows;
        self.last_rects
            .retain(|hwnd, _| windows.iter().any(|window| window.hwnd == *hwnd));
        let tracked: Vec<isize> = self.windows.iter().map(|window| window.hwnd).collect();
        for hwnd in tracked {
            self.remember_rect(hwnd);
        }
        self.calm_windows();
        let recent_before = self.roster.recent().to_vec();
        let mut changed = self.roster.sync(
            self.windows
                .iter()
                .map(|window| window.app_id.as_str())
                .filter(|id| *id != crate::file_manager::DOCK_ID),
        );
        if self.prune_recent_installers() {
            changed = true;
        }
        if self.roster.recent() != recent_before.as_slice() {
            save_settings(&self.roster, &self.config);
        }
        if changed {
            self.note_running();
        }
        if std::env::var_os("WINOVA_DOCK_DUMP").is_some() {
            trace(
                "dock.log",
                &format!(
                    "running={:?} windows={:?}",
                    self.roster
                        .apps()
                        .iter()
                        .filter(|app| app.running)
                        .map(|app| app.id.as_str())
                        .collect::<Vec<_>>(),
                    self.windows
                        .iter()
                        .map(|window| (window.hwnd, window.app_id.as_str(), window.minimized))
                        .collect::<Vec<_>>()
                ),
            );
        }

        // The launching app has opened a window, so finish its current bounce.
        let now = Instant::now();
        for (id, bounce) in &mut self.bounces {
            if bounce.until.is_none() && self.roster.is_running(id) {
                let elapsed = now.duration_since(bounce.start).as_secs_f32();
                bounce.until = Some(bounce::end_of_hop(elapsed));
            }
        }

        let minimized_before = self.minimized.clone();
        let flights = &self.flights;
        // A restoring window is still `IsIconic` for a moment after we have
        // retired its dock entry. Do not let the next sync put it back: that
        // was the thumbnail flash followed by a late icon removal.
        let restoring: HashSet<isize> = flights
            .iter()
            .filter(|flight| flight.is_restoring())
            .map(|flight| flight.hwnd)
            .collect();
        let now_minimized: Vec<isize> = self
            .windows
            .iter()
            .filter(|window| window.minimized && !restoring.contains(&window.hwnd))
            .map(|window| window.hwnd)
            .collect();
        // A window still flying in was added at minimize start and may not
        // report as minimized yet.
        self.minimized.retain(|hwnd| {
            now_minimized.contains(hwnd) || flights.iter().any(|flight| flight.hwnd == *hwnd)
        });
        for hwnd in now_minimized {
            // Catches the windows we did not minimize ourselves (Win+D, an
            // app minimizing itself, a taskbar button of another shell). A
            // window still flying in keeps its stand-in: the flight holds a
            // DWM thumbnail of it, and moving it off screen stops the
            // composition the thumbnail is made of. The next sync after the
            // flight lands parks it.
            if self.desktop_host.is_some()
                && !self.flights.iter().any(|flight| flight.hwnd == hwnd)
            {
                tracker::park_iconic_window(hwnd);
            }
            if !self.minimized.contains(&hwnd) {
                self.minimized.push(hwnd);
            }
        }
        let _perf_thumbs = crate::perf::Guard::new("sync-thumbs", 4.0);
        self.sync_window_thumbs();
        drop(_perf_thumbs);
        let minimized = &self.minimized;
        self.snapshots.retain(|(hwnd, _)| minimized.contains(hwnd));

        if changed || self.minimized != minimized_before {
            self.apply_dock()?;
        }
        let newly_minimized: Vec<isize> = self
            .minimized
            .iter()
            .copied()
            .filter(|hwnd| !minimized_before.contains(hwnd))
            .collect();
        if self.started && !self.fullscreen {
            self.start_flights(&newly_minimized);
        }
        self.started = true;
        // A foreground-window change may mean an app entered or exited full-screen mode.
        let _perf_fs = crate::perf::Guard::new("sync-fullscreen", 4.0);
        let result = self.update_fullscreen();
        drop(_perf_fs);
        if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
            trace(
                "sync.log",
                &format!("sync: fin entradas={} running={:?}", self.entries.len(),
                    self.roster.apps().iter().filter(|a| a.running).map(|a| a.id.as_str()).collect::<Vec<_>>()),
            );
        }
        result
    }

    fn tick(&mut self) -> Result<Option<Outside>> {
        let _perf = crate::perf::Guard::new("tick", 4.0);
        let now = Instant::now();
        // When native host backdrop or GPU WGC capture is active, desktop
        // updates arrive on the GPU without touching CPU/GDI on every tick.
        if !self.dock_host_backdrop && self.plate_capture.is_none() && self.plate_bar.2 > 0 {
            let _ = self.refresh_plate();
        } else if !self.dock_host_backdrop {
            self.sync_plate_capture_pause();
        }
        if self.flights.iter().any(|flight| flight.needs_aim()) {
            self.aim_flights();
        }
        if let Some(point) = self.drag.as_ref().map(|drag| drag.point) {
            self.drag_to(point)?;
        }
        let flying = self.flights.len();
        let gfx = &self.gfx;
        let snapshots = &mut self.snapshots;
        let mut restore = None;
        let foreground = tracker::foreground_window();
        // A minimize parks the window manager's foreground on one of the dock's
        // own windows: there is no taskbar here to hold it. That is not the
        // user leaving, so it must not cancel the flight it just started.
        // Likewise for any window that is not a tracked app window (desktop,
        // wallpaper host, tray popups): once the parked Launchpad stopped
        // taking focus, the foreground lands on those after a minimize.
        let foreground = if shell_window(foreground)
            || !self.windows.iter().any(|window| window.hwnd == foreground)
        {
            0
        } else {
            foreground
        };
        // The Alt+Tab switcher can briefly have no foreground HWND. Cancel
        // before a deferred restore gets a chance to fight the keyboard.
        let switching = unsafe {
            GetAsyncKeyState(i32::from(VK_MENU.0)) < 0 && GetAsyncKeyState(i32::from(VK_TAB.0)) < 0
        };
        let mut done_stages = Vec::new();
        let mut updated_thumbs = Vec::new();
        self.flights.retain_mut(|flight| {
            if switching || !flight.is_current(foreground) {
                trace_genie(&format!(
                    "  flight {} cancelled (switching={switching} foreground={foreground})",
                    flight.hwnd
                ));
                done_stages.push(flight.stage());
                return false;
            }
            let going = flight.step(gfx, now);
            // The strips are drawing from the copied screen from this frame on,
            // so the minimized window itself no longer has to stay where the
            // window manager put it (bottom-left, no taskbar to represent it).
            if flight.take_picture_handover() {
                if !self.config.show_minimized {
                    flight.tuck_under(self.visual);
                }
                if self.config.show_minimized
                    && !self.window_thumbs.contains_key(&flight.hwnd)
                    && let Some(image) = flight.snapshot_image().cloned()
                {
                    let wanted = self.assets_for.2.max(128);
                    let light = !self.config.dark;
                    if let Ok(brush) = self.gfx.window_thumbnail_brush(&image, wanted, light) {
                        self.window_thumbs.insert(flight.hwnd, (image, brush));
                        self.window_thumb_pending.remove(&flight.hwnd);
                        updated_thumbs.push(flight.hwnd);
                    }
                }
                if self.desktop_host.is_some() {
                    tracker::park_iconic_window(flight.hwnd);
                }
            }
            if flight.take_restore(!going, now) {
                restore = Some(flight.hwnd);
            }
            if !going && let Some(snapshot) = flight.take_snapshot_for_restore() {
                if snapshots.len() >= MAX_SNAPSHOTS {
                    snapshots.remove(0);
                }
                snapshots.push((flight.hwnd, snapshot));
            }
            if going {
                true
            } else {
                done_stages.push(flight.stage());
                false
            }
        });
        self.free_stages.extend(done_stages);
        for hwnd in updated_thumbs {
            let _ = self.apply_window_thumb(hwnd);
        }
        if self.stage.is_none() {
            self.apply_dock()?;
        }
        if self.flights.len() != flying {
            // Confirm the windows really are minimized, or restored.
            self.request_sync(SYNC_DELAY_MS);
        }
        // A minimize's genie starts the dock transition only as it lands, so
        // the icon appears after the window has flown into its slot.
        let landing = self
            .flights
            .iter()
            .any(|flight| flight.landing_started(now));
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        // Whether the magnifier is still moving, before this frame's step: the
        // region has to follow it both ways, or the collapse gets clipped.
        let was_magnified = !self.amount.is_settled();
        if self.config.reduce_motion {
            // Reduce motion: every spring lands on its target before the frame
            // is drawn, so nothing is ever seen mid-flight.
            self.amount.snap();
            self.slide.snap();
        } else {
            self.amount.step(dt);
            self.slide.step(dt);
        }
        if let Some(stage) = &mut self.stage
            && let Some(anim) = &mut stage.anim
        {
            if !anim.armed && (landing || now.duration_since(anim.created) >= LAYOUT_WAIT) {
                anim.armed = true;
            }
            // The dock may have been idle for minutes before this frame; a
            // huge dt would settle every spring instantly.
            anim.step(dt.min(1.0 / 30.0), self.config.reduce_motion);
            if anim.settled() {
                stage.anim = None;
            }
        }
        self.last_frame = now;

        let bouncing = !self.bounces.is_empty();
        self.bounces.retain(|_, bounce| {
            let elapsed = now.duration_since(bounce.start).as_secs_f32();
            let until = bounce.until.unwrap_or(LAUNCH_BOUNCE_LIMIT);
            elapsed < until
        });
        // The last hop landed, the magnifier came to rest, or we're shrinking
        // back from hover: keep `self.visual`'s region tightly fitted so it
        // never keeps taking clicks meant for the window behind it.
        if bouncing != self.bounces.is_empty()
            || was_magnified != !self.amount.is_settled()
            || (!self.hovering && !self.amount.is_settled())
        {
            self.place_windows()?;
        }
        if !self.hovering
            && self.drag.is_none()
            && self.amount.is_settled()
            && self.bounces.is_empty()
        {
            self.ensure_hit_bounds()?;
        }
        self.render()?;
        Ok(restore.map(|hwnd| Outside::ActivateAfterGenie(vec![hwnd])))
    }

    /// Hides the taskbar and reserves its space again. After Explorer restarts,
    /// both the taskbar and AppBar registrations are new.
    fn retake_taskbar(&mut self) -> Result<()> {
        taskbar::take_over();
        self.appbar = None;
        self.appbar = AppBar::register(self.visual, APPBAR_CALLBACK);
        // The menu bar's reservation is gone as well, but only rebuild it when
        // it is actually missing. Recreating it unconditionally changed its
        // HWND every 600 ms, and `sync_tray` reads that HWND to decide whether
        // the tray host is still valid: the host was destroyed and recreated on
        // every tick, which killed every icon and re-broadcast
        // `TaskbarCreated` (a loop that fed itself, ~50 rounds in 6 s).
        self.apply_menu_bar_setting();
        self.stage = None;
        self.refresh()
    }

    /// Hides the dock while the foreground window covers the entire screen and
    /// shows it again when it no longer does.
    /// Creates or removes the menu bar to match the settings.
    fn apply_menu_bar_setting(&mut self) {
        if !self.config.menu_bar {
            self.menubar = None;
        } else if self.menubar.is_none() {
            self.menubar = MenuBar::create(
                &self.gfx,
                self.config.dynamic_island,
                self.config.dark,
                crate::effects::blur(self.config.glass_blur),
            )
            .inspect_err(|error| eprintln!("muelle: barra superior: {error:#}"))
            .ok();
        }
        if let Some(bar) = &mut self.menubar {
            let applied = bar
                .set_auto_hide(self.config.menu_bar_auto_hide)
                .and_then(|()| bar.set_usage_enabled(&self.gfx, self.config.dynamic_island))
                .and_then(|()| {
                    bar.set_surface(
                        &self.gfx,
                        self.config.dark,
                        crate::effects::blur(self.config.glass_blur),
                    )
                })
                .and_then(|()| bar.set_visible(true))
                .and_then(|()| bar.set_fullscreen(self.fullscreen, self.fullscreen_front));
            if let Err(error) = applied {
                eprintln!("muelle: barra superior: {error:#}");
            }
        }
        self.sync_tray();
    }

    /// Creates our WPE-compatible `Progman`/`WorkerW` host and the icon layer
    /// when Explorer is gone, and tears both down when it comes back. The
    /// host is dropped first so Explorer can recreate its own `Progman`.
    fn sync_desktop_layer(&mut self) {
        if !takeover_enabled() {
            if desktop_running() {
                desktop_stop();
            }
            muelle_shell::explorer_icons::show();
            return;
        }
        // Our own Progman is the desktop while it exists; a Progman owned by
        // another process means Explorer came back without telling us.
        if self.desktop_host.is_some() && foreign_progman() {
            desktop_stop();
            self.desktop_host = None;
            muelle_shell::explorer_icons::show();
            eprintln!("muelle: Progman ajeno; el escritorio de Winova cambia de padre");
        }
        // A `Progman` owned by the immersive runtime means a previous dock died
        // between starting it and building the host (or an older build started
        // it too early). That desktop has no `WorkerW`, so Wallpaper Engine
        // cannot attach and our own host can never be created. Take the class
        // back; the normal path below builds the host and `warm_runtime` starts
        // the runtime again, which then leaves the desktop alone.
        if self.desktop_host.is_none()
            && !self.runtime_reclaim_failed
            && muelle_shell::shellapp::owns_desktop()
        {
            if muelle_shell::shellapp::yield_desktop() {
                eprintln!("muelle: el runtime tenía el Progman; se libera para crear el escritorio");
                self.runtime_started = false;
            } else {
                eprintln!("muelle: el runtime retiene el Progman; se sigue con el suyo");
                self.runtime_reclaim_failed = true;
            }
        }
        // Explorer is alive: draw the icons above its Progman (WPE keeps its
        // wallpaper) and hide Explorer's own icon list underneath.
        if let Some(progman) = foreign_progman_hwnd() {
            if desktop_window().is_none() {
                match desktop_start(&self.gfx, Some(progman), self.config.dark) {
                    Ok(_) => eprintln!("muelle: iconos del escritorio sobre Explorer"),
                    Err(error) => eprintln!("muelle: escritorio: {error:#}"),
                }
            }
            if desktop_running() {
                muelle_shell::explorer_icons::hide();
            }
            crate::wallpaper::set_visible(false);
            return;
        }
        if self.desktop_host.is_none() {
            if !takeover_enabled() || muelle_shell::desktop_host::progman_present() {
                // Explorer is alive and owns the desktop: nothing to do.
                return;
            }
            match muelle_shell::desktop_host::DesktopHost::create_if_absent() {
                Some(host) => self.desktop_host = Some(host),
                None => {
                    eprintln!("muelle: no se pudo crear el Progman del escritorio");
                    return;
                }
            }
        }
        // The host may have been made before the windows were, in
        // `wait_for_backdrop`, so it is not always this branch that creates it.
        // The icon layer still has to be started on it, exactly once.
        let Some(host) = &self.desktop_host else {
            return;
        };
        // Standalone native wallpaper: active when no Wallpaper Engine child
        // has claimed our WorkerW; hidden automatically when WPE takes over.
        if !crate::wallpaper::is_painted() {
            if let Err(error) = crate::wallpaper::start(&self.gfx) {
                eprintln!("muelle: wallpaper: {error:#}");
            }
        }
        crate::wallpaper::set_visible(!host.is_claimed());
        if desktop_window().is_none() {
            // Shown once, with the icon layer: `ShowWindow` on an already
            // visible host is a no-op but still produces the window events
            // this process's own hook listens to.
            host.show();
            match desktop_start(&self.gfx, Some(host.hwnd()), self.config.dark) {
                Ok(_) => {
                    // Explorer is gone, so our own `Progman`/`WorkerW` is the
                    // desktop surface now: a drop on it has to land in the
                    // desktop folder instead of falling through to nothing. The
                    // drawing layer is click-through, so these two windows are
                    // what the shell's hit test finds; `WorkerW` also covers
                    // Wallpaper Engine's child, since OLE walks up to the
                    // nearest registered ancestor.
                    crate::desktop::attach_desktop_drop(host.worker_hwnd());
                    crate::desktop::attach_desktop_drop(host.hwnd());
                    eprintln!("muelle: escritorio de Winova activo");
                    // Done here, once the docks are up: the first menu pays for
                    // a window's first surface otherwise, and it is the one the
                    // user is most likely watching.
                    crate::menu::warm_up(2);
                }
                Err(error) => eprintln!("muelle: escritorio: {error:#}"),
            }
        }
    }

    /// Starts the immersive shell runtime once our desktop host exists.
    ///
    /// Order is load-bearing, and it was measured: `ShellAppRuntime.exe`
    /// creates its own `Progman` when the desktop has no owner (it held the
    /// class within 1.2 s and kept it), while a `Progman` that already exists
    /// is left alone. A `Progman` it owns has no `WorkerW` child, so Wallpaper
    /// Engine cannot attach and `DesktopHost::create_if_absent` can never
    /// succeed — the desktop would stay black with no icons. Therefore: host
    /// first, runtime second.
    fn warm_runtime(&mut self) {
        if self.runtime_started || !takeover_enabled() {
            return;
        }
        // No host means Explorer still owns the desktop, and Explorer is the
        // one that starts the runtime. Nothing to do, and no process scan.
        if self.desktop_host.is_none() {
            return;
        }
        if !muelle_shell::shellapp::running() {
            muelle_shell::shellapp::ready_without_explorer();
        }
        self.runtime_started = muelle_shell::shellapp::running();
    }

    /// Starts the notification-area host when Explorer is not running, and
    /// pushes its icons to the menu bar. Explorer's own tray is never taken
    /// over: the host only registers the class when the name is free.
    fn sync_tray(&mut self) {
        self.sync_desktop_layer();
        if self.menubar.is_none() {
            self.tray = None;
            self.tray_watch = None;
            self.tray_notify = 0;
            return;
        }
        let current = self.menubar.as_ref().map_or(0, |bar| bar.hwnd().0 as isize);
        if tray_needs_rebind(self.tray_notify, current) {
            // The bar was rebuilt (theme/config): the watcher and the host
            // still post to the destroyed HWND. Drop them so they rebind to
            // the new window below (§5.5.1 #3).
            self.tray_watch = None;
            self.tray = None;
            self.tray_notify = current;
        }
        if self.tray_watch.is_none()
            && let Some(hwnd) = self.menubar.as_ref().map(crate::menubar::MenuBar::hwnd)
        {
            self.tray_watch = tray::Watcher::explorer_gone(hwnd, crate::menubar::TRAY_CHANGED);
        }
        if takeover_enabled() && self.tray.is_none() && !tray::foreign_tray_present() {
            let hwnd = self.menubar.as_ref().map(crate::menubar::MenuBar::hwnd);
            if let Some(hwnd) = hwnd {
                self.tray = tray::start(hwnd, crate::menubar::TRAY_CHANGED);
                // On the input window, not on the bar: `WM_TIMER` goes to the
                // window the timer was set on, and the sweep has to run on the
                // thread that owns the notification-area state.
                // SAFETY: Our own window; the timer is ours.
                unsafe {
                    SetTimer(Some(self.input), TRAY_SWEEP_TIMER, TRAY_SWEEP_MS, None);
                }
                if self.tray.is_some() {
                    // Defer `TaskbarCreated` onto a short timer so the message
                    // loop is live (and `APP` is initialized) when running apps
                    // respond with synchronous `WM_COPYDATA` calls.
                    self.tray_announce_pending = true;
                    // SAFETY: Our own window; the timers are ours.
                    unsafe {
                        SetTimer(Some(self.input), TRAY_ANNOUNCE_TIMER, TRAY_ANNOUNCE_MS, None);
                        SetTimer(
                            Some(self.input),
                            TRAY_REANNOUNCE_TIMER,
                            TRAY_REANNOUNCE_MS,
                            None,
                        );
                    }
                } else {
                    eprintln!("muelle: no se pudo crear Shell_TrayWnd");
                }
            }
        }
        if tray::explorer_returned() {
            // Explorer came back: give the tray and the taskbar reservations
            // back so the two shells do not fight over the work area. The
            // desktop host is dropped first so Explorer can own `Progman`.
            desktop_stop();
            muelle_shell::explorer_icons::show();
            self.desktop_host = None;
            self.tray = None;
            tray::clear_explorer_returned();
            taskbar::give_back_on_exit();
            self.appbar = None;
            // Step aside: two shells must not draw two docks over one work
            // area. Restarting Winova after closing Explorer brings it back.
            if let Some(bar) = &mut self.menubar {
                let _ = bar.set_visible(false);
            }
            // SAFETY: Our own windows.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    self.visual,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    self.input,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
            eprintln!("muelle: Explorer volvió; Winova se aparta");
        }
        let icons = self
            .tray
            .as_ref()
            .map(tray::TrayHost::icons)
            .unwrap_or_default();
        if let Some(bar) = &mut self.menubar {
            let _ = bar.set_tray(&self.gfx, icons);
        }
    }

    /// Shows the name of the app in front, as the macOS menu bar does.
    fn update_menu_bar_app(&mut self) -> Result<()> {
        if self.menubar.is_none() {
            return Ok(());
        }
        let front = tracker::foreground_window();
        // The left end always names something, and on the desktop that is
        // Winova itself — like the Apple menu, it is the one entry that exists
        // when no app is in front. It also opens the menu that leads to power.
        let name = if front == 0
            || shell_window(front)
            || tracker::is_desktop(HWND(front as *mut core::ffi::c_void))
        {
            "Winova".to_owned()
        } else {
            let id = self
                .windows
                .iter()
                .find(|window| window.hwnd == front)
                .map_or_else(explorer_id, |window| window.app_id.clone());
            if !self.names.contains_key(&id) {
                let name = self
                    .icons
                    .get(&id, "")
                    .map_or_else(|| fallback_name(&id), |visual| visual.name.clone());
                self.names.insert(id.clone(), name);
            }
            self.names.get(&id).cloned().unwrap_or_default()
        };
        match &mut self.menubar {
            Some(bar) => bar.set_app_name(&self.gfx, &name),
            None => Ok(()),
        }
    }

    /// Notes where `hwnd` is on screen. A maximized window forgets it: its
    /// rectangle then comes from the work area, and a stale one from before
    /// could be taken after it is un-maximized.
    fn remember_rect(&mut self, hwnd: isize) {
        match tracker::screen_rect(hwnd) {
            Some((rect, false)) => {
                self.last_rects.insert(hwnd, rect);
            }
            Some((_, true)) => {
                self.last_rects.remove(&hwnd);
            }
            None => {}
        }
    }

    /// Gives a full-screen window the one repair it gets: the display going
    /// through another mode and back.
    ///
    /// A game that loses full screen through Alt+Tab comes back with a stale
    /// idea of the screen — a desktop-sized window, or a window of the right
    /// size and a swap chain built for the old one. Either way everything it
    /// computes from the pointer is off by `mode / cached`, which reads as a
    /// menu pointer that sits a third of the screen to the left of the cursor,
    /// until the game is restarted.
    ///
    /// Neither resizing the window nor minimizing it holds: the game asserts
    /// its own size again and keeps the sizes it cached. What does hold is the
    /// display switching modes, which is the same thing the player does by hand
    /// in the game's settings and the only event that makes the game re-create
    /// what it draws against the screen (see `tracker::bounce_display_mode`).
    /// The screen blanks for about half a second while it happens.
    fn repair_now(&mut self, why: &str, player: isize, target: Option<(i32, i32)>) {
        if self.repairs >= REPAIR_TRIES {
            return;
        }
        self.repairs += 1;
        self.repair = None;
        self.away = None;
        let line = format!("{why}: se devuelve la pantalla a su modo");
        eprintln!("winova: {line}");
        trace_fullscreen(&line);
        self.settled = Some(Instant::now() + REPAIR_QUIET + REPAIR_SETTLE);
        // Off the UI thread, and self-contained: the wait, the check that it is
        // still worth doing, and the switch. Driven by a timer this never ran
        // — the display poll reused the same timer id and kept pushing it back
        // to seconds, by which time the game had been left again.
        std::thread::spawn(move || {
            std::thread::sleep(REPAIR_SETTLE);
            if tracker::foreground_window() != player || tracker::is_iconic(player) {
                trace_fullscreen("reparación abandonada: el juego ya no está delante");
                return;
            }
            let line = format!(
                "reparando: modo {:?}, ventana {:?}, cliente {:?}",
                tracker::current_mode_size(),
                tracker::resting_rect(player),
                tracker::client_size(player)
            );
            eprintln!("winova: {line}");
            trace_fullscreen(&line);
            // A game that runs smaller than the desktop and lets the GPU
            // stretch it — a 1280x960 title on a 1920 panel — comes back from
            // Alt+Tab with its window grown to the desktop's size while it
            // still draws and hit-tests at 1280: the pointer lands two thirds
            // of the way to where it is drawn. Only the game's own window
            // being that size again puts the two back in step, and it does not
            // resize itself when the display changes under it, so the window
            // is moved first — with nothing else touched if that does not
            // work. Leaving the screen at 1280 while the window stays 1920 is
            // what garbles the picture.
            let original = tracker::window_size(player);
            let back = match target {
                Some((w, h)) if original != Some((w, h)) => {
                    if resize_window(player, w, h) {
                        if tracker::current_mode_size() != Some((w, h)) {
                            let _ = tracker::set_display_mode(w, h);
                            std::thread::sleep(std::time::Duration::from_millis(300));
                        }
                        let done = tracker::current_mode_size() == Some((w, h))
                            && tracker::window_size(player) == Some((w, h));
                        if !done {
                            // Put everything back the way it was found: half a
                            // repair is worse to look at than the offset.
                            trace_fullscreen("no cuajó: se restaura el tamaño anterior");
                            if let Some((ow, oh)) = original {
                                let _ = tracker::set_window_rect(player, 0, 0, ow, oh);
                            }
                            if let Some((dw, dh)) = tracker::desktop_mode_size() {
                                let _ = tracker::set_display_mode(dw, dh);
                            }
                        }
                        done
                    } else {
                        if let Some((ow, oh)) = original {
                            let _ = tracker::set_window_rect(player, 0, 0, ow, oh);
                        }
                        false
                    }
                }
                Some(_) => true,
                None => tracker::bounce_display_mode(),
            };
            // What the game ends up with, so the next report can say whether
            // the sizes it draws against agree with the screen again.
            let line = format!(
                "modo devuelto: {back} (modo {:?}, cliente {:?}, ventana {:?})",
                tracker::current_mode_size(),
                tracker::client_size(player),
                tracker::resting_rect(player)
            );
            eprintln!("winova: {line}");
            trace_fullscreen(&line);
        });
    }

    /// The slow case: a full-screen window that has been sitting at a size that
    /// is not the display's for long enough to be the stale-window one, rather
    /// than a game resizing itself during a normal switch.
    fn repair_wrong_size(&mut self, hwnd: isize) {
        let Some((mode_w, mode_h)) = tracker::current_mode_size() else {
            return;
        };
        let Some((rect, _)) = tracker::screen_rect(hwnd) else {
            return;
        };
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        // Only a window that took the whole monitor at a size that is not the
        // mode: an ordinary window on a small screen is not this.
        let wrong = rect.left == 0
            && rect.top == 0
            && width >= mode_w
            && height >= mode_h
            && (width != mode_w || height != mode_h);
        if !wrong {
            self.repair = None;
            return;
        }
        let now = Instant::now();
        let since = match self.repair {
            Some((seen, w, h, since)) if seen == hwnd && w == mode_w && h == mode_h => since,
            _ => {
                self.repair = Some((hwnd, mode_w, mode_h, now));
                now
            }
        };
        if since.elapsed() < REPAIR_AFTER {
            return;
        }
        self.repair_now(&format!(
            "ventana a pantalla completa {width}x{height} sobre modo {mode_w}x{mode_h}"
        ), hwnd, self.game_mode);
    }

    fn update_fullscreen(&mut self) -> Result<()> {
        // The window in front is where the user works: note where it is now.
        let front = tracker::foreground_window();
        if self.windows.iter().any(|window| window.hwnd == front) {
            self.remember_rect(front);
        }
        let Some(monitor) = primary_monitor() else {
            return Ok(());
        };
        // A game owns the screen while it is in front, and only then: minimized
        // or left behind by Alt+Tab, the user is working on the desktop and the
        // Dock belongs on it. Coming back, the window is in front before it asks
        // for the display again, so the shell still gets out of its way in time;
        // and if the game does come back wrong, `repair_now` is the net under
        // that. Showing the Dock over a minimized game costs nothing — the game
        // is not on screen to be covered.
        let player = self.game_window();
        let in_front = player == Some(front) && !tracker::is_iconic(front);
        // Our own repair takes the display away and can cost the game the focus
        // for a moment; that must not read as "the game left and came back",
        // and it must not bring the Dock back over a game that is still there.
        let quiet = self
            .settled
            .is_some_and(|until| Instant::now() < until);
        let handoff_target = match self.fullscreen_handoff {
            Some((target, _)) if target == front && !tracker::is_iconic(front) => {
                self.fullscreen_handoff = None;
                None
            }
            Some((target, until)) if Instant::now() < until => Some(target),
            Some(_) => {
                self.fullscreen_handoff = None;
                None
            }
            None => None,
        };
        let fullscreen = in_front
            || tracker::foreground_is_fullscreen(monitor.screen)
            || handoff_target.is_some()
            || (quiet && self.fullscreen);
        if player.is_none() {
            // No game owns the screen any more, so the next full-screen window
            // is a new case. Deliberately not tied to `fullscreen`, which drops
            // for a moment while a repair switches the display.
            self.repair = None;
            self.repairs = 0;
            self.away = None;
        }
        // A game that has left the screen and come back is the one that points
        // its menus through the desktop: the case `repair_now` exists for. The
        // very first entry, on launch, is not this, because `away` is only ever
        // set once the game has left.
        if let Some(player) = player.filter(|_| !quiet) {
            if player == front && !tracker::is_iconic(player) {
                // While the game is healthy its mode is the one it wants back
                // after Alt+Tab. The desktop's own size is not that, and is
                // never recorded: in the broken state the display is sitting at
                // exactly that, and taking it for the game's would erase the
                // only thing the repair has to aim at.
                let mode = tracker::current_mode_size();
                if mode.is_some() && mode != tracker::desktop_mode_size() {
                    self.game_mode = mode;
                }
                if self.away == Some(player) {
                    self.away = None;
                    let rect = tracker::resting_rect(player);
                    let client = tracker::client_size(player);
                    trace_fullscreen(&format!(
                        "de vuelta a pantalla completa ({player:x}) (modo {mode:?}, \
                         ventana {rect:?}), cliente {client:?}"
                    ));
                    self.repair_now(
                        &format!("vuelta a pantalla completa ({player:x})"),
                        player,
                        self.game_mode,
                    );
                }
                self.repair_wrong_size(player);
            } else {
                // Off the screen: the next entry is the one to watch, and it
                // gets its own `REPAIR_TRIES`.
                if self.away != Some(player) {
                    trace_fullscreen(&format!("fuera de pantalla ({player:x})"));
                }
                self.away = Some(player);
                self.repairs = 0;
                self.repair = None;
            }
        }
        // Windows sometimes omits the shell event when a full-screen app
        // closes or switches desktops. Poll only while our UI is hidden.
        // SAFETY: `self.input` is a live window on this UI thread.
        unsafe {
            if fullscreen {
                self.close_preview();
                SetTimer(Some(self.input), FULLSCREEN_TIMER, FULLSCREEN_RECHECK_MS, None);
            }
        }
        let next_front = if fullscreen {
            handoff_target.unwrap_or(front)
        } else {
            0
        };
        if fullscreen != self.fullscreen || (fullscreen && next_front != self.fullscreen_front) {
            let sizes = tracker::current_mode_size();
            let front_rect = tracker::resting_rect(front);
            let line = format!(
                "pantalla completa {fullscreen} (primer plano {front:x}, modo {sizes:?}, \
                 ventana {front_rect:?})"
            );
            eprintln!("winova: {line}");
            trace_fullscreen(&line);
            if let Some(bar) = &mut self.menubar {
                bar.set_fullscreen(fullscreen, next_front)?;
            }
            let previous = self.fullscreen;
            let previous_front = self.fullscreen_front;
            self.fullscreen = fullscreen;
            self.fullscreen_front = next_front;
            FULLSCREEN_FRONT.store(next_front, Ordering::Release);
            crate::island::set_fullscreen(fullscreen);
            if fullscreen {
                self.hovering = false;
                self.amount = Spring::at(0.0, HOVER_OMEGA);
                self.press = None;
                self.drag = None;
            }
            if let Err(error) = self.place_windows() {
                self.fullscreen = previous;
                self.fullscreen_front = previous_front;
                FULLSCREEN_FRONT.store(previous_front, Ordering::Release);
                return Err(error);
            }
            self.sync_plate_capture_pause();
        }
        self.sync_fullscreen_loc_hook(next_front, fullscreen);
        if !fullscreen {
            // SAFETY: This UI thread owns the timer.
            unsafe {
                let _ = KillTimer(Some(self.input), FULLSCREEN_TIMER);
            }
        }
        // Updating an app name can fail transiently; it must never prevent
        // the dock or bar from returning after full-screen mode.
        if let Err(error) = self.update_menu_bar_app() {
            eprintln!("muelle: nombre de la barra superior: {error:#}");
        }
        Ok(())
    }

    fn sync_fullscreen_loc_hook(&mut self, front: isize, active: bool) {
        if !active || front == 0 {
            FULLSCREEN_FRONT.store(0, Ordering::Relaxed);
            if !self.fullscreen_loc_hook.is_invalid() {
                // SAFETY: Installed on this UI thread and removed once.
                unsafe {
                    let _ = UnhookWinEvent(self.fullscreen_loc_hook);
                }
                self.fullscreen_loc_hook = HWINEVENTHOOK::default();
            }
            self.fullscreen_loc_target = (0, 0);
            return;
        }
        FULLSCREEN_FRONT.store(front, Ordering::Relaxed);
        let mut pid = 0u32;
        // SAFETY: Read-only query on the foreground fullscreen window.
        let tid = unsafe {
            GetWindowThreadProcessId(HWND(front as *mut core::ffi::c_void), Some(&mut pid))
        };
        if pid == 0 || pid == std::process::id() || (pid, tid) == self.fullscreen_loc_target {
            return;
        }
        if !self.fullscreen_loc_hook.is_invalid() {
            // SAFETY: Replace the previous scoped hook cleanly.
            unsafe {
                let _ = UnhookWinEvent(self.fullscreen_loc_hook);
            }
            self.fullscreen_loc_hook = HWINEVENTHOOK::default();
        }
        // SAFETY: Out-of-context hook scoped to the single fullscreen window's
        // `(pid, tid)` so there is zero global location-change traffic.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_win_event),
                pid,
                tid,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        self.fullscreen_loc_hook = hook;
        self.fullscreen_loc_target = if hook.is_invalid() { (0, 0) } else { (pid, tid) };
    }

    fn on_foreground_changed(&mut self) -> Result<()> {
        self.close_preview();
        // When another app takes the foreground (e.g. clicking an app or
        // Alt+Tab), immediately release any lingering hover if the pointer is
        // outside the resting dock pill so the newly focused window's bottom
        // controls are clickable right away.
        if self.hovering
            && self.drag.is_none()
            && let Some(stage) = &self.stage
        {
            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) }.is_ok() {
                let bar_top = stage.dock_origin.y;
                if point.y < bar_top
                    || point.x < stage.rest_zone.left
                    || point.x >= stage.rest_zone.right
                    || point.y >= stage.rest_zone.bottom
                {
                    self.on_mouse_leave()?;
                }
            }
        }
        let foreground = tracker::foreground_window();
        if foreground != 0 {
            crate::screen_time::on_foreground(HWND(foreground as *mut _));
            let title = tracker::title(foreground);
            let pid = tracker::window_pid(HWND(foreground as *mut _));
            let exe = crate::island::process_exe_name(pid).unwrap_or_default();
            crate::island::note_foreground(&title, &exe);
        }
        // Remember the last real app the user typed in: the language picker
        // switches the IME on that window, not on our menu bar (which is the
        // foreground while the picker is open).
        if foreground != 0 {
            let hwnd = HWND(foreground as *mut _);
            let mut pid = 0u32;
            // SAFETY: read-only query on a window handle the tracker just read.
            let owner = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                    hwnd,
                    Some(&mut pid),
                )
            };
            if owner != 0 && pid != std::process::id() {
                muelle_shell::system::remember_typed_window(hwnd);
            }
        }
        // The app roster can stay identical while its windows change z-order.
        // Refresh their order so the next dock activation selects the actual
        // most recently used window rather than a stale group leader.
        //
        // This read must not leave the roster behind, and that is what it used
        // to do: opening or closing an app moves the foreground in the same
        // breath, so this ran first and replaced the window list, and the sync
        // that followed forty milliseconds later compared the fresh read with
        // the list already here, found them equal and took its "nothing
        // changed" exit — before the roster. The dot then belonged to the read
        // nobody applied: a closed app kept it, and a new one never got one,
        // until some unrelated change forced a full pass. Everything below the
        // roster is what actually draws, so it is brought in line right here.
        self.windows = fold_fileman(self.tracker.list());
        // Only a real app window in front means the user left: a minimize
        // hands focus to the desktop or a shell host, which must not cancel
        // the genie that just started.
        let flight_foreground = if shell_window(foreground)
            || !self.windows.iter().any(|window| window.hwnd == foreground)
        {
            0
        } else {
            foreground
        };
        let mut stale_stages = Vec::new();
        self.flights.retain(|flight| {
            let keep = flight.is_current(flight_foreground);
            if !keep {
                stale_stages.push(flight.stage());
            }
            keep
        });
        self.free_stages.extend(stale_stages);
        self.reconcile_roster()?;
        self.update_fullscreen()
    }

    fn on_appbar_notice(&mut self, notice: usize) -> Result<()> {
        match notice {
            // Windows notifications may be missing or unreliable, so use them
            // only as a signal to recheck the state.
            ABN_FULLSCREENAPP => self.update_fullscreen(),
            // The dock's own reservation can trigger this. The strip changes
            // only with the screen or dock size, already handled by `refresh`.
            _ => Ok(()),
        }
    }

    fn is_animating(&self) -> bool {
        !self.amount.is_settled()
            || !self.slide.is_settled()
            || !self.bounces.is_empty()
            || !self.flights.is_empty()
            || self.drag.is_some()
            || self
                .stage
                .as_ref()
                .and_then(|stage| stage.anim.as_ref())
                .is_some_and(|anim| !anim.settled())
    }
}

/// Runs `action` on the app and logs failures; a transient failure must not
/// terminate the dock.
/// Feeds the dock the pointer while something else holds the mouse.
///
/// A menu captures the mouse, so no `WM_MOUSEMOVE` reaches the dock and the bar
/// stays frozen at whatever it last saw — no magnification at all until the
/// menu closes. `on_mouse_move` reads `GetCursorPos` itself, so calling it from
/// the desktop's 16 ms poll is enough; the same ceiling `on_mouse_move` uses
/// decides whether the cursor still counts as being on the bar.
pub fn sample_hover() {
    with_app("muestreo del puntero", |app| {
        let mut point = POINT::default();
        // SAFETY: `point` outlives the call.
        unsafe { GetCursorPos(&mut point) }?;
        let mut area = RECT::default();
        // SAFETY: Our own window; `area` outlives the call.
        unsafe { GetWindowRect(app.input, &mut area) }?;
        let Some(stage) = app.stage.as_ref() else {
            return Ok(());
        };
        let rise = stage.icon * (stage.magnifier.max_scale - 1.0) * app.amount.value;
        let ceiling = if app.hovering {
            stage.dock_origin.y as f32 - rise - LEAVE_HALO * stage.scale
        } else {
            stage.dock_origin.y as f32 - ENTER_HALO * stage.scale
        };
        let inside = (point.y as f32) >= ceiling
            && point.y < area.bottom
            && point.x >= area.left
            && point.x < area.right;
        if inside {
            if std::env::var_os("WINOVA_POLL_PROBE").is_some() {
                eprintln!(
                    "[hover] inside cursor=({}, {}) ceiling={:.0} amount={:.2} target={:.2} hovering={}",
                    point.x, point.y, ceiling, app.amount.value, app.amount.target, app.hovering
                );
            }
            app.on_mouse_move()?;
        } else {
            app.on_mouse_leave()?;
        }
        // While a menu is up it holds the pointer, and the dock's own frame
        // loop is at the mercy of whatever the menu is doing: the magnifier then
        // moves in step with this poll instead of the display, which is what
        // reads as a low frame rate. Advancing here costs nothing when nothing
        // is moving — `tick` is a no-op once every spring has settled — and
        // keeps the animation smooth for as long as the menu is open.
        if app.is_animating() {
            let _ = app.tick();
        }
        Ok(())
    });
}

fn with_app(what: &str, action: impl FnOnce(&mut App) -> Result<()>) {
    with_app_then(what, |app| action(app).map(|()| None));
}

/// Like `with_app`, but `action` can request work to perform after releasing
/// the app state (see [`Outside`]).
fn with_app_then(what: &str, action: impl FnOnce(&mut App) -> Result<Option<Outside>>) {
    let outside = APP.with(|cell| {        // Modal calls run outside the borrow, so this should not happen. If it
        // does, discard the message rather than terminating the dock.
        let Ok(mut app) = cell.try_borrow_mut() else {
            eprintln!("muelle: {what}: el dock estaba ocupado; se ignora");
            return None;
        };
        match app.as_mut().map(action) {
            Some(Ok(outside)) => outside,
            Some(Err(error)) => {
                eprintln!("muelle: {what}: {error:#}");
                None
            }
            None => None,
        }
    });
    // A device the driver took away never comes back on its own: every surface
    // drawn from it fails, and the compositor cannot be rebuilt without
    // rebuilding every visual hanging off it. Checked here because this is the
    // one path every message takes — including the 60 ms plate timer, so a dock
    // that has nothing to animate still notices. Measured 2026-12-12: an NVIDIA
    // update left the desktop and the dock a flat grey until the process was
    // restarted by hand.
    restart_if_device_lost();
    if let Some(outside) = outside {
        run_outside(outside);
    }
}

/// Ends the process when the graphics device is gone, so the watcher brings a
/// fresh one up. Called from [`with_app_then`], which every message goes
/// through.
///
/// A window that never appeared is a different failure: the watcher treats that
/// as a boot that never worked and hands the shell back instead of restarting,
/// so it only fires once the dock has been up for a while.
fn restart_if_device_lost() {
    if muelle_canvas::device_lost() {
        crate::trace::trace!("gpu: el dispositivo se perdió; se reinicia el shell");
        muelle_shell::clipboard::flush_recovery();
        std::process::exit(DEVICE_LOST_EXIT);
    }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 {
        return;
    }
    if std::env::var_os("WINOVA_SYNC_DUMP").is_some() {
        trace(
            "sync.log",
            &format!("evento {event} hwnd={}", hwnd.0 as isize),
        );
    }
    if event == EVENT_SYSTEM_MINIMIZESTART {
        with_app("minimizar", |app| app.on_minimize_start(hwnd.0 as isize));
    } else if event == EVENT_SYSTEM_MINIMIZEEND {
        // Restored from outside the dock (Alt+Tab, the app itself): no shell
        // hook reports it, and a window the dock still thought minimized kept
        // its thumbnail and skipped the genie on its next minimize.
        with_app("restaurar", App::sync);
    } else if event == EVENT_SYSTEM_FOREGROUND {
        if tracker::is_task_switcher(hwnd) {
            with_app("Alt+Tab", App::task_switcher_opened);
        } else if !tracker::is_switch_transient(hwnd) {
            LAST_FRONT.store(hwnd.0 as isize, Ordering::Relaxed);
            with_app("ventana activa", App::on_foreground_changed);
        }
    } else if event == EVENT_OBJECT_LOCATIONCHANGE {
        if hwnd.0 as isize == FULLSCREEN_FRONT.load(Ordering::Relaxed) {
            with_app("ubicación pantalla completa", App::update_fullscreen);
        }
    } else if event == EVENT_OBJECT_CLOAKED || event == EVENT_OBJECT_UNCLOAKED {
        // Shows the windows of the virtual desktop in front, as the Windows
        // taskbar does. A desktop switch cloaks many windows at once; the
        // ceiling in `request_sync` turns the burst into one re-read.
        if !request_sync_now() {
            SYNC_PENDING.store(true, Ordering::Relaxed);
        }
    } else if event == EVENT_OBJECT_CREATE
        || event == EVENT_OBJECT_DESTROY
        || event == EVENT_OBJECT_SHOW
        || event == EVENT_OBJECT_HIDE
        || event == EVENT_OBJECT_NAMECHANGE
    {
        // An app opening or closing. Explorer is what normally announces this
        // (SHELLHOOK broadcasts `HSHELL_WINDOWCREATED`); on a machine where it
        // is not running nothing says so, and the dock only re-read the window
        // list when some unrelated event happened to ask for it. Two symptoms
        // came from that: a closed app kept its icon until then, and a launch
        // bounce ran its full ten seconds because the dock never saw the window
        // appear. Both ends of a window's life are here — CREATE/SHOW opens it,
        // HIDE/DESTROY closes it.
        //
        // Every control on screen reports these as well, so the filter has to
        // stay O(1): two style reads, nothing that leaves this process.
        if hwnd.is_invalid() {
            return;
        }
        // SAFETY: Read-only queries on a window handle the system just reported.
        let (style, extended) = unsafe {
            (
                GetWindowLongW(hwnd, GWL_STYLE) as u32,
                GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
            )
        };
        // Win11 with `SPI_GETMENUFADE` can leave Win32 `#32768` popup menus
        // (Clash Verge, hr-bridge, Steam, etc.) painted blank white until
        // hovered when `explorer.exe` is absent. Trigger an immediate async
        // redraw plus a 2-tick post-fade async redraw (60 ms / 120 ms) so
        // every main menu and nested submenu paints cleanly on open.
        if event == EVENT_OBJECT_SHOW
            && (style & WS_POPUP.0) != 0
            && (extended & WS_EX_TOOLWINDOW.0) != 0
            && tracker::is_win32_menu(hwnd)
        {
            tracker::redraw_win32_menu_async(hwnd);
            MENU_REDRAW_TICKS.store(2, Ordering::Relaxed);
            let input_raw = DROP_WINDOW.load(Ordering::Acquire);
            if input_raw != 0 {
                // SAFETY: posts our own WM_APP id to `app.input` on this UI thread.
                let _ = unsafe {
                    PostMessageW(
                        Some(HWND(input_raw as *mut _)),
                        MENU_REDRAW_SCHEDULE,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            return;
        }
        // A control inside a window, or a helper the window list ignores
        // anyway (tooltips, owner-drawn popups): no dock entry can come of it.
        if style & WS_CHILD.0 != 0 || extended & WS_EX_TOOLWINDOW.0 != 0 {
            return;
        }
        // Retitles are not news for a window the dock already lists: terminals
        // and browsers do it many times a minute, and each one would cost a
        // full walk of every window. A window it does not list is different —
        // WPF and WinUI create it untitled, so the create/show events saw
        // nothing to list and this is the only notice that it is an app now.
        if event == EVENT_OBJECT_NAMECHANGE && is_tracked(hwnd.0 as isize) {
            return;
        }
        // The ceiling in `request_sync` coalesces the burst an app opening
        // sends (one window can create, show and take focus within a frame).
        //
        // This callback runs while the dock is idle, but it can also land in
        // the middle of a rebuild: icon extraction is a shell COM call, and
        // that pumps the queue, so the event is delivered with the state
        // already borrowed. Dropping it there left the running dot and the
        // tile stuck on the previous read until some unrelated event asked
        // again — the reported "PCL closed and its dot stayed", and the fresh
        // window that never got a tile. Defer instead.
        if !request_sync_now() {
            SYNC_PENDING.store(true, Ordering::Relaxed);
        }
    }
}

/// Asks for a window re-read if the dock state is free right now.
///
/// `false` means the state is borrowed (or not installed yet) and the caller
/// has to leave a [`SYNC_PENDING`] mark for [`message_loop`].
fn request_sync_now() -> bool {
    APP.try_with(|cell| match cell.try_borrow_mut() {
        Ok(mut slot) => match slot.as_mut() {
            Some(app) => {
                app.request_sync(SYNC_DELAY_MS);
                true
            }
            None => false,
        },
        Err(_) => false,
    })
    .unwrap_or(false)
}

/// Temporary: records why a minimize did or did not animate.
pub(crate) fn trace_genie(line: &str) {
    trace("genie.log", line);
}

/// Records what the shell saw and did about a full-screen window that came
/// back at the wrong size. A game cannot be tested in the dark: a normal launch
/// sends stderr nowhere, so the evidence has to reach a file.
fn trace_fullscreen(line: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    trace("fullscreen.log", &format!("{stamp} {line}"));
}

pub(crate) fn trace(name: &str, line: &str) {
    use std::io::Write;
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// Like `with_app`, for callers that need a value back (OLE callbacks).
fn with_app_value<T: Default>(what: &str, action: impl FnOnce(&mut App) -> Result<T>) -> T {
    let mut value = T::default();
    with_app(what, |app| {
        value = action(app)?;
        Ok(())
    });
    value
}

/// Runs `action` with the dock's graphics device, without holding the dock
/// state: HUD windows and overlays can draw even if invoked synchronously
/// inside a `with_app` callback.
pub fn with_gfx(action: impl FnOnce(&Gfx)) {
    GFX.with(|cell| {
        if let Ok(guard) = cell.try_borrow()
            && let Some(gfx) = guard.as_ref()
        {
            action(gfx);
        }
    });
}

pub fn menu_bar_clicked(x: f32, y: f32) {
    with_app("barra superior", |app| {
        let (pending_tray, pending_desktop) = {
            let Some(bar) = &mut app.menubar else {
                return Ok(());
            };
            let clicked = bar.click(&app.gfx, x, y);
            // Consume the requests even if the click's refresh failed, so a
            // stale index is never forwarded by the next click (§5.5.1 #5).
            let tray = bar.take_pending_tray();
            let desktop = bar.take_pending_desktop();
            clicked?;
            (tray, desktop)
        };
        // Forward outside the click handler: `tray_activate` would borrow the
        // app a second time and the RefCell would drop the click (§10.24).
        if let Some((index, event)) = pending_tray
            && let Some(key) = app
                .menubar
                .as_ref()
                .and_then(|bar| bar.tray_icon(index))
                .map(|icon| icon.key.clone())
            && let Some(host) = &app.tray
        {
            host.activate(&key, event);
        }
        if pending_desktop {
            app.toggle_show_desktop();
        }
        Ok(())
    });
}

/// The tray host has a new icon list (or Explorer came back).
pub fn menu_bar_tray_changed() {
    with_app("bandeja del sistema", |app| {
        app.sync_tray();
        Ok(())
    });
}

/// Right-click on the menu bar: a tray icon forwards its menu, the clock opens
/// the menubar settings page.
pub fn menu_bar_right_clicked(x: f32, y: f32) {
    let mut on_clock = false;
    with_app("bandeja del sistema", |app| {
        on_clock = app.menubar.as_ref().is_some_and(|bar| bar.is_clock_at(x, y));
        Ok(())
    });
    if on_clock {
        open_settings_section(Some("menubar"));
        return;
    }
    with_app("bandeja del sistema", |app| {
        let Some(bar) = &mut app.menubar else {
            return Ok(());
        };
        let Some(index) = bar.tray_at(x, y) else {
            return Ok(());
        };
        // Same rule as the left click: forward while the app is already
        // borrowed, never through a second `with_app`.
        if let Some(key) = bar.tray_icon(index).map(|icon| icon.key.clone())
            && let Some(host) = &app.tray
        {
            // Snapshot the clicked icon's owning process's already-visible
            // windows *before* forwarding the right-click so `TRAY_MENU_TIMER`
            // tracks only that app's newly opened (or unhidden) popup instead
            // of being held open for 15 s by unrelated topmost windows (WeType
            // IME status bar, PiP, Always-on-Top tools).
            let owner_pid = host.owner_pid(&key).unwrap_or(0);
            let pre_visible = tracker::visible_windows_of(owner_pid);
            // The icon belongs to another process, and that process shows its
            // own menu. Step out of the topmost band until that menu closes.
            let _ = bar.set_topmost(false);
            // SAFETY: Monotonic milliseconds; no handles.
            let now = unsafe { GetTickCount64() };
            let deadline = now + TRAY_MENU_LIMIT_MS;
            TRAY_MENU_DEADLINE.store(deadline as isize, Ordering::Relaxed);
            app.tray_menu_watch = Some(TrayMenuWatch {
                pid: owner_pid,
                pre_visible,
                started_ms: now,
                seen_popup: false,
                mouse_was_down: false,
            });
            host.activate(&key, windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP);
            // SAFETY: Our own window; one timer on this thread.
            unsafe {
                SetTimer(Some(app.input), TRAY_MENU_TIMER, TRAY_MENU_POLL_MS, None);
            }
        }
        if bar.tray_panel_open() {
            bar.dismiss_island(&app.gfx)?;
        }
        Ok(())
    });
}

pub fn menu_bar_has_action(point: POINT) -> bool {
    APP.with(|cell| {
        cell.try_borrow().ok().is_some_and(|app| {
            app.as_ref()
                .and_then(|app| app.menubar.as_ref())
                .is_some_and(|bar| bar.has_island_action(point))
        })
    })
}

pub fn multi_window_view_tick() {
    with_app("vistas de ventanas", |app| {
        if let Some(view) = &mut app.preview
            && !view.tick()?
        {
            app.close_preview();
        }
        Ok(())
    });
}

pub fn multi_window_view_press() {
    with_app("seleccionar ventana", |app| {
        if let Some(view) = &mut app.preview {
            view.press()?;
        }
        Ok(())
    });
}

pub fn multi_window_view_release() {
    with_app_then("abrir ventana", |app| {
        let selected = match &mut app.preview {
            Some(view) => view.release()?,
            None => None,
        };
        if let Some(hwnd) = selected {
            app.close_preview();
            // Resolve against the current tracker snapshot: a closed window
            // must never select a different entry by its former index.
            if app.windows.iter().any(|window| window.hwnd == hwnd) {
                return Ok(app.activating(vec![hwnd]));
            }
        }
        Ok(None)
    });
}

pub fn multi_window_view_scroll(previous: bool) {
    with_app("más ventanas", |app| {
        if let Some(view) = &mut app.preview {
            view.scroll(&app.gfx, previous)?;
        }
        Ok(())
    });
}

pub fn multi_window_view_dismiss() {
    with_app("cerrar vistas", |app| {
        app.close_preview();
        Ok(())
    });
}

/// The pointer rested on the top edge with the menu bar hidden.
pub fn menu_bar_edge_rested() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.edge_rested(&app.gfx),
        None => Ok(()),
    });
}

pub fn menu_bar_hover(inside: bool) {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.hover(&app.gfx, inside),
        None => Ok(()),
    });
}

pub fn menu_bar_pointer_moved(x: f32, y: f32) {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.pointer_moved(&app.gfx, x, y),
        None => Ok(()),
    });
}

pub fn menu_bar_dismiss_island() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.dismiss_island(&app.gfx),
        None => Ok(()),
    });
}

/// Redraws the menu bar from what it reads on each draw (input language,
/// clock), without asking the network or audio again.
pub fn menu_bar_refresh() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.refresh(&app.gfx),
        None => Ok(()),
    });
}

pub fn menu_bar_privacy_changed() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.privacy_changed(&app.gfx),
        None => Ok(()),
    });
}

pub fn menu_bar_tick() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.tick(&app.gfx),
        None => Ok(()),
    });
}

/// The volume card closed itself; drop the chip it left on the speaker.
pub fn menu_bar_network_closed() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.clear_network_chip(&app.gfx),
        None => Ok(()),
    });
}

pub fn menu_bar_hud_closed() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.clear_sound_chip(&app.gfx),
        None => Ok(()),
    });
}

/// A menu of the bar's own went away — picked, or dismissed anywhere on
/// screen. The chip under the button that opened it goes with it.
pub fn menu_bar_menu_closed() {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.clear_menu_chip(&app.gfx),
        None => Ok(()),
    });
}

/// A card of the bar's own closed itself; drop the chip it left behind.
pub fn menu_bar_card_closed(chip: usize) {
    with_app("barra superior", |app| match &mut app.menubar {
        Some(bar) => bar.clear_card_chip(&app.gfx, chip),
        None => Ok(()),
    });
}

pub fn drag_enter(files: Vec<String>, x: i32, _y: i32) -> DROPEFFECT {
    with_app_value("arrastre de archivos", |app| app.on_drag_enter(files, x))
}

pub fn drag_over(x: i32, _y: i32) -> DROPEFFECT {
    with_app_value("arrastre de archivos", |app| app.on_drag_over(x))
}

pub fn drag_leave() {
    with_app("arrastre de archivos", App::on_drag_leave);
}

pub fn drop_files(x: i32, _y: i32) -> DROPEFFECT {
    with_app_value("soltar archivos", |app| app.on_drop(x))
}

/// Checks the recycle bin on a background thread by scanning each drive
/// (measured at 50–75 ms), so the UI is not blocked. The result arrives via
/// `BIN_STATE`.
fn query_bin_in_background() {
    if !BIN_QUERY.request() {
        return;
    }
    let window = MAIN_WINDOW.load(Ordering::Relaxed);
    let spawned = thread::Builder::new()
        .name("muelle-recycle-query".into())
        .spawn(move || {
            power::set_thread_efficiency(true);
            // SAFETY: COM is initialized and released on this thread; the message
            // is harmless if the window no longer exists.
            unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                loop {
                    BIN_QUERY.begin_pass();
                    let tier = crate::trash::tier_for(recycle_bin::item_count());
                    let _ = PostMessageW(
                        Some(HWND(window as *mut _)),
                        BIN_STATE,
                        WPARAM(tier),
                        LPARAM(0),
                    );
                    if !BIN_QUERY.needs_another_pass() {
                        break;
                    }
                }
                if com.is_ok() {
                    CoUninitialize();
                }
            }
        });
    if let Err(error) = spawned {
        BIN_QUERY.0.store(0, Ordering::Release);
        eprintln!("muelle: no se pudo consultar la Papelera: {error}");
    }
}

fn main_window() -> HWND {
    HWND(MAIN_WINDOW.load(Ordering::Relaxed) as *mut _)
}

/// Show the input-method picker from the menu bar's language button.
///
/// Runs on the app thread with no dock state borrowed. The panel is opened and
/// the chosen layout comes back as `menu::MENU_CHOICE`, so the dock keeps
/// animating while it is up. The layout is applied to the window that was in
/// front before the menu bar was clicked, which is where the user was typing.
fn open_input_picker() {
    let state = APP.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|app| app.as_ref().map(|app| (app.gfx.clone(), app.config.dark)))
    });
    // The shell's own switch, not the system appearance: this menu sits next
    // to the dock's own menus and has to match them.
    let Some((gfx, dark)) = state else {
        return;
    };
    let layouts = muelle_shell::system::input_layouts();
    let profiles = muelle_shell::system::input_method_profiles();
    if layouts.is_empty() && profiles.is_empty() {
        return;
    }
    let current = muelle_shell::system::current_input_layout();
    let anchor = POINT {
        x: INPUT_PICKER_ANCHOR
            .0
            .load(core::sync::atomic::Ordering::Relaxed),
        y: INPUT_PICKER_ANCHOR
            .1
            .load(core::sync::atomic::Ordering::Relaxed),
    };
    let mut items = Vec::with_capacity(layouts.len() + profiles.len());
    for (index, layout) in layouts.iter().enumerate() {
        let mut item = crate::menu::MenuItem::action(index as u32, layout.name.clone());
        if let crate::menu::MenuItem::Action { checked, .. } = &mut item {
            *checked = current == Some(layout.handle);
        }
        items.push(item);
    }
    for (index, profile) in profiles.iter().enumerate() {
        let mut item =
            crate::menu::MenuItem::action((layouts.len() + index) as u32, profile.name.clone());
        if let crate::menu::MenuItem::Action { checked, .. } = &mut item {
            *checked = profile.active;
        }
        items.push(item);
    }
    if let Err(error) = crate::menu::open(
        &gfx,
        main_window(),
        &items,
        anchor,
        crate::menu::Place::Below,
        dark,
        crate::menu::Kind::InputPicker,
    ) {
        eprintln!("muelle: menú del idioma: {error:#}");
    }
}

/// Applies the row the input-method picker reported.
fn apply_input_picker(command: u32) {
    let layouts = muelle_shell::system::input_layouts();
    let profiles = muelle_shell::system::input_method_profiles();
    let selection = command as usize;
    let target = muelle_shell::system::last_typed_window();
    if let Some(layout) = layouts.get(selection) {
        let _ = muelle_shell::system::switch_input_layout(target, layout.handle);
        menu_bar_refresh();
    } else if let Some(profile) = profiles.get(selection.saturating_sub(layouts.len())) {
        let matching_hkl = layouts
            .iter()
            .find(|layout| layout.handle & 0xffff == usize::from(profile.langid))
            .map(|layout| layout.handle);
        let _ = muelle_shell::system::activate_input_method_on(target, profile, matching_hkl);
        menu_bar_refresh();
    }
}

fn open_launchpad() {
    let gfx = APP.with(|cell| {
        cell.try_borrow()
            .ok()
            .and_then(|app| app.as_ref().map(|app| app.gfx.clone()))
    });
    crate::trace::trace!("pad: pedido, gfx={}", gfx.is_some());
    if let Some(gfx) = gfx {
        // The show watch is installed here, on the UI thread, because that is
        // the thread whose message loop receives the events. It closes the
        // panel the shell puts up *before* it paints, which the polling below
        // cannot do — it sees the window a frame or two late.
        muelle_shell::start_menu::watch_for(4000);
        dismiss_start_menu();
        if let Err(error) = crate::launchpad::toggle(&gfx, main_window()) {
            eprintln!("muelle: Launchpad: {error:#}");
        }
    }
}

/// Closes the Start menu Windows opens on the Win key-up that opens the
/// Launchpad.
///
/// The key-up cannot be withheld: a keyboard hook that swallows it leaves the
/// system believing the modifier is still held, and every later letter then
/// arrives as a Win combination. So the menu is allowed to open and closed
/// again — it appears a little after the key is released, hence the polling —
/// and the board, which deliberately stays open through that deactivation,
/// takes the screen back.
fn dismiss_start_menu() {
    thread::spawn(move || {
        let started = Instant::now();
        // Start opens right after the release, but the search panel is created
        // invisible and only takes the foreground a moment later, so the watch
        // has to outlast the first appearance instead of stopping at it.
        let deadline = started + Duration::from_millis(2500);
        // Everything the polls saw, so a miss can be read as "nothing opened"
        // or "the rule did not match it" instead of being guessed at.
        let mut seen: Vec<String> = Vec::new();
        let mut reported = false;
        // The foreground at the previous poll, so the log carries the moments
        // the screen changed hands instead of forty identical lines.
        let mut front_before = HWND::default();
        crate::trace::trace!("start: escrutinio de 2.5s, pad={}", crate::launchpad::window());
        while Instant::now() < deadline {
            for name in muelle_shell::start_menu::on_screen() {
                if !seen.contains(&name) {
                    seen.push(name);
                }
            }
            let front = unsafe { GetForegroundWindow() };
            if front != front_before {
                front_before = front;
                let mut pid = 0u32;
                // SAFETY: A read-only query on a live window.
                unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
                crate::trace::trace!(
                    "start: frente pid={pid} nuestro={}",
                    is_ours(front)
                );
            }
            // Closes whatever can be enumerated — hidden search islands
            // included. Reports the first hit once, because the point of the
            // loop is to keep watching, not to stop at the first menu.
            let mut closed = muelle_shell::start_menu::dismiss();
            // Keep the show watch armed for as long as the board is up: the
            // panel it catches is the one that would otherwise appear on top.
            muelle_shell::start_menu::watch_for(1500);
            let watched = muelle_shell::start_menu::take_stats();
            if watched.0 > 0 {
                // Seen is what tells a hook that never fired from a rule that
                // said no; closed is what actually happened.
                crate::trace::trace!("start: vigía vio={} cerró={}", watched.0, watched.1);
                closed |= watched.1 > 0;
            }
            // …and then whatever *holds the foreground*, which for these
            // islands is sometimes a window `EnumWindows` never hands back:
            // the log shows the search panel in front for two full seconds
            // while the enumeration reported nothing at all. The window in
            // front is the one that has to be dealt with, listed or not.
            if !front.is_invalid()
                && !is_ours(front)
                && muelle_shell::start_menu::is_surface_window(front)
            {
                // A close request, and only a close request. Hiding another
                // program's window is not an option: the window keeps the
                // foreground while it is invisible, every key then goes into
                // something nobody can see, and the desktop looks frozen —
                // measured, not guessed, on 2026-12-01.
                closed |= muelle_shell::start_menu::close_foreground();
                // The board is what the key was pressed for. Taking the
                // foreground back is the difference between a menu that
                // closed and a keyboard that goes nowhere — but only while a
                // shell surface holds it: a click on the user's own window is
                // theirs to keep.
                // SAFETY: Posts to this process's own window.
                unsafe {
                    let _ = PostMessageW(Some(main_window()), PAD_TAKE_FRONT, WPARAM(0), LPARAM(0));
                }
            }
            if closed && !reported {
                reported = true;
                crate::trace::trace!(
                    "start: cerrado a {:?}; en pantalla: {seen:?}",
                    started.elapsed()
                );
                eprintln!(
                    "muelle: Start visto a {:?}; en pantalla: {seen:?}",
                    started.elapsed()
                );
            }
            thread::sleep(Duration::from_millis(60));
        }
        if !reported {
            crate::trace::trace!(
                "start: sin nada que cerrar en {:?}; en pantalla: {seen:?}",
                started.elapsed()
            );
            eprintln!(
                "muelle: Start no apareció en {:?}; en pantalla: {seen:?}",
                started.elapsed()
            );
        }
    });
}

/// Whether `hwnd` belongs to this process.
pub(crate) fn is_ours(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: A read-only query on a live window.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid == std::process::id()
}

/// Asks for the Launchpad from a window or hook callback that cannot borrow
/// the dock state (the menu bar and the global keyboard hook).
pub fn request_launchpad() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_LAUNCHPAD, WPARAM(0), LPARAM(0));
    }
}

/// Posts one of the `WIN_*` actions to the dock window.
///
/// The keyboard hook runs inside a callback Windows is waiting on, so it
/// may only post; opening the control centre or the snipping overlay from
/// there would block every keystroke on the machine until it returned.
pub(crate) fn post_win_action(code: usize) {
    // SAFETY: Posts to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), WIN_ACTION, WPARAM(code), LPARAM(0));
    }
}

/// Where the input-method picker hangs: the centre of the language button.
static INPUT_PICKER_ANCHOR: (core::sync::atomic::AtomicI32, core::sync::atomic::AtomicI32) = (
    core::sync::atomic::AtomicI32::new(0),
    core::sync::atomic::AtomicI32::new(0),
);

/// Ask the app thread to show the input-method picker. The menu must run on
/// the app thread (a modal loop that dispatches to our windows) and must not
/// run while the menu bar's state is borrowed, so it is posted like the
/// launchpad request. `anchor` is the language button's bottom centre.
pub fn request_input_picker(anchor: (i32, i32)) {
    INPUT_PICKER_ANCHOR
        .0
        .store(anchor.0, core::sync::atomic::Ordering::Relaxed);
    INPUT_PICKER_ANCHOR
        .1
        .store(anchor.1, core::sync::atomic::Ordering::Relaxed);
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_INPUT_PICKER, WPARAM(0), LPARAM(0));
    }
}

/// Asks for "show desktop" from the global keyboard hook, which must not block
/// on the dock state or minimize windows synchronously inside the hook.

/// Where the system menu hangs: the left edge of the name, under the bar.
static APP_MENU_ANCHOR: (core::sync::atomic::AtomicI32, core::sync::atomic::AtomicI32) = (
    core::sync::atomic::AtomicI32::new(0),
    core::sync::atomic::AtomicI32::new(0),
);

/// Ask the app thread for the system menu. Same shape as
/// [`request_input_picker`]: the rows depend on the dock's window list and
/// roster, which only the app thread holds.
pub fn request_app_menu(anchor: (i32, i32)) {
    APP_MENU_ANCHOR
        .0
        .store(anchor.0, core::sync::atomic::Ordering::Relaxed);
    APP_MENU_ANCHOR
        .1
        .store(anchor.1, core::sync::atomic::Ordering::Relaxed);
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_APP_MENU, WPARAM(0), LPARAM(0));
    }
}

/// Runs a power verb off the UI thread.
///
/// `SetSuspendState` does not return until the machine wakes, and a restart
/// blocks through logoff: either one would freeze every surface we draw, so
/// neither may run in our message loop.
fn spawn_power(action: muelle_shell::search::Action) {
    std::thread::spawn(move || {
        if let Err(error) = muelle_shell::verbs::run(action, HWND(std::ptr::null_mut())) {
            eprintln!("muelle: energía: {error:#}");
        }
    });
}

fn desktop_running() -> bool {
    crate::desktop::is_running()
}

pub(crate) fn desktop_window() -> Option<windows::Win32::Foundation::HWND> {
    crate::desktop::window()
}

fn desktop_start(
    gfx: &crate::gfx::Gfx,
    above: Option<windows::Win32::Foundation::HWND>,
    dark: bool,
) -> anyhow::Result<windows::Win32::Foundation::HWND> {
    crate::desktop::start(gfx, above, false, dark)
}

fn desktop_stop() {
    crate::desktop::stop();
}

pub fn request_show_desktop() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), SHOW_DESKTOP, WPARAM(0), LPARAM(0));
    }
}

/// Asks to open the file manager from the global keyboard hook (Win+E).
pub fn request_file_manager() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_FILEMAN, WPARAM(0), LPARAM(0));
    }
}

/// Asks for the search panel from the global keyboard hook (Win+S).
pub fn request_search() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_SEARCH, WPARAM(0), LPARAM(0));
    }
}

/// `Win+V`, posted the same way as `Win+S`: the hook must not open a panel
/// inside its own callback.
pub fn request_clipboard() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), OPEN_CLIPBOARD, WPARAM(0), LPARAM(0));
    }
}

pub fn request_queue_paste() {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), PASTE_QUEUED, WPARAM(0), LPARAM(0));
    }
}

/// A volume key, posted from the hook. The level has to be written from the
/// app loop: `SetMasterVolumeLevelScalar` reaches the audio service and can
/// take a few, which is not something to do inside a callback Windows is
/// waiting on before it hands the keystroke to anyone else.
pub fn request_volume_key(key: hotkeys::VolumeKey) {
    // SAFETY: Posts a message to this process's own window.
    unsafe {
        let _ = PostMessageW(
            Some(main_window()),
            VOLUME_KEY,
            WPARAM(key.code()),
            LPARAM(0),
        );
    }
}

/// Applies one volume key press, in the two-percent steps Windows uses.
///
/// With Explorer out of the picture the keys had no owner at all: `audiosrv`
/// only reports, and `ShellExperienceHost` only draws the OSD it is told to
/// draw. This is that owner. The level change reaches the HUD through the
/// speaker's own change notification, so the card appears exactly where it
/// would have for a change made anywhere else — including the rule that keeps
/// it off a full-screen app.
fn apply_volume_key(key: hotkeys::VolumeKey) {
    use muelle_shell::controls;
    match key {
        hotkeys::VolumeKey::Mute => {
            let muted = controls::mute().on;
            if let Err(error) = controls::set_mute(!muted) {
                eprintln!("winova: silencio no aplicado: {error:#}");
                return;
            }
        }
        hotkeys::VolumeKey::Up | hotkeys::VolumeKey::Down => {
            const STEP: f32 = 0.02;
            let level = controls::master_volume().value;
            // Raising the level has to lift the mute, or the key looks dead;
            // lowering it leaves the mute alone, as the system's handler does.
            if key == hotkeys::VolumeKey::Up && controls::mute().on {
                let _ = controls::set_mute(false);
            }
            let delta = if key == hotkeys::VolumeKey::Up { STEP } else { -STEP };
            if let Err(error) = controls::set_master_volume(level + delta) {
                eprintln!("winova: volumen no aplicado: {error:#}");
                return;
            }
        }
    }
    // Read back rather than trust the write: this line is the only evidence
    // that a key press reached the speakers.
    let level = controls::master_volume().value;
    crate::trace::trace!("volume: {key:?} -> {level:.2} silencio={}", controls::mute().on);
}

fn run_outside(outside: Outside) {
    let submit = |action| {
        let result = shell_work::dispatch(action);
        if let Err(error) = result {
            eprintln!("muelle: operación no iniciada: {error:#}");
            shell_work::notify_not_started();
        }
    };
    match outside {
        Outside::Open(id) => submit(ShellAction::Open { id }),
        Outside::OpenStart => open_launchpad(),
        Outside::OpenFileManager => submit(ShellAction::OpenFileManager),
        Outside::Activate(windows) => {
            launcher::activate(&windows);
            // The window is up now: drop its dock entry in the same turn.
            // Waiting for the next sync leaves the icon on screen after the
            // window has finished opening, and leaves its thumbnail to flash
            // as the restore flight releases it.
            with_app("activar", move |app| {
                app.after_activate(&windows);
                Ok(())
            });
        }
        Outside::ActivateFullscreen(windows) => {
            launcher::activate_fullscreen(&windows);
            with_app("activar pantalla completa", move |app| {
                app.after_activate(&windows);
                Ok(())
            });
        }
        Outside::ActivateAfterGenie(windows) => {
            // The target remains minimized throughout the genie. Reassert the
            // DWM hint immediately before the one real restore request too.
            for &hwnd in &windows {
                set_window_transitions(hwnd, false);
            }
            launcher::activate(&windows);
            with_app("activar tras genie", move |app| {
                app.after_activate(&windows);
                Ok(())
            });
        }
        Outside::Minimize(windows) => launcher::minimize(&windows),
        Outside::Reveal(path) => submit(ShellAction::Reveal { path }),
        Outside::OpenWith(app, files) => submit(ShellAction::OpenWith { app, files }),
        Outside::Recycle(files) => submit(ShellAction::Recycle { files }),
        Outside::Transfer {
            folder,
            files: paths,
            copy,
        } => submit(ShellAction::Transfer {
            files: paths,
            folder,
            copy,
        }),
        Outside::EmptyBin => submit(ShellAction::EmptyBin),
        Outside::QuitDock => request_quit(),
        Outside::OpenAsAdmin(id) => submit(ShellAction::OpenAsAdmin { id }),
        Outside::ShowDesktop => launcher::show_desktop(),
        Outside::UnpinFromTaskbar(id) => submit(ShellAction::Unpin { id }),
        Outside::OpenSettings => {
            // The settings app is installed next to the dock.
            let settings = env::current_exe()
                .ok()
                .map(|exe| exe.with_file_name("winova-settings.exe"));
            match settings {
                Some(path) if path.exists() => submit(ShellAction::Open {
                    id: path.to_string_lossy().into_owned(),
                }),
                _ => eprintln!("muelle: no se encontró winova-settings.exe junto al dock"),
            }
        }
        Outside::Menu(request) => {
            let owner = HWND(MAIN_WINDOW.load(Ordering::Relaxed) as *mut _);
            // The tile the menu belongs to has to outlive this call: the choice
            // arrives later, as a message.
            PENDING_MENU.with(|slot| *slot.borrow_mut() = Some(request.target));
            if let Err(error) = menu::open(
                &request.gfx,
                owner,
                &request.items,
                request.anchor,
                menu::Place::Above,
                request.dark,
                menu::Kind::Dock,
            ) {
                eprintln!("muelle: menú: {error:#}");
                PENDING_MENU.with(|slot| slot.borrow_mut().take());
                with_app("menú cerrado", App::after_menu);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        ASSETS_READY => {
            // SAFETY: Coalesce background results on this UI window.
            unsafe { SetTimer(Some(hwnd), ASSETS_TIMER, ASSETS_DELAY_MS, None) };
        }
        WINDOW_THUMB_READY => with_app("miniatura DComp", App::receive_window_thumbs),
        WM_TIMER if w.0 == ASSETS_TIMER => {
            // SAFETY: This UI thread owns the one-shot timer.
            unsafe {
                let _ = KillTimer(Some(hwnd), ASSETS_TIMER);
            }
            with_app("iconos del shell", App::assets_ready);
        }
        // The visual window is taller and wider than the bar (see `window_zone`
        // vs `rest_zone`); the band above the bar exists only for the
        // magnification. Layered it was click-through for free; without
        // `WS_EX_LAYERED` it would swallow every click in that band, so it
        // answers `HTTRANSPARENT` and the pointer goes on to whatever is
        // behind it. The input window sits above and still owns the bar.
        WM_NCHITTEST => {
            let visual = APP.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|app| app.as_ref().map(|app| app.visual))
                    .unwrap_or_default()
            });
            if visual == hwnd {
                return LRESULT(HTTRANSPARENT as isize);
            }
            // The input window must keep the default answer (`HTCLIENT`), or
            // the whole bar stops taking clicks.
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        // Clipboard history: the whole item is copied out on a worker thread,
        // never here — `GetClipboardData` blocks on a delayed-rendered owner.
        windows::Win32::UI::WindowsAndMessaging::WM_CLIPBOARDUPDATE => {
            muelle_shell::clipboard::note_change();
            crate::ext_runtime::notify_clipboard_changed();
        }
        WM_MOUSEMOVE => with_app("movimiento del ratón", App::on_mouse_move),
        WM_MOUSELEAVE => with_app("salida del ratón", App::on_mouse_leave),
        WM_LBUTTONDOWN => with_app("pulsación", App::on_press),
        WM_LBUTTONUP => with_app_then("clic", App::on_release),
        WM_MBUTTONUP => with_app_then("clic central", App::on_middle_click),
        WM_CAPTURECHANGED => {
            // SAFETY: Posting a message to our own window.
            unsafe {
                let _ = PostMessageW(Some(hwnd), DRAG_CANCELLED, WPARAM(0), LPARAM(0));
            }
        }
        FLIGHT_SHOT => with_app_then("genie", App::tick),
        DRAG_CANCELLED => with_app("arrastre", App::cancel_drag),
        OPEN_LAUNCHPAD => open_launchpad(),
        OPEN_SEARCH => crate::search_panel::toggle(),
        OPEN_CLIPBOARD => crate::search_panel::toggle_clipboard(),
        PASTE_QUEUED => crate::search_panel::paste_queue_next(),
        // The Win key is ours, so the combinations Windows used to own are
        // routed here. Each one is a real API call, never a synthetic key.
        WIN_ACTION => match w.0 as usize {
            WIN_CONTROL_CENTER => crate::control_center::toggle(),
            WIN_SETTINGS => {
                let _ = launcher::open("ms-settings:");
            }
            WIN_SNIPPING => {
                let _ = launcher::open("ms-screenclip:");
            }
            WIN_LOCK => {
                let _ = muelle_shell::verbs::run(muelle_shell::search::Action::Lock, hwnd);
            }
            WIN_INPUT_SWITCHER => {
                let mut point = windows::Win32::Foundation::POINT::default();
                // SAFETY: Writes into a stack value of the right type.
                if unsafe { GetCursorPos(&mut point) }.is_ok() {
                    request_input_picker((point.x, point.y));
                }
            }
            _ => {}
        },
        PAD_TAKE_FRONT => {
            let pad = crate::launchpad::window();
            if pad != 0 {
                let moved = crate::desktop::bring_to_front(HWND(pad as *mut _));
                crate::trace::trace!("pad: frente recuperado={moved}");
            }
        }
        WM_HOTKEY => {
            // A Win combination the system registered for us. The hook passes
            // the keydown through, so this is the only delivery. While the hook
            // is installed nothing should arrive here for a Win combination at
            // all; when it does, the system is holding a Win we never swallowed
            // and a plain letter just matched the registration (2026-12-11).
            if let Some(combo) = hotkeys::WinCombo::from_hotkey_id(w.0 as i32) {
                if combo.requires_win() && hotkeys::hook_installed() {
                    crate::trace::trace!("hotkey: Win desde el gancho; WM_HOTKEY ignorado");
                } else {
                    combo.dispatch();
                }
            }
        }
        OPEN_INPUT_PICKER => open_input_picker(),
        OPEN_APP_MENU => with_app_then("menú de la barra", App::open_app_menu),
        VOLUME_KEY => {
            // The hook is the only sender; a value it never produces is
            // dropped rather than mapped to a default that would move the
            // level on its own.
            if let Some(key) = hotkeys::VolumeKey::from_code(w.0 as usize) {
                apply_volume_key(key);
            }
        }
        menu::MENU_CHOICE => {
            let command = w.0 as u32;
            match l.0 as usize {
                k if k == menu::Kind::Dock as usize => {
                    // The tile's hover state was held while the menu was up.
                    with_app("menú cerrado", App::after_menu);
                    let target = PENDING_MENU.with(|slot| slot.borrow_mut().take());
                    if let (Some(target), true) = (target, command != 0) {
                        with_app_then("orden del menú", |app| app.on_command(target, command));
                    }
                }
                k if k == menu::Kind::InputPicker as usize => {
                    // However the picker went away — a row, the wallpaper, an
                    // application taking the foreground — the chip under the
                    // language button goes with it.
                    menu_bar_menu_closed();
                    if command != 0 {
                        apply_input_picker(command);
                    }
                }
                k if k == menu::Kind::AppMenu as usize => {
                    menu_bar_menu_closed();
                    if command != 0 {
                        let target = PENDING_MENU.with(|slot| slot.borrow_mut().take());
                        with_app_then("menú de la barra", |app| {
                            app.on_app_menu_command(command, target)
                        });
                    }
                }
                _ => {}
            }
        }
        SHOW_DESKTOP => with_app("mostrar escritorio", |app| {
            app.toggle_show_desktop();
            Ok(())
        }),
        OPEN_FILEMAN => with_app("administrador de archivos", |app| {
            app.open_file_manager();
            Ok(())
        }),
        DROP_RUN => with_app_then("soltar archivos", |app| Ok(app.pending_drop.take())),
        WM_RBUTTONUP => with_app_then("menú", App::on_right_click),
        BIN_STATE => with_app("papelera", |app| app.set_bin_tier(w.0 as u8)),
        BIN_CHANGED => {
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe { SetTimer(Some(hwnd), BIN_TIMER, BIN_DELAY_MS, None) };
        }
        WM_SETTINGCHANGE if w.0 == SPI_SETWORKAREA => {}
        // The wallpaper changed: the glass follows by itself, but the bar's rim
        // is measured against colours it was built with, so rebuild once the
        // new wallpaper has painted.
        WM_SETTINGCHANGE if w.0 == SPI_SETDESKWALLPAPER => {
            trace("glass.log", "settingchange: wallpaper");
            // SAFETY: `hwnd` is our window; scheduling the same timer resets it.
            unsafe { SetTimer(Some(hwnd), PLATE_TIMER, PLATE_DELAY_MS, None) };
        }
        // System light/dark or accent changed (not a Winova config change):
        // recompose, which rebuilds the HUD from the new theme (§5.5.1 #4).
        WM_SETTINGCHANGE if immersive_color_set(l) => {
            // SAFETY: `hwnd` is our window; scheduling the same timer resets it.
            unsafe { SetTimer(Some(hwnd), REFRESH_TIMER, REFRESH_DELAY_MS, None) };
            // System -> Winova: the registry is the source of truth. Compare
            // before acting: the ImmersiveColorSet that our own `set_dark` write
            // bounces back already matches `config.dark`, so this arm is a
            // no-op and the two-way loop closes without a flag or a timer. The
            // read-only peek runs outside `with_app`: calling `set_dark` (which
            // borrows the state mutably) from inside a borrow would be refused.
            let dark = muelle_shell::darkmode::is_dark();
            let changed = APP.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|app| app.as_ref().map(|app| app.config.dark != dark))
                    .unwrap_or(false)
            });
            if changed {
                set_dark(dark);
            }
        }
        WM_DISPLAYCHANGE => {
            // The mode list changed with the display, so the cached one is stale.
            tracker::invalidate_display_sizes();
            // Wallpaper Engine sizes its child against the `WorkerW` it claimed,
            // so the host pair has to follow the new mode before WPE repaints;
            // otherwise the wallpaper keeps the old rect (black band or a
            // scaled-down image) until the next restart.
            with_app("pantalla", |app| {
                // Wallpaper Engine sizes its child against the `WorkerW` it
                // claimed, so the host pair has to follow the new mode before
                // WPE repaints; otherwise the wallpaper keeps the old rect
                // (black band or a scaled-down image) until the next restart.
                if let Some(host) = &app.desktop_host {
                    host.fit_to_screen();
                }
                // A mode switch is the one move a game makes when it hands
                // itself a window that no longer matches the screen; note it,
                // and answer it without waiting for the next poll.
                let line = format!(
                    "cambio de modo {:?} (primer plano {:x})",
                    tracker::current_mode_size(),
                    tracker::foreground_window()
                );
                trace_fullscreen(&line);
                app.setup_plate_capture();
                app.update_fullscreen()
            });
            // Skip scheduling `REFRESH_TIMER` (which rebuilds the dock and
            // broadcasts `SPI_SETWORKAREA`) while a fullscreen game is active
            // and switching display modes; the dock refreshes on fullscreen exit.
            if !is_fullscreen_active() {
                // SAFETY: `hwnd` is our window; scheduling the same timer resets it,
                // which also republishes the work area through `place`.
                unsafe { SetTimer(Some(hwnd), REFRESH_TIMER, REFRESH_DELAY_MS, None) };
            }
        }
        WM_SETTINGCHANGE | WM_DPICHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            // SAFETY: `hwnd` is our window; scheduling the same timer resets it.
            unsafe { SetTimer(Some(hwnd), REFRESH_TIMER, REFRESH_DELAY_MS, None) };
        }
        // On battery or charging, or energy saver turned on or off: glass may
        // have to become solid, or the other way round.
        WM_POWERBROADCAST if w.0 == PBT_APMPOWERSTATUSCHANGE || w.0 == PBT_POWERSETTINGCHANGE => {
            // SAFETY: `hwnd` is our window; scheduling the same timer resets it.
            unsafe { SetTimer(Some(hwnd), REFRESH_TIMER, REFRESH_DELAY_MS, None) };
        }
        WM_TIMER if w.0 == BIN_TIMER => {
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            query_bin_in_background();
        }
        PINS_CHANGED => {
            with_app("apps fijadas", |app| {
                if let Some(watch) = &mut app.pin_watch {
                    watch.arm();
                }
                Ok(())
            });
            // SAFETY: `hwnd` is our window; scheduling the same timer resets it.
            unsafe { SetTimer(Some(hwnd), PINS_TIMER, PINS_DELAY_MS, None) };
        }
        WM_TIMER if w.0 == PINS_TIMER => {
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            with_app("apps fijadas", App::sync_taskbar_pins);
        }
        WM_TIMER if w.0 == UPDATE_TIMER => {
            with_app("actualización", |app| {
                app.update_now();
                Ok(())
            });
        }
        WM_TIMER if w.0 == SWITCHER_TIMER => {
            with_app("Alt+Tab", App::check_task_switcher);
        }
        WM_TIMER if w.0 == TRAY_MENU_TIMER => {
            with_app("menú de bandeja", |app| {
                // SAFETY: Monotonic milliseconds; read-only state.
                let now = unsafe { GetTickCount64() };
                let expired = now as isize > TRAY_MENU_DEADLINE.load(Ordering::Relaxed);
                let owner_popup = app
                    .tray_menu_watch
                    .as_ref()
                    .is_some_and(|w| tracker::process_tray_popup_open(w.pid, &w.pre_visible));
                let up = tracker::menu_in_mode()
                    || owner_popup
                    || app
                        .menubar
                        .as_ref()
                        .is_some_and(|bar| tracker::foreign_popup_over(bar.hwnd()));
                if up && let Some(watch) = &mut app.tray_menu_watch {
                    watch.seen_popup = true;
                }
                // Outside click while the app's menu is up: dismiss it
                // (apps that never gain the foreground cannot do it
                // themselves). Sampled every tick for a clean rising edge.
                if let Some(watch) = &mut app.tray_menu_watch {
                    let armed = watch.seen_popup && now.saturating_sub(watch.started_ms) > 150;
                    if tracker::cancel_tray_popup_on_outside_click(
                        watch.pid,
                        &watch.pre_visible,
                        armed,
                        &mut watch.mouse_was_down,
                    ) {
                        trace_genie("tray menu: outside click, WM_CANCELMODE/WA_INACTIVE sent");
                    }
                }
                let in_grace = app.tray_menu_watch.as_ref().is_some_and(|w| {
                    !w.seen_popup && now.saturating_sub(w.started_ms) < TRAY_MENU_GRACE_MS
                });
                if (up || in_grace) && !expired {
                    return Ok(());
                }
                app.tray_menu_watch = None;
                // SAFETY: Our own window; the timer is ours.
                unsafe {
                    let _ = KillTimer(Some(app.input), TRAY_MENU_TIMER);
                }
                if let Some(bar) = &mut app.menubar {
                    bar.set_topmost(true)?;
                }
                Ok(())
            });
        }
        WM_TIMER if w.0 == TRAY_SWEEP_TIMER => {
            // Owners announce their own icons, and one that is gone announces
            // nothing. Sweeping is what removes it.
            tray::sweep();
        }
        WM_TIMER if w.0 == TRAY_ANNOUNCE_TIMER => {
            // SAFETY: Our own window; the timer is ours.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            with_app("anuncio de bandeja", |app| {
                if app.tray.is_some() {
                    app.tray_announce_pending = false;
                    tray::announce();
                }
                Ok(())
            });
        }
        WM_TIMER if w.0 == TRAY_REANNOUNCE_TIMER => {
            // SAFETY: Our own window; the timer is ours.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            with_app("reanuncio de bandeja", |app| {
                if app.tray.as_ref().is_some_and(|host| host.icons().is_empty()) {
                    tray::announce();
                }
                Ok(())
            });
        }
        WM_TIMER if w.0 == FULLSCREEN_TIMER => {
            with_app("pantalla completa", App::update_fullscreen);
        }
        WM_TIMER if w.0 == SPRING_TIMER => {
            with_app_then("arrastre sobre una app", App::spring_open);
        }
        WM_TIMER if w.0 == PREVIEW_TIMER => with_app("selector de ventanas", App::preview_tick),
        WM_TIMER if w.0 == HIDE_TIMER => {
            // SAFETY: Same as above.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            with_app("ocultación", App::hide_if_unused);
        }
        WM_TIMER if w.0 == HOVER_WATCH_TIMER => with_app("vigilancia de hover", App::check_hover_watch),
        MENU_REDRAW_SCHEDULE => {
            // SAFETY: `hwnd` is our own `input` window on the UI thread.
            unsafe {
                SetTimer(Some(hwnd), MENU_REDRAW_TIMER, MENU_REDRAW_MS, None);
            }
        }
        WM_TIMER if w.0 == MENU_REDRAW_TIMER => {
            tracker::redraw_visible_win32_menus();
            let left = MENU_REDRAW_TICKS
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)))
                .unwrap_or(0);
            if left <= 1 {
                // SAFETY: `hwnd` is our own `input` window on the UI thread.
                unsafe {
                    let _ = KillTimer(Some(hwnd), MENU_REDRAW_TIMER);
                }
            }
        }
        WM_TIMER if w.0 == TRIM_TIMER => {
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            with_app("recorte de memoria", |app| {
                app.trim_if_idle();
                Ok(())
            });
        }
        WGC_PLATE_FRAME => with_app("cristal GPU bajo la barra", App::refresh_plate_wgc),
        WM_TIMER if w.0 == PLATE_LIVE_TIMER => with_app("cristal bajo la barra", |app| {
            if app.plate_capture.is_some() {
                return Ok(());
            }
            app.refresh_plate()
        }),
        CAPTURE_TOGGLE => with_app("captura de la barra", |app| {
            app.set_capture_visible(w.0 != 0);
            Ok(())
        }),
        WM_TIMER if w.0 == RECONCILE_TIMER => with_app("reconciliación", App::reconcile),
        WM_TIMER if [REFRESH_TIMER, SYNC_TIMER, TASKBAR_TIMER, PLATE_TIMER].contains(&w.0) => {
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe {
                let _ = KillTimer(Some(hwnd), w.0);
            }
            match w.0 {
                REFRESH_TIMER => with_app("recomposición del dock", App::refresh),
                SYNC_TIMER => with_app("lectura de ventanas", |app| {
                    app.sync_since = None;
                    app.sync()
                }),
                // The wallpaper changed. Nothing has to be re-read — the host
                // backdrop is live — but the bar is rebuilt so a machine that
                // came back from a display change repaints its rim against the
                // new colours.
                PLATE_TIMER => with_app("cambio de fondo", App::refresh),
                _ => with_app("ocultar la barra de Windows", App::retake_taskbar),
            }
        }
        APPBAR_CALLBACK => with_app("aviso de AppBar", |app| app.on_appbar_notice(w.0)),
        // Once the taskbar is set to auto-hide, the dock strip moves to the
        // screen edge, so reserve and reposition it again.
        TASKBAR_TAKEN => with_app("reserva de espacio", |app| {
            app.stage = None;
            app.refresh()
        }),
        WM_POWERBROADCAST if w.0 == PBT_APMSUSPEND => {
            crate::screen_time::on_session_pause();
        }
        WM_WTSSESSION_CHANGE if w.0 == WTS_SESSION_LOCK => {
            crate::screen_time::on_session_pause();
        }
        WM_WTSSESSION_CHANGE if w.0 == WTS_SESSION_UNLOCK => {
            crate::screen_time::on_session_resume();
        }
        WM_NOTIF_CHANGED => {
            crate::notification_banner::notify_changed();
        }
        WM_POWERBROADCAST if w.0 == PBT_APMRESUMEAUTOMATIC => {
            crate::screen_time::on_session_resume();
            // SAFETY: `hwnd` is this live window on its owning UI thread.
            unsafe {
                SetTimer(Some(hwnd), TASKBAR_TIMER, TASKBAR_DELAY_MS, None);
                // The desktop may have been re-composed while asleep — a
                // resolution change, a different user session, a wallpaper
                // that the system re-applied. The plate's picture is older
                // than the screen it is supposed to be made of.
                SetTimer(Some(hwnd), PLATE_TIMER, PLATE_DELAY_MS, None);
            }
            // Timers do not count the time asleep: aim it again by the clock.
            with_app("actualización", |app| {
                app.schedule_update();
                Ok(())
            });
        }
        _ if CONFIG_CHANGED.get() == Some(&msg) => with_app("ajustes", App::reload_config),
        _ if TASKBAR_CREATED.get() == Some(&msg) => {
            // Ignore our own `tray::announce()` broadcast when we already own
            // the notification area and Explorer is not running.
            if muelle_shell::shell_startup::explorer_running() || !tray::is_ours() {
                // SAFETY: `hwnd` is this live window on its owning UI thread.
                unsafe { SetTimer(Some(hwnd), TASKBAR_TIMER, TASKBAR_DELAY_MS, None) };
            }
        }
        WM_ENDSESSION if w.0 != 0 => {
            // Normal Windows shutdown, restart, or sign-out: mark intentional
            // quit and discard the crash-recovery clipboard snapshot.
            crate::file_shelf::stop();
            crate::sidecars::stop_all();
            crate::screen_time::flush_now();
            mark_intentional_quit();
            muelle_shell::clipboard::discard_recovery();
            crate::trace::trace!("clipboard: session ending, recovery cleared");
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        WM_DESTROY => {
            crate::file_shelf::stop();
            crate::sidecars::stop_all();
            // Hand the screen back before exiting: with no Explorer around
            // nothing would republish the full work area, and maximized windows
            // would keep stopping short of a dock that is no longer there.
            with_app("zona de trabajo", |app| {
                app.sync_fullscreen_loc_hook(0, false);
                if let Some(monitor) = primary_monitor() {
                    app.work_area.release(monitor.screen);
                }
                Ok(())
            });
            // SAFETY: this window is being destroyed on its owning thread.
            unsafe { PostQuitMessage(0) }
        }
        _ if SHELL_HOOK.get() == Some(&msg) => match w.0 {
            // Changing the foreground window does not change the app list; it
            // can only enter or exit full-screen mode.
            HSHELL_WINDOWACTIVATED | HSHELL_RUDEAPPACTIVATED => {
                with_app("ventana activa", App::on_foreground_changed);
            }
            // Terminals and browsers retitle their windows many times a minute.
            // The dock shows no titles, so only a window it does not list yet
            // (an app that declares its identity late) needs a new look.
            HSHELL_REDRAW if is_tracked(l.0) => {}
            // The input language indicator of the menu bar.
            HSHELL_LANGUAGE => menu_bar_refresh(),
            // A media key nobody else took. `GET_APPCOMMAND_LPARAM` is the high
            // word; the low word carries the device and the held keys, which
            // nothing here needs.
            HSHELL_APPCOMMAND => {
                let command = ((l.0 as u32) >> 16) as u16;
                crate::trace::trace!("shellhook: appcommand={command}");
                match command {
                    APPCOMMAND_VOLUME_MUTE => apply_volume_key(hotkeys::VolumeKey::Mute),
                    APPCOMMAND_VOLUME_DOWN => apply_volume_key(hotkeys::VolumeKey::Down),
                    APPCOMMAND_VOLUME_UP => apply_volume_key(hotkeys::VolumeKey::Up),
                    _ => {}
                }
            }
            code => {
                if code == HSHELL_FLASH {
                    with_app("aviso de atención", |app| {
                        app.on_attention(l.0);
                        Ok(())
                    });
                }
                // Every unhandled notice — a window created or destroyed is
                // what the running dot and the opening bounce wait on — asks
                // for a re-read, which the ceiling keeps from being postponed
                // once per notice.
                with_app("aviso del shell", |app| {
                    app.request_sync(SYNC_DELAY_MS);
                    Ok(())
                });
            }
        },
        WM_APPCOMMAND => {
            let command = ((l.0 as u32) >> 16) as u16;
            crate::trace::trace!("appcommand={command} en la ventana propia");
            match command {
                APPCOMMAND_VOLUME_MUTE => apply_volume_key(hotkeys::VolumeKey::Mute),
                APPCOMMAND_VOLUME_DOWN => apply_volume_key(hotkeys::VolumeKey::Down),
                APPCOMMAND_VOLUME_UP => apply_volume_key(hotkeys::VolumeKey::Up),
                // Anything else keeps walking: the shell hook is the next stop,
                // and no other app command is ours.
                _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

/// `true` if the dock already lists the window `hwnd`.
fn is_tracked(hwnd: isize) -> bool {
    APP.with(|cell| {
        cell.try_borrow().is_ok_and(|app| {
            app.as_ref()
                .is_some_and(|app| app.windows.iter().any(|window| window.hwnd == hwnd))
        })
    })
}

fn is_animating() -> bool {
    APP.with_borrow(|app| app.as_ref().is_some_and(App::is_animating))
}

/// Whether the user's current theme setting is dark mode (for surfaces like
/// Launchpad's right-click menu to match the desktop menu color mode).
pub(crate) fn is_dark() -> bool {
    APP.with_borrow(|app| app.as_ref().is_none_or(|a| a.config.dark))
}

/// Whether the Dock still has active springs (used by Launchpad's modal loop
/// so Dock magnification/shrink animations never freeze while Launchpad is open).
pub(crate) fn dock_animating() -> bool {
    is_animating()
}

/// Advances one Dock animation frame while Launchpad's modal loop is running.
pub(crate) fn tick_dock() {
    with_app_then("animación", App::tick);
}

/// Main loop. Sleeps while idle (0% CPU) and advances one frame per display
/// refresh while an animation is running.
///
/// Outside animations, the thread uses EcoQoS because remaining work (window
/// tracking and recomposition) is not time-sensitive.
fn message_loop() {
    let mut msg = MSG::default();
    let mut was_animating = None;
    unsafe {
        loop {
            // A window event that arrived while the dock was busy (icon
            // extraction pumps the message queue, so the callback lands inside
            // a borrow) is not lost: it waits here until the state is free.
            // The mark is cleared only when the request was actually taken —
            // dropping it on a second refusal lost the event for good, and a
            // closed app then kept its dot until something unrelated forced a
            // rebuild.
            if SYNC_PENDING.load(Ordering::Relaxed) && request_sync_now() {
                SYNC_PENDING.store(false, Ordering::Relaxed);
            }
            let animating = is_animating();
            if was_animating != Some(animating) {
                power::set_thread_efficiency(!animating);
                if was_animating == Some(true) {
                    with_app("recorte de memoria", |app| {
                        app.schedule_trim();
                        Ok(())
                    });
                }
                was_animating = Some(animating);
            }
            if animating {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return;
                    }
                    // An open menu handles its own messages here, so this loop
                    // — not a modal loop of the menu's — keeps the dock alive.
                    if crate::menu::route(&msg) {
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                with_app_then("animación", App::tick);
                // Wait for the next refresh to pace animation without timers.
                let _ = DwmFlush();
            } else {
                let status = GetMessageW(&mut msg, None, 0, 0);
                if status.0 <= 0 {
                    if status.0 < 0 {
                        eprintln!("muelle: error al leer la cola de mensajes de Windows");
                    }
                    return;
                }
                if crate::menu::route(&msg) {
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Waits for the desktop layer the dock's glass is made of, before the dock's
/// windows exist.
///
/// The glass is DWM's host backdrop: the wallpaper layer behind every window,
/// which on this shell is painted by Wallpaper Engine into the `WorkerW` it is
/// handed. A visual window created before that layer holds anything is given a
/// black backdrop, and DWM never repairs it afterwards — the bar stays a flat
/// `(110,110,111)` for the whole session. That is exactly what a log-in looked
/// like, while the same binary started by hand, with the wallpaper already up,
/// came out frosted. Re-setting the attribute on the live window does nothing
/// (measured), so the window has to be created after the layer, not before.
///
/// The wait is for the layer, not for a timer: with the desktop painted the
/// first look returns and nothing is delayed.
///
/// It also creates the desktop host first when the desktop has no owner. That
/// order is the fix for the other half of this bug, and it is the half that
/// happens every single log-in: with no `Progman` there is no `WorkerW`, so
/// Wallpaper Engine has nowhere to paint and the screen really is black. The
/// old code waited three seconds for a wallpaper that could not arrive until
/// this process built the host — which happened after the windows were made.
/// So the dock came up on a black backdrop every time, and only a manual
/// restart, with the host left over from the previous run, looked right.
///
/// Returns the host it made, if any: `App` must adopt it, or the icon layer
/// never starts and the desktop stays bare.
fn wait_for_backdrop() -> (Option<muelle_shell::desktop_host::DesktopHost>, bool) {
    use std::time::{Duration, Instant};
    /// Long enough for a wallpaper host to paint into a `WorkerW` we just
    /// created, short enough that a desktop with no wallpaper at all costs the
    /// dock a few seconds, not half a minute.
    ///
    /// Measured on this machine, 2026-12-05: starting Wallpaper Engine from
    /// cold, it attaches `WPEVideoWallpaper` under our `Progman` at **5.73 s**.
    /// At a log-in the engine still has to be started by its own Run key first,
    /// and the run that produced this comment gave up at 8026 ms with the whole
    /// screen still at `max=0` — the dock then sat on a black backdrop for the
    /// rest of the session, which is the grey bar the user kept seeing. The
    /// ceiling therefore has to sit well past the attach time, not just past
    /// it: three times the measured attach covers a slow log-in.
    const LIMIT: Duration = Duration::from_millis(20_000);
    /// How long to keep waiting before concluding that a missing renderer means
    /// a machine without the engine. Wallpaper Engine is started by its own Run
    /// key, so its process can appear a second or two after ours; five seconds
    /// covers that and is still short enough that a desktop which does not run
    /// it is not held hostage by this wait.
    const ENGINE_GRACE: Duration = Duration::from_millis(5_000);
    /// How many consecutive bright readings a desktop has to give before its
    /// pixels are trusted. Windows of a shell that is going away stay on screen
    /// for a frame or two, which is long enough to fool a single reading.
    const STEADY_TICKS: usize = 10;
    const STEP: Duration = Duration::from_millis(100);

    let host = if takeover_enabled() {
        // `ShellAppRuntime.exe` creates a `Progman` of its own whenever it
        // starts while no desktop has an owner, and that window has no
        // `WorkerW` child. That is the state a log-in lands in: the runtime is
        // up before the shell, so there is nothing for Wallpaper Engine to
        // attach to, the screen stays black, and this window ends up with a
        // black backdrop. Take the class back before waiting on a wallpaper
        // that cannot arrive until we do. `yield_desktop` ends only the process
        // holding `Progman`, and the runtime leaves an owned desktop alone when
        // it is started again further down.
        let reclaimed = if muelle_shell::shellapp::owns_desktop() {
            let released = muelle_shell::shellapp::yield_desktop();
            trace("glass.log", &format!("runtime_desktop_liberado={released}"));
            released
        } else {
            false
        };
        let free = !muelle_shell::desktop_host::progman_present();
        if !free && !reclaimed {
            // Someone else's desktop (Explorer's, normally) is up with its own
            // wallpaper: leave it alone.
            trace("glass.log", "host=ajeno");
            None
        } else {
            let made = muelle_shell::desktop_host::DesktopHost::create_if_absent();
            if let Some(host) = &made {
                // Visible parent chain or Wallpaper Engine's child never
                // paints; see `DesktopHost::show`.
                host.show();
                // Start the runtime now, while our `Progman` is already on
                // screen: it only builds a desktop of its own when it starts
                // with none to be found, and it leaving ours alone is the whole
                // point of the `yield_desktop` dance above. When its Run key
                // wins the race instead, the wait below cleans up.
                if !muelle_shell::shellapp::running() {
                    let _ = muelle_shell::shellapp::ensure_running();
                }
            }
            trace("glass.log", &format!("host_creado={}", made.is_some()));
            made
        }
    } else {
        None
    };

    let screen = muelle_shell::system::primary_monitor().map_or(
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        },
        |monitor| monitor.screen,
    );
    // A patch of open desktop, in the middle: the dock never covers it, so
    // what it reads is the wallpaper and nothing of ours.
    let x = screen.left + (screen.right - screen.left) / 2 - 160;
    let y = screen.top + (screen.bottom - screen.top) / 2 - 90;
    let started = Instant::now();
    let mut ticks = 0usize;
    let mut streak = 0usize;
    loop {
        let waited = started.elapsed();
        // A `Progman` that is not ours means the runtime got ahead of the
        // `ensure_running` above and built a desktop of its own. Measured
        // 2026-12-05: that alone does **not** grey the shell — a session with
        // both windows up (`0x605e6` ours with WPE attached, `0x9019a` the
        // runtime's empty one) had a fully transparent dock. It is logged
        // because if a grey bar ever comes back, this is the first thing worth
        // ruling out. Nothing is killed over it: the runtime rebuilds, so
        // ending it would only become a loop.
        if let Some(host) = &host {
            if ticks % 10 == 0 {
                let extra = muelle_shell::desktop_host::foreign_progmans(host.hwnd());
                if !extra.is_empty() {
                    trace(
                        "glass.log",
                        &format!("progman_ajeno={} at={}ms", extra.len(), waited.as_millis()),
                    );
                }
            }
        }
        ticks += 1;
        let (painted, brightest) =
            crate::backdrop::capture(x, y, 320, 180).map_or((false, 0), |glass| {
                let brightest = glass
                    .bgra
                    .chunks_exact(4)
                    .map(|pixel| pixel[..3].iter().copied().max().unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                (brightest > 8, brightest)
            });
        // `claimed` is the exact signal and cuts the wait short: Wallpaper
        // Engine's renderer attached under our `WorkerW`, which is the surface
        // the backdrop reads.
        let claimed = host.as_ref().is_some_and(|host| host.is_claimed());
        // The engine has been up long enough that, if its renderer still has
        // not attached, it is not going to: either it is not running at all or
        // it is sitting on its own recovery prompt. Either way this machine has
        // no wallpaper for the backdrop to read and waiting longer only delays
        // the dock.
        let engine_absent = !claimed
            && waited >= ENGINE_GRACE
            && !muelle_shell::desktop_host::wpe_running();
        // One bright frame is not evidence of a desktop: measured 2026-12-05,
        // the screen read `max=47` for the first ticks after the previous shell
        // was killed, and the backdrop of the window built on that reading was
        // black — those pixels belonged to windows that disappeared before DWM
        // sampled. A desktop that is really there stays lit, so the test is a
        // streak, not a reading.
        streak = if painted { streak + 1 } else { 0 };
        let steady = streak >= STEADY_TICKS;
        let ready = claimed || engine_absent || steady;
        trace(
            "glass.log",
            &format!(
                "probe max={brightest} waited={}ms claimed={claimed} own={}",
                waited.as_millis(),
                host.is_some(),
            ),
        );
        if ready || waited >= LIMIT {
            trace(
                "glass.log",
                &format!(
                    "desktop_painted={painted} claimed={claimed} waited={}ms by={}",
                    waited.as_millis(),
                    if claimed {
                        "wpe"
                    } else if engine_absent {
                        "no-engine"
                    } else if steady {
                        "steady"
                    } else {
                        "timeout"
                    },
                ),
            );
            // `painted` is what the window is about to be sampled against: a
            // black screen here means the host backdrop comes out empty and the
            // bar paints as the flat grey tint over nothing.
            return (host, painted);
        }
        std::thread::sleep(STEP);
    }
}

pub fn run() -> Result<()> {
    let gfx = Gfx::new()?;
    // Reported once: if this ever says WARP, every surface is being rasterised
    // on the CPU and the shell will feel slow for a reason worth knowing.
    eprintln!(
        "muelle: dibujo en {}",
        if gfx.hardware() {
            "GPU"
        } else {
            "WARP (rasterizado por software)"
        }
    );
    let (desktop, backdrop_lit) = wait_for_backdrop();
    // The patch of bare desktop the start-up probe read: the middle of the
    // screen, where the dock never covers it. Kept so a later retry reads the
    // same place the decision was made about.
    let backdrop_spot =
        muelle_shell::system::primary_monitor().map_or((960 - 160, 540 - 90), |monitor| {
            (
                monitor.screen.left + (monitor.screen.right - monitor.screen.left) / 2 - 160,
                monitor.screen.top + (monitor.screen.bottom - monitor.screen.top) / 2 - 90,
            )
        });

    // SAFETY: The thread is already a single-threaded COM apartment (see
    // `main`); OLE adds drag and drop on top of it and is released at the end.
    unsafe { OleInitialize(None)? };

    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WINDOW_CLASS;        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });

        let base = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let create = |extra: WINDOW_EX_STYLE| {
            CreateWindowExW(
                base | extra,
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
            )
        };
        // `WS_EX_LAYERED` must not be here. DWM never gives a layered window
        // the host backdrop, so `CreateHostBackdropBrush` comes back black and
        // the light tint (246,246,248 at alpha 114) lands on it as a flat
        // (110,110,111) grey — the bar that looks painted instead of frosted.
        // The click-through this flag used to provide is `HTTRANSPARENT` from
        // `WM_NCHITTEST` now (see `wndproc`), which is the only thing a
        // non-layered window needs anyway.
        let visual = create(WS_EX_TRANSPARENT)?;
        // The input window only routes mouse messages. It gets its own empty
        // DirectComposition target below, so it never paints (a plain
        // no-redirection window showed a white surface when it grew on hover)
        // while hit-testing stays normal — a layered alpha-0 window would be
        // click-through and the dock would stop reacting to the pointer.
        let input = create(WINDOW_EX_STYLE::default())?;
        // Clipboard history needs a window that lives as long as the message
        // loop, and the input window is the one that owns the queue. A failed
        // registration costs the history and nothing else, so it stays a trace.
        if unsafe {
            windows::Win32::System::DataExchange::AddClipboardFormatListener(input)
        }
        .is_err()
        {
            crate::trace::trace!("clipboard: listener registration failed");
        }
        muelle_shell::clipboard::set_logger(|line| crate::trace::line(format_args!("{line}")));
        if let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) {
            muelle_shell::clipboard::enable_recovery(
                &dir.join("Winova").join("clipboard-recovery.bin"),
            );
        }
        muelle_shell::clipboard::start();
        // Strip DWM's frame, rounding, shadow, and default Mica/system backdrop
        // on BOTH dock windows BEFORE `CreateDesktopWindowTarget`, and enable
        // DWM's live `HostBackdropBrush` on `visual`. With `card()` applied to
        // both windows:
        //   - `input` sitting behind `visual` does not paint a DWM plate into
        //     `visual`'s backdrop,
        //   - `visual`'s host backdrop clips strictly to the pill's
        //     `GeometricClip` (zero haze outside the bar),
        //   - the glass updates live at monitor refresh rate on the GPU (0% CPU)
        //     and stays visible in every screenshot tool (no `WDA_EXCLUDEFROMCAPTURE`).
        let system_dark = muelle_shell::darkmode::is_dark();
        crate::window_frame::card(input, system_dark);
        let dock_host_backdrop = crate::window_frame::card_backdrop(visual, system_dark);
        trace(
            "glass.log",
            &format!("dock_host_backdrop={dock_host_backdrop} (native live + screenshot-visible)"),
        );
        // Only exclude from capture on older Windows where `DWMWA_USE_HOSTBACKDROPBRUSH`
        // is unsupported and the bar must fall back to screen-capture glass.
        if !dock_host_backdrop && std::env::var_os("WINOVA_CAPTURE_VISIBLE").is_none() {
            let painted = windows::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(
                visual,
                windows::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE,
            );
            let mouse = windows::Win32::UI::WindowsAndMessaging::SetWindowDisplayAffinity(
                input,
                windows::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE,
            );
            trace(
                "glass.log",
                &format!("exclude_from_capture: visual={painted:?} input={mouse:?}"),
            );
        }

        let target = gfx
            .compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(visual, true)?;
        // The input window composites an empty root: it stays unpainted but
        // still receives the mouse (see the comment at its creation).
        let input_target = gfx
            .compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(input, true)?;
        let (window_thumb_tx, window_thumb_rx) = channel();

        muelle_config::migrate_legacy_folder();
        let mut config = load_config();
        // The system's light/dark mode is the source of truth at start-up.
        // Override in memory, and only write the file when it disagrees: a
        // machine whose theme was changed while Winova was not running would
        // otherwise keep a stale `dark` in config.json, and the next save from
        // the settings app would push that stale value back onto the system.
        // On an ordinary launch the file already agrees and nothing is written.
        if config.dark != system_dark {
            config.dark = system_dark;
            save_appearance(Some(system_dark), None);
        }
        set_reduce_motion(config.reduce_motion);
        apply_display_clock(&config);
        // How much a frame may cost, before any surface is built: the theme
        // below already has to know whether it may blur.
        let tier = crate::effects::resolve(config.effects, gfx.hardware());
        crate::effects::set(tier);
        crate::gfx::set_icon_plate_policy(config.icon_backplate, &config.icon_plate_overrides);
        // Said once, next to the adapter report: a machine that chose the
        // reduced tier on its own should not be a mystery.
        eprintln!(
            "winova: efectos {} ({:?})",
            match tier {
                crate::effects::Tier::Full => "completos",
                crate::effects::Tier::Lite => "reducidos",
            },
            config.effects
        );
        strings::set_language(config.language);
        let roster = roster_from(&config);
        let auto_hide = config.auto_hide;
        let hud_theme_key = (
            !config.dark,
            transparency_enabled(),
            crate::effects::blur(config.glass_blur),
        );
        let mut app = App {
            visual,
            input,
            gfx,
            target,
            _input_target: input_target,
            appbar: AppBar::register(visual, APPBAR_CALLBACK),
            work_area: WorkArea::new(),
            fullscreen: false,
            fullscreen_front: 0,
            fullscreen_handoff: None,
            fullscreen_loc_hook: HWINEVENTHOOK::default(),
            fullscreen_loc_target: (0, 0),
            repair: None,
            repairs: 0,
            away: None,
            game_mode: None,

            settled: None,
            roster,
            tracker: WindowTracker::default(),
            windows: Vec::new(),
            plate_brush: None,
            dock_host_backdrop,
            capture_visible: dock_host_backdrop
                || std::env::var_os("WINOVA_CAPTURE_VISIBLE").is_some(),
            plate_canvas: None,
            plate_bar: (0, 0, 0, 0),
            plate_capture: None,
            plate_monitor_origin: (0, 0),
            census: 0,
            tray_menu_watch: None,
            backdrop_dark: !backdrop_lit,
            backdrop_tries: 0,
            backdrop_spot,
            chromed: HashMap::new(),
            last_rects: HashMap::new(),
            entries: Vec::new(),
            icons: Visuals::new(visual, ASSETS_READY)?,
            downloads: downloads_folder(),
            bin_tier: 0,
            _bin_watch: BinWatch::register(input, BIN_CHANGED),
            _saver_watch: power::SaverWatch::new(input.0 as isize),
            pin_watch: muelle_shell::pins::watch(visual.0 as isize, PINS_CHANGED),
            assets: HashMap::new(),
            assets_for: (0.0, false, 0),
            placeholder: None,
            remove_label: None,
            drop_hint: None,
            config,
            slide: Spring::at(if auto_hide { 1.0 } else { 0.0 }, SLIDE_OMEGA),
            press: None,
            drag: None,
            incoming: Vec::new(),
            drag_over: false,
            spring: None,
            switching: false,
            switch_started: Instant::now(),
            switch_ended: None,
            launched: Instant::now(),
            update_tried: None,
            follow: None,
            pointed: false,
            pending_drop: None,
            bounces: HashMap::new(),
            sync_since: None,
            tray: None,
            tray_watch: None,
            tray_notify: 0,
            tray_announce_pending: false,
            desktop_minimized: None,
            hud_theme_key,
            // Made before the windows existed: DWM hands a window the backdrop
            // that is there when it is created, so the wallpaper layer has to
            // be up first. See `wait_for_backdrop`.
            desktop_host: desktop,
            runtime_started: false,
            runtime_reclaim_failed: false,
            minimized: Vec::new(),
            window_thumbs: HashMap::new(),
            window_thumb_pending: HashSet::new(),
            window_thumb_tx,
            window_thumb_rx,
            hit_region: None,
            flights: Vec::new(),
            flight_stages: Vec::new(),
            free_stages: Vec::new(),
            snapshots: Vec::new(),
            menubar: None,
            names: HashMap::new(),
            calmed: Vec::new(),
            started: false,
            stage: None,
            hovering: false,
            hovered: None,
            preview_candidate: None,
            preview: None,
            preview_hushed: None,
            menu_hush: false,
            cursor: 0.0,
            amount: Spring::at(0.0, HOVER_OMEGA),
            last_frame: Instant::now(),
        };
        // Nothing is photographed at start-up: the bar's glass is DWM's host
        // backdrop, which samples the desktop every frame by itself.
        // The genie's windows exist from the start: a minimize does not have
        // the time to build them while the window is off screen.
        if app.config.genie
            && let Some(monitor) = primary_monitor()
        {
            for _ in 0..MAX_FLIGHTS {
                if let Some(stage) = FlightStage::new(&app.gfx, monitor.screen) {
                    app.flight_stages.push(stage);
                }
            }
            app.free_stages = (0..app.flight_stages.len()).collect();
        }
        let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let _ = CONFIG_CHANGED.set(RegisterWindowMessageW(
            muelle_shell::dock_link::CONFIG_CHANGED,
        ));
        MAIN_WINDOW.store(visual.0 as isize, Ordering::Relaxed);
        // The dock inherits the "ignore Ctrl+C" attribute from its parent
        // (some tools enable it), so clear it to ensure Ctrl+C is handled.
        let _ = SetConsoleCtrlHandler(None, false);
        let _ = SetConsoleCtrlHandler(Some(on_console_ctrl), true);

        // Apps uninstalled while Winova was closed leave the dock.
        if app.prune_missing_pins() {
            save_settings(&app.roster, &app.config);
        }
        // Pins and unpins made on the Windows taskbar while Winova was closed.
        if let Err(error) = app.sync_taskbar_pins() {
            eprintln!("muelle: apps fijadas de la barra de Windows: {error:#}");
        }
        app.sync()?;
        // `sync` recomposes only when the list changes; run it unconditionally at startup.
        if app.stage.is_none() {
            app.refresh()?;
        }
        // The net under the window events: a window that dies without one, or a
        // rebuild that failed, is caught here instead of staying on screen.
        let _ = SetTimer(Some(input), RECONCILE_TIMER, RECONCILE_MS, None);
        // Dev aid: `WINOVA_LABEL_DEMO=1` parks the pointer on the first icon, so
        // the name bubble can be judged from a screenshot without a real hover.
        if std::env::var_os("WINOVA_LABEL_DEMO").is_some()
            && let Some(stage) = &app.stage
        {
            app.hovering = true;
            app.cursor = stage.icon * 0.5;
            app.place_windows()?;
        }
        // After the dock: creating the bar and reserving its strip take
        // 60-130 ms, which the dock no longer waits for.
        app.apply_menu_bar_setting();
        // Otherwise the bar shows no app name until the user switches windows.
        if let Err(error) = app.update_menu_bar_app() {
            eprintln!("muelle: barra superior: {error:#}");
        }

        // The shell notifies this window when a window is created, closed,
        // activated, or requests attention.
        let _ = SHELL_HOOK.set(RegisterWindowMessageW(w!("SHELLHOOK")));
        RegisterShellHookWindow(input).ok()?;
        // Delivered through this thread's message loop; no code runs in other processes.
        let minimize_hook = SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZEEND,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        MINIMIZE_HOOK.store(minimize_hook.0 as isize, Ordering::Relaxed);
        // Switching virtual desktops hides (cloaks) the windows of the one
        // left and shows those of the one entered, and no shell hook says so.
        let cloak_hook = SetWinEventHook(
            EVENT_OBJECT_CLOAKED,
            EVENT_OBJECT_UNCLOAKED,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        CLOAK_HOOK.store(cloak_hook.0 as isize, Ordering::Relaxed);
        // An app opening or closing. `RegisterShellHookWindow` above is the
        // shell's own announcement of that and needs Explorer to broadcast it;
        // this range is the window manager's, so it fires regardless.
        let window_hook = SetWinEventHook(
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_HIDE,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        WINDOW_HOOK.store(window_hook.0 as isize, Ordering::Relaxed);
        // The title arriving: a window created without one is invisible to the
        // list, and nothing else says it became an app window afterwards.
        let name_hook = SetWinEventHook(
            EVENT_OBJECT_NAMECHANGE,
            EVENT_OBJECT_NAMECHANGE,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        NAME_HOOK.store(name_hook.0 as isize, Ordering::Relaxed);
        // Alt+Tab: the switcher coming to the front. One event per window
        // switch, so it costs nothing while the user works in one app.
        let foreground_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        FOREGROUND_HOOK.store(foreground_hook.0 as isize, Ordering::Relaxed);
        // `SetWinEventHook` fails silently, and a dead hook looks exactly like
        // an app that never opened: the dock then only re-reads its window
        // list when some other event happens to ask for it. Record the four
        // handles once per run (0 = could not install).
        trace(
            "events.log",
            &format!(
                "hooks: minimizar={} cloak={} ventana={} nombre={} primerplano={}",
                minimize_hook.0 as isize,
                cloak_hook.0 as isize,
                window_hook.0 as isize,
                name_hook.0 as isize,
                foreground_hook.0 as isize
            ),
        );
        if let Err(error) = hotkeys::install(input.0 as isize) {
            eprintln!("winova: tecla Windows: {error:#}");
        }
        LAST_FRONT.store(tracker::foreground_window(), Ordering::Relaxed);
        let target: IDropTarget = DropTarget.into();
        RegisterDragDrop(input, &target)?;
        DROP_WINDOW.store(input.0 as isize, Ordering::Relaxed);

        // Start event-driven borderless GPU monitor capture for live frosted
        // glass; only arms `PLATE_LIVE_TIMER` if WGC is unavailable.
        app.setup_plate_capture();

        app.schedule_update();
        let hud_gfx = app.gfx.clone();
        // Same theme as the dock: the HUD is another surface of this shell,
        // so it can never come out dark while the dock is light.
        let hud_theme = Theme::for_config(
            !app.config.dark,
            crate::effects::blur(app.config.glass_blur) && transparency_enabled(),
        );
        if let Err(error) = hud::start(&hud_gfx, &hud_theme) {
            eprintln!("winova: HUD: {error:#}");
        }
        if let Err(error) = crate::notification_panel::start(&hud_gfx, &hud_theme) {
            eprintln!("muelle: panel de notificaciones: {error:#}");
        }
        if let Err(error) = crate::notification_banner::start(&hud_gfx, &hud_theme) {
            eprintln!("muelle: banner de notificaciones: {error:#}");
        }
        if let Err(error) = crate::island::start(
            &hud_gfx,
            app.config.dynamic_island,
            app.config.phone_sync.enabled,
            app.config.phone_sync.port,
        ) {
            eprintln!("winova: dynamic island: {error:#}");
        }
        if let Err(error) = crate::file_shelf::start(
            &hud_gfx,
            app.config.phone_sync.enabled,
            app.config.phone_sync.port,
        ) {
            eprintln!("winova: file shelf: {error:#}");
        }
        crate::sidecars::sync(&app.config);
        crate::ext_runtime::sync(app.config.extensions_enabled, app.config.dark);
        // When Winova is the login shell (no explorer.exe), launch the user's
        // Startup folder entries once per Windows session without blocking UI.
        if std::env::var_os("WINOVA_SKIP_STARTUP").is_none() {
            std::thread::spawn(|| {
                let launched = muelle_shell::shell_startup::run_user_startup_items();
                if launched > 0 {
                    eprintln!("winova: launched {launched} user startup item(s)");
                }
            });
        }
        let _ = windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(
            input,
            windows::Win32::System::RemoteDesktop::NOTIFY_FOR_THIS_SESSION,
        );
        let _notif_watch =
            muelle_shell::notifications::NotificationWatch::register(input, WM_NOTIF_CHANGED);
        if let Err(error) = crate::network_panel::start(&hud_gfx, &hud_theme) {
            eprintln!("winova: network: {error:#}");
        }
        if let Err(error) = crate::widgets::start(&hud_gfx, &hud_theme) {
            eprintln!("winova: widgets: {error:#}");
        }
        // Opens the gallery at start-up, for the screenshot probe: the panel is
        // reached by a right-click on the desktop, which a probe cannot do.
        if let Some(probe) = std::env::var_os("WINOVA_GALLERY_PROBE") {
            if let Err(error) = crate::widgets::open_gallery(&hud_gfx, !hud_theme.light) {
                eprintln!("winova: gallery: {error:#}");
            }
            let probe = probe.to_string_lossy();
            if probe.contains("drag") || probe.starts_with("hold") {
                crate::widgets::probe_gallery_drag();
            }
        }
        if let Err(error) = crate::search_panel::start(&app.gfx, main_window(), app.config.dark) {
            eprintln!("winova: search panel: {error:#}");
        }
        // Opens the search panel for the screenshot probe: a hotkey cannot be
        // pressed from here, and the panel is the densest type in the shell.
        if std::env::var("WINOVA_SEARCH_PROBE").as_deref() == Ok("show") {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(2_500));
                // SAFETY: a read-only lookup of a class this process made.
                let found = FindWindowW(w!("WinovaSearch"), PCWSTR::null());
                if let Ok(hwnd) = found {
                    let _ = PostMessageW(Some(hwnd), 0x8000 + 91, WPARAM(0), LPARAM(0));
                }
            });
        }
        if let Err(error) = crate::control_center::start(
            &app.gfx,
            app.config.dark,
            crate::effects::blur(app.config.glass_blur) && transparency_enabled(),
        ) {
            eprintln!("winova: control centre: {error:#}");
        }
        // The Launchpad is built now, while nothing is waiting for it: the
        // first Win press then costs a show, not a window and 350 tiles.
        crate::launchpad::prepare(&app.gfx, main_window());
        // Hops the first icon at start-up, for the screenshot probe: a bounce
        // needs a click, and no probe can click (§3 red line). Also the only
        // way to see the hit region open over the bar, because `GetWindowRgn`
        // is readable but the region only opens while a hop is in flight.
        if std::env::var_os("WINOVA_BOUNCE_PROBE").is_some()
            && let Some(id) = app.entries.first().and_then(|entry| entry.id.clone())
        {
            app.start_bounce(id, Some(bounce::HOP_SECONDS * 12.0));
        }
        GFX.set(Some(app.gfx.clone()));
        APP.set(Some(app));
    }

    // Hiding the taskbar is a synchronous Explorer call that takes 50–500 ms
    // depending on load. Run it off the UI thread after the dock is visible.
    let visual_window = MAIN_WINDOW.load(Ordering::Relaxed);
    query_bin_in_background();
    let taking_over = thread::spawn(move || {
        taskbar::take_over();
        // SAFETY: Only a message is sent; if the window no longer exists, the call has no effect.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(visual_window as *mut _)),
                TASKBAR_TAKEN,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });

    message_loop();
    crate::screen_time::flush_now();
    crate::wallpaper::stop();
    crate::search_panel::stop();
    crate::control_center::stop();
    crate::notification_banner::stop();
    crate::notification_panel::stop();
    crate::network_panel::stop();
    crate::widgets::stop();
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::WTSUnRegisterSessionNotification(HWND(
            DROP_WINDOW.load(Ordering::Relaxed) as *mut _,
        ));
    }
    hud::stop();
    hotkeys::uninstall();
    // SAFETY: The drop target was registered on this window in this thread.
    unsafe {
        let _ = RevokeDragDrop(HWND(DROP_WINDOW.load(Ordering::Relaxed) as *mut _));
        for hook in [
            &MINIMIZE_HOOK,
            &CLOAK_HOOK,
            &FOREGROUND_HOOK,
            &WINDOW_HOOK,
            &NAME_HOOK,
        ] {
            let _ = UnhookWinEvent(HWINEVENTHOOK(hook.load(Ordering::Relaxed) as *mut _));
        }
    }
    APP.with_borrow_mut(|app| {
        if let Some(app) = app {
            app.restore_transitions();
        }
    });
    APP.set(None);
    GFX.set(None);
    // SAFETY: Balances `OleInitialize` above, on the same thread.
    unsafe { OleUninitialize() };
    // Wait for taskbar takeover to finish before restoring it.
    let _ = taking_over.join();
    Ok(())
}

#[cfg(test)]
mod preview_tests {
    use super::previewable_windows;
    use muelle_shell::tracker::TrackedWindow;

    fn window(hwnd: isize, app: &str, minimized: bool) -> TrackedWindow {
        TrackedWindow {
            hwnd,
            app_id: app.to_owned(),
            minimized,
            pid: 0,
        }
    }

    #[test]
    fn preview_skips_minimized_windows_so_no_card_is_empty() {
        let windows = [
            window(1, "a.exe", false),
            window(2, "a.exe", true),
            window(3, "b.exe", false),
        ];
        assert_eq!(previewable_windows(&windows, "a.exe"), vec![1]);
        assert_eq!(previewable_windows(&windows, "b.exe"), vec![3]);
    }

    #[test]
    fn an_app_with_one_live_window_gets_no_preview() {
        // Two windows, one minimized: there is nothing to choose between, and
        // a single card of the live window duplicates what the click does.
        let windows = [window(1, "a.exe", false), window(2, "a.exe", true)];
        assert_eq!(previewable_windows(&windows, "a.exe").len(), 1);
    }
}

#[cfg(test)]
mod performance_tests {
    use super::BinQueryGate;

    #[test]
    fn recycle_notifications_share_one_scan_and_preserve_the_last_change() {
        let gate = BinQueryGate::new();
        assert!(gate.request());
        gate.begin_pass();
        for _ in 0..10_000 {
            assert!(!gate.request());
        }
        assert!(gate.needs_another_pass());
        gate.begin_pass();
        assert!(!gate.needs_another_pass());
        assert!(gate.request());
    }

    #[test]
    fn quiet_recycle_scan_allows_the_next_independent_scan() {
        let gate = BinQueryGate::new();
        assert!(gate.request());
        gate.begin_pass();
        assert!(!gate.needs_another_pass());
        assert!(gate.request());
    }
}

#[cfg(test)]
mod switcher_tests {
    use super::selection_after_closing;

    #[test]
    fn selection_after_closing_should_keep_its_place_in_the_list() {
        // Nothing closed.
        assert_eq!(selection_after_closing(1, &[true, true, true]), Some(1));
        // A window before the selection closes: the selection moves up one.
        assert_eq!(selection_after_closing(2, &[true, false, true]), Some(1));
        // A window after it closes: nothing moves.
        assert_eq!(selection_after_closing(0, &[true, true, false]), Some(0));
        // The selected window closes: the next one takes its place.
        assert_eq!(selection_after_closing(1, &[true, false, true]), Some(1));
        // The selected window was the last: the new last one.
        assert_eq!(selection_after_closing(2, &[true, true, false]), Some(1));
        // Everything closed.
        assert_eq!(selection_after_closing(0, &[false, false]), None);
    }
}

#[cfg(test)]
mod dock_fit_tests {
    use super::{Entry, Role, fit_icon_size};
    use muelle_core::layout::ItemKind;
    use windows::Win32::Foundation::RECT;

    const SCREEN: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    fn icons(count: usize) -> Vec<Entry> {
        (0..count)
            .map(|index| Entry {
                kind: ItemKind::Icon,
                id: Some(format!("app{index}")),
                role: Role::App,
                running: false,
            })
            .collect()
    }

    #[test]
    fn fit_icon_size_should_keep_the_configured_size_while_it_fits() {
        assert_eq!(fit_icon_size(53, 86, true, &icons(5), SCREEN, 1.0).0, 53);
    }

    #[test]
    fn fit_icon_size_should_shrink_only_after_the_dock_would_overflow() {
        assert_eq!(fit_icon_size(53, 86, false, &icons(20), SCREEN, 1.0).0, 53);
        let (fitted, max_scale) = fit_icon_size(53, 86, true, &icons(60), SCREEN, 1.0);
        assert!(fitted < 53, "60 icons cannot fit at {fitted}px");
        assert!(fitted >= 20);
        assert!(max_scale >= 1.0);
    }

    #[test]
    fn fit_icon_size_should_never_go_below_the_floor() {
        let (fitted, max_scale) = fit_icon_size(53, 86, true, &icons(400), SCREEN, 1.0);
        assert_eq!(fitted, 20);
        assert!((max_scale - 1.0).abs() <= f32::EPSILON);
    }

    #[test]
    fn fit_icon_size_prevents_magnified_horizontal_overflow() {
        // Enough icons that resting width fits at 53px, yet full magnification
        // would push edges past screen margins unless shrunk or clamped.
        let entries = icons(24);
        let (fitted, max_scale) = fit_icon_size(53, 96, true, &entries, SCREEN, 1.0);
        let shrink = fitted as f32 / 53.0;
        let metrics = muelle_core::layout::Metrics {
            icon: fitted as f32,
            gap: muelle_core::layout::Metrics::DEFAULT.gap * shrink,
            padding: muelle_core::layout::Metrics::DEFAULT.padding * shrink,
            separator_width: muelle_core::layout::Metrics::DEFAULT.separator_width * shrink,
            separator_margin: muelle_core::layout::Metrics::DEFAULT.separator_margin * shrink,
        };
        let kinds: Vec<ItemKind> = entries.iter().map(|e| e.kind).collect();
        let rest_w = muelle_core::layout::layout(&kinds, &metrics).width;
        let growth =
            (max_scale - 1.0) * super::RANGE_IN_ICONS * (metrics.icon + metrics.gap);
        let available = (SCREEN.right - SCREEN.left) as f32 - 2.0 * super::DOCK_SCREEN_MARGIN;
        assert!(
            rest_w + growth <= available + 0.5,
            "magnified width {} exceeds available {available}",
            rest_w + growth
        );
    }
}

#[cfg(test)]
mod shell_fix_tests {
    use super::{
        DesktopStep, desktop_step, file_manager_path, is_immersive_color_set, needs_hud_restart,
        tray_needs_rebind,
    };

    // §5.5.1 #3: a rebuilt menu bar (new HWND) rebinds the watcher and host.
    #[test]
    fn tray_rebinds_only_when_the_menu_bar_hwnd_changed() {
        assert!(tray_needs_rebind(0, 1234)); // first bind
        assert!(tray_needs_rebind(1234, 5678)); // rebuilt bar
        assert!(!tray_needs_rebind(1234, 1234)); // same window, no churn
    }

    // §5.5.1 #4: a system theme change rebuilds the HUD even with fixed config.
    #[test]
    fn hud_restarts_on_a_system_light_or_transparency_change() {
        let key = (false, true, true);
        // Same inputs: no rebuild.
        assert!(!needs_hud_restart(key, false, true, true));
        // The user switched the surface to light: rebuild.
        assert!(needs_hud_restart(key, true, true, true));
        // System turned transparency off: rebuild.
        assert!(needs_hud_restart(key, false, false, true));
        // The frosted switch moved: rebuild.
        assert!(needs_hud_restart(key, false, true, false));
    }

    #[test]
    fn immersive_color_set_name_is_recognized() {
        assert!(is_immersive_color_set("ImmersiveColorSet"));
        assert!(!is_immersive_color_set("Environment"));
        assert!(!is_immersive_color_set(""));
    }

    // Show desktop: first click minimizes the live set, next restores it.
    #[test]
    fn show_desktop_minimizes_then_restores_the_saved_set() {
        let live = [10isize, 20, 30];
        // No saved set: minimize what is on screen.
        assert_eq!(
            desktop_step(None, &live),
            DesktopStep::Minimize(live.to_vec())
        );
        // A saved set: restore exactly it, regardless of what is live now.
        let saved = [10isize, 30];
        assert_eq!(
            desktop_step(Some(&saved), &[99]),
            DesktopStep::Restore(saved.to_vec())
        );
        // An empty saved set still toggles back to "not shown".
        assert_eq!(desktop_step(Some(&[]), &live), DesktopStep::Restore(vec![]));
    }

    #[test]
    fn win_e_prefers_winova_fileman_and_falls_back_to_explorer() {
        assert_eq!(file_manager_path(true), "winova-fileman");
        assert_eq!(file_manager_path(false), "explorer.exe");
    }

    #[test]
    fn visual_region_above_is_zero_at_rest_and_tight_during_bounce_and_collapse() {
        // Resting dock: 0 px above the pill — zero interference with app windows.
        assert_eq!(super::visual_region_above(false, false, 60, 48, 0, 0, 8), 0);
        // Non-hover bounce: never reserves the 60 px hover label + 44 px shadow.
        assert_eq!(super::visual_region_above(false, false, 60, 48, 0, 28, 8), 36);
        // Collapse after mouse leave: tracks shrinking rise, drops hover label immediately.
        assert_eq!(super::visual_region_above(false, true, 60, 48, 20, 0, 8), 28);
        // Active hover: reserves label + rise + bounce without extra shadow above label.
        assert_eq!(super::visual_region_above(true, true, 60, 48, 48, 28, 8), 136);
    }
}

