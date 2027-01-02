#![allow(dead_code)]
//! The desktop icon layer (v1): icons drawn by us on our own window.
//!
//! Production: the window exists only while Explorer is gone. It is inserted
//! directly above our `Progman` (the WPE wallpaper host), so icons sit over
//! the wallpaper and under every app window. Preview: the same window is
//! placed above Explorer's own desktop for screenshots; it is a development
//! aid, not a shell replacement.
//!
//! Rules honoured here: no injection, no hooks, no synthetic input, no webview.
//! Shell behaviour (open, context menu, rename/recycle/new folder, drop) goes
//! through public COM in `desktop_shell`; this file only draws and routes
//! messages.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    mem::{ManuallyDrop, size_of},
    os::windows::ffi::OsStrExt,
    ptr,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    thread,
};

/// `drag_log!(...)`: one drag diagnostic line, gated by `WINOVA_DRAG_DIAG`.
/// Defined here because `macro_rules!` only applies to the code below it.
macro_rules! drag_log {
    ($($arg:tt)*) => {
        drag_log(core::format_args!($($arg)*))
    };
}

use anyhow::Result;
use muelle_shell::file_actions::{self, Extension};
use std::path::{Path, PathBuf};
use windows::{
    UI::{
        Color,
        Composition::{
            Compositor, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
            VisualCollection,
        },
    },
    Win32::{
        Foundation::{
            COLORREF, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
            DV_E_FORMATETC, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HANDLE, HINSTANCE, HWND,
            LPARAM, LRESULT, OLE_E_ADVISENOTSUPPORTED, POINT, POINTL, RECT, S_FALSE, SIZE, S_OK,
            WPARAM,
        },
        Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
            ReleaseDC, ScreenToClient, SelectObject,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
            FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            ReadDirectoryChangesW,
        },
        System::{
            Com::{
                CoGetCallerTID, CoTaskMemFree, DATADIR_GET, DVASPECT_CONTENT, FORMATETC,
                IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl,
                IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
            },
            DataExchange::GetClipboardFormatNameW,
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::{
                CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE,
                DROPEFFECT_NONE, DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget,
                IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
            },
            SystemInformation::GetTickCount64,
            SystemServices::{MK_CONTROL, MK_LBUTTON, MODIFIERKEYS_FLAGS},
            Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId},
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            Input::{
                Ime::{
                    CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR, HIMC,
                    IME_COMPOSITION_STRING, ImmGetCompositionStringW, ImmGetContext,
                    ImmReleaseContext, ImmSetCompositionWindow,
                },
                KeyboardAndMouse::{
                    GetAsyncKeyState, GetCapture, GetDoubleClickTime, GetKeyState, ReleaseCapture,
                    SetActiveWindow, SetCapture, SetFocus, VK_A, VK_C, VK_CONTROL, VK_DELETE,
                    VK_DOWN, VK_ESCAPE, VK_F2, VK_LEFT, VK_LBUTTON, VK_N, VK_RBUTTON, VK_RETURN,
                    VK_RIGHT, VK_SHIFT, VK_UP, VK_V, VK_X,
                },
            },
            Shell::{
                Common::ITEMIDLIST, DROPFILES, DragQueryFileW, HDROP, IShellItem,
                SHCreateDataObject, SHCreateItemFromParsingName, SHGetIDListFromObject,
            },
            WindowsAndMessaging::{
                ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, CS_DBLCLKS, CreateWindowExW,
                DefWindowProcW, DestroyWindow, EndMenu, FindWindowExW, FindWindowW, GA_ROOT,
                GW_HWNDNEXT, GW_HWNDPREV,
                GWL_EXSTYLE, GWLP_USERDATA, GetAncestor, GetClassNameW, GetCursorPos,
                GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindow,
                GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, GUITHREADINFO, HTCLIENT, HTTRANSPARENT, HWND_BOTTOM,
                IsWindowVisible,
                KillTimer, LWA_ALPHA, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
                SM_CXDOUBLECLK, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
                SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow,
                SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WM_APP, WM_CHAR,
                WM_DESTROY, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
                WM_INITMENUPOPUP, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MEASUREITEM,
                WM_MENUCHAR, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_TIMER, WNDCLASSW,
                WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
                WS_POPUP, WS_VISIBLE, WindowFromPoint,
            },
        },
    },
    core::{BOOL, HRESULT, HSTRING, Interface, Ref, Result as WinResult, implement, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    desktop_shell as shell,
    gfx::{Gfx, Ink, LabelBrush},
    shell_work::{self, Action},
};

/// Menu commands for the desktop's own context menu.
const ICON_OPEN: u32 = 1;
const ICON_OPEN_WITH: u32 = 2;
const ICON_REVEAL: u32 = 3;
const ICON_RENAME: u32 = 4;
const ICON_DELETE: u32 = 5;
const ICON_PROPERTIES: u32 = 6;
const ICON_COMPRESS: u32 = 7;
const ICON_REFRESH: u32 = 8;
const ICON_PRINT: u32 = 9;
const ICON_COPY: u32 = 10;
const ICON_CUT: u32 = 11;
const ICON_COPY_PATH: u32 = 12;
const ICON_TERMINAL: u32 = 13;
const ICON_CREATE_SHORTCUT: u32 = 14;
const BG_PASTE: u32 = 40;
const BG_NEW_FOLDER: u32 = 41;
const BG_NEW_TEXT: u32 = 42;
const BG_TERMINAL: u32 = 43;
const BG_DISPLAY: u32 = 44;
const BG_WALLPAPER: u32 = 51;
const BG_ARRANGE_AUTO: u32 = 45;
const BG_ARRANGE_FREE: u32 = 46;
const BG_REFRESH: u32 = 47;
const BG_CUSTOMIZE: u32 = 48;
const BG_SHOW_ICONS: u32 = 49;
const BG_WIDGETS: u32 = 50;
const BG_ORGANIZE_DESKTOP: u32 = 52;
const BG_UNDO_ORGANIZE: u32 = 53;
const SEND_TO_BASE: u32 = 20;
const SEND_TO_MAX: u32 = SEND_TO_BASE + 7;
const EXTENSION_BASE: u32 = 200;

/// The letter each row answers to while its menu is open, and the one drawn at
/// the panel's right edge.
///
/// One letter per *panel*, not per command — `打印` is P in the file menu and
/// `粘贴` is P in the desktop menu, the way native menus have always done it.
/// The letters are Latin initials (`打开` → O, `打开方式` → W) because a Chinese
/// label has no letter of its own to underline; where two rows in one panel
/// want the same initial, the less obvious one gives way (`删除` → D, `重命名`
/// → R, `刷新` → F).
///
/// Only rows that also have a real key of their own get a letter. A panel where
/// every row carries one reads as a keyboard crib sheet and has lost the point
/// of the column: the letter is a convenience for the two or three verbs a hand
/// already knows, not a label printed twice.
pub(crate) fn shortcut(command: u32) -> Option<char> {
    Some(match command {
        // The verbs with a key elsewhere in the shell.
        ICON_RENAME => 'r',
        ICON_DELETE => 'd',
        ICON_REFRESH => 'f',
        BG_PASTE => 'p',
        BG_REFRESH => 'f',
        // Everything else — opening, printing, dialogs, the arrangement
        // switches — is reached with the arrow keys or the pointer. Programs'
        // own verbs are not ours to name either.
        _ => return None,
    })
}

/// Hidden test hooks: force a refresh and print the current layout.
const WM_REFRESH: u32 = WM_APP + 70;
const WM_DUMP: u32 = WM_APP + 71;
const WM_ITEMS: u32 = WM_APP + 72;
/// The extensions worker has read a file's third-party verbs.
const WM_EXTENSIONS: u32 = WM_APP + 73;
/// The shell's light/dark switch changed. The menu reads this window's copy of
/// it, and a stale copy is why a light shell kept opening a dark menu.
const WM_THEME: u32 = WM_APP + 75;
/// The settings window flipped a switch: persist and rebuild.
pub(crate) const WM_PREFS: u32 = WM_APP + 77;
/// The dock's single `BinWatch` resolved a new fill tier for the recycle bin.
const WM_BIN_TIER: u32 = WM_APP + 78;
/// The clipboard worker has read the files waiting to be pasted; the UI
/// thread picks them up from the pending slot and decides whether to ask.
const WM_PASTE_READY: u32 = WM_APP + 79;
/// The clipboard worker detected a change in the set of cut paths.
const WM_CUT_STATE: u32 = WM_APP + 81;
/// Desktop widgets were added, removed, moved, or resized; relayout icons.
pub(crate) const WM_WIDGETS_CHANGED: u32 = WM_APP + 82;
/// Pure alpha fade for cut items (matches Explorer `LVIS_CUT` and Finder).
const CUT_OPACITY: f32 = 0.50;
/// Allows our own `reassert_now` / `reseat_hit` / `seat_under_hit` calls to
/// adjust Z-order while blocking `SetForegroundWindow` (during inline rename)
/// from lifting the full-screen `WinovaDesktop` above application windows.
static ALLOW_RESTACK: AtomicBool = AtomicBool::new(false);
struct RestackGuard;
impl RestackGuard {
    fn enter() -> Self {
        ALLOW_RESTACK.store(true, Ordering::Release);
        Self
    }
}
impl Drop for RestackGuard {
    fn drop(&mut self) {
        ALLOW_RESTACK.store(false, Ordering::Release);
    }
}
static CUT_PATHS: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
fn cut_paths_store() -> &'static Mutex<HashSet<String>> {
    CUT_PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn spawn_clipboard_probe(desk_hwnd: isize) {
    if CLIP_WATCH_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    thread::spawn(move || {
        let (paths, cut) = file_actions::clipboard_files_with_effect();
        CLIPBOARD_READY.store(!paths.is_empty(), Ordering::Relaxed);
        let next_cut: HashSet<String> = if cut {
            paths
                .into_iter()
                .map(|p| p.to_string_lossy().to_lowercase())
                .collect()
        } else {
            HashSet::new()
        };
        let changed = if let Ok(mut slot) = cut_paths_store().lock() {
            if *slot != next_cut {
                *slot = next_cut;
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            // SAFETY: value-only notification posted to our own live desktop window.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(desk_hwnd as *mut _)),
                    WM_CUT_STATE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        CLIP_WATCH_RUNNING.store(false, Ordering::Release);
    });
}

/// The rows of both context menus, with their keys, live in
/// [`crate::menu_prefs`]: the menus read their switches from there and the
/// settings window writes them, so the list has one home.
const TIMER_PREVIEW: usize = 97;
/// Samples the cursor and the mouse buttons: the layer is click-through, so
/// Windows never sends it a mouse message (see [`Pointer`]).
const TIMER_INPUT: usize = 98;
/// One poll per frame at 60 Hz; the same latency a mouse message would have.
const INPUT_POLL_MS: u32 = 16;
/// Reasserts visibility for a few seconds after startup (something hides the
/// window with a single SWP_HIDEWINDOW right after it appears).
const TIMER_RESHOW: usize = 96;
/// Dev aid: opens the menu once the extension worker has had time to finish.
const TIMER_MENU_PROBE: usize = 95;
/// Dev aid: `WINOVA_MENU_SETTINGS=1` opens the switch window on its own, so a
/// script can photograph a surface nobody can click.
const TIMER_SETTINGS_PROBE: usize = 94;
/// Startup ticks at [`RESHOW_START_MS`]: Wallpaper Engine claims the host a
/// moment after it appears and can reorder the desktop band.
static RESHOW_TICKS: AtomicU32 = AtomicU32::new(10);
/// Interval of the startup reasserts.
const RESHOW_START_MS: u32 = 500;
/// Interval of the permanent watch that follows them.
///
/// The layer used to stop reasserting after five seconds, and that was wrong:
/// the wallpaper host reorders the band again whenever a wallpaper or the
/// display mode changes, and something in the shell hides the window with a
/// single `SWP_HIDEWINDOW`. The icons then stayed gone until an Alt+Tab forced
/// a full repaint. The watch is a handful of window queries twice a second and
/// only acts when the placement is actually wrong.
const RESHOW_WATCH_MS: u32 = 2000;
/// First follow-up after a foreground change. The immediate attempt almost
/// always lands too early.
const REASSERT_FIRST_MS: u64 = 16;
/// Spacing of the follow-ups.
const REASSERT_STEP_MS: u64 = 32;
/// How long the follow-ups keep going.
const REASSERT_WINDOW_MS: u64 = 600;
const TIMER_CARET: usize = 99;
const CARET_BLINK: u32 = 530;
const DRAG_START: f32 = 4.0;
/// When the next follow-up re-attach is due, in `GetTickCount64` milliseconds.
///
/// The foreground transition that drops the composition completes *after* it
/// is signalled, and by an amount that varies with what DWM is animating, so a
/// single attempt is not enough: re-attach a few times over the following
/// second and a half.
static REASSERT_NEXT: AtomicU64 = AtomicU64::new(0);
/// Dev aid: how many times the layer was re-attached since a band started, and
/// when it started. Written to `%LOCALAPPDATA%\Winova\band.log` when
/// `WINOVA_BAND_DIAG` is set, so a gesture the user drives can be measured
/// without a second screen recorder.
static BAND_REASSERTS: AtomicU64 = AtomicU64::new(0);
static BAND_STARTED: AtomicU64 = AtomicU64::new(0);
/// End of the follow-up window.
static REASSERT_UNTIL: AtomicU64 = AtomicU64::new(0);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Latest recycle-bin fill tier reported by the dock's single `BinWatch`
/// (`u8::MAX` until the first query completes).
static KNOWN_BIN_TIER: AtomicU8 = AtomicU8::new(u8::MAX);
/// One enumeration at a time: shell calls are slow (or hang) while Explorer
/// is gone, and they must never run on the UI thread.
static LOADING: AtomicBool = AtomicBool::new(false);
static RELOAD_PENDING: AtomicBool = AtomicBool::new(false);
static WATCH_STOP: AtomicBool = AtomicBool::new(false);
/// Per-watcher stop event handles signaled by `stop_watchers` to wake
/// overlapped `ReadDirectoryChangesW` without ever double-closing `dir_handle`.
static WATCH_STOP_EVENTS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
static CLIP_WATCH_STOP: AtomicBool = AtomicBool::new(false);
static CLIP_WATCH_RUNNING: AtomicBool = AtomicBool::new(false);
/// Dev aid only: keeps `WINOVA_DESKTOP_SELECT` from re-selecting on every
/// reload.
static SELECT_ONCE: AtomicBool = AtomicBool::new(false);
/// Set by the async "New folder" action; consumed on the next reload to open
/// rename mode on the freshly created folder.
static PENDING_EDIT: Mutex<Option<String>> = Mutex::new(None);
/// Dev aid: `WINOVA_DESKTOP_GRAB=1` takes the foreground once after the first
/// load, which is the only way to test the keyboard path without clicking.
static GRAB_ONCE: AtomicBool = AtomicBool::new(false);
/// Tick (ms) until which the foreground is re-taken on every poll. `0` means
/// no grab is in progress. Only an inline rename uses it now: it needs the
/// keyboard for an IME sequence, and a rename is a modal state the user
/// entered deliberately.
static GRAB_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Tick (ms) until which desktop keyboard verbs are accepted without the
/// desktop holding the foreground. A press on the desktop arms it; a press
/// anywhere else clears it, so a key meant for another application is never
/// taken for a desktop verb.
static DESK_ACTIVE_UNTIL: AtomicU64 = AtomicU64::new(0);
/// How long a desktop press keeps the keyboard verbs armed. Long enough to
/// click an icon and then reach for F2 or Delete, short enough that the armed
/// window is gone by the time the user is typing elsewhere.
const DESK_KEYS_MS: u64 = 6_000;
/// Dev aid: `WINOVA_DESKTOP_MENU=1` opens the background menu once, at a fixed
/// point — a visual check for a surface nobody can click from a script.
static MENU_PROBE: AtomicBool = AtomicBool::new(false);
const GRAB_RETRY_MS: u64 = 400;
/// Files read from the clipboard on a worker, waiting for the UI thread to
/// place them (or to ask about names already taken on the desktop). Holds the
/// paths, whether the clipboard said "cut" (move) or not (copy), and where
/// they are headed.
static PASTE_REQUEST: Mutex<Option<(Vec<PathBuf>, bool, PathBuf)>> = Mutex::new(None);
/// Whether the clipboard holds files, refreshed by a worker. Reading the
/// clipboard on the UI thread blocks while another app holds it, which froze
/// the whole shell on every desktop right-click — the menu only reads this.
static CLIPBOARD_READY: AtomicBool = AtomicBool::new(false);
/// `vk << 32 | tick` of the last shortcut the window procedure handled, so the
/// poll does not repeat it.
static KEY_HANDLED: AtomicU64 = AtomicU64::new(0);
/// Last time the key poll printed a heartbeat (diagnostics only).
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
/// How long after the window procedure handled a key the poll must stay quiet.
const KEY_DEDUPE_MS: u64 = 250;

thread_local! {
    /// A native `TrackPopupMenuEx` is up. That one really is modal — it runs a
    /// loop of its own — so the poll has to end it when the user clicks away.
    /// The drawn menu needs no flag: it is fed by the shell's message loop and
    /// asks `crate::menu::is_open()`.
    static NATIVE_MENU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Last sampler state, so the poll probe prints on change only.
    static POLL_LAST: std::cell::Cell<(i32, i32, bool, bool)> =
        const { std::cell::Cell::new((i32::MIN, i32::MIN, false, false)) };
    /// Last menu key sample, for the falling edges the poll turns into presses.
    static MENU_KEY_DOWN: std::cell::Cell<[bool; 6]> = const { std::cell::Cell::new([false; 6]) };
    /// Dev aid: the menu request waiting for the third-party verbs to land.
    /// The verbs are read on a worker, so opening the menu on the first frame
    /// would photograph it without them.
    static PROBE_MENU: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The press the hit-test proxy is holding: icon index, and where it
    /// started in client pixels. `None` between drags.
    static HIT_PRESS: std::cell::Cell<Option<(usize, f32, f32)>> =
        const { std::cell::Cell::new(None) };
    /// The window that had the foreground when a drag-out claimed it, kept so
    /// the foreground can be handed back when the OLE loop ends. A cancelled
    /// drag, or one that lands on the wallpaper, never produces a target to
    /// take it over, and a full-screen `NOACTIVATE` layer left as the
    /// foreground window is what made the user's front window stop responding.
    static HIT_RESTORE_FG: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// The desktop window handle, if the layer is running.
#[must_use]
pub fn window() -> Option<HWND> {
    let raw = WINDOW.load(Ordering::Acquire);
    (raw != 0).then_some(HWND(raw as *mut _))
}

#[must_use]
pub fn is_running() -> bool {
    window().is_some()
}

/// Tells the layer that the shell's light/dark switch changed (posted; safe
/// from any thread). Without it the layer kept the value it was born with, and
/// a light shell went on opening a dark menu until the next restart.
pub fn set_theme(dark: bool) {
    if let Some(hwnd) = window() {
        // SAFETY: Our own window; posting only.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_THEME, WPARAM(usize::from(dark)), LPARAM(0));
        }
    }
}

/// Updates the desktop's Recycle Bin icon in place from the dock's single
/// `BinWatch` query (no second `SHChangeNotifyRegister`, no full desktop
/// re-enumeration).
pub fn set_bin_tier(tier: u8) {
    let tier = tier.min(crate::trash::MAX_TIER as u8);
    KNOWN_BIN_TIER.store(tier, Ordering::Release);
    if let Some(hwnd) = window() {
        // SAFETY: Our own window; posting only.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_BIN_TIER, WPARAM(usize::from(tier)), LPARAM(0));
        }
    }
}

/// The last bin fill tier resolved by the dock, if any.
#[must_use]
pub(crate) fn known_bin_tier() -> Option<u8> {
    let value = KNOWN_BIN_TIER.load(Ordering::Acquire);
    (value != u8::MAX).then_some(value)
}

/// Asks the layer to re-enumerate and redraw (posted; safe from any thread).
pub fn refresh() {
    if let Some(hwnd) = window() {
        // SAFETY: Our own window; posting only.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

/// Starts the layer. `above` is the window to be placed directly under ours
/// (our `Progman` in production, Explorer's for preview).
pub fn start(gfx: &Gfx, above: Option<HWND>, preview: bool, dark: bool) -> Result<HWND> {
    if let Some(hwnd) = window() {
        return Ok(hwnd);
    }
    // SAFETY: Registration is idempotent; a failure here means the class
    // already exists, which is fine.
    let instance = unsafe { GetModuleHandleW(None)? };
    let class = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: HINSTANCE(instance.0),
        lpszClassName: w!("WinovaDesktop"),
        ..Default::default()
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::RegisterClassW(&class);
    }
    // SAFETY: Read-only metrics of the virtual screen.
    let (x, y, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    // SAFETY: Class registered above; strings are static; the window is
    // created hidden and shown without activation afterwards.
    let hwnd = unsafe {
        CreateWindowExW(
            // `LAYERED | TRANSPARENT` is what makes the window invisible to
            // hit-testing for *other* processes (Explorer and the Wallpaper
            // Engine input hook inside it). `NOREDIRECTIONBITMAP` keeps the
            // DirectComposition presentation path, so the cost stays where it
            // was. Without `LAYERED`, `TRANSPARENT` alone changes nothing
            // outside our own thread — that was the bug.
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT,
            w!("WinovaDesktop"),
            w!("Winova Desktop"),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
    }?;

    let scale = {
        // SAFETY: Our own window.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    };
    // The work area already excludes the AppBar reservations of the menu bar
    // and the dock. Laying the grid out over the whole screen instead put the
    // last row of icons underneath the dock.
    let mut work = RECT::default();
    // SAFETY: `work` is a live RECT written by the call.
    let work_ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    let (work_top, work_height) = if work_ok && work.bottom > work.top {
        (
            work.top as f32 / scale,
            (work.bottom - work.top) as f32 / scale,
        )
    } else {
        (0.0, height as f32 / scale)
    };

    let target = unsafe {
        gfx.compositor
            .cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, false)?
    };
    let root = gfx.compositor.CreateContainerVisual()?;
    // WinRT Composition clips each visual to its own size: a container left
    // at 0×0 swallows every child, which is why nothing appeared before.
    root.SetSize(Vector2::new(width as f32, height as f32))?;
    target.SetRoot(&root)?;
    // SAFETY: OLE is initialized on the UI thread by `app::run`. The drawing
    // layer is click-through, so the shell's hit test never routes a drop to
    // it — the proxy window (`create_hit_window`) and, with Explorer gone, our
    // own `Progman`/`WorkerW` take that role. Registering on this window too
    // keeps the previous behaviour and costs nothing.
    let drop_target = attach_drop_target(hwnd);
    if drop_target.is_none() {
        drag_log!("[drop] drawing window: RegisterDragDrop refused");
    }

    let (extension_requests, extension_worker) = std::sync::mpsc::channel::<PathBuf>();
    let (extension_sender, extension_results) =
        std::sync::mpsc::channel::<(PathBuf, Vec<Extension>)>();
    let wake = hwnd.0 as isize;
    thread::spawn(move || {
        while let Ok(path) = extension_worker.recv() {
            let rows = file_actions::extensions(&path).unwrap_or_default();
            let _ = extension_sender.send((path, rows));
            // SAFETY: `wake` is the window handle as a number, because a thread
            // cannot borrow it.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(wake as *mut core::ffi::c_void)),
                    WM_EXTENSIONS,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
    // Clipboard state for the background menu's Paste row. `OpenClipboard`
    // waits for whoever holds the clipboard; doing that in the 16 ms input
    // poll (on right-button release) froze the shell. Keep at most one worker
    // and stop it cleanly when the desktop layer stops.
    // Event-driven clipboard listener (`WM_CLIPBOARDUPDATE`): zero idle
    // polling. Reading the clipboard still runs on a worker thread so a slow
    // clipboard owner can never stall the UI message loop.
    // SAFETY: balanced with `RemoveClipboardFormatListener` in `WM_DESTROY`.
    unsafe {
        let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(hwnd);
    }
    spawn_clipboard_probe(hwnd.0 as isize);
    let desktop = Desktop {
        hwnd,
        gfx: gfx.clone(),
        scale,
        dark,
        width: width as f32 / scale,
        height: work_height,
        top_offset: work_top,
        items: Vec::new(),
        cells: Vec::new(),
        state: {
            let state = shell::load_state();
            // The switches are read by the menus and written by the settings
            // window; load them once here, before anything opens.
            crate::menu_prefs::seed(state.hidden.clone(), state.verbs.clone());
            state
        },
        pos: Vec::new(),
        extensions: HashMap::new(),
        menu_extensions: Vec::new(),
        extension_requests,
        extension_results,
        selected: HashSet::new(),
        anchor: None,
        drop_hover: None,
        edit: None,
        drag: None,
        dragging_out: false,
        band: None,
        pointer: Pointer {
            left: false,
            right: false,
            click_at: (0.0, 0.0),
            click_tick: 0,
            settled: true,
            last_screen: POINT { x: i32::MIN, y: i32::MIN },
        },
        caret_on: true,
        pending_commit: String::new(),
        caret_x: 0.0,
        caret_y: 0.0,
        root: root.clone(),
        band_layer: gfx.compositor.CreateContainerVisual()?,
        sel_layer: gfx.compositor.CreateContainerVisual()?,
        icon_layer: gfx.compositor.CreateContainerVisual()?,
        label_layer: gfx.compositor.CreateContainerVisual()?,
        ghost_layer: gfx.compositor.CreateContainerVisual()?,
        edit_layer: gfx.compositor.CreateContainerVisual()?,
        pending_transfer: None,
        menu_at: POINT::default(),
        preview,
        above,
        foreground: HWND::default(),
        keys: Keys::default(),
        _target: target,
        _drop: drop_target,
        hit: HWND::default(),
        bin_visual: None,
        bin_tier: known_bin_tier(),
        item_visuals: Vec::new(),
        cut_paths: cut_paths_store()
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default(),
    };
    for layer in [
        &desktop.band_layer,
        &desktop.sel_layer,
        &desktop.icon_layer,
        &desktop.label_layer,
        &desktop.ghost_layer,
        &desktop.edit_layer,
    ] {
        layer.SetSize(Vector2::new(width as f32, height as f32))?;
        root.Children()?.InsertAtTop(layer)?;
    }
    let raw_state = Box::into_raw(Box::new(desktop));
    // SAFETY: Our own window, just created; the pointer is released in WM_DESTROY.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_state as isize);
    }
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    // The hit-test proxy is what makes a press on an icon a real window
    // message; it has to exist before the first item lands, and it is created
    // after the state is leaked so it can hold the pointer.
    if let Some(hit) = create_hit_window(raw_state, above) {
        // SAFETY: `raw_state` is the box leaked just above; the drawing window
        // owns it and frees it in its `WM_DESTROY`.
        unsafe {
            (*raw_state).hit = hit;
        }
        // A drop landing on an icon hits the proxy (the drawing layer below it
        // is click-through), so the proxy has to be a drop target as well;
        // otherwise OLE finds no target and the drop is cancelled.
        if attach_drop_target(hit).is_none() {
            drag_log!("[drop] proxy window: RegisterDragDrop refused");
        }
    }
    // SAFETY: Our own window. A layered window is not composed at all until it
    // has attributes; 255 alpha leaves the DirectComposition output alone.
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        SetTimer(Some(hwnd), TIMER_INPUT, INPUT_POLL_MS, None);
    }
    // SAFETY: Our own windows. A freshly created window sits at the top of the
    // Z-order, which for a full-screen layer means over every open window;
    // insert it directly above the anchor instead.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if let Some(anchor) = above {
            let previous = GetWindow(anchor, GW_HWNDPREV).unwrap_or_default();
            if previous.0 != hwnd.0 {
                let after = if previous.0.is_null() {
                    None
                } else {
                    Some(previous)
                };
                SetWindowPos(
                    hwnd,
                    after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )?;
            }
        }
    }
    spawn_watchers(hwnd);
    // First fill happens off the UI thread; the window is already on screen.
    if let Some(state) = state(hwnd) {
        state.request_reload();
    }
    // SAFETY: Our own window; the timer keeps re-showing it briefly.
    unsafe {
        RESHOW_TICKS.store(10, Ordering::Release);
        SetTimer(Some(hwnd), TIMER_RESHOW, RESHOW_START_MS, None);
    }
    if preview {
        // SAFETY: Our own window; the timer closes the preview.
        unsafe {
            SetTimer(Some(hwnd), TIMER_PREVIEW, 0, None);
        }
    }
    Ok(hwnd)
}

/// Shows the layer for `seconds` above Explorer's desktop and pumps messages
/// until it closes. Development only: used for screenshots.
pub fn preview(gfx: &Gfx, seconds: u32) -> Result<()> {
    // SAFETY: Read-only lookup.
    let above =
        unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("Progman"), None) }.ok();
    let hwnd = start(gfx, above, true, !muelle_shell::system::uses_light_theme())?;
    if let Some(hwnd) = Some(hwnd) {
        // SAFETY: Our own window; the timer closes it after `seconds`.
        unsafe {
            SetTimer(Some(hwnd), TIMER_PREVIEW, seconds.max(1) * 1000, None);
        }
    }
    let mut msg = MSG::default();
    // SAFETY: Standard message loop; ends on WM_QUIT from the preview close.
    unsafe {
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    }
    Ok(())
}

/// Destroys the layer (Explorer is coming back, or Winova exits).
pub fn stop() {
    if let Some(hwnd) = window() {
        // SAFETY: Our own window; WM_DESTROY releases the state.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

struct Desktop {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    /// The shell's one surface switch, the same value the dock and the menu
    /// bar draw with. Reading the system appearance here instead made the
    /// desktop menu light while the dock menu was dark, over one wallpaper.
    dark: bool,
    width: f32,
    height: f32,
    /// Logical offset of the work area's top edge. The AppBar reservations of
    /// the menu bar and the dock are already subtracted from the work area, so
    /// the grid starts below the bar and stops above the dock.
    top_offset: f32,
    items: Vec<shell::DesktopItem>,
    cells: Vec<shell::Cell>,
    /// Everything the desktop remembers between runs: grid positions, free
    /// positions, the arrangement mode, and the rows hidden from the menu.
    state: shell::DesktopState,
    /// Top-left of every icon, in logical work-area pixels. Under
    /// `Arrange::Auto` this is the cell's corner and is recomputed whenever the
    /// grid changes; under `Arrange::Free` it is wherever the icon was dropped.
    pos: Vec<(f32, f32)>,
    /// Third-party verbs per file, read on a worker. The shell spends 60–900 ms
    /// initialising its handlers, so the menu never waits for them: they land
    /// in this cache and join the next open.
    extensions: HashMap<PathBuf, Vec<Extension>>,
    /// The verbs the open menu was built from.
    menu_extensions: Vec<Extension>,
    extension_requests: std::sync::mpsc::Sender<PathBuf>,
    extension_results: std::sync::mpsc::Receiver<(PathBuf, Vec<Extension>)>,
    selected: HashSet<usize>,
    anchor: Option<usize>,
    /// The item under an incoming OLE drag that can take it: a folder or the
    /// Recycle Bin. Drawn with the selection layer so the drop target is
    /// visible while the pointer is over it.
    drop_hover: Option<usize>,
    edit: Option<Edit>,
    drag: Option<Drag>,
    /// A shell drag loop (`SHDoDragDrop`) is running. Its modal message pump
    /// re-enters the 16 ms poll; every handler must leave the state alone.
    dragging_out: bool,
    band: Option<Band>,
    pointer: Pointer,
    caret_on: bool,
    /// IME text Windows may echo as WM_CHAR; only exact matches are dropped.
    pending_commit: String,
    caret_x: f32,
    caret_y: f32,
    root: ContainerVisual,
    band_layer: ContainerVisual,
    sel_layer: ContainerVisual,
    label_layer: ContainerVisual,
    icon_layer: ContainerVisual,
    /// The copy that follows the cursor while icons are dragged. Above the
    /// icons, below the rename editor.
    ghost_layer: ContainerVisual,
    edit_layer: ContainerVisual,
    /// Where the last menu was opened, so the customizer can replace it in the
    /// same place instead of jumping to the middle of the screen.
    menu_at: POINT,
    preview: bool,
    /// Window to stay right above in the Z-order (our `Progman`).
    above: Option<HWND>,
    /// Last foreground window. A change of foreground — closing the last
    /// window, clicking the desktop — makes the composition drop this layer's
    /// content, so the transition itself is turned into a re-attach.
    foreground: HWND,
    /// Rising edges of the shortcut keys, sampled every poll. The message path
    /// is the one that should deliver these; this is the fallback for when the
    /// foreground fight is lost and no key ever reaches the window.
    keys: Keys,
    /// The composition target must outlive the visuals: dropping it closes
    /// the whole visual tree (everything after that fails with RO_E_CLOSED).
    _target: DesktopWindowTarget,
    /// Kept alive here as well as in the thread-local registry, so the target
    /// cannot be dropped while any window still points at it.
    _drop: Option<IDropTarget>,
    /// The hit-test proxy: a full-screen layered window that is opaque only
    /// over the icon cells, so a press on an icon arrives as a real
    /// `WM_LBUTTONDOWN` on a real window. The drawing layer itself is
    /// click-through and never sees the mouse.
    hit: HWND,
    /// Same-name transfer waiting on the standalone `ask_dialog` popup.
    pending_transfer: Option<PendingTransfer>,
    /// SpriteVisual of the Recycle Bin icon so `WM_BIN_TIER` can swap its
    /// brush in place without re-enumerating or rebuilding every desktop icon.
    bin_visual: Option<SpriteVisual>,
    /// Last fill tier painted onto `bin_visual`.
    bin_tier: Option<u8>,
    /// Per-item visuals kept in index order so widget-avoidance relayouts can
    /// shift affected icons via `SetOffset` instead of calling `RemoveAll()`.
    item_visuals: Vec<ItemVisuals>,
    /// Lowercased paths currently marked "Cut" on the system clipboard.
    cut_paths: HashSet<String>,
}

/// Visual handles owned by one desktop item in `icon_layer` / `label_layer`.
struct ItemVisuals {
    icon: Option<SpriteVisual>,
    /// `(visual, brush_width)` for each wrapped label line.
    labels: Vec<(SpriteVisual, f32)>,
}

/// A copy or move the desktop is waiting to ask about.
struct PendingTransfer {
    paths: Vec<PathBuf>,
    /// `true` copies, `false` moves within a volume — the same split as the
    /// drag's Ctrl key and the clipboard's cut flag.
    copy: bool,
    folder: PathBuf,
}

#[derive(Default)]
struct Keys {
    delete: bool,
    f2: bool,
    select_all: bool,
    new_folder: bool,
    copy: bool,
    cut: bool,
    paste: bool,
}

struct Edit {
    index: usize,
    text: String,
    composing: String,
    /// Characters before the extension that are selected on entry, so typing
    /// a new name keeps the extension (0 = no initial selection).
    stem_len: usize,
    /// The initial stem selection has not been replaced by typing yet.
    selected_all: bool,
    /// Monotonic tick when inline rename began, used to ignore the tail of the
    /// right-click menu selection that opened it.
    started_ms: u64,
}

struct Drag {
    index: usize,
    start: (f32, f32),
    moved: bool,
    /// The press landed on an icon that was already part of a multi-selection.
    /// The selection is left alone so the whole group can be dragged, and
    /// collapses onto this icon only if the press turns out to be a plain click.
    collapses: bool,
}

struct Band {
    start: (f32, f32),
    current: (f32, f32),
}

/// Pointer state sampled by the input timer.
///
/// The layer is created with `WS_EX_LAYERED | WS_EX_TRANSPARENT`, which is the
/// only pair Windows honours across processes: with those styles the window is
/// excluded from hit-testing for everyone, so Explorer (and Wallpaper Engine's
/// input hook inside it) keeps receiving the mouse. The cost is that no
/// `WM_MOUSEMOVE`/`WM_LBUTTONDOWN` ever arrives here, so the cursor and the
/// buttons are read on a timer instead. `HTTRANSPARENT` alone was not enough —
/// it only falls through to windows on the same thread.
struct Pointer {
    left: bool,
    right: bool,
    /// Where the last left press ended, for the double-click test.
    click_at: (f32, f32),
    /// `GetTickCount64` of the last left release, 0 when it does not count.
    click_tick: u64,
    /// No menu click is still being delivered. A menu captures the pointer, so
    /// its dismissing click reaches the menu and not this poll; the poll reads
    /// the buttons again only after they are all up, or that same press would
    /// select or open whatever sits under the cursor.
    settled: bool,
    /// Last sampled cursor position, used to skip `desktop_under` hit-testing
    /// when idle with no buttons pressed and no active interaction.
    last_screen: POINT,
}

impl Desktop {
    fn rows(&self) -> usize {
        shell::grid_rows(self.height)
    }

    /// Recomputes the grid cells and the drawn positions from the items and the
    /// saved state. Returns `true` when any cell or position actually changed,
    /// so callers like `WM_WIDGETS_CHANGED` can short-circuit with zero repaint
    /// when desktop icons are unaffected.
    fn relayout(&mut self) -> bool {
        let rows = self.rows();
        let names: Vec<String> = self.items.iter().map(|item| item.name.clone()).collect();
        let blocked = crate::widgets::occupied_rects();
        let next_cells = shell::assign_cells_avoiding(&names, &self.state.cells, rows, &blocked);
        let max_x = (self.width - shell::CELL_W).max(0.0);
        let max_y = (self.height - shell::CELL_H).max(0.0);
        let next_pos: Vec<(f32, f32)> = next_cells
            .iter()
            .enumerate()
            .map(|(index, &cell)| {
                let (left, top, _, _) = shell::cell_rect(cell);
                if self.state.arrange == shell::Arrange::Free
                    && let Some(&saved) = names.get(index).and_then(|n| self.state.free.get(n))
                {
                    // Where it was dropped, kept inside the work area so an
                    // icon cannot be lost past the dock after a resolution
                    // change.
                    return (saved.0.clamp(0.0, max_x), saved.1.clamp(0.0, max_y));
                }
                (left, top)
            })
            .collect();
        let changed = next_cells != self.cells || next_pos != self.pos;
        if changed {
            self.cells = next_cells;
            self.pos = next_pos;
            self.update_hit_mask();
        }
        changed
    }

    /// Moves existing icon and label visuals in place after `relayout()`
    /// changed positions, avoiding `RemoveAll()` so unaffected desktop icons
    /// never flash when widgets are added, moved, or removed.
    fn sync_item_offsets(&mut self) -> Result<()> {
        if !self.state.show_icons || self.item_visuals.len() != self.items.len() {
            return self.build_all();
        }
        let scale = self.scale;
        let icon_side = (shell::ICON_LOGICAL * scale).round();
        let line_step = (shell::LABEL_FONT * shell::LABEL_LINE * scale).round();
        let halo_pad = crate::gfx::LABEL_HALO_PAD * scale;
        for (index, visuals) in self.item_visuals.iter().enumerate() {
            let Some(&(left, top)) = self.pos.get(index) else {
                continue;
            };
            let (left, top) = (left * scale, (top + self.top_offset) * scale);
            if let Some(icon) = &visuals.icon {
                icon.SetOffset(Vector3::new(
                    (left + ((shell::CELL_W * scale) - icon_side) / 2.0).round(),
                    (top + 8.0 * scale).round(),
                    0.0,
                ))?;
            }
            let center_x = (left + shell::CELL_W * scale / 2.0).round();
            let mut line_y = top + shell::LABEL_TOP * scale;
            for (label_visual, brush_w) in &visuals.labels {
                label_visual.SetOffset(Vector3::new(
                    (center_x - *brush_w / 2.0).round(),
                    (line_y - halo_pad).round(),
                    0.0,
                ))?;
                line_y += line_step;
            }
        }
        self.build_selection()?;
        self.build_band()?;
        self.build_edit()?;
        Ok(())
    }

    /// Rebuilds the hit proxy's alpha mask.
    ///
    /// The mask covers the *whole* desktop, not just the icon cells. That is
    /// what makes a drop on an empty patch of wallpaper land: the window under
    /// the cursor is Wallpaper Engine's `WPEDesktopDX11Window`, which belongs
    /// to another process, and OLE never resolves a target by walking that
    /// chain up to our `WorkerW` — measured 2026-11-28, the drop was simply
    /// cancelled and `DragEnter` never ran. With a uniform mask this window is
    /// the one OLE finds, and its target is the same `IDropTarget` that
    /// already serves the icon cells.
    ///
    /// `HIT_ALPHA` is 1/255, i.e. 0.4 % of one black level: below the eye's
    /// threshold on any wallpaper, but non-zero, which is all the hit test
    /// needs. Runs on layout changes only — one full-screen DIB, not per frame.
    fn update_hit_mask(&self) {
        if self.hit.0.is_null() {
            return;
        }
        // SAFETY: Read-only metrics.
        let (width, height) = unsafe {
            (
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            )
        };
        let pixels = full_screen_mask(width, height);
        paint_layered(self.hit, width, height, &pixels);
    }

    /// The rectangle an item occupies, in logical work-area pixels.
    fn item_rect(&self, index: usize) -> Option<(f32, f32, f32, f32)> {
        let (left, top) = *self.pos.get(index)?;
        Some((
            left,
            top,
            left + shell::CELL_W,
            top + shell::CELL_H,
        ))
    }

    /// The icon under a point given in work-area coordinates, topmost first.
    fn hit_at(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.pos.len()).rev().find(|&index| {
            self.item_rect(index)
                .is_some_and(|(left, top, right, bottom)| {
                    x >= left && x < right && y >= top && y < bottom
                })
        })
    }

    /// The items a rubber band touches.
    fn band_selected(&self, rect: (f32, f32, f32, f32)) -> Vec<usize> {
        let (left, top) = (rect.0, rect.1 - self.top_offset);
        let (right, bottom) = (rect.2, rect.3 - self.top_offset);
        (0..self.pos.len())
            .filter(|&index| {
                self.item_rect(index)
                    .is_some_and(|(cl, ct, cr, cb)| cr > left && cl < right && cb > top && ct < bottom)
            })
            .collect()
    }

    /// Writes the desktop state, reporting a failure instead of failing the
    /// caller: a read-only profile must not stop the icons from moving.
    ///
    /// The switches live in `menu_prefs` now (the settings window writes them),
    /// so they are copied in here rather than kept duplicated.
    fn persist(&self) {
        let mut state = self.state.clone();
        state.hidden = crate::menu_prefs::hidden_snapshot();
        state.verbs = crate::menu_prefs::verb_snapshot();
        if let Err(error) = shell::save_state(&state) {
            eprintln!("muelle: escritorio: {error:#}");
        }
    }

    /// Asks for a fresh enumeration. The shell calls (and the icon cache)
    /// run on a worker thread: with Explorer gone they can block for seconds,
    /// and a stuck UI thread makes the guard kill the whole dock.
    fn request_reload(&self) {
        if LOADING.swap(true, Ordering::AcqRel) {
            RELOAD_PENDING.store(true, Ordering::Release);
            return;
        }
        let hwnd_raw = self.hwnd.0 as isize;
        let spawned = thread::spawn(move || {
            // SAFETY: Per-thread COM setup for the shell calls below.
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                );
            }
            let items = shell::enumerate();
            // SAFETY: Balanced with the call above on this thread.
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
            let boxed = Box::into_raw(Box::new(items));
            // SAFETY: Ownership transfers to `WM_ITEMS` on success; if posting
            // fails (window destroyed), reclaim the allocation and clear `LOADING`.
            let posted = unsafe {
                PostMessageW(
                    Some(HWND(hwnd_raw as *mut _)),
                    WM_ITEMS,
                    WPARAM(boxed as usize),
                    LPARAM(0),
                )
            };
            if posted.is_err() {
                unsafe {
                    drop(Box::from_raw(boxed));
                }
                LOADING.store(false, Ordering::Release);
            }
        });
        let _ = spawned;
    }

    /// Re-reads the work area every time the grid is laid out.
    ///
    /// `SPI_GETWORKAREA` is read once when the window is created, but the menu
    /// bar reserves its strip through an AppBar call that can land *after* the
    /// layer exists — on those starts the value was 0 and every icon sat under
    /// the menu bar until the next restart. Re-reading here (and in the watch
    /// timer) makes the offset self-correcting instead of order-dependent.
    fn refresh_work_area(&mut self) -> bool {
        let mut work = RECT::default();
        // SAFETY: `work` is a live RECT written by the call.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok();
        if !ok || work.bottom <= work.top {
            return false;
        }
        // SPI_GETWORKAREA is only reliable when Explorer is around to publish
        // the menu bar's AppBar reservation. In pure Winova mode (Explorer
        // stopped) it reads 0 even though our own menu bar occupies the top
        // strip. Ask the actual menu bar window for its bottom edge and take
        // whichever is lower — this is what makes the avoidance independent
        // of startup order and of who owns the AppBar.
        let mut top_px = work.top;
        // SAFETY: read-only lookup by a static class name, then a rect query.
        let bar_bottom = unsafe {
            FindWindowW(w!("WinovaMenuBar"), None)
                .ok()
                .and_then(|bar| {
                    let mut rect = RECT::default();
                    GetWindowRect(bar, &mut rect).ok().map(|_| rect.bottom)
                })
                .unwrap_or(0)
        };
        if bar_bottom > top_px {
            top_px = bar_bottom;
        }
        let top = top_px as f32 / self.scale;
        let height = (work.bottom.max(top_px) - top_px) as f32 / self.scale;
        if (top - self.top_offset).abs() < 0.5 && (height - self.height).abs() < 0.5 {
            return false;
        }
        self.top_offset = top;
        self.height = height;
        true
    }

    /// Applies a worker enumeration: layout, selection and redraw.
    fn apply_items(&mut self, mut items: Vec<shell::DesktopItem>) -> Result<()> {
        LOADING.store(false, Ordering::Release);
        self.refresh_work_area();
        // If the dock's single BinWatch resolved a newer tier while this
        // enumeration was in flight, ensure the bin icon matches it.
        if let Some(tier) = self.bin_tier.or_else(known_bin_tier) {
            self.bin_tier = Some(tier);
            if let Some(icon) = crate::trash::icon(usize::from(tier)).cloned()
                && let Some(item) = items
                    .iter_mut()
                    .find(|item| item.parsing.eq_ignore_ascii_case(shell::RECYCLE_BIN))
            {
                item.icon = Some(icon);
            }
        }
        let prior_edit_parsing = self
            .edit
            .as_ref()
            .and_then(|edit| self.items.get(edit.index))
            .map(|item| item.parsing.clone());
        self.items = items;
        self.state = shell::load_state();
        self.relayout();
        self.selected.clear();
        self.anchor = None;
        if let Some(parsing) = prior_edit_parsing
            && let Some(new_index) = self.items.iter().position(|item| item.parsing == parsing)
            && let Some(edit) = self.edit.as_mut()
        {
            edit.index = new_index;
            self.selected.insert(new_index);
            self.anchor = Some(new_index);
        } else {
            self.edit = None;
        }
        self.drag = None;
        self.band = None;
        // Development aid: `WINOVA_DESKTOP_SELECT=0,3` marks icons selected on
        // load, so the highlight can be screenshotted without clicking.
        if !SELECT_ONCE.swap(true, Ordering::AcqRel)
            && let Ok(list) = std::env::var("WINOVA_DESKTOP_SELECT")
        {
            for index in list
                .split(',')
                .filter_map(|part| part.trim().parse::<usize>().ok())
            {
                if index < self.items.len() {
                    self.selected.insert(index);
                }
            }
        }
        // The async "New folder" worker creates the directory, then the watcher
        // reloads us; open rename mode on the folder that just appeared.
        let pending = PENDING_EDIT.lock().ok().and_then(|mut slot| slot.take());
        if let Some(name) = pending
            && let Some(index) = self.items.iter().position(|item| item.name == name)
        {
            self.selected.clear();
            self.selected.insert(index);
            self.anchor = Some(index);
            self.begin_edit(index)?;
            return Ok(());
        }
        // Dev aid: take the foreground once, to test the keyboard path without
        // a click.
        if std::env::var_os("WINOVA_DESKTOP_GRAB").is_some()
            && !GRAB_ONCE.swap(true, Ordering::AcqRel)
        {
            self.grab_keyboard();
        }
        self.build_all()
    }
    fn build_all(&mut self) -> Result<()> {
        let c = self.gfx.compositor.clone();
        self.icon_layer.Children()?.RemoveAll()?;
        self.label_layer.Children()?.RemoveAll()?;
        self.edit_layer.Children()?.RemoveAll()?;
        self.band_layer.Children()?.RemoveAll()?;
        self.ghost_layer.Children()?.RemoveAll()?;
        self.sel_layer.Children()?.RemoveAll()?;
        self.bin_visual = None;
        self.item_visuals.clear();
        // "显示桌面图标" off: the windows are still there to take the click,
        // but nothing is drawn on them.
        if !self.state.show_icons {
            self.reassert();
            return Ok(());
        }
        let scale = self.scale;
        let icon_side = (shell::ICON_LOGICAL * scale).round();
        let items = self.items.clone();
        for (index, item) in items.iter().enumerate() {
            let Some(&(left, top)) = self.pos.get(index) else {
                self.item_visuals.push(ItemVisuals {
                    icon: None,
                    labels: Vec::new(),
                });
                continue;
            };
            let (left, top) = (left * scale, (top + self.top_offset) * scale);
            if diag() {
                eprintln!(
                    "[desk] item {index} icon=({}, {})",
                    left.round(),
                    top.round()
                );
            }
            let cut = !self.cut_paths.is_empty()
                && self.cut_paths.contains(&item.parsing.to_lowercase());
            let opacity = if cut { CUT_OPACITY } else { 1.0 };
            let mut item_icon = None;
            if let Some(icon) = &item.icon {
                let brush = self.gfx.icon_brush(icon, shell::ICON_PX)?;
                let visual = c.CreateSpriteVisual()?;
                visual.SetSize(Vector2::new(icon_side, icon_side))?;
                visual.SetOffset(Vector3::new(
                    (left + ((shell::CELL_W * scale) - icon_side) / 2.0).round(),
                    (top + 8.0 * scale).round(),
                    0.0,
                ))?;
                visual.SetBrush(&brush)?;
                if opacity < 1.0 {
                    visual.SetOpacity(opacity)?;
                }
                self.icon_layer.Children()?.InsertAtTop(&visual)?;
                if item.parsing.eq_ignore_ascii_case(shell::RECYCLE_BIN) {
                    self.bin_visual = Some(visual.clone());
                }
                item_icon = Some(visual);
            }
            let mut item_labels = Vec::new();
            if !self.edit.as_ref().is_some_and(|edit| edit.index == index) {
                let lines = shell::wrap_label(&item.name, shell::LABEL_WIDTH, shell::LABEL_FONT);
                let mut line_y = top + shell::LABEL_TOP * scale;
                for line in lines.iter().take(3) {
                    let placed = self.place_label(
                        &c,
                        line,
                        (left + shell::CELL_W * scale / 2.0).round(),
                        line_y,
                        opacity,
                    )?;
                    item_labels.push(placed);
                    line_y += (shell::LABEL_FONT * shell::LABEL_LINE * scale).round();
                }
            }
            self.item_visuals.push(ItemVisuals {
                icon: item_icon,
                labels: item_labels,
            });
        }
        self.build_selection()?;
        self.build_band()?;
        self.build_edit()?;
        Ok(())
    }

    /// Swaps only the Recycle Bin sprite's brush when the fill tier changes.
    fn apply_bin_tier(&mut self, tier: u8) -> Result<()> {
        let tier = tier.min(crate::trash::MAX_TIER as u8);
        if self.bin_tier == Some(tier) {
            return Ok(());
        }
        self.bin_tier = Some(tier);
        let Some(icon) = crate::trash::icon(usize::from(tier)).cloned() else {
            return Ok(());
        };
        if let Some(item) = self
            .items
            .iter_mut()
            .find(|item| item.parsing.eq_ignore_ascii_case(shell::RECYCLE_BIN))
        {
            item.icon = Some(icon.clone());
        }
        if self.state.show_icons
            && let Some(visual) = &self.bin_visual
        {
            let brush = self.gfx.icon_brush(&icon, shell::ICON_PX)?;
            visual.SetBrush(&brush)?;
        }
        Ok(())
    }

    /// One label line, drawn as white text over a blurred shadow.
    ///
    /// The shadow used to be a second copy of the glyph, offset by a pixel. At
    /// 11 pt that was enough; at 13 pt the copy sits inside the stem's own
    /// width, so it darkens the letter instead of separating it from the
    /// wallpaper — a column of labels read as a grey smudge. A real composition
    /// shadow blurs the glyph's own alpha, which is all a desktop caption needs:
    /// a soft dark halo that keeps white legible over a pale wallpaper and over
    /// a busy one.
    fn place_label(
        &mut self,
        c: &Compositor,
        text: &str,
        center_x: f32,
        y: f32,
        opacity: f32,
    ) -> Result<(SpriteVisual, f32)> {
        let layer = self.label_layer.Children()?;
        place_label_line_with_opacity_handle(&layer, c, &self.gfx, text, center_x, y, self.scale, opacity)
    }

    fn build_selection(&mut self) -> Result<()> {
        let c = &self.gfx.compositor;
        self.sel_layer.Children()?.RemoveAll()?;
        if !self.state.show_icons {
            return Ok(());
        }
        let scale = self.scale;
        // The highlight has to exist on both tones. It was one white wash at
        // 10 %, which is invisible over a pale wallpaper — the user switched to
        // the light shell and the selection simply disappeared.
        let wash = if self.dark {
            rgba(255, 255, 255, 30)
        } else {
            rgba(0, 0, 0, 26)
        };
        for &index in &self.selected {
            let Some(&(left, top)) = self.pos.get(index) else {
                continue;
            };
            // Same offset the icons are drawn with: `top_offset` is the work
            // area top (menu bar) in logical pixels, and `hit` already
            // subtracts it, so the highlight must add it or it lands a menu bar
            // too high.
            let top = top + self.top_offset;
            if diag() {
                eprintln!(
                    "[desk] sel {index} at=({}, {}) size=({}, {}) top_offset={}",
                    (left * scale + 6.0 * scale).round(),
                    (top * scale + 4.0 * scale).round(),
                    (shell::LABEL_WIDTH * scale).round(),
                    ((shell::CELL_H - 8.0) * scale).round(),
                    self.top_offset
                );
            }
            let visual = rounded(
                c,
                (shell::LABEL_WIDTH * scale).round(),
                ((shell::CELL_H - 8.0) * scale).round(),
                8.0 * scale,
                wash,
                None,
            )?;
            visual.SetOffset(Vector3::new(
                (left * scale + 6.0 * scale).round(),
                (top * scale + 4.0 * scale).round(),
                0.0,
            ))?;
            self.sel_layer.Children()?.InsertAtTop(&visual)?;
        }
        // An incoming drag hovering a folder or the Recycle Bin: a brighter
        // wash with a visible rim, so the target reads as armed even over a
        // bright wallpaper where the plain selection wash disappears.
        if let Some(index) = self.drop_hover
            && !self.selected.contains(&index)
            && let Some(&(left, top)) = self.pos.get(index)
        {
            let top = top + self.top_offset;
            let (fill, border) = if self.dark {
                (rgba(255, 255, 255, 58), rgba(255, 255, 255, 150))
            } else {
                (rgba(0, 0, 0, 40), rgba(0, 0, 0, 120))
            };
            let visual = rounded(
                c,
                (shell::LABEL_WIDTH * scale).round(),
                ((shell::CELL_H - 8.0) * scale).round(),
                8.0 * scale,
                fill,
                Some(border),
            )?;
            visual.SetOffset(Vector3::new(
                (left * scale + 6.0 * scale).round(),
                (top * scale + 4.0 * scale).round(),
                0.0,
            ))?;
            self.sel_layer.Children()?.InsertAtTop(&visual)?;
        }
        // A click on an icon repaints the selection, and that repaint is one of
        // the moments the content goes missing; re-attach with the change.
        self.reassert();
        Ok(())
    }

    fn build_band(&mut self) -> Result<()> {
        let c = &self.gfx.compositor;
        self.band_layer.Children()?.RemoveAll()?;
        let Some(band) = &self.band else {
            return Ok(());
        };
        let (left, top, right, bottom) = shell::band_rect(band.start, band.current);
        if right - left < 1.0 || bottom - top < 1.0 {
            return Ok(());
        }
        let (fill, border) = selection_band_colors();
        let visual = rounded(c, right - left, bottom - top, 2.0, fill, Some(border))?;
        visual.SetOffset(Vector3::new(left.round(), top.round(), 0.0))?;
        self.band_layer.Children()?.InsertAtTop(&visual)?;
        Ok(())
    }

    /// The inline rename editor: a dark plate, the text, the live composition
    /// string and the caret.
    fn build_edit(&mut self) -> Result<()> {
        let c = &self.gfx.compositor;
        self.edit_layer.Children()?.RemoveAll()?;
        let Some(edit) = &self.edit else {
            return Ok(());
        };
        let Some(&(left, top)) = self.pos.get(edit.index) else {
            return Ok(());
        };
        let scale = self.scale;
        // Logical → physical once, exactly like the icons above.
        let top = (top + self.top_offset) * scale;
        let text = format!("{}{}", edit.text, edit.composing);
        let label =
            self.gfx
                .text_brush_sized(&text, scale, shell::LABEL_FONT, false, Ink::Light)?;
        let width = (label.width + 16.0 * scale).max(40.0 * scale);
        let height = (label.height + 8.0 * scale).round();
        let plate = rounded(
            c,
            width.round(),
            height,
            (6.0 * scale).round(),
            rgba(0, 0, 0, 150),
            None,
        )?;
        let x = left * scale + shell::CELL_W * scale / 2.0 - width / 2.0;
        let y = top + (8.0 + shell::ICON_LOGICAL) * scale;
        plate.SetOffset(Vector3::new(x.round(), y.round(), 0.0))?;
        self.edit_layer.Children()?.InsertAtTop(&plate)?;
        // Explorer's rename selects the base name: paint that selection so the
        // user can see which part a keystroke will replace.
        if edit.selected_all && edit.stem_len > 0 {
            let stem: String = edit.text.chars().take(edit.stem_len).collect();
            let stem_brush =
                self.gfx
                    .text_brush_sized(&stem, scale, shell::LABEL_FONT, false, Ink::Light)?;
            let highlight = rounded(
                c,
                (stem_brush.width + 4.0 * scale).round(),
                (shell::LABEL_FONT * scale * 1.3).round(),
                (2.0 * scale).round(),
                rgba(0, 120, 215, 200),
                None,
            )?;
            highlight.SetOffset(Vector3::new(
                (x + 8.0 * scale - 2.0 * scale).round(),
                (y + 4.0 * scale).round(),
                0.0,
            ))?;
            self.edit_layer.Children()?.InsertAtTop(&highlight)?;
        }
        let visual = sprite(c, &label)?;
        visual.SetOffset(Vector3::new(
            (x + 8.0 * scale).round(),
            (y + 4.0 * scale).round(),
            0.0,
        ))?;
        self.edit_layer.Children()?.InsertAtTop(&visual)?;
        self.caret_x = x + 8.0 * scale + label.width;
        self.caret_y = y + 4.0 * scale;
        if self.caret_on {
            let caret = c.CreateSpriteVisual()?;
            caret.SetSize(Vector2::new(
                (1.5 * scale).max(1.0),
                (shell::LABEL_FONT * scale * 1.2).round(),
            ))?;
            caret.SetBrush(&c.CreateColorBrushWithColor(rgba(255, 255, 255, 235))?)?;
            caret.SetOffset(Vector3::new(
                self.caret_x.round(),
                self.caret_y.round(),
                0.0,
            ))?;
            self.edit_layer.Children()?.InsertAtTop(&caret)?;
        }
        Ok(())
    }

    /// The copy of the dragged icons that follows the cursor.
    ///
    /// Built once when the drag starts moving, then moved by offsetting the
    /// container — one `SetOffset` per frame instead of rebuilding icon and
    /// label brushes at 60 Hz. The originals stay where they are, as on macOS:
    /// what is under the cursor is what the drop will place.
    fn build_ghost(&mut self, gfx: &Gfx) -> Result<()> {
        self.clear_ghost()?;
        let c = gfx.compositor.clone();
        let scale = self.scale;
        let icon_side = (shell::ICON_LOGICAL * scale).round();
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        if indices.is_empty() {
            indices.extend(self.drag.as_ref().map(|drag| drag.index));
        }
        indices.sort_unstable();
        for index in indices {
            let Some(&(left, top)) = self.pos.get(index) else {
                continue;
            };
            let Some(item) = self.items.get(index).cloned() else {
                continue;
            };
            let (left, top) = (left * scale, (top + self.top_offset) * scale);
            if let Some(icon) = &item.icon {
                let brush = self.gfx.icon_brush(icon, shell::ICON_PX)?;
                let visual = c.CreateSpriteVisual()?;
                visual.SetSize(Vector2::new(icon_side, icon_side))?;
                visual.SetOffset(Vector3::new(
                    (left + ((shell::CELL_W * scale) - icon_side) / 2.0).round(),
                    (top + 8.0 * scale).round(),
                    0.0,
                ))?;
                visual.SetBrush(&brush)?;
                self.ghost_layer.Children()?.InsertAtTop(&visual)?;
            }
            let lines = shell::wrap_label(&item.name, shell::LABEL_WIDTH, shell::LABEL_FONT);
            let mut line_y = top + shell::LABEL_TOP * scale;
            for line in lines.iter().take(3) {
                let label =
                    self.gfx
                        .text_brush_sized(line, scale, shell::LABEL_FONT, false, Ink::Light)?;
                let visual = sprite(&c, &label)?;
                visual.SetOffset(Vector3::new(
                    (left + shell::CELL_W * scale / 2.0 - label.width / 2.0).round(),
                    line_y.round(),
                    0.0,
                ))?;
                self.ghost_layer.Children()?.InsertAtTop(&visual)?;
                line_y += (shell::LABEL_FONT * shell::LABEL_LINE * scale).round();
            }
        }
        // A shade under the real thing: it reads as "in flight", and the icon
        // it will replace stays visible behind it.
        self.ghost_layer.SetOpacity(0.85)?;
        Ok(())
    }

    fn clear_ghost(&mut self) -> Result<()> {
        self.ghost_layer.Children()?.RemoveAll()?;
        self.ghost_layer.SetOffset(Vector3::new(0.0, 0.0, 0.0))?;
        Ok(())
    }

    /// Pointer position in logical client units.
    fn point(&self, l: LPARAM) -> (f32, f32) {
        (
            ((l.0 & 0xFFFF) as i16 as f32) / self.scale,
            (((l.0 >> 16) & 0xFFFF) as i16 as f32) / self.scale,
        )
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if !self.state.show_icons {
            return None;
        }
        self.hit_at(x, y - self.top_offset)
    }

    /// What a drop at a screen point lands on: a folder icon, the Recycle Bin,
    /// or the desktop folder itself when it lands on anything else.
    fn drop_target_at(&self, screen: POINTL) -> DropTarget {
        let root = shell::desktop_dirs()
            .map(|(user, _)| user)
            .unwrap_or_default();
        let mut client = POINT {
            x: screen.x,
            y: screen.y,
        };
        // SAFETY: Our own window; `client` is a live out-pointer.
        let _ = unsafe { ScreenToClient(self.hwnd, &mut client) };
        let x = client.x as f32 / self.scale;
        let y = client.y as f32 / self.scale;
        let Some(item) = self.hit(x, y).and_then(|index| self.items.get(index)) else {
            return DropTarget::Root(root);
        };
        if item.parsing.eq_ignore_ascii_case(shell::RECYCLE_BIN) {
            return DropTarget::Recycle;
        }
        if item.is_folder && !item.is_virtual() {
            let folder = PathBuf::from(&item.parsing);
            if folder.is_dir() {
                return DropTarget::Folder(folder);
            }
        }
        DropTarget::Root(root)
    }

    /// The item a drop point would light up: only a real folder or the bin.
    fn drop_hover_at(&self, screen: POINTL) -> Option<usize> {
        match self.drop_target_at(screen) {
            DropTarget::Folder(_) | DropTarget::Recycle => {
                let mut client = POINT {
                    x: screen.x,
                    y: screen.y,
                };
                let _ = unsafe { ScreenToClient(self.hwnd, &mut client) };
                let x = client.x as f32 / self.scale;
                let y = client.y as f32 / self.scale;
                self.hit(x, y)
            }
            DropTarget::Root(_) => None,
        }
    }

    /// Samples the cursor and both buttons once per frame.
    ///
    /// Re-attaches the visual tree to the window.
    ///
    /// A layered window can come back from a hidden state with its
    /// DirectComposition content missing: the window reports visible, the Z
    /// order is right, and nothing is painted until an Alt+Tab forces a full
    /// composition. Re-setting the root marks the whole tree dirty and brings
    /// it back.
    fn reassert(&self) {
        self.reassert_now();
        // SAFETY: Monotonic milliseconds; no handles.
        let now = unsafe { GetTickCount64() };
        REASSERT_UNTIL.store(now + REASSERT_WINDOW_MS, Ordering::Release);
        REASSERT_NEXT.store(now + REASSERT_FIRST_MS, Ordering::Release);
    }

    /// The actual re-attach, without scheduling another one.
    ///
    /// Measured on the failing state (icons blank while the window reports
    /// visible): `SetRoot` alone changes nothing, re-applying the layered
    /// attributes alone sometimes brings it back, and re-inserting the window
    /// into the Z-order above the desktop host is what reliably does. Do all
    /// three, in that order, so a single call is enough.
    /// Puts the hit layer back directly above the anchor.
    ///
    /// The layer is created there and has to stay there: everything above the
    /// anchor belongs to applications. An OLE drag makes this window the
    /// foreground one for the length of the loop, and becoming foreground also
    /// lifts a window to the top of its Z band — left there, a full-screen
    /// layer swallows every click on every application until the user digs the
    /// window out from the dock.
    ///
    /// Reports whether the window actually moved: the caller only re-binds the
    /// composition when something did.
    fn reseat_hit(&self) -> bool {
        if self.hit.0.is_null() {
            return false;
        }
        // SAFETY: Our own windows; Z-order changes only.
        unsafe {
            // The catcher belongs directly above the drawing layer, and the
            // test has to be that exact pair. It used to compare against the
            // window above the *wallpaper host*, which is the drawing layer
            // itself — never the catcher — so it answered "wrong" on a stack
            // that was already right and moved the catcher every time, and
            // `hWndInsertAfter` puts a window *below* its argument, so each of
            // those moves actually pushed the catcher under the layer it was
            // supposed to guard. Two windows crossing each other twice per
            // pass is the flicker.
            let above = GetWindow(self.hwnd, GW_HWNDPREV).unwrap_or_default();
            if above.0 == self.hit.0 || above.0.is_null() {
                return false;
            }
            // Inserting under the window that currently sits above the layer
            // lands the catcher exactly in that gap. That window can be the
            // user's: inserting *beneath* it never lifts anything of ours over
            // their work.
            let _ = SetWindowPos(
                self.hit,
                Some(above),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            true
        }
    }

    /// Puts this layer directly under the hit proxy.
    ///
    /// `reseat_hit` inserts the catcher after whichever window is above the
    /// anchor, and that window can be this layer — which leaves the catcher
    /// under the drawing layer instead of over it. Nothing else repairs that:
    /// `at_bottom` only asks whether the anchor is at the bottom, and it is.
    fn seat_under_hit(&self) -> bool {
        if self.hit.0.is_null() {
            return false;
        }
        // SAFETY: Our own windows; Z-order changes only.
        unsafe {
            let below = GetWindow(self.hit, GW_HWNDNEXT).unwrap_or_default();
            if below.0 == self.hwnd.0 {
                return false;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(self.hit),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            true
        }
    }

    fn reassert_now(&self) {
        let _restack = RestackGuard::enter();
        if BAND_STARTED.load(Ordering::Relaxed) != 0 {
            BAND_REASSERTS.fetch_add(1, Ordering::Relaxed);
        }
        // Re-binding the root is not free and not invisible: this layer covers
        // the whole screen, so `SetRoot` recomposites every pixel of it and the
        // desktop blinks for a frame. Measured on the failing state, the bind
        // on its own changes nothing — the re-stack below is the repair — so it
        // is now paid only when something actually moved.
        let mut rebind = false;
        // What actually moved, for `desktop.log`. A click on empty wallpaper
        // is not supposed to produce a single line; a line that appears while
        // the user is only clicking means a stack test below is answering
        // "wrong" on a stack that is already right.
        let mut moved: Vec<&str> = Vec::new();
        // SAFETY: Our own windows; property and Z-order changes only.
        unsafe {
            // Only a *hidden* window needs the show: `ShowWindow` on a window
            // that is already visible is a no-op, and on one that was hidden it
            // raises the window to the top of the Z-order — which, for a layer
            // that covers the whole screen, puts the icons over the user's
            // active window. That was the "icons float on top" report.
            if !IsWindowVisible(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                // A window back from hidden can come back without its
                // composition; the bind is what brings it.
                rebind = true;
            }
            if let Some(anchor) = self.above {
                // A chain that has been lifted over an application window is
                // repaired before anything else is asked about it. While it is
                // up there every window below is somebody else's, so each
                // re-stack anchors on that window and welds the chain back on
                // top — which is the report of the icons, the cards and the
                // bar's scrim floating up over the window in use. Sinking is
                // unconditional in that state and idempotent: once the chain
                // is back down, the walk finds only our own windows and the
                // test costs a handful of queries.
                if apps_under_chain(self.hwnd) {
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_BOTTOM),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    rebind = true;
                    moved.push("apps-under");
                    let mut owner = 0u32;
                    GetWindowThreadProcessId(anchor, Some(&mut owner));
                    // Explorer's own `Progman` is never moved: with a running
                    // shell moving it makes Explorer repaint its wallpaper.
                    if owner == GetCurrentProcessId() {
                        let _ = SetWindowPos(
                            anchor,
                            Some(self.hwnd),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
                // The desktop chain has to stay at the bottom of the Z order.
                // Wallpaper Engine reparents its surface to `WorkerW` and a
                // reparent lifts that surface — with `Progman` and everything
                // hanging off it — above the application windows, so the cards
                // and the icons draw over the user's work. Sinking the layer
                // and then putting the host directly under it restores the
                // intended stack. Explorer's own `Progman` is never moved: with
                // a running shell the pair is not needed and moving it would
                // make Explorer repaint its wallpaper.
                //
                // `reassert` runs on every foreground change, and clicking an
                // empty patch of desktop flips the foreground several times a
                // second. Re-stacking an unconditional pair there repaints the
                // whole desktop (Wallpaper Engine's surface included) and the
                // screen visibly blinks, so check the stack first and only
                // repair it when it is actually wrong.
                let mut owner = 0u32;
                GetWindowThreadProcessId(anchor, Some(&mut owner));
                if owner == GetCurrentProcessId() {
                    // Bottom means: no *application* window sits below
                    // `Progman`, and the window right above it is part of the
                    // desktop chain. Asking "is anything at all below me" is
                    // the wrong question and was false on every frame:
                    // `ShellAppRuntime` keeps its own `Progman` down there,
                    // hidden helper windows and our own cards live there too,
                    // so the chain was re-stacked on every click — the desktop
                    // blinked and the cards sank under the wallpaper.
                    let at_bottom = !apps_below(anchor);
                    let above_ok = GetWindow(anchor, GW_HWNDPREV)
                        .map(|above| above.0.is_null() || desktop_chain_window(above))
                        .unwrap_or(true);
                    if !(at_bottom && above_ok) {
                        rebind = true;
                        moved.push(if at_bottom { "above-ok" } else { "at-bottom" });
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(HWND_BOTTOM),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        // Now directly below the layer, which leaves the layer
                        // at the very bottom and the host just under it.
                        let _ = SetWindowPos(
                            anchor,
                            Some(self.hwnd),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                } else {
                    // Put the layer back directly above the anchor instead of
                    // leaving it wherever it drifted to. `GetWindow(anchor,
                    // GW_HWNDPREV)` is the window immediately above the anchor,
                    // so inserting ours after it lands us exactly between that
                    // window and the desktop — but only when that window is
                    // part of the chain. With a running shell the window above
                    // Explorer's `Progman` is the user's application, and
                    // anchoring on it is what lifted the icons over the work.
                    // The question has to be "is this layer still above the
                    // anchor", not "is the window right above the anchor this
                    // layer". The catcher and the bar's wash live in that same
                    // gap, so the anchor's neighbour is normally one of them —
                    // asking for this layer there answered "wrong" on a stack
                    // that was already right, re-inserted the layer below the
                    // wash on every pass, the catcher followed it back up, and
                    // the pair crossed twice per pass. That is the blinking
                    // desktop, the flashing menu and the card that would not
                    // drag: each pass also re-bound the root, which recomposites
                    // every pixel of a full-screen layer.
                    let after = chain_reference(GetWindow(anchor, GW_HWNDPREV).unwrap_or_default())
                        .unwrap_or(anchor);
                    if !below_layer(self.hwnd, anchor) {
                        rebind = true;
                        moved.push("above-anchor");
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(after),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        // The hit layer has to sit between the cards and the wallpaper. It is
        // not part of the chain the block above moves, so a re-stack leaves it
        // wherever it drifted to — measured: it ended up below `Progman`, and
        // with it every card, which then had the wallpaper drawn over them and
        // stopped receiving clicks. Idempotent: it returns early when the
        // window above the anchor already is the hit layer.
        if self.reseat_hit() {
            rebind = true;
            moved.push("hit");
        }
        // …and the drawing layer has to sit directly *under* the catcher.
        // Everything else in this module is stacked relative to the catcher:
        // the cards hang above it, the rubber band is drawn inside this layer.
        // If this layer drifts above the catcher, a card that is re-anchored
        // lands under it — and the band paints over that card, which is why a
        // different widget showed above the selection box on every drag.
        if self.seat_under_hit() {
            rebind = true;
            moved.push("under-hit");
        }
        // The cards hang under this layer; after the layer moves they have to
        // move with it, or they end up above the application windows.
        let cards = crate::widgets::restack_below_desktop();
        if cards > 0 {
            moved.push("cards");
        }
        // The bar's wash belongs in the same gap: below this layer, above the
        // wallpaper. It is a separate window and nothing else moves it, so a
        // wallpaper reparent that lifts the band takes it up with everything
        // else — that is the tint that showed over an application window when
        // one was dragged onto the bar.
        let wash = top_scrim_window();
        if let Some(scrim) = wash
            && !below_layer(self.hwnd, scrim)
        {
            moved.push("wash");
            // SAFETY: Our own windows; Z-order only.
            unsafe {
                let _ = SetWindowPos(
                    scrim,
                    Some(self.hwnd),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        // The one pairing that makes the desktop *readable* at all: the
        // wallpaper host has to sit below the drawing layer. Everything above
        // orders the chain among itself; this was found stranded — with the
        // wallpaper over the icons, the widgets and every app window under
        // them — after the walks around it were poisoned by cloaked shell
        // helpers and a foreign `Progman` of the immersive runtime. Idempotent:
        // only moves when the host is not below this layer.
        if let Some(host) = wallpaper_host()
            && !below_layer(self.hwnd, host)
        {
            rebind = true;
            moved.push("wallpaper");
            // Against the wash when it is where it belongs, so the wallpaper
            // does not land on top of it and swallow the tint.
            let reference = wash
                .filter(|scrim| below_layer(self.hwnd, *scrim))
                .unwrap_or(self.hwnd);
            // SAFETY: Our own windows; Z-order only.
            unsafe {
                let _ = SetWindowPos(
                    host,
                    Some(reference),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        if rebind {
            // Rare by design: a line here means the stack really was wrong (or
            // the layer came back from hidden), not that a click happened.
            crate::app::trace(
                "desktop.log",
                &format!("reassert: {} moved={} cards={cards}", moved.join(","), moved.len()),
            );
            let _ = self._target.SetRoot(&self.root);
        }
    }

    /// Runs the delayed re-attach when it is due.
    fn settle_reassert(&self) {
        // Nothing may re-attach the layer while a gesture is running. Every
        // re-attach marks the whole surface dirty, and this layer is a
        // full-screen layered window: the cards are separate windows stacked
        // over it, so each repaint recomposites them where a band crosses
        // them — which is the flicker the user sees while dragging a
        // selection over a widget. The repair exists for a surface DWM
        // dropped; a blank showing up for a few hundred milliseconds is worth
        // far less than the cards flashing on every drag, and the release
        // re-asserts anyway.
        if self.band.is_some()
            || self.drag.is_some()
            || crate::widgets::is_dragging()
            || crate::menu::is_open()
        {
            return;
        }
        let next = REASSERT_NEXT.load(Ordering::Acquire);
        if next == 0 {
            return;
        }
        // SAFETY: Monotonic milliseconds; no handles.
        let now = unsafe { GetTickCount64() };
        if now < next {
            return;
        }
        self.reassert_now();
        if now + REASSERT_STEP_MS < REASSERT_UNTIL.load(Ordering::Acquire) {
            REASSERT_NEXT.store(now + REASSERT_STEP_MS, Ordering::Release);
        } else {
            REASSERT_NEXT.store(0, Ordering::Release);
        }
    }

    /// The window is click-through (`WS_EX_LAYERED | WS_EX_TRANSPARENT`), so
    /// `WM_MOUSEMOVE` / `WM_LBUTTONDOWN` / `WM_LBUTTONUP` / `WM_LBUTTONDBLCLK`
    /// / `WM_RBUTTONUP` never arrive. This reads the same information and feeds
    /// the same methods those handlers used, so only the event source changed.
    fn poll_pointer(&mut self) -> Result<()> {
        // `SHDoDragDrop` pumps this thread's messages, timers included. While
        // it runs, the state below belongs to the drag loop, not to the poll.
        if self.dragging_out {
            return Ok(());
        }
        self.settle_reassert();
        // Closing the last window, or clicking the desktop, hands the
        // foreground to the desktop host — and that transition is exactly when
        // the composition drops this layer's content. All three symptoms the
        // user reported (blank icons after closing a window, after clicking an
        // icon, recovering on mouse move) are this one event, so the poll picks
        // it up and re-attaches immediately instead of waiting for the watch.
        // SAFETY: Read-only query; no handles involved.
        let foreground = unsafe { GetForegroundWindow() };
        if foreground != self.foreground {
            drag_log!(
                "[state] foreground {} -> {} thread={}",
                class_of(self.foreground),
                class_of(foreground),
                // SAFETY: Read-only thread query.
                unsafe { GetCurrentThreadId() },
            );
            self.foreground = foreground;
            self.reassert();
        }
        self.keep_keyboard();
        // Only sample desktop keyboard shortcuts when the desktop is armed or
        // actively holding a selection/rename; saves ~10 `GetAsyncKeyState`
        // calls 60×/s while the user is working in another app.
        let desk_armed = DESK_ACTIVE_UNTIL.load(Ordering::Relaxed) != 0;
        if desk_armed || self.edit.is_some() || !self.selected.is_empty() {
            self.poll_keys();
        }
        // SAFETY: Read-only cursor query; no handles involved.
        let mut screen = POINT::default();
        unsafe { GetCursorPos(&mut screen) }?;
        // SAFETY: Read-only key state.
        let left = (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } as u16 & 0x8000) != 0;
        // SAFETY: As above.
        let right = (unsafe { GetAsyncKeyState(i32::from(VK_RBUTTON.0)) } as u16 & 0x8000) != 0;
        let busy = self.drag.is_some() || self.band.is_some() || self.edit.is_some();
        if !busy
            && !left
            && !right
            && !self.pointer.left
            && !self.pointer.right
            && self.pointer.settled
            && !NATIVE_MENU.with(std::cell::Cell::get)
            && !crate::menu::is_open()
            && screen.x == self.pointer.last_screen.x
            && screen.y == self.pointer.last_screen.y
        {
            return Ok(());
        }
        self.pointer.last_screen = screen;
        let mut client = screen;
        // SAFETY: Our own window; `client` is a live POINT.
        let _ = unsafe { ScreenToClient(self.hwnd, &mut client) };
        let x = client.x as f32 / self.scale;
        let y = client.y as f32 / self.scale;

        // The native shell menu has no mouse capture — our desktop layer is
        // `WS_EX_TRANSPARENT`, so Windows never makes us the foreground
        // process and `TrackPopupMenu` cannot capture the mouse. A click
        // outside it is therefore never delivered to the menu, and it would
        // stay on screen until an item is picked. Close it here instead: the
        // poll runs every 16 ms inside that menu's modal loop too, and the
        // menu window (class `#32768`) is what sits under the cursor while it
        // is open.
        if NATIVE_MENU.with(std::cell::Cell::get) {
            if (left && !self.pointer.left) || (right && !self.pointer.right) {
                if !menu_under_cursor(screen) {
                    // SAFETY: Ends this thread's active menu; the modal loop
                    // in `shell::context_menu` returns immediately after.
                    unsafe {
                        let _ = EndMenu();
                    }
                }
            }
            self.pointer.left = left;
            self.pointer.right = right;
            return Ok(());
        }

        // The drawn menu owns the pointer: it captures it, so the click that
        // picks a row would otherwise also land on the wallpaper behind. Keep
        // sampling the buttons — the release that closes the menu must not be
        // read as a fresh click once the poll runs again.
        if crate::menu::is_open() {
            if std::env::var_os("WINOVA_POLL_PROBE").is_some() {
                let covered = crate::menu::covers(screen);
                let sample = (screen.x, screen.y, covered, left);
                if POLL_LAST.with(|last| last.replace(sample)) != sample {
                    eprintln!(
                        "[poll] menu open cursor=({}, {}) covers={covered} left={left} right={right}",
                        screen.x, screen.y
                    );
                }
            }
            // The menu is a plain popup that never becomes the foreground, so
            // Windows may revoke its capture whenever the foreground changes.
            // Nothing about its interaction is left to that capture: the poll
            // does the hit-testing, the highlighting and the dismissal, which
            // is also why the dock keeps its hover while the menu is up.
            crate::menu::track(screen);
            if left && !self.pointer.left {
                crate::menu::press(screen);
            }
            // A right press always dismisses, even over a row: that is what a
            // native menu does.
            if right && !self.pointer.right {
                crate::menu::dismiss();
            }
            if crate::menu::is_open() {
                self.menu_keys();
            }
            crate::app::sample_hover();
            self.pointer.left = left;
            self.pointer.right = right;
            self.pointer.settled = false;
            return Ok(());
        }
        if !self.pointer.settled {
            // The click that dismissed the menu was delivered to the menu, not
            // here. Swallow the rest of that press so it cannot also select,
            // open or start a band on the wallpaper.
            self.pointer.left = left;
            self.pointer.right = right;
            if !(left || right) {
                self.pointer.settled = true;
            }
            return Ok(());
        }

        // A press that started on an icon, a rubber band in progress, or a
        // rename keeps running when the cursor leaves the desktop area; a fresh
        // press only counts when the desktop is what's under it, so clicking an
        // application never selects an icon behind it.
        let busy = self.drag.is_some() || self.band.is_some() || self.edit.is_some();
        if !busy && !desktop_under(screen) {
            // A click lands on some other window: the keyboard belongs to it,
            // so the desktop's verb window must close here rather than wait
            // for its deadline. Without this, an F2 or Delete pressed in the
            // application the user just clicked would still reach the desktop.
            if left && !self.pointer.left {
                DESK_ACTIVE_UNTIL.store(0, Ordering::Relaxed);
            }
            self.pointer.left = left;
            self.pointer.right = right;
            return Ok(());
        }

        if left && !self.pointer.left {
            // Clicking the desktop hands the foreground back to our Progman,
            // just like Explorer's desktop does. Self-drawn tray menus
            // (Electron / Qt / Tauri / Steam) ignore WM_CANCELMODE and only
            // close on `WM_ACTIVATE(WA_INACTIVE)` — our desktop layers are
            // `WS_EX_NOACTIVATE`, so without this the foreground never leaves
            // their window. Only on a real desktop point (not an app window
            // or menu) and never while inline rename (`self.edit`) owns focus.
            if self.edit.is_none() && desktop_under(screen) {
                focus_progman_from_desktop_click();
            }
            // SAFETY: Monotonic milliseconds; no handles.
            let now = unsafe { GetTickCount64() };
            if self.double_click(x, y, now) {
                self.pointer.click_tick = 0;
                self.open_at(x, y);
            } else {
                self.press(x, y)?;
            }
        } else if !left && self.pointer.left {
            self.release(x, y)?;
            self.pointer.click_at = (x, y);
            // SAFETY: As above.
            self.pointer.click_tick = unsafe { GetTickCount64() };
        }

        if right && !self.pointer.right {
            self.pointer.right = true;
        } else if !right && self.pointer.right {
            self.pointer.right = false;
            self.context(x, y);
        }

        if left {
            self.drag_to(x, y)?;
        }

        // A drag that leaves the desktop is started by the hit proxy, inside
        // the real `WM_MOUSEMOVE` of the press — see `hit_proc`. The poll must
        // not start it too: it has no capture and no genuine foreground, which
        // is exactly what made the target keep the drop pending.

        self.pointer.left = left;
        Ok(())
    }

    /// `GetDoubleClickTime` and `SM_CXDOUBLECLK` are user settings, so reading
    /// them keeps this in step with Explorer instead of betting on a constant.
    fn double_click(&self, x: f32, y: f32, now: u64) -> bool {
        if self.pointer.click_tick == 0 {
            return false;
        }
        // SAFETY: Read-only system setting.
        let window = u64::from(unsafe { GetDoubleClickTime() });
        if window == 0 || now.saturating_sub(self.pointer.click_tick) > window {
            return false;
        }
        // SAFETY: Read-only system metric.
        let slack = unsafe { GetSystemMetrics(SM_CXDOUBLECLK) }.max(2) as f32 / 2.0;
        (x - self.pointer.click_at.0).abs() <= slack && (y - self.pointer.click_at.1).abs() <= slack
    }

    /// Was `WM_LBUTTONDOWN`.
    fn press(&mut self, x: f32, y: f32) -> Result<()> {
        // A press must not touch the foreground.
        //
        // This used to call `grab_keyboard`, which took the foreground with
        // `SetForegroundWindow` and an `AttachThreadInput` on whatever
        // application owned it. Since the hit proxy took over real clicks its
        // `owner` is a full-screen window, so that call did three harmful
        // things at once: it pushed a screen-sized layer in front of the
        // application the user was working in, it spliced this thread into
        // that application's input queue and pointed its focus at a window
        // with no text field, and it made `GetAsyncKeyState` report a state
        // that no longer matched the physical button — which is what emptied
        // `HIT_PRESS` mid-drag and turned every drag-out into a local icon
        // shuffle. Keyboard verbs now ride on `DESK_ACTIVE_UNTIL` instead,
        // which needs no foreground at all.
        if keys_diag() {
            eprintln!(
                "[desk] press ({x:.0},{y:.0}) hit={:?} selected_before={}",
                self.hit(x, y),
                self.selected.len()
            );
        }
        // The keyboard verbs have a window of their own: see `poll_keys`. It
        // expires on its own, and any press outside the desktop clears it, so
        // a key pressed in another application is never taken for a desktop
        // verb.
        // SAFETY: Monotonic milliseconds; no handles.
        DESK_ACTIVE_UNTIL.store(
            unsafe { GetTickCount64() } + DESK_KEYS_MS,
            Ordering::Relaxed,
        );
        let ctrl = key_down(VK_CONTROL);
        let shift = key_down(VK_SHIFT);
        // SAFETY: Monotonic milliseconds; no handles.
        let now = unsafe { GetTickCount64() };
        if let Some(edit) = self.edit.as_ref()
            && now.saturating_sub(edit.started_ms) >= 180
            && !self.hit(x, y).is_some_and(|index| index == edit.index)
        {
            self.end_edit(true)?;
        }
        match self.hit(x, y) {
            Some(index) => {
                // Pressing one icon of a multi-selection must not throw the
                // selection away: the click may be the start of a drag of the
                // whole group, and collapsing first made every group drag drag
                // a single file. The collapse happens on release instead, when
                // the press is known to be a plain click.
                let collapses = !ctrl && !shift && self.selected.contains(&index);
                if !collapses {
                    self.select(index, ctrl, shift)?;
                }
                self.drag = Some(Drag {
                    index,
                    start: (x, y),
                    moved: false,
                    collapses,
                });
                self.band = None;
            }
            None => {
                if !ctrl {
                    // Clearing an already empty selection used to repaint the
                    // layer and arm a re-assert on every press on the
                    // wallpaper, so starting a band rebuilt the whole desktop
                    // for the following 600 ms — and the cards a band crossed
                    // flashed with it. Only a selection that actually changed
                    // needs the repaint.
                    if !self.selected.is_empty() || self.anchor.is_some() {
                        self.selected.clear();
                        self.anchor = None;
                        self.build_selection()?;
                    }
                }
                self.band = Some(Band {
                    start: (x, y),
                    current: (x, y),
                });
                BAND_REASSERTS.store(0, Ordering::Relaxed);
                // SAFETY: Monotonic milliseconds; no handles.
                BAND_STARTED.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// Toggle `WS_EX_NOACTIVATE` for the duration of an inline rename.
    ///
    /// The layer is permanently `NOACTIVATE` so a click passes through to the
    /// wallpaper host. That same flag makes `SetForegroundWindow` a no-op, so
    /// real keystrokes (both `WM_CHAR` and IME) go to Progman and never reach
    /// the editor. Clearing it only while a rename is open lets the editor hold
    /// a real keyboard focus. `WS_EX_TRANSPARENT` stays untouched, so the mouse
    /// still passes through everywhere else.
    ///
    /// `SWP_FRAMECHANGED` is required: without it DWM does not apply the style
    /// change to an existing window, and `SetForegroundWindow` still fails.
    fn set_editable(&self, editable: bool) {
        // SAFETY: Our own window; only the NOACTIVATE bit is toggled.
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let noactivate = WS_EX_NOACTIVATE.0 as isize;
            let style = if editable {
                style & !noactivate
            } else {
                style | noactivate
            };
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style);
            // Fix swapped args: `self.hwnd` is the window being updated, NOT
            // `HWND::default()`.
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    /// Takes the foreground so keyboard shortcuts reach this window.
    ///
    /// Explorer's desktop owns the keyboard while it is what the user is
    /// working in; ours never could, because the layer is click-through and
    /// `WS_EX_NOACTIVATE`: the click lands on the wallpaper host, which becomes
    /// foreground, and our window never sees a key. So after a click that we
    /// handled ourselves, the foreground is taken back explicitly.
    ///
    /// A background process may not call `SetForegroundWindow`; attaching to
    /// the current foreground thread first is what makes it allowed here.
    fn grab_keyboard(&self) {
        // A press on an icon now lands on the hit proxy, which is a real,
        // activatable window and can hold the keyboard — the drawing layer is
        // `NOACTIVATE` and never could (that is why the foreground had to be
        // taken back with a thread attach). While a rename is open the editor
        // lives on the drawing layer, so that one keeps the keyboard.
        let owner = if self.edit.is_some() || self.hit.0.is_null() {
            self.hwnd
        } else {
            self.hit
        };
        // SAFETY: Read-only window/thread queries plus two owned-window calls.
        unsafe {
            let foreground = GetForegroundWindow();
            if foreground == owner {
                // Already foreground. Do NOT call SetFocus here: it is invoked
                // every 16 ms by keep_keyboard, and SetFocus on a window that
                // is already focused tears down an in-progress IME composition
                // (the candidate window closes, pinyin is discarded). That was
                // why Chinese input only worked "by chance", when a keystroke
                // landed in the gap between two polls. Only fix focus if it is
                // genuinely on a different window.
                if windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() != owner {
                    let _ = SetFocus(Some(owner));
                }
                return;
            }
            let target = GetWindowThreadProcessId(foreground, None);
            let current = GetCurrentThreadId();
            let attached = target != 0
                && target != current
                && AttachThreadInput(current, target, true).as_bool();
            let _ = SetForegroundWindow(owner);
            // Focus while still attached: setting it after the detach does not
            // stick, and the window ends up foreground with no keyboard.
            let _ = SetFocus(Some(owner));
            if attached {
                let _ = AttachThreadInput(current, target, false);
            }
            if keys_diag() {
                eprintln!(
                    "[desk] grab: was={} now={} focus={}",
                    class_of(foreground),
                    class_of(GetForegroundWindow()),
                    windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() == owner
                );
            }
        }
    }

    /// Re-takes the foreground for a moment after a click.
    ///
    /// The click itself is passed through to the wallpaper host, which Windows
    /// activates right after the press. Our grab can therefore be overwritten
    /// a few milliseconds later — the reason keys worked once and then stopped.
    /// While the window is inside the retry window, each poll checks who owns
    /// the foreground and takes it back, but only from the desktop itself: if
    /// the user clicked an application in the meantime, that application keeps
    /// the keyboard.
    fn keep_keyboard(&self) {
        // Only an inline rename still wants the foreground. It hosts an IME,
        // and a pinyin sequence cannot be sampled from `GetAsyncKeyState`:
        // composition needs a focused window that the IME can attach to.
        //
        // A plain press deliberately does *not* come through here. While the
        // hit proxy owns real clicks, `grab_keyboard`'s owner is a
        // screen-sized window, so grabbing pushed that layer in front of the
        // user's application and spliced this thread into its input queue.
        // Desktop verbs are armed by `DESK_ACTIVE_UNTIL` instead.
        if self.edit.is_none() {
            return;
        }
        // While a rename is open, hold the focus for its whole duration — a
        // Chinese IME sequence far outlasts any short retry window. But only
        // take it back from a *desktop* foreground: if an IME candidate
        // window, a shell menu or any application is in front, that window
        // legitimately owns the keyboard and we must not steal it.
        // `grab_keyboard` short-circuits when we are already foreground (just
        // SetFocus), so this does not spam SetForegroundWindow or disturb an
        // open candidate list.
        if desktop_foreground(self.hwnd) {
            self.grab_keyboard();
        }
    }

    /// Keys for the open menu, sampled instead of received.
    ///
    /// The menu is a plain popup that usually never becomes the foreground
    /// window, so `WM_KEYDOWN` cannot be relied on to reach it. Sampling has no
    /// such problem: Escape, the arrows and Enter keep working while another
    /// application owns the keyboard.
    fn menu_keys(&mut self) {
        let codes = [VK_ESCAPE, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN];
        // SAFETY: Read-only key state.
        let now = codes.map(|key| (unsafe { GetAsyncKeyState(i32::from(key.0)) } as u16 & 0x8000) != 0);
        let was = MENU_KEY_DOWN.with(|slot| slot.replace(now));
        for (index, key) in codes.iter().enumerate() {
            if now[index] && !was[index] {
                crate::menu::key(key.0);
            }
        }
    }

    /// The shortcut keys, sampled instead of received.
    ///
    /// `WM_KEYDOWN` is the normal path and stays the primary one. This exists
    /// because the layer only *borrows* the foreground: the click that selects
    /// an icon is delivered to the wallpaper host, which can take the keyboard
    /// back at any moment. Sampling `GetAsyncKeyState` cannot be taken away, so
    /// F2, Delete, Ctrl+A and Ctrl+Shift+N keep working even then. A key the
    /// window procedure already handled is skipped, so nothing runs twice.
    fn poll_keys(&mut self) {
        // SAFETY: Read-only key state; no handles involved.
        if keys_diag() {
            // Proves the poll itself is alive, once a second, whatever the keys do.
            let now = unsafe { GetTickCount64() };
            let last = HEARTBEAT.load(Ordering::Acquire);
            if now.saturating_sub(last) >= 1000 {
                HEARTBEAT.store(now, Ordering::Release);
                eprintln!(
                    "[desk] poll alive fg={} selected={} edit={}",
                    foreground_class(),
                    self.selected.len(),
                    self.edit.is_some()
                );
            }
        }
        let down = |key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| {
            (unsafe { GetAsyncKeyState(i32::from(key.0)) } as u16 & 0x8000) != 0
        };
        let ctrl = down(VK_CONTROL);
        let delete = down(VK_DELETE);
        let f2 = down(VK_F2);
        let select_all = ctrl && down(VK_A);
        let new_folder = ctrl && down(VK_N) && down(VK_SHIFT);
        // Ctrl+C / Ctrl+X / Ctrl+V share the system clipboard with Fileman, so
        // a copy here pastes there and the other way round.
        let copy_key = ctrl && down(VK_C);
        let cut_key = ctrl && down(VK_X);
        let paste_key = ctrl && down(VK_V);
        let previous = std::mem::replace(
            &mut self.keys,
            Keys {
                delete,
                f2,
                select_all,
                new_folder,
                copy: copy_key,
                cut: cut_key,
                paste: paste_key,
            },
        );
        if crate::menu::is_open() || self.edit.is_some() || crate::ask_dialog::is_open() {
            if keys_diag()
                && (delete && !previous.delete
                    || f2 && !previous.f2
                    || select_all && !previous.select_all)
            {
                eprintln!(
                    "[desk] poll key ignored: menu={} edit={}",
                    crate::menu::is_open(),
                    self.edit.is_some()
                );
            }
            return;
        }
        // A press on the desktop arms these verbs for a few seconds, because
        // the hit proxy never becomes the foreground window: without the arm,
        // F2 on a freshly clicked icon would look up an application's focused
        // window and do nothing.
        // SAFETY: Read-only clock; no handles.
        let armed = unsafe { GetTickCount64() } < DESK_ACTIVE_UNTIL.load(Ordering::Relaxed);
        if !armed && !desktop_foreground(self.hwnd) {
            if keys_diag()
                && (delete && !previous.delete
                    || f2 && !previous.f2
                    || select_all && !previous.select_all)
            {
                eprintln!(
                    "[desk] poll key ignored: foreground={} selected={}",
                    foreground_class(),
                    self.selected.len()
                );
            }
            return;
        }
        if keys_diag()
            && (delete && !previous.delete
                || f2 && !previous.f2
                || select_all && !previous.select_all)
        {
            eprintln!(
                "[desk] poll key: delete={delete} f2={f2} all={select_all} selected={}",
                self.selected.len()
            );
        }
        if delete && !previous.delete && !handled(VK_DELETE.0) {
            if let Err(error) = self.recycle_selection() {
                eprintln!("muelle: escritorio: {error:#}");
            }
        } else if f2 && !previous.f2 && !handled(VK_F2.0) {
            if let Some(&index) = self.selected.iter().next()
                && let Err(error) = self.begin_edit(index)
            {
                eprintln!("muelle: escritorio: {error:#}");
            }
        } else if select_all && !previous.select_all && !handled(VK_A.0) {
            self.selected = (0..self.items.len()).collect();
            self.anchor = None;
            let _ = self.build_selection();
        } else if new_folder && !previous.new_folder && !handled(VK_N.0) {
            if let Err(error) = self.new_folder() {
                eprintln!("muelle: escritorio: {error:#}");
            }
        } else if (copy_key && !previous.copy || cut_key && !previous.cut)
            && !handled(if copy_key { VK_C.0 } else { VK_X.0 })
        {
            let cut = cut_key && !previous.cut;
            let paths = self.selected_paths();
            if !paths.is_empty() {
                if file_actions::clipboard_put_files(&paths, cut) {
                    self.apply_local_cut(&paths, cut);
                } else {
                    eprintln!("muelle: escritorio: no se pudo escribir el portapapeles");
                }
            }
        } else if paste_key && !previous.paste && !handled(VK_V.0) {
            self.paste_clipboard();
        }
    }

    /// The selected items' filesystem paths, in list order. Virtual items
    /// (This PC, the Recycle Bin) cannot go on the clipboard.
    fn selected_paths(&self) -> Vec<PathBuf> {
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        indices.sort_unstable();
        indices
            .iter()
            .filter_map(|&index| self.items.get(index))
            .filter(|item| !item.is_virtual() && Path::new(&item.parsing).exists())
            .map(|item| PathBuf::from(&item.parsing))
            .collect()
    }

    /// Pastes the clipboard's files onto the desktop. Reading the clipboard
    /// blocks on other processes, so a worker reads it first and hands the
    /// paths back through `WM_PASTE_READY`; deciding whether to ask about
    /// names already taken happens on the UI thread, where the prompt lives.
    fn paste_clipboard(&self) {
        let hwnd = self.hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("winova-paste".into())
            .spawn(move || {
                // SAFETY: This worker owns its apartment and balances it below.
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    );
                }
                let (paths, cut) = file_actions::clipboard_files_with_effect();
                if !paths.is_empty() {
                    let copy = !cut;
                    if let Ok((folder, _)) = shell::desktop_dirs() {
                        if let Ok(mut slot) = PASTE_REQUEST.lock() {
                            *slot = Some((paths, copy, folder));
                        }
                        // SAFETY: Our own window; posting fails harmlessly if gone.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut core::ffi::c_void)),
                                WM_PASTE_READY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                // SAFETY: Balances the successful initialization above.
                unsafe {
                    windows::Win32::System::Com::CoUninitialize();
                }
            });
    }

    /// Places `paths` into `folder` (the desktop or a folder icon), asking
    /// first when a name is already taken — the file browser's four-button
    /// prompt, so the two windows behave as one shell.
    fn begin_transfer(&mut self, paths: Vec<PathBuf>, copy: bool, folder: PathBuf) -> Result<()> {
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !path.parent().is_some_and(|from| shell::same_folder(from, &folder)))
            .collect();
        if paths.is_empty() {
            if !copy {
                let _ = file_actions::clipboard_clear_if_cut();
                if let Ok(mut slot) = cut_paths_store().lock() {
                    slot.clear();
                }
                if !self.cut_paths.is_empty() {
                    self.cut_paths.clear();
                    let _ = self.build_all();
                }
            }
            return Ok(());
        }
        let clashes: Vec<&PathBuf> = paths
            .iter()
            .filter(|path| shell::taken_at(&folder, path))
            .collect();
        if clashes.is_empty() {
            self.run_transfer(&paths, copy, shell::Clash::Replace, &folder);
            return Ok(());
        }
        let body = muelle_files_view::clash_prompt_body(clashes.len(), &shell::clash_name(clashes[0]));
        self.pending_transfer = Some(PendingTransfer { paths, copy, folder });
        crate::ask_dialog::open(&self.gfx, self.hwnd, "替换文件", body, self.dark)
    }

    /// Runs the transfer on a worker so a slow copy or a sleeping drive never
    /// stalls the desktop's input poll; asks for a refresh when it lands.
    fn run_transfer(&self, paths: &[PathBuf], copy: bool, policy: shell::Clash, folder: &Path) {
        let hwnd = self.hwnd.0 as isize;
        let files: Vec<String> = paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let folder = folder.to_path_buf();
        if let Err(error) = thread::Builder::new()
            .name("winova-desktop-transfer".into())
            .spawn(move || {
                // SAFETY: This worker owns its apartment and balances it below.
                unsafe {
                    let _ = windows::Win32::System::Com::CoInitializeEx(
                        None,
                        windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                    );
                }
                if let Err(error) = shell::transfer_into(&files, &folder, copy, policy) {
                    eprintln!("muelle: escritorio: transferir: {error:#}");
                } else if !copy {
                    let _ = file_actions::clipboard_clear_if_cut();
                    if let Ok(mut slot) = cut_paths_store().lock() {
                        slot.clear();
                    }
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd as *mut core::ffi::c_void)),
                            WM_CUT_STATE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                // SAFETY: Our own window; posting fails harmlessly if gone.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd as *mut core::ffi::c_void)),
                        WM_REFRESH,
                        WPARAM(0),
                        LPARAM(0),
                    );
                    windows::Win32::System::Com::CoUninitialize();
                }
            })
        {
            eprintln!("muelle: escritorio: transferir: {error:#}");
        }
    }

    /// Receives the button slot posted back by `crate::ask_dialog`:
    /// 0 取消, 1 跳过, 2 保留两者, 3 替换.
    fn answer_ask(&mut self, slot: usize) {
        let Some(pending) = self.pending_transfer.take() else {
            return;
        };
        let policy = match slot {
            1 => shell::Clash::Skip,
            2 => shell::Clash::KeepBoth,
            3 => shell::Clash::Replace,
            _ => return,
        };
        self.run_transfer(&pending.paths, pending.copy, policy, &pending.folder);
    }

    /// Was `WM_LBUTTONUP`.
    fn release(&mut self, x: f32, y: f32) -> Result<()> {
        if let Some(band) = self.band.take() {
            let started = BAND_STARTED.swap(0, Ordering::Relaxed);
            if std::env::var_os("WINOVA_BAND_DIAG").is_some() && started != 0 {
                // SAFETY: Monotonic milliseconds; no handles.
                let elapsed = unsafe { GetTickCount64() }.saturating_sub(started);
                let count = BAND_REASSERTS.swap(0, Ordering::Relaxed);
                let line = format!("band {elapsed}ms reasserts={count}\n");
                if let Some(path) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                    let path = path.join("Winova").join("band.log");
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                    {
                        use std::io::Write as _;
                        let _ = file.write_all(line.as_bytes());
                    }
                }
            }
            let rect = shell::band_rect(band.start, (x, y));
            self.selected = self.band_selected(rect).into_iter().collect();
            self.anchor = None;
            self.build_selection()?;
            return self.build_band();
        }
        let Some(drag) = self.drag.take() else {
            return Ok(());
        };
        self.clear_ghost()?;
        if !drag.moved {
            // A click, not a drag: only now does a press inside the selection
            // collapse it onto the icon that was clicked.
            if drag.collapses {
                self.select(drag.index, false, false)?;
            }
            return Ok(());
        }
        // Everything the press carried: the whole selection, or just the icon
        // under the pointer when nothing else was selected.
        let mut moved: Vec<usize> = self.selected.iter().copied().collect();
        if !moved.contains(&drag.index) {
            moved.push(drag.index);
        }
        // If dropped onto the Right-Edge File Dock, stage the files there and
        // leave the desktop layout untouched.
        let mut drop_pt = POINT::default();
        if unsafe { GetCursorPos(&mut drop_pt) }.is_ok()
            && crate::file_shelf::contains_screen_point(drop_pt)
        {
            let paths: Vec<PathBuf> = moved
                .iter()
                .filter_map(|&idx| self.items.get(idx))
                .map(|item| item.parsing.as_str())
                .filter(|p| !p.starts_with("::{") && !p.starts_with("shell:"))
                .map(PathBuf::from)
                .collect();
            if !paths.is_empty() {
                crate::file_shelf::push_files(paths);
                return Ok(());
            }
        }
        crate::file_shelf::notify_local_drag(false);
        match self.state.arrange {
            shell::Arrange::Auto => {
                // The grid moves as a block: every selected icon keeps its
                // offset from the one under the pointer, so a group dropped two
                // columns further lands two columns further.
                let target = shell::cell_at(x, y - self.top_offset, self.rows());
                let from = self.cells.get(drag.index).copied().unwrap_or(target);
                let (dcol, drow) = (
                    target.col as i32 - from.col as i32,
                    target.row as i32 - from.row as i32,
                );
                let mut group = moved.clone();
                group.sort_unstable_by_key(|&index| {
                    let cell = self.cells.get(index).copied().unwrap_or_default();
                    (cell.col, cell.row)
                });
                let mut occupied: HashSet<shell::Cell> = self
                    .cells
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| !group.contains(index))
                    .map(|(_, &cell)| cell)
                    .collect();
                for &index in &group {
                    let base = self.cells.get(index).copied().unwrap_or(target);
                    let want = shell::Cell {
                        col: (base.col as i32 + dcol).max(0) as u32,
                        row: (base.row as i32 + drow).max(0) as u32,
                    };
                    let free = shell::nearest_free(want, &occupied, self.rows());
                    occupied.insert(free);
                    if let Some(cell) = self.cells.get_mut(index) {
                        *cell = free;
                    }
                    if let Some(item) = self.items.get(index) {
                        self.state.cells.insert(item.name.clone(), free);
                    }
                }
                self.persist();
                self.relayout();
            }
            shell::Arrange::Free => {
                // Free placement: the icons land where they were let go. The
                // ghost was the preview, so the drop must match it to the pixel.
                let delta = (x - drag.start.0, y - drag.start.1);
                let max_x = (self.width - shell::CELL_W).max(0.0);
                let max_y = (self.height - shell::CELL_H).max(0.0);
                for &index in &moved {
                    if let Some(pos) = self.pos.get_mut(index) {
                        pos.0 = (pos.0 + delta.0).clamp(0.0, max_x);
                        pos.1 = (pos.1 + delta.1).clamp(0.0, max_y);
                    }
                }
                for &index in &moved {
                    if let (Some(item), Some(&pos)) = (self.items.get(index), self.pos.get(index)) {
                        self.state.free.insert(item.name.clone(), pos);
                        // Remember the cell underneath as well: switching back
                        // to automatic arrangement then has somewhere to put it
                        // instead of packing it from scratch.
                        let cell = shell::cell_at(pos.0, pos.1, self.rows());
                        self.state.cells.insert(item.name.clone(), cell);
                    }
                }
                self.persist();
                self.relayout();
            }
        }
        self.build_all()
    }

    /// Was `WM_MOUSEMOVE` while the left button was held.
    fn drag_to(&mut self, x: f32, y: f32) -> Result<()> {
        if let Some(band) = &mut self.band {
            band.current = (x, y);
            return self.build_band();
        }
        let Some(drag) = &mut self.drag else {
            return Ok(());
        };
        let dx = x - drag.start.0;
        let dy = y - drag.start.1;
        if !drag.moved && dx.abs().max(dy.abs()) < DRAG_START {
            return Ok(());
        }
        if !drag.moved {
            // First movement: build the copy once, then only move it.
            drag.moved = true;
            // Pop the pure-white Right-Edge File Dock immediately when picking up
            // a desktop file so the user can drop straight onto it.
            crate::file_shelf::notify_local_drag(true);
            let gfx = self.gfx.clone();
            if let Err(error) = self.build_ghost(&gfx) {
                eprintln!("muelle: escritorio: fantasma: {error:#}");
            }
        }
        let mut cur_pt = POINT::default();
        if unsafe { GetCursorPos(&mut cur_pt) }.is_ok() {
            crate::file_shelf::set_local_hover(crate::file_shelf::contains_screen_point(cur_pt));
        }
        // The copied icons follow the cursor and the originals stay in place,
        // as macOS does: what is under the pointer is what will be dropped.
        self.ghost_layer.SetOffset(Vector3::new(
            dx * self.scale,
            dy * self.scale,
            0.0,
        ))?;
        Ok(())
    }

    /// Hands the pressed icon (and the rest of the selection) to the shell as
    /// an OLE drag, so another application — a terminal, a folder window —
    /// receives the files the way Windows itself delivers them.
    ///
    /// Blocks inside the shell's drag loop until the user drops or cancels.
    /// The 16 ms poll is re-entered by that loop and bails out on
    /// `dragging_out`; nothing below may touch the pointer state until it ends.
    fn start_drag_out(&mut self, index: usize) -> Result<()> {
        // The press now arrives at the hit proxy, which can start the drag
        // inside the very message that delivered it — before the 16 ms poll
        // has seen the button. The local drag state is therefore optional.
        let _ = self.drag.take();
        // The copy that was following the cursor belongs to the local drag; the
        // shell's own drag now draws the picture.
        let _ = self.clear_ghost();
        let mut indices: Vec<usize> = self
            .selected
            .iter()
            .copied()
            .filter(|index| *index < self.items.len())
            .collect();
        if !indices.contains(&index) {
            indices.push(index);
        }
        indices.sort_unstable();
        let paths: Vec<String> = indices
            .iter()
            .map(|index| self.items[*index].parsing.clone())
            .collect();
        if paths.is_empty() {
            return Ok(());
        }
        // The hit proxy *is* the drag source now. It received the press as a
        // real `WM_LBUTTONDOWN`, it holds the capture taken in that message,
        // and it is the window the user actually clicked — so OLE starts from
        // the same state Explorer's drag does. No substitute 1×1 window, no
        // theft of the foreground.
        let source_window = if self.hit.0.is_null() {
            self.hwnd
        } else {
            self.hit
        };
        // The data object has to advertise `CF_HDROP` itself.
        //
        // `SHCreateDataObject` was the first choice — it is what Explorer hands
        // a target — but measured on 2026-11-27 it advertises only its shell
        // ID-list format: our own `GetData(CF_HDROP)` on that object fails, and
        // Chrome, which asks for `CF_HDROP` inside `DragEnter`, answered
        // `DROPEFFECT_NONE` on every drop. A plain `CF_HDROP` object is what
        // the file manager's drag-out uses and what editors, browsers and
        // terminals all understand, so that is what we hand out.
        let data: IDataObject = DesktopDataObject {
            paths: paths.clone(),
        }
        .into();
        let pidls: Vec<*const ITEMIDLIST> = Vec::new();
        drag_log!("[drag] data hdrop={:?}", dropped_files(&data));
        let source: IDropSource = DesktopDragSource.into();
        // SAFETY: Read-only window query.
        let previous = unsafe { GetForegroundWindow() };
        // SAFETY: Our own window; the press that started this drag is what
        // makes the activation allowed.
        unsafe {
            let _ = SetForegroundWindow(source_window);
        }
        // Put the layer straight back where it belongs, *before* the drag loop
        // runs. Taking the foreground also lifts a window to the top of its Z
        // band, and this one covers the whole screen: left there, it is what
        // every `WindowFromPoint` and every OLE hit-test finds for the entire
        // drag, so each drop landed on the desktop's own target instead of the
        // window under the cursor -- files were "moved" back onto the desktop
        // and a numbered copy appeared. `reseat_hit` only moves the Z order;
        // this thread stays the foreground owner, which is what keeps
        // `AllowSetForegroundWindow` granted for the hand-off on drop.
        self.reseat_hit();
        // SAFETY: Read-only cursor and window queries.
        let under = unsafe {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() {
                class_of(WindowFromPoint(point))
            } else {
                String::new()
            }
        };
        drag_log!(
            "[drag] start files={} source={:x} ({}) fg={} under={}",
            paths.len(),
            source_window.0 as isize,
            class_of(source_window),
            class_of(previous),
            under,
        );
        self.dragging_out = true;
        crate::file_shelf::notify_local_drag(true);
        // SAFETY: Monotonic milliseconds; no handles.
        let started = unsafe { GetTickCount64() };
        let mut chosen = DROPEFFECT_NONE;
        // SAFETY: OLE is initialized on this thread by `app::run`; `data` and
        // `source` stay alive for the whole call.
        // COPY and MOVE, like Explorer: a folder on the same volume expects to
        // move, and a target that only offers MOVE would otherwise refuse.
        let drop = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY | DROPEFFECT_MOVE, &mut chosen) };
        crate::file_shelf::notify_local_drag(false);
        // The drag loop may have left the capture behind on failure; release
        // it so the desktop does not stop receiving the mouse.
        // SAFETY: Ends a capture this thread may own.
        unsafe {
            let _ = ReleaseCapture();
        }
        self.dragging_out = false;
        // SAFETY: Read-only query.
        drag_log!(
            "[drag] end {:?} effect={} after {} ms fg={}",
            drop.0,
            chosen.0,
            unsafe { GetTickCount64() } - started,
            class_of(unsafe { GetForegroundWindow() }),
        );
        // The shell data object has copied whatever it needs; the PIDLs we
        // created for it can go.
        free_pidls(&pidls);
        let effect = if drop.is_ok() {
            chosen
        } else {
            drag_log!("[drag] DoDragDrop failed {:#x}", drop.0);
            DROPEFFECT_NONE
        };
        if effect != DROPEFFECT_NONE {
            // Give the keyboard to whatever accepted the drop. The proxy held
            // it for the duration of the loop.
            // SAFETY: Read-only cursor/window queries; activation goes through
            // the same documented path used above.
            unsafe {
                let mut point = POINT::default();
                if GetCursorPos(&mut point).is_ok() {
                    let under = WindowFromPoint(point);
                    if !under.0.is_null() {
                        restore_foreground(GetAncestor(under, GA_ROOT));
                    }
                }
            }
        }
        // The drag loop owned the mouse for those seconds; re-read the buttons
        // so the poll does not believe a press is still in progress. Without
        // this the desktop stayed frozen until something else forced a redraw.
        // SAFETY: Read-only key state.
        unsafe {
            self.pointer.left = (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000) != 0;
            self.pointer.right = (GetAsyncKeyState(i32::from(VK_RBUTTON.0)) as u16 & 0x8000) != 0;
        }
        self.drag = None;
        // Force the next poll to see a foreground change and reassert the
        // layer: the proxy was in front of it for the duration of the drag.
        self.foreground = HWND::default();
        // The press is over: back to click-through, so the poll owns the
        // foreground logic again.
        if !self.hit.0.is_null() {
            // SAFETY: Our own window; style change only.
            unsafe {
                let style = GetWindowLongPtrW(self.hit, GWL_EXSTYLE);
                SetWindowLongPtrW(self.hit, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            }
        }
        if effect == DROPEFFECT_NONE {
            // Released back over the desktop: the click-through layer is not
            // an OLE target, so the shell reports NONE. That is an ordinary
            // icon move, not a cancelled drag.
            // SAFETY: Read-only cursor query.
            let mut point = POINT::default();
            unsafe { GetCursorPos(&mut point) }?;
            let mut client = point;
            // SAFETY: Our own window.
            let _ = unsafe { ScreenToClient(self.hwnd, &mut client) };
            if desktop_under(point) {
                let (x, y) = (client.x as f32 / self.scale, client.y as f32 / self.scale);
                self.drag = Some(Drag {
                    index,
                    start: (x, y),
                    moved: false,
                    collapses: false,
                });
                self.release(x, y)?;
                self.drag = None;
            }
        }
        // The frame change above can drop the composition content.
        self.reassert();
        // The layer is back where it belongs, but the *hit* window is not:
        // taking the foreground for the drag lifted it into the application
        // band, and `reassert` only repairs the drawing layer. Left there, it
        // keeps every click and every drop of the next drags for itself — and
        // the cards, which are stacked relative to it, stay over the user's
        // windows. Put it back under them, directly above the anchor.
        self.reseat_hit();
        self.build_all()?;
        Ok(())
    }

    /// Was `WM_LBUTTONDBLCLK`.
    fn open_at(&mut self, x: f32, y: f32) {
        self.drag = None;
        if let Some(index) = self.hit(x, y)
            && let Some(item) = self.items.get(index)
        {
            shell::open(&item.parsing);
        }
    }

    /// Was `WM_RBUTTONUP`.
    fn context(&mut self, x: f32, y: f32) {
        if crate::menu::is_open() {
            return;
        }
        let hit = self.hit(x, y);
        if let Err(error) = self.show_menu(x, y, hit) {
            eprintln!("muelle: escritorio: {error:#}");
        }
    }

    fn select(&mut self, index: usize, ctrl: bool, shift: bool) -> Result<()> {
        // Reading order comes from where the icons are drawn, not from the
        // grid: under free arrangement a Shift range still walks the column the
        // user sees.
        let order = self.visual_order();
        let (next, anchor) =
            shell::click_selection(&self.selected, self.anchor, &order, index, ctrl, shift);
        self.selected = next;
        self.anchor = anchor;
        self.build_selection()
    }

    /// Item indices in the order a reader walks them: columns left to right,
    /// top to bottom inside a column.
    fn visual_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.pos.len()).collect();
        order.sort_by(|&a, &b| {
            let column = |index: usize| (self.pos[index].0 / shell::CELL_W).round() as i32;
            column(a)
                .cmp(&column(b))
                .then(self.pos[a].1.total_cmp(&self.pos[b].1))
                .then(a.cmp(&b))
        });
        order
    }

    fn begin_edit(&mut self, index: usize) -> Result<()> {
        let Some(item) = self.items.get(index) else {
            return Ok(());
        };
        if item.is_virtual() {
            return Ok(());
        }
        let name = item.name.clone();
        let is_dir = Path::new(&item.parsing).is_dir();
        // Explorer selects the base name (in characters, not UTF-8 bytes),
        // keeping the extension intact for files and selecting all for folders.
        let (stem, _) = muelle_files_view::split_stem_ext(&name, is_dir);
        let stem_len = stem.chars().count();
        // SAFETY: Monotonic milliseconds; no handles.
        let started_ms = unsafe { GetTickCount64() };
        self.edit = Some(Edit {
            index,
            text: name,
            composing: String::new(),
            stem_len,
            selected_all: stem_len > 0,
            started_ms,
        });
        // Swallow the tail of the menu click that opened rename so the very
        // next poll tick never commits/cancels it immediately.
        self.pointer.settled = false;
        self.caret_on = true;
        // Let the editor own a real keyboard focus for the whole rename. The
        // flag is restored on commit/cancel. We grab once here; keep_keyboard
        // then holds it while editing without a per-frame SetForegroundWindow,
        // which would steal focus from an open IME candidate window.
        self.set_editable(true);
        self.grab_keyboard();
        // SAFETY: Monotonic milliseconds; no handles.
        GRAB_UNTIL.store(
            unsafe { GetTickCount64() } + GRAB_RETRY_MS,
            Ordering::Release,
        );
        // SAFETY: Our own window; the timer is killed on commit/cancel/destroy.
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
            SetTimer(Some(self.hwnd), TIMER_CARET, CARET_BLINK, None);
        }
        self.build_all()
    }

    fn end_edit(&mut self, commit: bool) -> Result<()> {
        let Some(edit) = self.edit.take() else {
            return Ok(());
        };
        // SAFETY: Our own timer.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
        }
        // Give the click-through flag back; a rename must not leave the layer
        // able to take the foreground on its own.
        self.set_editable(false);
        if commit
            && let Some(item) = self.items.get(edit.index)
            && shell::valid_rename(&edit.text)
            && edit.text != item.name
        {
            let parsing = item.parsing.clone();
            // Off the UI thread: IFileOperation pumps messages and re-entering
            // wndproc with a second &mut Desktop is undefined behaviour.
            if let Err(error) = shell_work::dispatch(Action::DesktopRename {
                parsing,
                new_name: edit.text.clone(),
            }) {
                eprintln!("muelle: renombrar: {error:#}");
            }
        }
        self.build_all()
    }

    fn recycle_selection(&mut self) -> Result<()> {
        let parsings: Vec<String> = self
            .selected
            .iter()
            .filter_map(|&index| self.items.get(index))
            .map(|item| item.parsing.clone())
            .collect();
        self.recycle_parsings(&parsings)
    }

    /// Sends `parsings` to the recycle bin from the shell worker.
    ///
    /// Never on this thread, and never with this window as the owner:
    /// `PerformOperations` runs a modal loop that re-enters `wndproc` while
    /// `state()` holds `&mut Desktop` (UB, and a native access violation on
    /// Delete), so the dock stops animating and swallows every click for as
    /// long as the confirmation is up. Worse, an owned window is stacked
    /// directly above its owner, and the desktop layer lives at the *bottom*
    /// of the Z order — the "删除文件" dialog opened in front and dropped
    /// behind every application window a frame later.
    ///
    /// The worker passes no owner, so the dialog is a free top-level window and
    /// the shell can bring it forward; the directory watcher reposts
    /// WM_REFRESH once the files disappear.
    fn recycle_parsings(&mut self, parsings: &[String]) -> Result<()> {
        let parsings: Vec<String> = parsings
            .iter()
            .filter(|parsing| !shell::is_virtual(parsing))
            .cloned()
            .collect();
        if parsings.is_empty() {
            return Ok(());
        }
        let dispatched = shell_work::dispatch(Action::DesktopRecycle { parsings });
        if let Err(error) = dispatched {
            eprintln!("muelle: escritorio: {error:#}");
            shell_work::notify_not_started();
        }
        Ok(())
    }

    fn new_folder(&mut self) -> Result<()> {
        let (user, _) = shell::desktop_dirs()?;
        let existing: Vec<String> = self.items.iter().map(|item| item.name.clone()).collect();
        let name = shell::unique_folder_name(&existing);
        if let Err(error) = shell_work::dispatch(Action::DesktopNewFolder {
            dir: user.to_string_lossy().into_owned(),
            name: name.clone(),
        }) {
            eprintln!("muelle: escritorio: {error:#}");
            shell_work::notify_not_started();
            return Ok(());
        }
        // The worker is asynchronous; the folder appears once the directory
        // watcher reposts WM_REFRESH. Enter rename mode when it shows up.
        if let Ok(mut slot) = PENDING_EDIT.lock() {
            *slot = Some(name);
        }
        Ok(())
    }

    /// Opens the context menu. The rows are Winova's own — the same set the
    /// file manager shows — so the panel appears with no shell query in the
    /// way; third-party verbs join from the cache, never awaited.
    ///
    /// `WINOVA_SYSTEM_MENU` asks for Explorer's native menu instead, which is
    /// how the two can be compared.
    ///
    /// Nothing blocks here: the panel is handed to `menu::open` and the choice
    /// comes back later as `menu::MENU_CHOICE`. A modal loop on this thread
    /// used to stop the dock's own animation and left the whole shell looking
    /// hung while a menu was up.
    fn show_menu(&mut self, x: f32, y: f32, hit: Option<usize>) -> Result<()> {
        if let Some(index) = hit {
            if !self.selected.contains(&index) {
                self.selected = HashSet::from([index]);
                self.anchor = Some(index);
                self.build_selection()?;
            }
        } else {
            self.selected.clear();
            self.anchor = None;
            self.build_selection()?;
        }
        let parsings: Vec<String> = self.ordered_selection();
        let screen = shell::to_screen(self.hwnd, x * self.scale, y * self.scale);
        if std::env::var_os("WINOVA_SYSTEM_MENU").is_some() {
            NATIVE_MENU.with(|busy| busy.set(true));
            shell::context_menu(self.hwnd, &parsings, screen.x, screen.y);
            NATIVE_MENU.with(|busy| busy.set(false));
            // A menu action may have renamed, deleted or created something.
            self.request_reload();
            return Ok(());
        }
        // Verbs the worker already read for this file; ask for the rest and
        // open anyway.
        let probe = std::env::var_os("WINOVA_MENU_PROBE").is_some();
        let started = std::time::Instant::now();
        self.menu_extensions = self
            .menu_target()
            .and_then(|path| self.extensions.get(&path).cloned())
            .unwrap_or_default();
        self.request_extensions();
        let after_ext = started.elapsed();
        let items = self.menu_items(&parsings);
        let after_items = started.elapsed();
        let dark = self.dark;
        self.menu_at = screen;
        crate::menu::open(
            &self.gfx,
            self.hwnd,
            &items,
            screen,
            crate::menu::Place::Below,
            dark,
            crate::menu::Kind::Desktop,
        )?;
        if probe {
            // Which synchronous step the UI thread is standing in when a
            // right-click feels like a freeze. `items` covers the SendTo
            // directory read; `open` covers measuring, building and the
            // foreground calls.
            eprintln!(
                "[desk] menu: extensions={after_ext:?} items={:?} open={:?} rows={}",
                after_items - after_ext,
                started.elapsed() - after_items,
                items.len()
            );
        }
        Ok(())
    }

    /// The selected items' parsings, in visual order.
    fn ordered_selection(&self) -> Vec<String> {
        let mut indices: Vec<usize> = self.selected.iter().copied().collect();
        indices.sort_unstable();
        indices
            .iter()
            .filter_map(|&index| self.items.get(index))
            .map(|item| item.parsing.clone())
            .collect()
    }

    /// The one file the menu acts on, when exactly one row is selected.
    fn menu_target(&self) -> Option<PathBuf> {
        self.selected
            .iter()
            .next()
            .and_then(|&index| self.items.get(index))
            .map(|item| PathBuf::from(&item.parsing))
    }

    /// The background menu: the rows that do not need a file.
    fn background_items(&self) -> Vec<crate::menu::MenuItem> {
        use crate::menu::MenuItem;
        let ready = CLIPBOARD_READY.load(Ordering::Relaxed);
        let auto = self.state.arrange == shell::Arrange::Auto;
        let mut items = Vec::new();

        let mut paste = Vec::new();
        if self.shown("bg.paste") {
            paste.push(MenuItem::Action {
                command: BG_PASTE,
                label: "粘贴".into(),
                checked: false,
                enabled: ready,
                icon: None,
            });
        }
        push_group(&mut items, paste);

        let mut create = Vec::new();
        if self.shown("bg.new") {
            create.push(MenuItem::Submenu {
                label: "新建".into(),
                items: vec![
                    MenuItem::action(BG_NEW_FOLDER, "文件夹"),
                    MenuItem::action(BG_NEW_TEXT, "文本文档"),
                ],
                enabled: true,
                icon: None,
            });
        }
        push_group(&mut items, create);

        let mut place = Vec::new();
        if self.shown("bg.arrange") {
            // How the icons are placed. This replaces the "个性化" row, which
            // only ever opened a Windows settings page.
            place.push(MenuItem::Submenu {
                label: "图标排列方式".into(),
                items: vec![
                    MenuItem::Action {
                        command: BG_ARRANGE_AUTO,
                        label: "自动排列".into(),
                        checked: auto,
                        enabled: true,
                        icon: None,
                    },
                    MenuItem::Action {
                        command: BG_ARRANGE_FREE,
                        label: "自由排列".into(),
                        checked: !auto,
                        enabled: true,
                        icon: None,
                    },
                ],
                enabled: true,
                icon: None,
            });
        }
        if self.shown("bg.organize") {
            place.push(MenuItem::action(BG_ORGANIZE_DESKTOP, "整理桌面…"));
            if has_desktop_undo() {
                place.push(MenuItem::action(BG_UNDO_ORGANIZE, "撤销上次整理桌面"));
            }
        }
        if self.shown("bg.show_icons") {
            place.push(MenuItem::action(
                BG_SHOW_ICONS,
                if self.state.show_icons {
                    "隐藏桌面图标"
                } else {
                    "显示桌面图标"
                },
            ));
        }
        if self.shown("bg.widgets") {
            // The only door to the cards: a card removed from the desktop has
            // no other way back, so this row is never hidden by its own switch.
            place.push(MenuItem::action(BG_WIDGETS, "小组件…"));
        }
        push_group(&mut items, place);

        let mut tools = Vec::new();
        if self.shown("bg.terminal") {
            tools.push(MenuItem::action(BG_TERMINAL, "在终端中打开"));
        }
        push_group(&mut items, tools);

        let mut settings = Vec::new();
        // Always there: this is the only door to the switches, and a door that
        // can be hidden behind itself is a door that cannot be opened.
        settings.push(MenuItem::action(BG_CUSTOMIZE, "自定义右键菜单…"));
        if self.shown("bg.display") {
            settings.push(MenuItem::action(BG_DISPLAY, "显示设置"));
            settings.push(MenuItem::action(BG_WALLPAPER, "更换壁纸…"));
        }
        push_group(&mut items, settings);

        let mut refresh = Vec::new();
        if self.shown("bg.refresh") {
            refresh.push(MenuItem::action(BG_REFRESH, "刷新"));
        }
        push_group(&mut items, refresh);

        items.shrink_to_fit();
        items
    }

    /// Whether a row of the file menu has been hidden. The switches live in
    /// `menu_prefs`, so the settings window and the menu cannot disagree.
    fn shown(&self, key: &str) -> bool {
        crate::menu_prefs::visible(key)
    }

    /// The menu for a selection: one file, or several.
    ///
    /// Text only, apart from the two rows that earn a picture. Each group is
    /// built separately and joined by a separator, so hiding every row of a
    /// group leaves no stray line behind.
    fn menu_items(&self, parsings: &[String]) -> Vec<crate::menu::MenuItem> {
        use crate::menu::MenuItem;
        if parsings.is_empty() {
            return self.background_items();
        }
        let single = parsings.len() == 1;
        let mut items = Vec::new();

        let mut open = Vec::new();
        if self.shown("open") {
            open.push(MenuItem::action(ICON_OPEN, "打开"));
        }
        if self.shown("open_with") {
            open.push(MenuItem::Action {
                command: ICON_OPEN_WITH,
                label: "打开方式…".into(),
                checked: false,
                enabled: single,
                icon: None,
            });
        }
        // Print is the one command every reader already knows by its sign, and
        // the only built-in row that carries one. It exists only for the types
        // Windows registers a print verb for.
        if self.shown("print")
            && single
            && parsings
                .first()
                .is_some_and(|path| file_actions::printable(Path::new(path)))
        {
            open.push(MenuItem::symbol_action(
                ICON_PRINT,
                "打印",
                crate::symbols::PRINTER_W,
                crate::symbols::PRINTER_B,
            ));
        }
        if self.shown("reveal") {
            open.push(MenuItem::action(ICON_REVEAL, "打开位置"));
        }
        push_group(&mut items, open);

        let mut edit = Vec::new();
        let filesystem: Vec<&String> = parsings
            .iter()
            .filter(|parsing| !shell::is_virtual(parsing))
            .collect();
        let has_files = !filesystem.is_empty();
        if self.shown("copy") {
            edit.push(MenuItem::Action {
                command: ICON_COPY,
                label: "复制".into(),
                checked: false,
                enabled: has_files,
                icon: None,
            });
        }
        if self.shown("copy_path") {
            edit.push(MenuItem::Action {
                command: ICON_COPY_PATH,
                label: "复制路径".into(),
                checked: false,
                enabled: has_files,
                icon: None,
            });
        }
        if self.shown("cut") {
            edit.push(MenuItem::Action {
                command: ICON_CUT,
                label: "剪切".into(),
                checked: false,
                enabled: has_files,
                icon: None,
            });
        }
        if self.shown("rename") {
            edit.push(MenuItem::Action {
                command: ICON_RENAME,
                label: "重命名".into(),
                checked: false,
                enabled: single,
                icon: None,
            });
        }
        if self.shown("create_shortcut") {
            edit.push(MenuItem::Action {
                command: ICON_CREATE_SHORTCUT,
                label: "创建快捷方式".into(),
                checked: false,
                enabled: has_files,
                icon: None,
            });
        }
        if self.shown("delete") {
            edit.push(MenuItem::action(ICON_DELETE, "删除"));
        }
        if self.shown("properties") {
            edit.push(MenuItem::action(ICON_PROPERTIES, "属性"));
        }
        push_group(&mut items, edit);

        let mut transfer = Vec::new();
        if self.shown("send_to") {
            // "Send to" is a submenu, the way Explorer has always had it: five
            // near-identical rows at the top level bury the commands above them.
            let verbs = file_actions::send_to_targets();
            if !verbs.is_empty() {
                let children = verbs
                    .iter()
                    .take(7)
                    .enumerate()
                    .map(|(index, target)| {
                        MenuItem::action(SEND_TO_BASE + index as u32, target.label.as_str())
                    })
                    .collect();
                transfer.push(MenuItem::Submenu {
                    label: "发送到".into(),
                    items: children,
                    enabled: true,
                    icon: None,
                });
            }
        }
        if self.shown("compress") {
            transfer.push(MenuItem::action(ICON_COMPRESS, "添加到压缩包"));
        }
        let single_folder = single
            && !shell::is_virtual(&parsings[0])
            && Path::new(&parsings[0]).is_dir();
        if self.shown("item.terminal") && single_folder {
            transfer.push(MenuItem::action(ICON_TERMINAL, "在终端中打开"));
        }
        push_group(&mut items, transfer);

        if self.shown("refresh") {
            push_group(&mut items, vec![MenuItem::action(ICON_REFRESH, "刷新")]);
        }

        // Third-party verbs: one switch hides the whole group, and a verb the
        // user hid in the settings window is skipped by name.
        if self.shown("extensions") {
            let mut extensions = Vec::new();
            for (index, extension) in self.menu_extensions.iter().enumerate() {
                if !crate::menu_prefs::visible(&format!("verb:{}", extension.verb)) {
                    continue;
                }
                // Each row carries the icon of the program that installed it.
                // These labels run long and read alike, so the picture is what
                // tells "convert to PDF" from "open with X".
                let mut item = MenuItem::action(EXTENSION_BASE + index as u32, &extension.label);
                if let MenuItem::Action { icon, .. } = &mut item {
                    *icon = extension.icon.clone().map(crate::menu::Icon::Image);
                }
                extensions.push(item);
            }
            push_group(&mut items, extensions);
        }
        items
    }

    fn apply_local_cut(&mut self, paths: &[PathBuf], cut: bool) {
        let next: HashSet<String> = if cut {
            paths
                .iter()
                .map(|p| p.to_string_lossy().to_lowercase())
                .collect()
        } else {
            HashSet::new()
        };
        if let Ok(mut slot) = cut_paths_store().lock() {
            *slot = next.clone();
        }
        if self.cut_paths != next {
            self.cut_paths = next;
            let _ = self.build_all();
        }
    }

    /// Runs the row the user picked.
    fn run_menu(&mut self, id: u32, parsings: &[String]) {
        if std::env::var_os("WINOVA_MENU_PROBE").is_some() {
            eprintln!("[desk] run_menu id={id} files={}", parsings.len());
        }
        let target = self.menu_target();
        if std::env::var_os("WINOVA_MENU_PROBE").is_some() {
            eprintln!("[desk] menu target ready");
        }
        // `desktop_dirs()` goes through SHGetKnownFolderPath (COM). It is only
        // needed by the three actions that write into the desktop folder;
        // calling it for every row put a shell wait on the UI thread before
        // even "Open" could run.
        match id {
            ICON_OPEN => self.open_at_selection(),
            ICON_OPEN_WITH => {
                if let Some(path) = &target {
                    let _ = file_actions::open_with(self.hwnd, path);
                }
            }
            ICON_REVEAL => {
                if let Some(path) = &target {
                    let _ = file_actions::reveal(path);
                }
            }
            ICON_RENAME => {
                if let Some(&index) = self.selected.iter().next() {
                    let _ = self.begin_edit(index);
                }
            }
            ICON_CREATE_SHORTCUT => {
                let targets: Vec<String> = parsings
                    .iter()
                    .filter(|p| !shell::is_virtual(p))
                    .cloned()
                    .collect();
                if !targets.is_empty()
                    && let Ok((user, _)) = shell::desktop_dirs()
                {
                    if let Err(error) = shell_work::dispatch(Action::DesktopCreateShortcut {
                        targets,
                        dest_dir: user.to_string_lossy().into_owned(),
                    }) {
                        eprintln!("muelle: crear acceso directo: {error:#}");
                        shell_work::notify_not_started();
                    }
                }
            }
            ICON_DELETE => {
                // Same route as the Delete key: the worker owns the
                // confirmation dialog. Running it here pinned the dialog to
                // this window's Z band (the bottom of the stack) and blocked
                // the dock for as long as it was up.
                let _ = self.recycle_parsings(parsings);
            }
            ICON_PROPERTIES => {
                if let Some(path) = &target {
                    let _ = file_actions::properties(self.hwnd, path);
                }
            }
            ICON_PRINT => {
                if let Some(path) = &target {
                    let _ = file_actions::print(self.hwnd, path);
                }
            }
            ICON_COMPRESS => {
                let files: Vec<PathBuf> = parsings.iter().map(PathBuf::from).collect();                let _ = file_actions::compress(&files);
            }
            ICON_REFRESH => self.request_reload(),
            BG_PASTE => self.paste_clipboard(),
            ICON_COPY_PATH => {
                let paths: Vec<&str> = parsings
                    .iter()
                    .filter(|parsing| !shell::is_virtual(parsing))
                    .map(String::as_str)
                    .collect();
                if !paths.is_empty() {
                    let _ = file_actions::clipboard_put_text(&paths.join("\r\n"));
                }
            }
            ICON_TERMINAL => {
                if let Some(path) = &target {
                    let _ = file_actions::open_terminal(path);
                }
            }
            ICON_COPY | ICON_CUT => {
                let cut = id == ICON_CUT;
                let paths: Vec<PathBuf> = parsings
                    .iter()
                    .filter(|parsing| !shell::is_virtual(parsing))
                    .map(PathBuf::from)
                    .collect();
                if !paths.is_empty() {
                    if file_actions::clipboard_put_files(&paths, cut) {
                        self.apply_local_cut(&paths, cut);
                    } else {
                        eprintln!("muelle: escritorio: no se pudo escribir el portapapeles");
                    }
                }
            }
            BG_NEW_FOLDER => {
                let _ = self.new_folder();
            }
            BG_NEW_TEXT => {
                let desktop = shell::desktop_dirs().map(|(user, _)| user).ok();
                if let Some(folder) = &desktop {
                    let _ = file_actions::new_text_file(folder);
                }
            }
            BG_TERMINAL => {
                let desktop = shell::desktop_dirs().map(|(user, _)| user).ok();
                if let Some(folder) = &desktop {
                    let _ = file_actions::open_terminal(folder);
                }
            }
            BG_DISPLAY => {
                let _ = file_actions::open_settings("display");
            }
            BG_WALLPAPER => {
                crate::wallpaper::pick_and_set_wallpaper();
            }
            BG_ARRANGE_AUTO => self.set_arrange(shell::Arrange::Auto),
            BG_ARRANGE_FREE => self.set_arrange(shell::Arrange::Free),
            BG_SHOW_ICONS => {
                self.state.show_icons = !self.state.show_icons;
                self.persist();
                self.selected.clear();
                self.build_all().ok();
            }
            BG_WIDGETS => {
                if let Err(error) = crate::widgets::open_gallery(&self.gfx, self.dark) {
                    eprintln!("muelle: escritorio: {error:#}");
                }
            }
            BG_CUSTOMIZE => {
                // A window of its own, not a panel: the list of switchable rows
                // grows with every program that registers a verb, and a menu
                // that must be flipped row by row cannot hold a list that long.
                if let Err(error) = self.open_menu_settings() {
                    eprintln!("muelle: escritorio: {error:#}");
                }
            }
            BG_REFRESH => self.request_reload(),
            BG_ORGANIZE_DESKTOP => self.organize_desktop_dialog(),
            BG_UNDO_ORGANIZE => self.undo_desktop_organize_now(),
            SEND_TO_BASE..=SEND_TO_MAX => {
                let index = (id - SEND_TO_BASE) as usize;
                let targets = file_actions::send_to_targets();
                let files: Vec<PathBuf> = parsings.iter().map(PathBuf::from).collect();
                if let Some(target) = targets.get(index) {
                    let _ = file_actions::send_to(&target.path, &files);
                }
            }
            EXTENSION_BASE..=u32::MAX => {
                let index = (id - EXTENSION_BASE) as usize;
                if let (Some(extension), Some(path)) = (self.menu_extensions.get(index), target) {
                    let _ = file_actions::invoke_extension(&path, &extension.verb);
                }
            }
            _ => {}
        }
    }

    /// Switches how icons are placed, and lays them out again.
    /// Local, rule-based desktop tidy-up: groups scattered files into
    /// `桌面归档-YYYY-MM/<分类>/` after one native confirmation prompt.
    /// Shortcuts, URLs and folders never move. No cloud AI, zero popups on its own.
    fn organize_desktop_dialog(&mut self) {
        let Ok((desktop, _)) = shell::desktop_dirs() else {
            return;
        };
        let items = plan_desktop_moves_in(&desktop);
        if items.is_empty() {
            crate::island::push_toast(
                winova_island_ipc::ToastKind::Info,
                "整理桌面",
                "桌面已经很整洁，无需整理",
                3000,
            );
            return;
        }
        let archive_dir = desktop_archive_dir(&desktop);
        let folder_name = archive_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "桌面归档".to_owned());
        let mut parts = Vec::new();
        for cat in DESK_CATEGORIES {
            let count = items.iter().filter(|(_, c)| *c == cat).count();
            if count > 0 {
                parts.push(format!("{}{}", cat.label(), count));
            }
        }
        let body = format!(
            "将整理 {} 个散落文件到「{}」：{}（快捷方式与文件夹保持不动）。\n\n点击「确定」开始整理，之后可随时在桌面右键撤销。",
            items.len(),
            folder_name,
            parts.join("、")
        );
        let body_h = windows::core::HSTRING::from(body.as_str());
        let title_h = windows::core::HSTRING::from("整理桌面");
        // Native modal confirmation with clear OK/Cancel buttons. (ask_dialog is
        // the file-conflict prompt whose 4 button labels are hardcoded.)
        let answer = unsafe {
            windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                Some(self.hwnd),
                &body_h,
                &title_h,
                windows::Win32::UI::WindowsAndMessaging::MB_OKCANCEL
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
            )
        };
        if answer != windows::Win32::UI::WindowsAndMessaging::IDOK {
            return;
        }

        let (moves, failed) = execute_desktop_organize(&archive_dir, &items);
        let moved_count = moves.len();
        if let Ok(mut slot) = desktop_undo_slot().lock() {
            *slot = if moves.is_empty() {
                None
            } else {
                Some(DesktopOrganizeUndo {
                    archive_dir: archive_dir.clone(),
                    moves,
                })
            };
        }
        let subtitle = if failed > 0 {
            format!("已归档 {moved_count} 个文件到「{folder_name}」，{failed} 个移动失败")
        } else {
            format!("已归档 {moved_count} 个文件到「{folder_name}」")
        };
        crate::island::push_toast(
            winova_island_ipc::ToastKind::Info,
            "桌面整理完成",
            subtitle,
            4000,
        );
        self.request_reload();
    }

    /// Restores the last desktop tidy-up in reverse order and removes the
    /// now-empty archive folders.
    fn undo_desktop_organize_now(&mut self) {
        let undo = desktop_undo_slot()
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(undo) = undo else {
            return;
        };
        let (restored, failed) = undo_desktop_organize_paths(&undo.archive_dir, &undo.moves);
        let subtitle = if failed > 0 {
            format!("已移回 {restored} 个文件，{failed} 个因位置变动未能移回")
        } else {
            format!("{restored} 个文件已移回桌面原位")
        };
        crate::island::push_toast(
            winova_island_ipc::ToastKind::Info,
            "已撤销上次整理桌面",
            subtitle,
            3500,
        );
        self.request_reload();
    }

    fn set_arrange(&mut self, arrange: shell::Arrange) {
        if self.state.arrange == arrange {
            return;
        }
        self.state.arrange = arrange;
        self.persist();
        // Free → automatic falls back on the cells that were remembered on
        // every free drop, so the icons pack into the grid nearest to where
        // they were rather than jumping to the top-left corner.
        self.relayout();
        self.selected.clear();
        if let Err(error) = self.build_all() {
            eprintln!("muelle: escritorio: {error:#}");
        }
    }

    /// Opens the settings window that owns the context-menu switches.
    fn open_menu_settings(&self) -> Result<()> {
        crate::menu_settings::open(&self.gfx, self.hwnd, self.dark, self.scale)
    }

    /// Opens whatever is selected, the way a double click does.
    fn open_at_selection(&self) {
        for index in &self.selected {
            if let Some(item) = self.items.get(*index) {
                shell::open(&item.parsing);
            }
        }
    }

    /// Asks the worker for the selected file's third-party verbs, once per file.
    fn request_extensions(&mut self) {
        let Some(path) = self.menu_target() else {
            return;
        };
        if self.extensions.contains_key(&path) {
            return;
        }
        let _ = self.extension_requests.send(path);
    }

    /// Takes the verbs the worker finished reading.
    ///
    /// Anything new is also remembered in the desktop state, so the menu
    /// customizer can offer it — a program installed tomorrow shows up in that
    /// list after its first right-click, not never.
    fn drain_extensions(&mut self) {
        let mut learned = false;
        while let Ok((path, rows)) = self.extension_results.try_recv() {
            for row in &rows {
                if crate::menu_prefs::learn(&row.verb, &row.label) {
                    learned = true;
                }
            }
            self.extensions.insert(path, rows);
        }
        if learned {
            self.persist();
            // The settings window may be open on a different file's verbs.
            crate::menu_settings::refresh();
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

fn sprite(c: &Compositor, label: &LabelBrush) -> Result<SpriteVisual> {
    let visual = c.CreateSpriteVisual()?;
    visual.SetSize(Vector2::new(label.width, label.height))?;
    visual.SetBrush(&label.brush)?;
    Ok(visual)
}

/// Draws one desktop caption line into `layer`.
///
/// The soft dark halo and the white glyphs are baked into a single brush by
/// [`Gfx::caption_brush`]: a second visual per shadow copy kept the copies'
/// hard edges, and at 13 pt a stem is barely a pixel wide, so the letters came
/// out grey and smudged. `center_x` is the middle the line is centred on, `y`
/// the top edge of the glyphs (not of the padded brush).
pub(crate) fn place_label_line(
    layer: &VisualCollection,
    c: &Compositor,
    gfx: &Gfx,
    text: &str,
    center_x: f32,
    y: f32,
    scale: f32,
) -> Result<()> {
    place_label_line_with_opacity(layer, c, gfx, text, center_x, y, scale, 1.0)
}

pub(crate) fn place_label_line_with_opacity(
    layer: &VisualCollection,
    c: &Compositor,
    gfx: &Gfx,
    text: &str,
    center_x: f32,
    y: f32,
    scale: f32,
    opacity: f32,
) -> Result<()> {
    let _ = place_label_line_with_opacity_handle(layer, c, gfx, text, center_x, y, scale, opacity)?;
    Ok(())
}

fn place_label_line_with_opacity_handle(
    layer: &VisualCollection,
    c: &Compositor,
    gfx: &Gfx,
    text: &str,
    center_x: f32,
    y: f32,
    scale: f32,
    opacity: f32,
) -> Result<(SpriteVisual, f32)> {
    let label = gfx.caption_brush(text, scale, shell::LABEL_FONT)?;
    let visual = sprite(c, &label)?;
    // The brush is padded on every side for the halo, so putting its top-left
    // at `y` would push the glyphs down by the padding.
    visual.SetOffset(Vector3::new(
        (center_x - label.width / 2.0).round(),
        (y - crate::gfx::LABEL_HALO_PAD * scale).round(),
        0.0,
    ))?;
    if opacity < 1.0 {
        visual.SetOpacity(opacity)?;
    }
    layer.InsertAtTop(&visual)?;
    Ok((visual, label.width))
}

fn rounded(
    c: &Compositor,
    width: f32,
    height: f32,
    radius: f32,
    fill: Color,
    stroke: Option<Color>,
) -> Result<windows::UI::Composition::ShapeVisual> {
    let geometry = c.CreateRoundedRectangleGeometry()?;
    geometry.SetSize(Vector2::new(width.max(1.0), height.max(1.0)))?;
    geometry.SetCornerRadius(Vector2::new(radius, radius))?;
    let shape = c.CreateSpriteShapeWithGeometry(&geometry)?;
    shape.SetFillBrush(&c.CreateColorBrushWithColor(fill)?)?;
    if let Some(color) = stroke {
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(color)?)?;
        shape.SetStrokeThickness(1.0)?;
    }
    let visual = c.CreateShapeVisual()?;
    visual.Shapes()?.Append(&shape)?;
    visual.SetSize(Vector2::new(width.max(1.0), height.max(1.0)))?;
    Ok(visual)
}

pub(crate) fn selection_band_colors() -> (Color, Color) {
    (rgba(255, 255, 255, 42), rgba(255, 255, 255, 140))
}

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

/// Joins one group of rows to a menu, with a separator in front when it is not
/// the first. A group that ended up empty — every row hidden — leaves nothing
/// behind, not even a line.
fn push_group(items: &mut Vec<crate::menu::MenuItem>, group: Vec<crate::menu::MenuItem>) {
    if group.is_empty() {
        return;
    }
    if !items.is_empty() {
        items.push(crate::menu::MenuItem::Separator);
    }
    items.extend(group);
}

// ---------------------------------------------------------------------------
// Message routing
// ---------------------------------------------------------------------------

fn state(hwnd: HWND) -> Option<&'static mut Desktop> {
    // SAFETY: The pointer is installed in WM_CREATE path (start) and cleared
    // in WM_DESTROY before the box is dropped.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    (raw != 0).then(|| unsafe { &mut *(raw as *mut Desktop) })
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if w.0 == TIMER_INPUT => {
            if let Some(state) = state(hwnd)
                && let Err(error) = state.poll_pointer()
            {
                eprintln!("muelle: escritorio: {error:#}");
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_RESHOW => {
            if let Some(state) = state(hwnd) {
                // The menu bar registers its AppBar reservation some time after
                // the desktop layer is created. SPI_GETWORKAREA is 0 at creation
                // in that case, so icons are laid out under the bar. Re-read it
                // on every watch tick and re-flow when it changes. This was
                // lost during an earlier cleanup, which is why the avoidance
                // kept coming back.
                if state.refresh_work_area() {
                    state.cells = shell::assign_cells(
                        &state
                            .items
                            .iter()
                            .map(|i| i.name.clone())
                            .collect::<Vec<_>>(),
                        &state.state.cells,
                        state.rows(),
                    );
                    state.relayout();
                    if let Err(error) = state.build_all() {
                        eprintln!("muelle: escritorio: {error:#}");
                    }
                }
                // Re-attach the composition surface: on focus changes DWM drops
                // it, which blanks every icon until the next mouse move.
                // Fast re-assert for the first ticks (startup churn), then a
                // cheap 2 s cadence that keeps working so toggling the menu
                // bar / moving the dock also heals the layout.
                let ticks = RESHOW_TICKS.load(Ordering::Acquire);
                if ticks > 0 {
                    state.reassert();
                    RESHOW_TICKS.fetch_sub(1, Ordering::AcqRel);
                    if ticks == 1 {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), TIMER_RESHOW);
                            let _ = SetTimer(Some(hwnd), TIMER_RESHOW, RESHOW_WATCH_MS, None);
                        }
                    }
                }
                // Past startup we only re-read the work area here. A dropped
                // surface is handled by poll_pointer's foreground-change
                // reassert; doing it unconditionally every 2 s is needless
                // churn (SetRoot + ShowWindow + SetWindowPos + alpha).
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_MENU_PROBE => {
            // SAFETY: Our own window; this timer fires once.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_MENU_PROBE);
            }
            let mode = PROBE_MENU.with(|slot| slot.borrow_mut().take());
            if let (Some(state), Some(mode)) = (state(hwnd), mode) {
                // "icon" is the first icon, "background" or an empty value the
                // wallpaper's own menu, and anything else the first icon whose
                // name contains it — so a script can reach a file whose menu
                // carries third-party verbs.
                let hit = if mode == "icon" {
                    Some(0)
                } else if mode.is_empty() || mode == "background" {
                    None
                } else {
                    state.items.iter().position(|item| item.name.contains(&*mode))
                };
                let _ = state.show_menu(620.0, 420.0, hit);
                // Checks the poll's pick path end to end — hit-test, row,
                // command, delivery — without touching the mouse. A number is
                // the row index; anything else is the label to look for.
                if let Some(row) = std::env::var_os("WINOVA_MENU_SELFTEST")
                    .and_then(|value| value.to_str().map(str::to_owned))
                {
                    let index = row
                        .parse::<usize>()
                        .ok()
                        .or_else(|| crate::menu::selftest_row(&row));
                    if let Some(index) = index {
                        let pressed = crate::menu::selftest_press(index);
                        eprintln!("[selftest] press row {index} ({row}) -> {pressed}");
                    } else {
                        eprintln!("[selftest] no row matches {row:?}");
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_SETTINGS_PROBE => {
            // SAFETY: Our own window; this timer fires once.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_SETTINGS_PROBE);
            }
            if let Some(state) = state(hwnd)
                && let Err(error) = state.open_menu_settings()
            {
                eprintln!("muelle: escritorio: {error:#}");
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_CARET => {
            if let Some(state) = state(hwnd) {
                state.caret_on = !state.caret_on;
                if let Err(error) = state.build_edit() {
                    eprintln!("muelle: escritorio: {error:#}");
                }
            }
            LRESULT(0)
        }
        WM_EXTENSIONS => {
            if let Some(state) = state(hwnd) {
                state.drain_extensions();
            }
            LRESULT(0)
        }
        crate::menu::MENU_CHOICE => {
            // The row the user picked, delivered after the menu closed: the
            // menu no longer runs a loop of its own, so it cannot return here.
            if let Some(state) = state(hwnd)
                && l.0 == crate::menu::Kind::Desktop as isize
            {
                let command = w.0 as u32;
                if command != 0 {
                    let parsings = state.ordered_selection();
                    state.run_menu(command, &parsings);
                }
                // A menu action may have renamed, deleted or created something.
                state.request_reload();
            }
            LRESULT(0)
        }
        WM_PREFS => {
            // The settings window flipped a switch and wrote it into the shared
            // switches; keep `desktop.json` in step so the choice survives a
            // restart, and redraw nothing — the menus read them when they open.
            if let Some(state) = state(hwnd) {
                state.persist();
            }
            LRESULT(0)
        }
        WM_THEME => {
            let dark = w.0 != 0;
            crate::ask_dialog::set_theme(dark);
            if let Some(state) = state(hwnd) {
                if state.dark != dark {
                    state.dark = dark;
                    // The selection is the one drawn thing that depends on the
                    // tone; the menus read the flag when they open.
                    if let Err(error) = state.build_selection() {
                        eprintln!("muelle: escritorio: {error:#}");
                    }
                    state.reassert();
                }
            }
            LRESULT(0)
        }
        WM_REFRESH => {
            if let Some(state) = state(hwnd) {
                state.request_reload();
            }
            LRESULT(0)
        }
        // Prevent `SetForegroundWindow` (triggered during inline rename) from
        // lifting this full-screen layer above application windows for a frame.
        0x0046 /* WM_WINDOWPOSCHANGING */ => {
            if !ALLOW_RESTACK.load(Ordering::Acquire) && l.0 != 0 {
                // SAFETY: `lParam` points to a writable `WINDOWPOS` struct.
                unsafe {
                    let pos = &mut *(l.0 as *mut windows::Win32::UI::WindowsAndMessaging::WINDOWPOS);
                    pos.flags |= windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
                }
            }
            LRESULT(0)
        }
        WM_CUT_STATE => {
            if let Some(state) = state(hwnd)
                && let Ok(slot) = cut_paths_store().lock()
            {
                let next = slot.clone();
                drop(slot);
                if state.cut_paths != next {
                    state.cut_paths = next;
                    let _ = state.build_all();
                }
            }
            LRESULT(0)
        }
        WM_WIDGETS_CHANGED => {
            if let Some(state) = state(hwnd)
                && state.relayout()
            {
                let _ = state.sync_item_offsets();
            }
            LRESULT(0)
        }
        0x031D /* WM_CLIPBOARDUPDATE */ => {
            spawn_clipboard_probe(hwnd.0 as isize);
            LRESULT(0)
        }
        WM_BIN_TIER => {
            if let Some(state) = state(hwnd)
                && let Err(error) = state.apply_bin_tier(w.0 as u8)
            {
                eprintln!("muelle: escritorio: papelera: {error:#}");
            }
            LRESULT(0)
        }
        WM_PASTE_READY => {
            let request = PASTE_REQUEST.lock().ok().and_then(|mut slot| slot.take());
            if let Some((paths, copy, folder)) = request
                && let Some(state) = state(hwnd)
                && let Err(error) = state.begin_transfer(paths, copy, folder)
            {
                eprintln!("muelle: escritorio: pegar: {error:#}");
            }
            LRESULT(0)
        }
        crate::ask_dialog::WM_ASK_ANSWER => {
            if let Some(state) = state(hwnd) {
                state.answer_ask(w.0);
            }
            LRESULT(0)
        }
        WM_ITEMS => {
            LOADING.store(false, Ordering::Release);
            // SAFETY: The pointer came from Box::into_raw in request_reload.
            let items = unsafe { Box::from_raw(w.0 as *mut Vec<shell::DesktopItem>) };
            if let Some(state) = state(hwnd) {
                if let Err(error) = state.apply_items(*items) {
                    eprintln!("muelle: escritorio: {error:#}");
                }
                if RELOAD_PENDING.swap(false, Ordering::AcqRel) {
                    state.request_reload();
                }
                if std::env::var_os("WINOVA_MENU_SETTINGS").is_some() {
                    // SAFETY: Our own window; the timer fires on this thread.
                    unsafe {
                        SetTimer(Some(hwnd), TIMER_SETTINGS_PROBE, 2500, None);
                    }
                }
                if let Some(mode) = std::env::var_os("WINOVA_DESKTOP_MENU")
                    && !MENU_PROBE.swap(true, Ordering::AcqRel)
                {
                    // The third-party verbs come from the shell on a worker.
                    // Opening on this frame would photograph the menu without
                    // them, so the target is selected here — which is what
                    // starts the read — and the menu opens a few seconds in.
                    let mode = mode.to_string_lossy().into_owned();
                    let hit = if mode == "icon" {
                        Some(0)
                    } else if mode.is_empty() || mode == "background" {
                        None
                    } else {
                        state.items.iter().position(|item| item.name.contains(&*mode))
                    };
                    if let Some(index) = hit
                        && state.items.get(index).is_some()
                    {
                        state.selected = HashSet::from([index]);
                        state.anchor = Some(index);
                        let _ = state.build_selection();
                    }
                    state.request_extensions();
                    PROBE_MENU.with(|slot| *slot.borrow_mut() = Some(mode));
                    // SAFETY: Our own window; the timer fires on this thread.
                    unsafe {
                        SetTimer(Some(hwnd), TIMER_MENU_PROBE, 4000, None);
                    }
                }
                // Something hides the window right after startup (a single
                // SWP_HIDEWINDOW, not ours); reassert it once content lands.
                //
                // This used to be `ShowWindow` + `SetWindowPos(ours, above,
                // SWP_SHOWWINDOW)`, which runs on *every* refresh (wallpaper
                // change, any file event on the desktop): `SWP_SHOWWINDOW`
                // raises the window to the top of the Z-order, and the
                // insert-after argument then only moved it relative to the
                // anchor, so the full-screen layer ended up in front of the
                // user's active window. `reassert` does the same repair while
                // keeping the layer directly above the anchor.
                state.reassert();
            }
            LRESULT(0)
        }
        WM_DUMP => {
            if let Some(state) = state(hwnd) {
                println!(
                    "[desktop] items={} cells={} scale={} 052c={}",
                    state.items.len(),
                    state.cells.len(),
                    state.scale,
                    muelle_shell::desktop_host::DesktopHost::host_message_count()
                );
            }
            LRESULT(0)
        }
        // The layer covers the whole screen, so by default it swallows every
        // pointer message before the wallpaper underneath ever sees it; that is
        // why Wallpaper Engine's mouse interaction stopped working. Answer
        // `HTTRANSPARENT` for the empty desktop so the message falls through to
        // the wallpaper, and keep `HTCLIENT` only where this layer needs the
        // mouse itself. Note the cost: rubber-band selection on empty space can
        // no longer start, because the press never reaches us.
        WM_NCHITTEST => {
            let Some(state) = state(hwnd) else {
                return LRESULT(HTCLIENT as isize);
            };
            // Unlike the mouse messages below, `WM_NCHITTEST` carries screen
            // coordinates.
            let mut anchor = POINT {
                x: (l.0 & 0xFFFF) as i16 as i32,
                y: ((l.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            // SAFETY: `anchor` is a live POINT and `hwnd` is our own window.
            let _ = unsafe { ScreenToClient(hwnd, &mut anchor) };
            let x = anchor.x as f32 / state.scale;
            let y = anchor.y as f32 / state.scale;
            // `key_down` reads the queue state, which has not seen the button at
            // hit-test time; the async state is the physical one. A held button
            // must stay on this side: OLE drag-and-drop needs the drop target to
            // answer `HTCLIENT` (reporting `HTTRANSPARENT` mid-drag crashed the
            // dock), and rubber-band selection starts on the press.
            // SAFETY: Read-only queries with no side effects.
            let right_held =
                (unsafe { GetAsyncKeyState(i32::from(VK_RBUTTON.0)) } as u16 & 0x8000) != 0;
            // SAFETY: As above.
            let left_held =
                (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } as u16 & 0x8000) != 0;
            let ours = state.hit(x, y).is_some()
                || state.edit.is_some()
                || state.drag.is_some()
                || state.band.is_some()
                || right_held
                || left_held;
            LRESULT(if ours {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            })
        }
        WM_KEYDOWN => {
            let Some(state) = state(hwnd) else {
                return LRESULT(0);
            };
            let key = w.0 as u16;
            if keys_diag() {
                // SAFETY: Read-only queries.
                let focus = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() };
                eprintln!(
                    "[desk] key {key:#06x} edit={} focus_ours={} fg={}",
                    state.edit.is_some(),
                    focus == hwnd,
                    unsafe { GetForegroundWindow() } == hwnd
                );
            }
            if key == VK_F2.0 || key == VK_DELETE.0 || key == VK_A.0 || key == VK_N.0 {
                // Tells the poll this shortcut is already running.
                mark_handled(key);
            }
            if state.edit.is_some() {
                match key {
                    k if k == VK_RETURN.0 => {
                        let _ = state.end_edit(true);
                    }
                    k if k == VK_ESCAPE.0 => {
                        let _ = state.end_edit(false);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            match key {
                k if k == VK_ESCAPE.0 => {
                    if !state.cut_paths.is_empty() {
                        let _ = file_actions::clipboard_clear_if_cut();
                        if let Ok(mut slot) = cut_paths_store().lock() {
                            slot.clear();
                        }
                        state.cut_paths.clear();
                        let _ = state.build_all();
                    }
                }
                k if k == VK_F2.0 => {
                    if let Some(&index) = state.selected.iter().next() {
                        let _ = state.begin_edit(index);
                    }
                }
                k if k == VK_DELETE.0 => {
                    if let Err(error) = state.recycle_selection() {
                        eprintln!("muelle: escritorio: {error:#}");
                    }
                }
                k if k == VK_A.0 && key_down(VK_CONTROL) => {
                    state.selected = (0..state.items.len()).collect();
                    state.anchor = None;
                    let _ = state.build_selection();
                }
                k if k == VK_N.0 && key_down(VK_CONTROL) && key_down(VK_SHIFT) => {
                    if let Err(error) = state.new_folder() {
                        eprintln!("muelle: escritorio: {error:#}");
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(state) = state(hwnd)
                && state.edit.is_some()
            {
                let ch = char::from_u32(w.0 as u32 & 0xFFFF).unwrap_or('\0');
                if ch >= ' '
                    && let Some(rest) = state.pending_commit.strip_prefix(ch)
                {
                    state.pending_commit = rest.to_string();
                    return LRESULT(0);
                }
                if ch >= ' '
                    && ch != '\u{7f}'
                    && let Some(edit) = &mut state.edit
                {
                    if edit.selected_all {
                        // Replace just the selected stem; keep the extension.
                        let suffix = edit.text.chars().skip(edit.stem_len).collect::<String>();
                        edit.text = format!("{ch}{suffix}");
                        edit.stem_len = 1;
                        edit.selected_all = false;
                    } else {
                        edit.text.push(ch);
                    }
                    let _ = state.build_edit();
                } else if (w.0 as u32 & 0xFFFF) == 0x08
                    && let Some(edit) = &mut state.edit
                {
                    if edit.selected_all {
                        // Backspace on a selected stem clears it, keeps the
                        // extension.
                        let suffix = edit.text.chars().skip(edit.stem_len).collect::<String>();
                        edit.text = suffix;
                        edit.stem_len = 0;
                        edit.selected_all = false;
                    } else {
                        edit.text.pop();
                    }
                    edit.composing.clear();
                    let _ = state.build_edit();
                }
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            if let Some(state) = state(hwnd)
                && state.edit.is_some()
            {
                move_composition(state);
            }
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            if let Some(state) = state(hwnd)
                && state.edit.is_some()
            {
                read_composition(state, l.0 as u32);
            }
            LRESULT(0)
        }
        WM_IME_ENDCOMPOSITION => {
            if let Some(state) = state(hwnd)
                && let Some(edit) = &mut state.edit
                && !edit.composing.is_empty()
            {
                edit.composing.clear();
                let _ = state.build_edit();
            }
            LRESULT(0)
        }
        WM_INITMENUPOPUP
        | WM_MEASUREITEM
        | WM_MENUCHAR
        | windows::Win32::UI::WindowsAndMessaging::WM_DRAWITEM => {
            if let Some(result) = shell::forward_menu_message(msg, w, l) {
                return result;
            }
            // SAFETY: Standard forwarding.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        WM_DESTROY => {
            crate::ask_dialog::close();
            stop_watchers();
            CLIP_WATCH_STOP.store(true, Ordering::Release);
            unsafe {
                let _ = windows::Win32::System::DataExchange::RemoveClipboardFormatListener(hwnd);
            }
            LOADING.store(false, Ordering::Release);
            RELOAD_PENDING.store(false, Ordering::Release);
            // SAFETY: Our own window; the pointer came from Box::into_raw.
            let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = RevokeDragDrop(hwnd);
                if raw != 0 {
                    // The proxy holds a drop target and a borrowed pointer to
                    // the state freed below. Clear its user data first so a
                    // late message finds a null state instead of a dead one,
                    // then take the registration and the window down with the
                    // drawing layer they belong to.
                    let hit = (*(raw as *const Desktop)).hit;
                    if !hit.0.is_null() {
                        let _ = RevokeDragDrop(hit);
                        SetWindowLongPtrW(hit, GWLP_USERDATA, 0);
                        let _ = DestroyWindow(hit);
                    }
                }
            }
            if raw != 0 {
                // SAFETY: Restored exactly once, in the window procedure.
                let state = unsafe { Box::from_raw(raw as *mut Desktop) };
                // SAFETY: Our own timer/window.
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_INPUT);
                    let _ = KillTimer(Some(hwnd), TIMER_PREVIEW);
                    let _ = KillTimer(Some(hwnd), TIMER_CARET);
                    let _ = KillTimer(Some(hwnd), TIMER_RESHOW);
                }
                if let Ok(mut slot) = PASTE_REQUEST.lock() {
                    *slot = None;
                }
                if state.preview {
                    // SAFETY: Ends the preview message loop; production keeps
                    // the app loop alive.
                    unsafe { PostQuitMessage(0) };
                }
                drop(state);
            }
            WINDOW.store(0, Ordering::Release);
            LRESULT(0)
        }
        _ => {
            // SAFETY: Standard forwarding.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
    }
}

/// Whether what sits under `screen` is the desktop itself and not an app.
///
/// Our own window never answers: `WS_EX_LAYERED | WS_EX_TRANSPARENT` removes it
/// from hit-testing for every process — that is the whole point of the pair.
/// `true` when the icon layer is visible and sits directly above `above` in
/// the Z order.
///
/// `GetWindow(anchor, GW_HWNDPREV)` walks *up* from the anchor, so a match
/// means nothing has been inserted between the wallpaper host and the layer.
fn placement_ok(hwnd: HWND, above: Option<HWND>) -> bool {
    // SAFETY: Read-only queries on our own window and the desktop host.
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return false;
    }
    let Some(anchor) = above else {
        return true;
    };
    // Walk up from the host. Invisible helpers (the IME and MSCTFIME UI
    // windows, the ghost taskbar) sit in between routinely and hide nothing,
    // so only a *visible* window with a non-empty rectangle counts as an
    // obstruction.
    let mut current = unsafe { GetWindow(anchor, GW_HWNDPREV) };
    for _ in 0..8 {
        let Ok(window) = current else {
            return false;
        };
        if window == hwnd {
            return true;
        }
        // SAFETY: Read-only queries on a window from the Z-order chain.
        let visible = unsafe { IsWindowVisible(window).as_bool() };
        if visible {
            let mut rect = RECT::default();
            // SAFETY: Writes only to `rect`.
            if unsafe { GetWindowRect(window, &mut rect) }.is_ok()
                && rect.right > rect.left
                && rect.bottom > rect.top
            {
                return false;
            }
        }
        current = unsafe { GetWindow(window, GW_HWNDPREV) };
    }
    false
}

/// `true` when the popup menu the shell is tracking sits under `screen`.
///
/// `#32768` is the window class Windows gives every popup menu. Only our own
/// process can have one open here, but the pid is checked anyway so a menu
/// owned by another application is never mistaken for ours.
fn menu_under_cursor(screen: POINT) -> bool {
    // SAFETY: Read-only lookup by point; no handles involved.
    let under = unsafe { WindowFromPoint(screen) };
    if under.0.is_null() {
        return false;
    }
    let mut buffer = [0u16; 64];
    // SAFETY: The buffer holds 64 wide chars, the documented class-name limit.
    let length = unsafe { GetClassNameW(under, &mut buffer) };
    if length <= 0 || &buffer[..length as usize] != "#32768".encode_utf16().collect::<Vec<_>>() {
        return false;
    }
    let mut owner = 0u32;
    // SAFETY: Writes the owning pid of a valid window handle.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(under, Some(&mut owner));
    }
    owner == std::process::id()
}

/// Whether what sits under `screen` belongs to this process — the dock, the
/// menu bar, a menu we own. Dragging a desktop icon onto one of those must
/// stay a local drag: the click-through layer cannot make one of them an OLE
/// target, and stealing the foreground to start a shell drag would pull the
/// dock out from under the cursor.
fn our_window_under(screen: POINT) -> bool {
    // SAFETY: Read-only lookup by point; no handles involved.
    let under = unsafe { WindowFromPoint(screen) };
    if under.0.is_null() {
        return false;
    }
    let mut owner = 0u32;
    // SAFETY: Writes the owning pid of a valid window handle.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(under, Some(&mut owner));
    }
    owner == std::process::id()
}

fn desktop_under(screen: POINT) -> bool {
    // `WinovaDesktopHit` is the proxy that covers the icon cells: to the poll a
    // press on an icon is still a press on the desktop, even though the window
    // under the cursor is ours.
    matches!(
        class_at(screen).as_str(),
        "WinovaDesktopHit"
            // Explorer's desktop, with or without its icon view.
            | "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
            // Wallpaper Engine's DirectX surface, a child of WorkerW.
            | "WPEDesktopDX11Window"
            // Winova's standalone native wallpaper surface.
            | "WinovaWallpaper"
    )
}

/// `true` when the wallpaper itself is under the point — the desktop *behind*
/// the icons. A drag that stays here is a local reorder; one that leaves it is
/// a drag to another application.
fn wallpaper_under(screen: POINT) -> bool {
    matches!(
        class_at(screen).as_str(),
        "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32" | "WPEDesktopDX11Window" | "WinovaWallpaper"
    )
}

/// The window class under a screen point, empty when there is none.
fn class_at(screen: POINT) -> String {
    // SAFETY: Read-only lookup by point; no handles involved.
    let under = unsafe { WindowFromPoint(screen) };
    if under.0.is_null() {
        return String::new();
    }
    let mut buffer = [0u16; 64];
    // SAFETY: The buffer holds 64 wide chars, the documented class-name limit.
    let length = unsafe { GetClassNameW(under, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

/// `true` when the foreground window belongs to the desktop, not an app.
///
/// Used to decide whether taking the keyboard back is appropriate: after a
/// click on the desktop the wallpaper host owns the foreground, and stealing it
/// from there is exactly what the user asked for. If an application is in front
/// instead, the click was meant for it and the keyboard must stay there.
fn desktop_foreground(ours: HWND) -> bool {
    // SAFETY: Read-only query; no handles are created.
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.0.is_null() {
        // Nobody owns the keyboard: the click went to the wallpaper host and
        // the activation ended with no foreground window at all, which is the
        // state this machine reports after clicking the desktop. A key pressed
        // now reaches no window, so acting on it can only mean the desktop.
        return true;
    }
    if foreground == ours {
        return true;
    }
    let mut buffer = [0u16; 64];
    // SAFETY: The buffer holds 64 wide chars, the documented class-name limit.
    let length = unsafe { GetClassNameW(foreground, &mut buffer) };
    if length <= 0 {
        return false;
    }
    let name = String::from_utf16_lossy(&buffer[..length as usize]);
    matches!(
        name.as_str(),
        "Progman"
            | "WorkerW"
            | "SHELLDLL_DefView"
            | "SysListView32"
            | "WPEDesktopDX11Window"
            | "WinovaWallpaper"
            | "WinovaDesktop"
    )
}

/// Dev aid: class name of the foreground window, for the key diagnostics.
fn foreground_class() -> String {
    // SAFETY: Read-only query.
    class_of(unsafe { GetForegroundWindow() })
}

/// Window title, for diagnostics only.
fn title_of(window: HWND) -> String {
    if window.0.is_null() {
        return String::new();
    }
    let mut buffer = [0u16; 256];
    // SAFETY: 256 wide chars; the call returns the copied length.
    let length = unsafe { GetWindowTextW(window, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

/// `true` when `window` is one of the windows that belong to the desktop's own
/// Z-order chain: the icon layer, the hit proxy, the widget cards, the desktop
/// host. `reassert` uses this to tell "the chain is where it should be" from
/// "something got stacked between us and the bottom".
/// Whether an application window sits below `window`.
///
/// Used to tell "the desktop chain is at the bottom" from "Wallpaper Engine's
/// reparent lifted it above the application windows". Only visible windows that
/// belong neither to us nor to the desktop chain count: everything else down
/// there — a second `Progman` owned by `ShellAppRuntime`, `WorkerW` hosts, our
/// own cards — is expected and must not be mistaken for an app on top of us.
fn apps_below(window: HWND) -> bool {
    let me = unsafe { GetCurrentProcessId() };
    // SAFETY: Z-order walk over handles the system owns; no pointers.
    let mut below = unsafe { GetWindow(window, GW_HWNDNEXT) }.unwrap_or_default();
    while !below.0.is_null() {
        let ours = desktop_chain_window(below);
        // SAFETY: Read-only queries on a live handle.
        if !ours && unsafe { IsWindowVisible(below).as_bool() } && !ghost_window(below) {
            let mut owner = 0u32;
            // SAFETY: As above.
            unsafe { GetWindowThreadProcessId(below, Some(&mut owner)) };
            if owner != me {
                if shell_desktop(below) {
                    // The shell's own desktop host: `ShellAppRuntime` keeps a
                    // `Progman` of its own at the very bottom of the Z order,
                    // under ours, in every state. It is not an application, so
                    // counting it made "is anything of somebody else's below
                    // the chain" answer yes forever — the chain was re-sunk on
                    // every foreground change, which is the flicker over the
                    // icons and the cards.
                    // SAFETY: As above.
                    below = unsafe { GetWindow(below, GW_HWNDNEXT) }.unwrap_or_default();
                    continue;
                }
                return true;
            }
        }
        // SAFETY: As above.
        below = unsafe { GetWindow(below, GW_HWNDNEXT) }.unwrap_or_default();
    }
    false
}

/// A `Progman` / `WorkerW` this process does not own.
///
/// One of them is always present — the immersive runtime's desktop host sits
/// at the bottom of the Z order whether Explorer runs or not — and it belongs
/// to the wallpaper, not to the user's work.
fn shell_desktop(window: HWND) -> bool {
    if desktop_chain_window(window) {
        return false;
    }
    matches!(class_of(window).as_str(), "Progman" | "WorkerW")
}

fn desktop_chain_window(window: HWND) -> bool {
    let class = class_of(window);
    if class.starts_with("Winova") {
        return true;
    }
    if matches!(class.as_str(), "Progman" | "WorkerW") {
        // The immersive runtime and Wallpaper Engine keep hosts of the same
        // classes. `ShellAppRuntime`'s `Progman` sitting right under this
        // layer was accepted as a chain member and used as an insertion
        // reference — parking the chain against a window nobody here owns.
        // Only our own hosts are the chain.
        let mut owner = 0u32;
        // SAFETY: Read-only query on a live handle.
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        return owner == unsafe { GetCurrentProcessId() };
    }
    false
}

/// Whether `window` claims to be visible but can never cover user content.
///
/// `ShellAppRuntime` parks five zero-sized `DummyDWMListenerWindow`s, a
/// four-pixel `EdgeUiInput` bar and `TextInputHost` a full-screen
/// `CoreWindow` in this band, all `WS_VISIBLE` and all DWM-cloaked. Every
/// walk that asked "is a foreign window here?" answered yes forever, so the
/// repairs fired on every poll — 1 746 rebinds in one session — and the
/// churn is what stranded the wallpaper host over the icon layer. A cloaked
/// or zero-area window draws nothing and blocks nothing; it is a ghost.
fn ghost_window(window: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: Read-only DWM query; a failure just means "not known cloaked".
    let asked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    if asked.is_ok() && cloaked != 0 {
        return true;
    }
    // SAFETY: Read-only rect query.
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(window, &mut rect) }.is_ok() {
        return rect.right - rect.left < 4 || rect.bottom - rect.top < 4;
    }
    false
}

/// Our own `Progman` — the desktop host this process created for the icons
/// and the wallpaper to hang off. The immersive runtime keeps a host of the
/// same class, so the class alone is not enough; the owner decides.
/// The bar's wash, if it is up.
///
/// It belongs in the gap between the wallpaper host and this layer, and the
/// pairing is checked here because this is the only place that knows the whole
/// stack.
fn top_scrim_window() -> Option<HWND> {
    // SAFETY: Read-only class lookup; the handle is only a Z-order reference.
    unsafe { FindWindowW(w!("WinovaTopScrim"), None) }.ok()
}

fn wallpaper_host() -> Option<HWND> {
    let me = unsafe { GetCurrentProcessId() };
    let mut previous = None;
    loop {
        // SAFETY: Class lookup over the system's window list.
        let found =
            unsafe { FindWindowExW(None, previous, w!("Progman"), None) }.unwrap_or_default();
        if found.0.is_null() {
            return None;
        }
        let mut owner = 0u32;
        // SAFETY: Read-only query on a live handle.
        unsafe { GetWindowThreadProcessId(found, Some(&mut owner)) };
        if owner == me {
            return Some(found);
        }
        previous = Some(found);
    }
}

/// Dismisses an external popup/tray menu holding the foreground after a left
/// click on the desktop.
///
/// * When our `Progman` is visible, hands it the foreground natively (with
///   `AttachThreadInput`, no `BringWindowToTop`/`SwitchToThisWindow`, so the
///   desktop Z chain stays put).
/// * When our `Progman` is the hidden wallpaper host from `desktop_host`, a
///   hidden top-level window cannot take `SetForegroundWindow`. Forcing the
///   full-screen hit proxy instead is a documented regression (`press()`:
///   lifts a screen-sized layer over apps and scrambles `GetAsyncKeyState`).
///   So we post `WM_ACTIVATE(WA_INACTIVE)` + `WM_CANCELMODE` straight to the
///   external foreground window — Windows itself delivers `WM_ACTIVATE`
///   through the thread's message queue, which is exactly what Electron /
///   Qt / Tauri / Win32 self-drawn menus dismiss on. `tracker.rs`'s outside
///   click watch remains the second layer for non-foreground popups.
fn focus_progman_from_desktop_click() {
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, PostMessageW, SetForegroundWindow, WA_INACTIVE, WM_ACTIVATE,
        WM_ACTIVATEAPP, WM_CANCELMODE, WM_KILLFOCUS,
    };
    // SAFETY: Read-only foreground query; messages target the external menu.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || crate::app::is_ours(fg) {
            return;
        }
        let fg_class = class_of(fg);
        if matches!(fg_class.as_str(), "Progman" | "WorkerW") {
            return;
        }
        let progman = wallpaper_host();
        if let Some(pm) = progman
            && IsWindowVisible(pm).as_bool()
        {
            let thread = GetWindowThreadProcessId(fg, None);
            let current = GetCurrentThreadId();
            let attached = thread != 0
                && thread != current
                && AttachThreadInput(current, thread, true).as_bool();
            let _ = SetForegroundWindow(pm);
            let _ = SetFocus(Some(pm));
            if attached {
                let _ = AttachThreadInput(current, thread, false);
            }
            if GetForegroundWindow() == pm {
                drag_log!("[state] desktop click: native foreground -> Progman from {fg_class}");
                return;
            }
        }
        // Delivery through the message queue matches a real activation switch
        // for menus that close on WM_ACTIVATE / WM_ACTIVATEAPP / WM_KILLFOCUS
        // (Electron, Chromium, Qt, Tauri/WebView2, Win32 self-drawn menus).
        let active_lparam = progman.map_or(0isize, |pm| pm.0 as isize);
        let _ = PostMessageW(
            Some(fg),
            WM_ACTIVATE,
            WPARAM(WA_INACTIVE as usize),
            LPARAM(active_lparam),
        );
        let _ = PostMessageW(Some(fg), WM_ACTIVATEAPP, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(Some(fg), WM_KILLFOCUS, WPARAM(0), LPARAM(0));
        let _ = PostMessageW(Some(fg), WM_CANCELMODE, WPARAM(0), LPARAM(0));
        drag_log!("[state] desktop click: posted WA_INACTIVE+ACTIVATEAPP+KILLFOCUS to {fg_class}");
    }
}

/// Whether `target` sits anywhere below `layer` in the Z order.
fn below_layer(layer: HWND, target: HWND) -> bool {
    if layer.0 == target.0 {
        return true;
    }
    let mut next = unsafe { GetWindow(layer, GW_HWNDNEXT) }.unwrap_or_default();
    for _ in 0..64 {
        if next.0 == target.0 {
            return true;
        }
        if next.0.is_null() {
            return false;
        }
        // SAFETY: Z-order walk over handles the system owns.
        next = unsafe { GetWindow(next, GW_HWNDNEXT) }.unwrap_or_default();
    }
    false
}

/// Whether the desktop chain is sitting on top of somebody else's window.
///
/// Every re-stack in this module anchors on "the window just above X", which
/// silently assumes X is inside the chain. Once an event — a menu taking the
/// foreground, a panel opening — lifts the chain over an application window,
/// that assumption is false, and the next re-stack anchors on the application
/// and pins the whole chain there. That is the report of the icons, the cards
/// and the bar's scrim floating up over the window in use: not the cards
/// rising, but the chain being welded on top of the user's work, one repair at
/// a time, until something else moves the foreground again.
///
/// Walks up through the chain's own windows; the first window that is not ours
/// decides. A visible window belonging to another process means the chain has
/// drifted and has to go back to the bottom.
fn apps_under_chain(layer: HWND) -> bool {
    // Downwards, not upwards. Walking up from the drawing layer meets the
    // user's windows on any desktop with an application open — every window
    // belongs above the wallpaper — so the answer was "yes, the chain has
    // been lifted" on every single pass, and each re-assert sank the whole
    // chain to the bottom and re-stacked five windows. Measured: that is the
    // flicker over the icons and the cards when clicking or dragging.
    apps_below(layer)
}

/// The window above ours, if it is safe to stack against.
///
/// Anything that is not part of the chain means the chain has already drifted;
/// the caller has to fall back to the anchor it was created on rather than
/// inserting itself above whatever application happens to be there.
fn chain_reference(window: HWND) -> Option<HWND> {
    (!window.0.is_null() && desktop_chain_window(window)).then_some(window)
}

fn class_of(window: HWND) -> String {
    if window.0.is_null() {
        return "<none>".to_owned();
    }
    let mut buffer = [0u16; 64];
    // SAFETY: 64 wide chars, the documented class-name limit.
    let length = unsafe { GetClassNameW(window, &mut buffer) };
    if length <= 0 {
        return "<unknown>".to_owned();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

fn key_down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    // SAFETY: Read-only key state of the calling thread's message queue.
    (unsafe { GetKeyState(i32::from(key.0)) } as u16 & 0x8000) != 0
}

/// Records that the window procedure just acted on `vk`.
fn mark_handled(vk: u16) {
    // SAFETY: Monotonic milliseconds; no handles.
    let tick = unsafe { GetTickCount64() } as u32;
    KEY_HANDLED.store((u64::from(vk) << 32) | u64::from(tick), Ordering::Release);
}

/// `true` when `vk` was handled through the message queue moments ago, so the
/// poll must not repeat it.
fn handled(vk: u16) -> bool {
    let packed = KEY_HANDLED.load(Ordering::Acquire);
    if (packed >> 32) as u16 != vk {
        return false;
    }
    // SAFETY: Monotonic milliseconds; no handles.
    let now = unsafe { GetTickCount64() } as u32;
    now.wrapping_sub(packed as u32) < KEY_DEDUPE_MS as u32
}

/// Dev aid: `WINOVA_DESKTOP_DIAG=1` prints icon and selection geometry so
/// alignment is checked as numbers instead of by eye.
fn diag() -> bool {
    std::env::var_os("WINOVA_DESKTOP_DIAG").is_some()
}

/// Dev aid: `WINOVA_DESKTOP_KEYS=1` prints every key the layer receives, with
/// where the focus and the foreground actually are.
fn keys_diag() -> bool {
    std::env::var_os("WINOVA_DESKTOP_KEYS").is_some()
}

fn move_composition(state: &mut Desktop) {
    // SAFETY: The IME context belongs to our own window and is released here.
    unsafe {
        let context = ImmGetContext(state.hwnd);
        if context.is_invalid() {
            return;
        }
        let form = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: POINT {
                x: state.caret_x.round() as i32,
                y: state.caret_y.round() as i32,
            },
            rcArea: RECT::default(),
        };
        let _ = ImmSetCompositionWindow(context, &raw const form);
        let _ = ImmReleaseContext(state.hwnd, context);
    }
}

fn read_composition(state: &mut Desktop, flags: u32) {
    // SAFETY: The IME context belongs to our own window; the composition
    // string is copied out while the context is valid.
    unsafe {
        let context = ImmGetContext(state.hwnd);
        if context.is_invalid() {
            return;
        }
        if flags & GCS_RESULTSTR.0 != 0
            && let Some(edit) = &mut state.edit
        {
            let text = composition_string(context, GCS_RESULTSTR);
            if !text.is_empty() {
                if edit.selected_all {
                    // First input (Latin or IME) replaces the selected stem and
                    // keeps the extension, matching Explorer's rename box.
                    let suffix = edit.text.chars().skip(edit.stem_len).collect::<String>();
                    edit.text = format!("{text}{suffix}");
                    edit.stem_len = text.chars().count();
                    edit.selected_all = false;
                } else {
                    edit.text.push_str(&text);
                }
            }
            edit.composing.clear();
        }
        if flags & GCS_RESULTSTR.0 != 0 {
            let committed = composition_string(context, GCS_RESULTSTR);
            if !committed.is_empty() {
                state.pending_commit.push_str(&committed);
            }
        }
        if flags & GCS_COMPSTR.0 != 0
            && let Some(edit) = &mut state.edit
        {
            edit.composing = composition_string(context, GCS_COMPSTR);
        }
        let _ = ImmReleaseContext(state.hwnd, context);
    }
    let _ = state.build_edit();
}

unsafe fn composition_string(context: HIMC, kind: IME_COMPOSITION_STRING) -> String {
    // SAFETY: `context` is live; the IME reports the byte length first.
    unsafe {
        let bytes = ImmGetCompositionStringW(context, kind, None, 0);
        if bytes <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; bytes as usize / 2 + 1];
        let read = ImmGetCompositionStringW(
            context,
            kind,
            Some(buffer.as_mut_ptr().cast()),
            bytes as u32,
        );
        if read <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..read as usize / 2])
    }
}

// ---------------------------------------------------------------------------
// External drops
// ---------------------------------------------------------------------------

/// One drop target shared by every window a drag can land on: the hit-test
/// proxy (over an icon cell), and — once Explorer is gone — our own `Progman`
/// and `WorkerW`. It always lands files in the user's desktop folder.
///
/// The drawing layer is deliberately *not* in that list: it is
/// `WS_EX_TRANSPARENT`, so the shell's hit test never returns it and a target
/// registered there would never be called. That is why the proxy exists.
#[implement(IDropTarget)]
struct DesktopDrop {
    files: RefCell<Vec<String>>,
}

thread_local! {
    /// The single `DesktopDrop`, kept alive for the process lifetime. OLE adds
    /// its own reference on every `RegisterDragDrop`, so one instance can serve
    /// several windows; `Desktop::_drop` holds another reference as a belt.
    static DROP_TARGET: RefCell<Option<IDropTarget>> = const { RefCell::new(None) };
}

/// Registers the desktop drop target on `hwnd`, creating it on first use.
///
/// Returns the target that was registered, or `None` when OLE refuses (no
/// `OleInitialize` on this thread, or the window already has a target). Must
/// run on the UI thread.
fn attach_drop_target(hwnd: HWND) -> Option<IDropTarget> {
    if hwnd.0.is_null() {
        return None;
    }
    DROP_TARGET.with(|slot| {
        let mut slot = slot.borrow_mut();
        let target = slot
            .get_or_insert_with(|| {
                DesktopDrop {
                    files: RefCell::new(Vec::new()),
                }
                .into()
            })
            .clone();
        // SAFETY: The target outlives the registration (thread-local + a
        // reference in `Desktop`); OLE keeps its own reference as well.
        let registered = unsafe { RegisterDragDrop(hwnd, &target) }.is_ok();
        if registered {
            drag_log!("[drop] target registered on {}", class_of(hwnd));
        }
        registered.then_some(target)
    })
}

/// Registers the desktop drop target on windows owned by other modules: our
/// own `Progman` / `WorkerW` host, which becomes the drop surface once
/// Explorer is gone. Explorer's own windows are never touched.
///
/// Must run on the thread that owns the windows (the UI thread).
pub fn attach_desktop_drop(hwnd: HWND) -> bool {
    attach_drop_target(hwnd).is_some()
}

/// Where a drop on the desktop lands.
enum DropTarget {
    /// The desktop folder itself.
    Root(PathBuf),
    /// A folder icon under the pointer.
    Folder(PathBuf),
    /// The Recycle Bin icon.
    Recycle,
}

/// The drawing window an OLE callback talks to.
fn desktop_window() -> HWND {
    HWND(WINDOW.load(Ordering::Acquire) as *mut core::ffi::c_void)
}

/// Lights or clears the drop-target highlight while a drag is overhead.
fn update_drop_hover(hwnd: HWND, hover: Option<usize>) {
    let Some(state) = state(hwnd) else {
        return;
    };
    if state.drop_hover == hover {
        return;
    }
    state.drop_hover = hover;
    if let Err(error) = state.build_selection() {
        eprintln!("muelle: escritorio: {error:#}");
    }
}

fn answer(effect: *mut DROPEFFECT, chosen: DROPEFFECT) {
    if effect.is_null() {
        return;
    }
    // SAFETY: OLE passes a valid pointer holding the allowed effects.
    unsafe { *effect = DROPEFFECT((*effect).0 & chosen.0) };
}

impl IDropTarget_Impl for DesktopDrop_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let files = data.ok().map(dropped_files).unwrap_or_default();
        drag_log!(
            "[drop] enter files={} first={:?}",
            files.len(),
            files.first()
        );
        *self.files.borrow_mut() = files;
        let hwnd = desktop_window();
        if !hwnd.0.is_null() {
            let hover = state(hwnd).and_then(|state| state.drop_hover_at(*point));
            update_drop_hover(hwnd, hover);
        }
        answer(effect, DROPEFFECT_COPY | DROPEFFECT_MOVE);
        Ok(())
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let hwnd = desktop_window();
        if !hwnd.0.is_null() {
            let hover = state(hwnd).and_then(|state| state.drop_hover_at(*point));
            update_drop_hover(hwnd, hover);
        }
        answer(effect, DROPEFFECT_COPY | DROPEFFECT_MOVE);
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        self.files.borrow_mut().clear();
        let hwnd = desktop_window();
        if !hwnd.0.is_null() {
            update_drop_hover(hwnd, None);
        }
        Ok(())
    }

    fn Drop(
        &self,
        _data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let files = std::mem::take(&mut *self.files.borrow_mut());
        drag_log!("[drop] drop files={}", files.len());
        let hwnd = desktop_window();
        if !hwnd.0.is_null() {
            update_drop_hover(hwnd, None);
        }
        if files.is_empty() || hwnd.0.is_null() {
            return Ok(());
        }
        // The refresh is posted to the drawing window, which owns the icon
        // state and the `WM_REFRESH` handler. The target itself may be
        // registered on the proxy or on our `Progman`, so it cannot rely on
        // the window that received the drop.
        let Some(target) = state(hwnd).map(|state| state.drop_target_at(*point)) else {
            return Ok(());
        };
        let chosen = match target {
            DropTarget::Recycle => {
                // Sending straight to the bin: the same worker route as the
                // Delete key, so no shell call runs inside the OLE callback.
                let parsings = files.clone();
                if let Err(error) = shell_work::dispatch(Action::DesktopRecycle { parsings }) {
                    drag_log!("[drop] recycle dispatch failed: {error:#}");
                    eprintln!("muelle: escritorio: {error:#}");
                    shell_work::notify_not_started();
                } else {
                    drag_log!("[drop] recycle {} files", files.len());
                }
                DROPEFFECT_MOVE
            }
            DropTarget::Folder(folder) | DropTarget::Root(folder) => {
                // Ctrl forces a copy on both folder icons and empty desktop;
                // otherwise a drop within one volume moves, across volumes
                // copies — matching Explorer and Fileman.
                let force_copy = keys.0 & MK_CONTROL.0 != 0;
                let copy =
                    force_copy || !shell::same_volume(&files[0], &folder.to_string_lossy());
                let chosen = if copy {
                    DROPEFFECT_COPY
                } else {
                    DROPEFFECT_MOVE
                };
                drag_log!(
                    "[drop] transfer {} -> {} copy={} as {:?}",
                    files.len(),
                    folder.display(),
                    copy,
                    chosen.0
                );
                // Same-name clashes are asked about on the UI thread; the
                // transfer itself runs on a worker once answered and posts
                // `WM_REFRESH` when it lands.
                let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
                if let Some(state) = state(hwnd)
                    && let Err(error) = state.begin_transfer(paths, copy, folder.clone())
                {
                    drag_log!("[drop] transfer failed: {error:#}");
                    eprintln!("muelle: escritorio: soltar: {error:#}");
                } else {
                    drag_log!("[drop] transfer requested");
                }
                chosen
            }
        };
        answer(effect, chosen);
        Ok(())
    }
}

fn dropped_files(data: &IDataObject) -> Vec<String> {
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    // SAFETY: The medium is released after reading; each buffer is sized from
    // the length DragQueryFileW reports.
    unsafe {
        let Ok(mut medium) = data.GetData(&format) else {
            return Vec::new();
        };
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let files = (0..count)
            .map(|index| {
                let len = DragQueryFileW(drop, index, None) as usize;
                let mut buffer = vec![0u16; len + 1];
                DragQueryFileW(drop, index, Some(&mut buffer));
                String::from_utf16_lossy(&buffer[..len])
            })
            .collect();
        ReleaseStgMedium(&mut medium);
        files
    }
}

// ---------------------------------------------------------------------------
// Dragging icons out to other applications
// ---------------------------------------------------------------------------

/// `IDropSource` for a desktop icon drag. The shell owns the data object; this
/// only tells OLE when the drag ends: Escape cancels, releasing the left
/// button drops, and the target sees the standard cursors.
#[implement(IDropSource)]
struct DesktopDragSource;

impl IDropSource_Impl for DesktopDragSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        // Called by the drag loop on every message it receives. Logging each
        // change of the window under the cursor shows how far the loop is
        // tracking the mouse and which window it considers the target.
        if drag_diag() {
            static LAST: AtomicIsize = AtomicIsize::new(0);
            // SAFETY: Read-only cursor and window queries.
            unsafe {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let under = WindowFromPoint(point);
                let raw = under.0 as isize;
                if LAST.swap(raw, Ordering::Relaxed) != raw {
                    drag_log!(
                        "[drag] track under={raw} ({}) title={:?} at={},{}",
                        class_of(under),
                        title_of(under),
                        point.x,
                        point.y,
                    );
                }
            }
        }
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 != 0 {
            S_OK
        } else {
            // Hand the foreground back to the target *before* OLE delivers the
            // drop, while this thread still owns it.
            //
            // The drag host is the foreground window for the whole loop, so a
            // target that activates itself on drop is denied the foreground:
            // measured on 2026-11-27, `AllowSetForegroundWindow` fails here
            // with E_ACCESSDENIED, and Chromium (Edge, and every Electron
            // app) leaves the file drop pending — the new tab exists but the
            // window never comes forward until the user clicks it. The file
            // manager's drag-out never has this problem because it never
            // takes the foreground away.
            // SAFETY: Read-only cursor/window queries; the activation goes
            // through the documented thread-attach path in
            // `restore_foreground`.
            unsafe {
                let allowed = AllowSetForegroundWindow(ASFW_ANY);
                let mut point = POINT::default();
                if GetCursorPos(&mut point).is_ok() {
                    let under = WindowFromPoint(point);
                    if !under.0.is_null() {
                        let root = GetAncestor(under, GA_ROOT);
                        drag_log!(
                            "[drag] drop under={} ({}) title={:?} at={},{} allow_foreground={allowed:?}",
                            root.0 as isize,
                            class_of(root),
                            title_of(root),
                            point.x,
                            point.y,
                        );
                        if !root.0.is_null() {
                            restore_foreground(root);
                        }
                    }
                }
            }
            DRAGDROP_S_DROP
        }
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        // Called by the drag loop on every mouse move. `effect` is what the
        // target under the cursor answered, so logging every change of
        // (window, effect) shows both whether the loop is tracking the mouse
        // and which window accepted the data.
        if drag_diag() {
            static LAST: AtomicIsize = AtomicIsize::new(0);
            static LAST_EFFECT: AtomicU32 = AtomicU32::new(u32::MAX);
            // SAFETY: Read-only cursor and window queries.
            unsafe {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let under = WindowFromPoint(point);
                let raw = under.0 as isize;
                let previous = LAST_EFFECT.swap(effect.0, Ordering::Relaxed);
                if LAST.swap(raw, Ordering::Relaxed) != raw || previous != effect.0 {
                    drag_log!(
                        "[drag] feedback effect={} under={} ({}) at={},{}",
                        effect.0,
                        raw,
                        class_of(under),
                        point.x,
                        point.y,
                    );
                }
            }
        }
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// The shell's data object for the dragged items: the same one Explorer hands
/// a target. Windows Terminal resolves files from a shell data object through
/// the shell synchronously, so its drop handler pastes inside the Drop call;
/// a custom object's asynchronous retrieval leaves the paste waiting for the
/// terminal content to take focus.
///
/// The PIDLs are not owned by the data object; the caller frees each with
/// `CoTaskMemFree` after the drag loop.
///
/// Not used as of 2026-11-27: measured against Chrome, this object answers
/// nothing to `GetData(CF_HDROP)`, and a target that wants `CF_HDROP` then
/// refuses the drop. Kept because Windows Terminal resolves files from a
/// shell object synchronously; if a target ever needs it, hand it out there.
#[allow(dead_code)]
fn shell_data_object(paths: &[String]) -> Result<(IDataObject, Vec<*const ITEMIDLIST>)> {
    let mut pidls: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
    for path in paths {
        // SAFETY: The HSTRING is alive for the call; the shell returns an
        // owned IShellItem and a PIDL that the caller frees.
        let item: IShellItem =
            match unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_str()), None) } {
                Ok(item) => item,
                Err(error) => {
                    free_pidls(&pidls);
                    return Err(error.into());
                }
            };
        // SAFETY: `item` is a live shell item; the returned PIDL is ours.
        match unsafe { SHGetIDListFromObject(&item) } {
            Ok(pidl) => pidls.push(pidl as *const ITEMIDLIST),
            Err(error) => {
                free_pidls(&pidls);
                return Err(error.into());
            }
        }
    }
    // SAFETY: Every pointer in `pidls` is a live absolute PIDL; the data
    // object copies what it needs.
    match unsafe { SHCreateDataObject(None, Some(&pidls), None::<&IDataObject>) } {
        Ok(data) => Ok((data, pidls)),
        Err(error) => {
            free_pidls(&pidls);
            Err(error.into())
        }
    }
}

/// Releases the PIDLs made while building a shell data object.
fn free_pidls(pidls: &[*const ITEMIDLIST]) {
    // SAFETY: Each pointer came from `SHGetIDListFromObject`.
    unsafe {
        for pidl in pidls {
            CoTaskMemFree(Some(*pidl as *const core::ffi::c_void));
        }
    }
}

/// The fallback data object for a drag out of the desktop: `CF_HDROP` built by
/// us. Used only when the shell refuses to build its own object.
///
/// The format is built on demand into moveable global memory. The consumer
/// releases it with `ReleaseStgMedium` — the standard `TYMED_HGLOBAL`
/// contract.
#[implement(IDataObject)]
struct DesktopDataObject {
    paths: Vec<String>,
}

const FORMAT_HDROP: u16 = CF_HDROP.0;
const FORMAT_TEXT: u16 = CF_UNICODETEXT.0;

fn drag_format(cf: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn drag_formats() -> [FORMATETC; 1] {
    // Only CF_HDROP is advertised. Windows Terminal checks `Text` before
    // `StorageItems`, and its text branch defers the paste until the window
    // is clicked; with files only it takes the same branch a native Explorer
    // drag does.
    [drag_format(FORMAT_HDROP)]
}

/// Diagnostic name of a clipboard format: a registered name where there is
/// one, the bare id otherwise.
fn format_name(cf: u16) -> String {
    if cf < 0xC000 {
        return cf.to_string();
    }
    let mut buffer = [0u16; 128];
    // SAFETY: Read-only query into a buffer we own.
    let len = unsafe { GetClipboardFormatNameW(u32::from(cf), &mut buffer) };
    if len <= 0 {
        return cf.to_string();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Who is calling our data object: a foreign apartment/process leaves a
/// caller TID behind, our own drag loop does not.
fn call_origin() -> String {
    // SAFETY: Read-only thread query.
    match unsafe { CoGetCallerTID() } {
        Ok(tid) if tid != 0 => format!("caller_tid={tid}"),
        _ => "caller=self".to_string(),
    }
}

/// `DROPFILES` header plus the wide, double-null-terminated path list.
fn hdrop_bytes(paths: &[String]) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: BOOL(0),
        fWide: BOOL(1),
    };
    let mut bytes = Vec::with_capacity(size_of::<DROPFILES>() + paths.len() * 64 + 2);
    // SAFETY: Reading the fully initialized header as bytes.
    bytes.extend_from_slice(unsafe {
        std::slice::from_raw_parts(
            &header as *const DROPFILES as *const u8,
            size_of::<DROPFILES>(),
        )
    });
    for path in paths {
        for unit in path.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
    }
    // The empty string closes the list.
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// The paths as a shell would paste them: each quoted only when it needs to
/// be, joined by single spaces.
fn text_bytes(paths: &[String]) -> Vec<u8> {
    let joined = paths
        .iter()
        .map(|path| {
            if path.contains(' ') || path.contains('\t') {
                format!("\"{path}\"")
            } else {
                path.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut units: Vec<u16> = joined.encode_utf16().collect();
    units.push(0);
    let mut bytes = Vec::with_capacity(units.len() * 2);
    for unit in units {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Copies `bytes` into a moveable global block and wraps it as the medium
/// OLE expects.
fn global_medium(bytes: &[u8]) -> WinResult<STGMEDIUM> {
    // SAFETY: The handle is ours; the copy stays inside the allocation and
    // the block is unlocked before the consumer receives it.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let target = GlobalLock(handle);
        if target.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len());
        // FALSE is the documented result when the lock count reaches zero on
        // a moveable block, so it must not be treated as a failure.
        let _ = GlobalUnlock(handle);
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }
}

impl IDataObject_Impl for DesktopDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        if format.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: OLE guarantees a valid pointer for the call.
        let bytes = match unsafe { (*format).cfFormat } {
            FORMAT_HDROP => hdrop_bytes(&self.paths),
            FORMAT_TEXT => text_bytes(&self.paths),
            other => {
                drag_log!("[drag] GetData cf={other} -> DV_E_FORMATETC");
                return Err(DV_E_FORMATETC.into());
            }
        };
        let medium = global_medium(&bytes);
        // SAFETY: OLE guarantees a valid pointer for the call.
        let cf = unsafe { (*format).cfFormat };
        drag_log!(
            "[drag] GetData cf={} ({}) bytes={} {} -> {:?}",
            cf,
            format_name(cf),
            bytes.len(),
            call_origin(),
            medium.as_ref().map(|medium| medium.tymed),
        );
        medium
    }

    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        if format.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: OLE guarantees a valid pointer for the call.
        let format = unsafe { &*format };
        let wanted = format.cfFormat == FORMAT_HDROP;
        let answer = if wanted
            && format.dwAspect & DVASPECT_CONTENT.0 != 0
            && format.lindex < 0
            && format.tymed & TYMED_HGLOBAL.0 as u32 != 0
        {
            S_OK
        } else {
            DV_E_FORMATETC
        };
        drag_log!(
            "[drag] QueryGetData cf={} ({}) aspect={} lindex={} tymed={:#x} {} -> {:?}",
            format.cfFormat,
            format_name(format.cfFormat),
            format.dwAspect,
            format.lindex,
            format.tymed,
            call_origin(),
            answer.0,
        );
        answer
    }

    fn GetCanonicalFormatEtc(&self, _input: *const FORMATETC, _output: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _format: *const FORMATETC,
        _medium: *const STGMEDIUM,
        _release: BOOL,
    ) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        drag_log!("[drag] EnumFormatEtc direction={direction}");
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        Ok(DragFormats {
            index: Cell::new(0),
        }
        .into())
    }

    fn DAdvise(
        &self,
        _format: *const FORMATETC,
        _flags: u32,
        _sink: Ref<IAdviseSink>,
    ) -> WinResult<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _connection: u32) -> WinResult<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Enumerates the two formats above, as `IDataObject::EnumFormatEtc` requires.
#[implement(IEnumFORMATETC)]
struct DragFormats {
    index: Cell<usize>,
}

impl IEnumFORMATETC_Impl for DragFormats_Impl {
    fn Next(&self, celt: u32, formats: *mut FORMATETC, fetched: *mut u32) -> HRESULT {
        let all = drag_formats();
        let mut index = self.index.get();
        let mut count = 0u32;
        while count < celt && index < all.len() {
            if !formats.is_null() {
                // SAFETY: The caller reserved `celt` contiguous entries.
                unsafe { formats.add(count as usize).write(all[index]) };
            }
            index += 1;
            count += 1;
        }
        self.index.set(index);
        if !fetched.is_null() {
            // SAFETY: Caller-provided out parameter.
            unsafe { *fetched = count };
        }
        drag_log!("[drag] EnumFormatEtc::Next celt={celt} -> {count}");
        if count == celt { S_OK } else { S_FALSE }
    }

    fn Skip(&self, celt: u32) -> WinResult<()> {
        let limit = drag_formats().len();
        self.index
            .set(self.index.get().saturating_add(celt as usize).min(limit));
        Ok(())
    }

    fn Reset(&self) -> WinResult<()> {
        self.index.set(0);
        Ok(())
    }

    fn Clone(&self) -> WinResult<IEnumFORMATETC> {
        Ok(DragFormats {
            index: Cell::new(self.index.get()),
        }
        .into())
    }
}

fn drag_diag() -> bool {
    std::env::var_os("WINOVA_DRAG_DIAG").is_some()
}

/// Drag diagnostics go to a file as well as to stderr.
///
/// The dock is a GUI-subsystem binary: `AttachConsole` only runs when a
/// recovery argument was passed, so from a normal launch every `eprintln!`
/// is discarded — and a normal launch is exactly how a hand test starts it.
/// A file sink is the only way to read back what the drag loop saw.
///
/// `WINOVA_DRAG_LOG` picks the file; the default is `winova-drag.log` in the
/// temp directory.
fn drag_log(args: core::fmt::Arguments<'_>) {
    if !drag_diag() {
        return;
    }
    eprintln!("{args}");
    static SINK: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    let sink = SINK.get_or_init(|| {
        let path = std::env::var_os("WINOVA_DRAG_LOG")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("winova-drag.log"));
        Mutex::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok(),
        )
    });
    if let Ok(mut guard) = sink.lock()
        && let Some(file) = guard.as_mut()
    {
        use std::io::Write;
        let _ = writeln!(file, "{args}");
    }
}

/// `drag_log!(...)`, gated by `WINOVA_DRAG_DIAG`.


/// Alpha of a hit cell.
///
/// Any non-zero alpha makes the pixel a hit-test target for a layered window;
/// 1/255 of black is below the perceptual threshold, so the proxy is
/// invisible while still being a real window over the icons.
const HIT_ALPHA: u8 = 1;

/// Client point of a mouse message, in physical pixels.
fn client_point(l: LPARAM) -> (i32, i32) {
    (
        (l.0 & 0xFFFF) as i16 as i32,
        ((l.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

/// Paints `pixels` (32bpp premultiplied BGRA, top-down) onto a layered window.
/// A BGRA buffer whose alpha channel is `HIT_ALPHA` everywhere: black at
/// 1/255 opacity. Non-zero alpha is what makes Windows route the mouse to a
/// layered window (and what lets OLE resolve a drop target on it), and 1/255
/// of black is not visible on any wallpaper.
fn full_screen_mask(width: i32, height: i32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[3] = HIT_ALPHA;
    }
    pixels
}

fn paint_layered(hwnd: HWND, width: i32, height: i32, pixels: &[u8]) {
    // SAFETY: Standard GDI; every object created here is released below.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let Ok(bitmap) = CreateDIBSection(Some(memory), &header, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return;
        };
        if !bits.is_null() {
            ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
        }
        let old = SelectObject(memory, bitmap.into());
        let point = POINT {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            Some(screen),
            Some(&point),
            Some(&size),
            Some(memory),
            Some(&source),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
}

/// Window procedure of the hit-test proxy.
///
/// This is the one place the click-through drawing layer can never reach: a
/// real press, a real capture, and an OLE drag started inside the message
/// Windows delivered. A forged source (a 1×1 host that steals the foreground)
/// delivers the data but never the activation the target waits for, which is
/// why a Chromium window kept the drop pending until it was clicked.
unsafe extern "system" fn hit_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Read-only property query; the pointer is the leaked `Desktop`,
    // freed when the drawing window is destroyed.
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Desktop;
    if raw.is_null() {
        // SAFETY: Standard forwarding.
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    // OLE's drag loop pumps this thread's messages and re-enters this
    // procedure. Read the flag through the raw pointer so no second `&mut`
    // exists while `start_drag_out` holds one.
    if unsafe { (*raw).dragging_out } {
        // SAFETY: Standard forwarding.
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    match msg {
        WM_LBUTTONDOWN => {
            // The desktop never takes activation, so a click here does not
            // reach the search panel as `WA_INACTIVE`. Tell it directly.
            crate::search_panel::hide();
            let (cx, cy) = client_point(l);
            // SAFETY: The UI thread owns this state; the flag above keeps the
            // drag loop from re-entering here.
            let desktop = unsafe { &mut *raw };
            let x = cx as f32 / desktop.scale;
            let y = cy as f32 / desktop.scale;
            let index = desktop.hit(x, y);
            let Some(index) = index else {
                // Empty wallpaper. The mask covers the whole screen so drops
                // land anywhere, but a press here must not activate this
                // window or take the capture: the poll owns the desktop's
                // empty-area gestures (deselect, rubber band, context menu)
                // and none of them need a foreground window. Swallowing the
                // message without side effects keeps them exactly as before.
                HIT_PRESS.with(|slot| slot.set(None));
                return LRESULT(0);
            };
            // SAFETY: Our own window; a capture this thread may take.
            unsafe {
                // Capture only. Activating this window here was a mistake with
                // a wide blast radius: `SetForegroundWindow` *also* lifts the
                // window to the top of its Z band, and this one is full-screen
                // and opaque to the mouse, so from that moment every click on
                // the desktop — including clicks on whatever application the
                // user had in front — was swallowed by this layer, and the
                // application could only be brought back from the dock. A
                // press needs the capture, nothing else; the foreground is
                // taken later, for exactly as long as an OLE drag lasts, and
                // handed straight back when the loop ends.
                SetCapture(hwnd);
            }
            HIT_PRESS.with(|slot| slot.set(Some((index, cx as f32, cy as f32))));
            drag_log!("[hit] down at={cx},{cy} index={index}");
            // SAFETY: Standard forwarding.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        WM_MOUSEMOVE => {
            let Some((index, x0, y0)) = HIT_PRESS.with(std::cell::Cell::get) else {
                // SAFETY: Standard forwarding.
                return unsafe { DefWindowProcW(hwnd, msg, w, l) };
            };
            // Capture is the only state this layer can trust. `GetAsyncKeyState`
            // used to stand here as a guard against a lost mouse-up, but while
            // another thread's input queue was attached — which the old
            // foreground grab did on every press — it reported the button as
            // up mid-drag, emptied `HIT_PRESS`, and silently turned every
            // drag-out into a local icon shuffle. A press that lost its
            // capture can never become a drag, so drop it on that fact alone.
            // SAFETY: Read-only query for this thread's capture.
            if unsafe { GetCapture() } != hwnd {
                drag_log!("[hit] capture lost, press dropped");
                HIT_PRESS.with(|slot| slot.set(None));
                // SAFETY: Standard forwarding.
                return unsafe { DefWindowProcW(hwnd, msg, w, l) };
            }
            let (cx, cy) = client_point(l);
            // SAFETY: Read-only field.
            let scale = unsafe { (*raw).scale };
            let moved = (cx as f32 - x0).abs().max((cy as f32 - y0).abs());
            if moved < DRAG_START * scale {
                return LRESULT(0);
            }
            // Still over the wallpaper or another icon cell: the local icon
            // reorder owns this gesture, exactly as before. Only a drag that
            // leaves the desktop becomes an OLE drag to another application.
            // SAFETY: Read-only cursor query.
            let mut screen = POINT::default();
            if unsafe { GetCursorPos(&mut screen) }.is_ok()
                && (desktop_under(screen) || our_window_under(screen))
            {
                drag_log!(
                    "[hit] still on desktop under={} at={},{} moved={moved:.0}",
                    class_at(screen),
                    screen.x,
                    screen.y
                );
                return LRESULT(0);
            }
            HIT_PRESS.with(|slot| slot.set(None));
            // SAFETY: Ends this thread's capture; `DoDragDrop` takes its own.
            let _ = unsafe { ReleaseCapture() };
            // SAFETY: Same guard as above — a drag is starting, the loop has
            // not begun yet, so this `&mut` is the only one.
            let desktop = unsafe { &mut *raw };
            // The poll may have taken the foreground back between the press
            // and this move; a real press makes this call allowed. OLE's drag
            // loop wants the source to be the foreground window -- that is what
            // lets a Chromium target activate itself and open the tab -- so the
            // foreground is taken for the duration of the loop and handed back
            // in `WM_MOUSEMOVE`'s tail. It is deliberately *not* focused: the
            // keyboard belongs to whatever the user was typing in, and this
            // layer has no text field to take it.
            // SAFETY: Read-only foreground query, then our own window.
            unsafe {
                let previous = GetForegroundWindow();
                if previous.0 != hwnd.0 {
                    HIT_RESTORE_FG.set(previous.0 as isize);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            drag_log!("[hit] drag index={index} after {moved:.0}px");
            if let Err(error) = desktop.start_drag_out(index) {
                eprintln!("muelle: escritorio: arrastrar: {error:#}");
            }
            // The drag loop consumes the mouse-up, so the restore cannot wait
            // for `WM_LBUTTONUP`: without it the layer would stay activatable
            // and keep the capture for the rest of the run. The Z-order has to
            // be repaired too — a cancelled drag never hands the foreground to
            // a target, and the layer would be left on top of everything.
            // SAFETY: Our own window.
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
                let _ = ReleaseCapture();
            }
            // SAFETY: Read-only access to the same `Desktop` this procedure
            // owns; the drag loop has returned.
            unsafe { (*raw).reseat_hit() };
            // Hand the foreground back. A target that accepted the drop has
            // already activated itself, so this only fires when the drag was
            // cancelled or landed on the wallpaper -- the two cases that
            // otherwise left a full-screen `NOACTIVATE` layer in front of the
            // user's window, which then could not be clicked back into focus.
            let previous = HIT_RESTORE_FG.replace(0);
            if previous != 0 {
                // SAFETY: Read-only query, then a window the user was using.
                unsafe {
                    if GetForegroundWindow().0 == hwnd.0 {
                        let _ = SetForegroundWindow(HWND(previous as *mut _));
                    }
                }
                drag_log!(
                    "[hit] foreground restored to {} (now {})",
                    class_of(HWND(previous as *mut _)),
                    class_of(unsafe { GetForegroundWindow() }),
                );
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            HIT_PRESS.with(|slot| slot.set(None));
            // SAFETY: Ends this thread's capture, if any.
            let _ = unsafe { ReleaseCapture() };
            // SAFETY: Our own window; back to click-through once the press is
            // over, so the poll keeps owning the foreground logic.
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            }
            // SAFETY: Standard forwarding.
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        // Never activate. This layer covers the whole screen, so an activation
        // would lift it above the applications whose clicks it would then
        // swallow: the user's front window would stop responding and could
        // only be recovered from the dock.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: Standard forwarding.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// Creates the hit-test proxy: a full-screen layered window whose per-pixel
/// alpha is the hit mask. Windows hit-tests a layered window by pixel alpha,
/// so the icon cells are real targets while everything else passes through to
/// the wallpaper host exactly as before.
fn create_hit_window(state: *mut Desktop, above: Option<HWND>) -> Option<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let class = w!("WinovaDesktopHit");
    // SAFETY: Standard class registration and window creation on the UI thread.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(hit_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            }) != 0
        });
        let (x, y, width, height) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        );
        let hwnd = CreateWindowExW(
            // `LAYERED` for per-pixel alpha, `TOOLWINDOW` to stay out of the
            // taskbar. Deliberately *not* `TRANSPARENT` (that would defeat the
            // whole point) and `NOACTIVATE` only until a press arrives.
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Winova Desktop Hit"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
        .ok()?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
        // The mask is live from the first frame: a drop that arrives before
        // the first layout still has to find a target here.
        paint_layered(hwnd, width, height, &full_screen_mask(width, height));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // Same Z-order rule as the drawing layer: directly above the anchor,
        // below every application window.
        if let Some(anchor) = above {
            let previous = GetWindow(anchor, GW_HWNDPREV).unwrap_or_default();
            if previous.0 != hwnd.0 {
                let after = if previous.0.is_null() {
                    None
                } else {
                    Some(previous)
                };
                let _ = SetWindowPos(
                    hwnd,
                    after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        Some(hwnd)
    }
}

unsafe extern "system" fn drag_host_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Standard forwarding; the host handles no messages itself.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// A 1×1 popup used only as the source of an OLE drag. It must be an
/// ordinary, activatable window: OLE's drag loop captures the mouse on the
/// foreground window of the source thread, and a click-through or fully
/// transparent window can never be that. The window draws nothing and is
/// created on demand, destroyed when the drag ends.
fn create_drag_host() -> Option<HWND> {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let class = w!("WinovaDragHost");
    // SAFETY: Standard class registration and window creation on the UI
    // thread; the window is destroyed by `start_drag_out`.
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(drag_host_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            }) != 0
        });
        // Parked in the bottom-right pixel of the virtual screen: it must not
        // sit under the cursor (the drag loop looks the target up there), and
        // a single pixel in the corner is the least visible a real, activatable
        // window can be.
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN) - 1;
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN) - 1;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!(""),
            WS_POPUP,
            x,
            y,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(hwnd)
    }
}

// Legacy activation path used by the taskbar: it is not subject to the
// foreground lock, unlike `SetForegroundWindow`.
windows::core::link!("user32.dll" "system" fn SwitchToThisWindow(hwnd: HWND, faltswitch: BOOL));

/// Makes one of our own windows the active, focused window. The
/// `AttachThreadInput` trick is what makes a background process allowed to
/// call `SetForegroundWindow`; when there is no foreground window to attach
/// to (clicking the click-through desktop leaves none) the legacy activation
/// path does it. Returns whether the window really is in front.
pub(crate) fn bring_to_front(window: HWND) -> bool {
    // SAFETY: One read-only query and calls on windows this process owns.
    unsafe {
        let _ = BringWindowToTop(window);
        let foreground = GetForegroundWindow();
        // Clicking the click-through desktop leaves the session with *no*
        // foreground window, and then neither `SetForegroundWindow` nor the
        // legacy path is allowed. Attach to the thread that received that
        // click — the wallpaper window under the cursor — instead: a thread
        // attached to the input thread may change the foreground.
        let anchor = if foreground.0.is_null() {
            let mut point = POINT::default();
            if GetCursorPos(&mut point).is_ok() {
                WindowFromPoint(point)
            } else {
                HWND::default()
            }
        } else {
            foreground
        };
        let thread = GetWindowThreadProcessId(anchor, None);
        let current = GetCurrentThreadId();
        let attached =
            thread != 0 && thread != current && AttachThreadInput(current, thread, true).as_bool();
        let set = SetForegroundWindow(window).as_bool();
        // Focus while still attached: setting it after the detach does not
        // stick, and the window ends up foreground with no keyboard.
        let focus = SetFocus(Some(window));
        if attached {
            let _ = AttachThreadInput(current, thread, false);
        }
        if GetForegroundWindow() != window {
            SwitchToThisWindow(window, BOOL(1));
        }
        let front = GetForegroundWindow() == window;
        drag_log!(
            "[drag] front fg={} anchor={} attach={attached} set={set} focus={:?} now={} front={front}",
            class_of(foreground),
            class_of(anchor),
            focus.as_ref().map(|focus| focus.0 as isize),
            class_of(GetForegroundWindow()),
        );
        front
    }
}

/// Gives the keyboard back to `target` after a drag we started from the
/// background.
///
/// `SetForegroundWindow` alone only *activates* the window: keyboard focus
/// stays where the drag left it, and the user has to click before typing.
/// While the input queues are attached, `SetActiveWindow` and `SetFocus` may
/// target the other thread's window, which is what actually moves the
/// keyboard (and makes the target repaint the pasted text).
fn restore_foreground(target: HWND) {
    if target.0.is_null() {
        return;
    }
    // SAFETY: Read-only thread and window queries.
    unsafe {
        let thread = GetWindowThreadProcessId(target, None);
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // The focus has to be read from the *target's* thread: `GetFocus` only
        // reports the calling thread's focus window, which is exactly the one
        // the drag host took and then lost. Measured on 2026-11-27: the target
        // is already foreground by the time the drop arrives (Chromium
        // activates itself during `DragOver`), but the keyboard is still on
        // the host, and Chromium holds the drop until it gets focus again.
        let focused = GetGUIThreadInfo(thread, &mut info).is_ok() && !info.hwndFocus.0.is_null();
        if GetForegroundWindow() == target && focused {
            // The target activated itself and owns the keyboard (the normal
            // drop path). A forced SetFocus here would replace the focus its
            // own focus manager just restored.
            return;
        }
        drag_log!(
            "[drag] restore target={} foreground={} focused={focused}",
            class_of(target),
            GetForegroundWindow() == target,
        );
    }
    // SAFETY: One read-only thread query and owned-window calls; the attach is
    // balanced by the detach below.
    unsafe {
        let thread = GetWindowThreadProcessId(target, None);
        let current = GetCurrentThreadId();
        let attached =
            thread != 0 && thread != current && AttachThreadInput(current, thread, true).as_bool();
        let active = SetActiveWindow(target);
        let set = SetForegroundWindow(target).as_bool();
        let focus = SetFocus(Some(target));
        if attached {
            let _ = AttachThreadInput(current, thread, false);
        }
        drag_log!(
            "[drag] focus back {} attach={attached} active={:?} set={set} focus={:?} now_fg={} now_focus={}",
            class_of(target),
            active.as_ref().map(|window| window.0 as isize),
            focus.as_ref().map(|window| window.0 as isize),
            class_of(GetForegroundWindow()),
            class_of(windows::Win32::UI::Input::KeyboardAndMouse::GetFocus()),
        );
    }
}

// ---------------------------------------------------------------------------
// Folder watching (event driven, no timer polling)
// ---------------------------------------------------------------------------

fn spawn_watchers(hwnd: HWND) {
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_IO_PENDING, GetLastError, WAIT_OBJECT_0},
        Storage::FileSystem::FILE_FLAG_OVERLAPPED,
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Threading::{CreateEventW, INFINITE, ResetEvent, WaitForMultipleObjects},
        },
    };
    stop_watchers();
    WATCH_STOP.store(false, Ordering::Release);
    let Ok((user, public)) = shell::desktop_dirs() else {
        return;
    };
    for dir in [user, public] {
        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Overlapped directory handle owned exclusively by the watcher
        // thread below; `stop_event` wakes it without ever closing `dir_handle`
        // from another thread (eliminating kernel handle double-close UB).
        let handle = unsafe {
            CreateFileW(
                windows::core::PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        };
        let Ok(handle) = handle else {
            continue;
        };
        let Ok(stop_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe {
                let _ = CloseHandle(handle);
            }
            continue;
        };
        let Ok(io_event) = (unsafe { CreateEventW(None, true, false, None) }) else {
            unsafe {
                let _ = CloseHandle(stop_event);
                let _ = CloseHandle(handle);
            }
            continue;
        };
        if let Ok(mut events) = WATCH_STOP_EVENTS.lock() {
            events.push(stop_event.0 as isize);
        }
        let hwnd_raw = hwnd.0 as isize;
        let handle_raw = handle.0 as isize;
        let stop_raw = stop_event.0 as isize;
        let io_raw = io_event.0 as isize;
        thread::spawn(move || {
            let dir_handle = HANDLE(handle_raw as *mut _);
            let stop_ev = HANDLE(stop_raw as *mut _);
            let io_ev = HANDLE(io_raw as *mut _);
            // DWORD-aligned buffer for `FILE_NOTIFY_INFORMATION`.
            let mut buffer = vec![0u32; 16 * 1024];
            let byte_len = (buffer.len() * size_of::<u32>()) as u32;
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_ATTRIBUTES
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE;
            loop {
                if WATCH_STOP.load(Ordering::Acquire) {
                    break;
                }
                let mut overlapped = OVERLAPPED {
                    hEvent: io_ev,
                    ..Default::default()
                };
                // SAFETY: `buffer` and `overlapped` stay alive until the wait
                // completes or `CancelIoEx` + `GetOverlappedResult(..., true)` drains it.
                unsafe {
                    let _ = ResetEvent(io_ev);
                }
                let started = unsafe {
                    ReadDirectoryChangesW(
                        dir_handle,
                        buffer.as_mut_ptr().cast(),
                        byte_len,
                        true,
                        filter,
                        None,
                        Some(&mut overlapped),
                        None,
                    )
                };
                if started.is_err() && unsafe { GetLastError() } != ERROR_IO_PENDING {
                    break;
                }
                let wait = unsafe { WaitForMultipleObjects(&[io_ev, stop_ev], false, INFINITE) };
                if wait != WAIT_OBJECT_0 {
                    // Stop signaled: cancel pending overlapped I/O and wait for
                    // completion so the kernel never writes into freed `buffer`.
                    unsafe {
                        let _ = CancelIoEx(dir_handle, Some(&overlapped));
                        let mut dummy = 0u32;
                        let _ = GetOverlappedResult(dir_handle, &overlapped, &mut dummy, true);
                    }
                    break;
                }
                let mut written = 0u32;
                let done = unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut written, false) };
                if done.is_err() || WATCH_STOP.load(Ordering::Acquire) {
                    break;
                }
                if written == 0 {
                    continue;
                }
                // SAFETY: Our own window may already be gone; posting fails harmlessly.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut _)),
                        WM_REFRESH,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            // Remove `stop_ev` from `WATCH_STOP_EVENTS` under the lock before
            // closing it so `stop_watchers()` can never call `SetEvent` on a
            // closed handle if the watcher exits early on an error.
            if let Ok(mut events) = WATCH_STOP_EVENTS.lock() {
                events.retain(|&raw| raw != stop_raw);
            }
            // SAFETY: Each handle is owned and closed exclusively here once.
            unsafe {
                let _ = CloseHandle(dir_handle);
                let _ = CloseHandle(io_ev);
                let _ = CloseHandle(stop_ev);
            }
        });
    }
}

fn stop_watchers() {
    use windows::Win32::System::Threading::SetEvent;
    WATCH_STOP.store(true, Ordering::Release);
    if let Ok(mut events) = WATCH_STOP_EVENTS.lock() {
        for raw in events.drain(..) {
            // SAFETY: Setting the stop event wakes the watcher thread, which
            // cancels its own overlapped I/O and closes all handles once.
            unsafe {
                let _ = SetEvent(HANDLE(raw as *mut _));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Local rule-based desktop tidy-up (6B)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeskCategory {
    Documents,
    Images,
    Installers,
    Archives,
    Media,
}

const DESK_CATEGORIES: [DeskCategory; 5] = [
    DeskCategory::Documents,
    DeskCategory::Images,
    DeskCategory::Installers,
    DeskCategory::Archives,
    DeskCategory::Media,
];

impl DeskCategory {
    fn label(self) -> &'static str {
        match self {
            Self::Documents => "文档",
            Self::Images => "图片",
            Self::Installers => "安装包",
            Self::Archives => "压缩包",
            Self::Media => "音视频",
        }
    }

    fn exts(self) -> &'static [&'static str] {
        match self {
            Self::Documents => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "csv",
            ],
            Self::Images => &["png", "jpg", "jpeg", "webp", "gif", "svg", "psd"],
            Self::Installers => &["exe", "msi", "msix"],
            Self::Archives => &["zip", "rar", "7z", "tar", "gz"],
            Self::Media => &["mp4", "mkv", "mov", "mp3", "flac", "wav"],
        }
    }
}

#[derive(Clone, Debug)]
struct DesktopOrganizeUndo {
    archive_dir: PathBuf,
    /// `(original_desktop_path, moved_archive_path)` pairs, in move order.
    moves: Vec<(PathBuf, PathBuf)>,
}

static LAST_DESKTOP_ORGANIZE: OnceLock<Mutex<Option<DesktopOrganizeUndo>>> = OnceLock::new();

fn desktop_undo_slot() -> &'static Mutex<Option<DesktopOrganizeUndo>> {
    LAST_DESKTOP_ORGANIZE.get_or_init(|| Mutex::new(None))
}

fn has_desktop_undo() -> bool {
    desktop_undo_slot()
        .lock()
        .ok()
        .and_then(|s| s.as_ref().map(|u| !u.moves.is_empty()))
        .unwrap_or(false)
}

fn classify_desktop_name(name: &str) -> Option<DeskCategory> {
    if name.is_empty()
        || name.starts_with('.')
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.starts_with("桌面归档-")
    {
        return None;
    }
    let ext = Path::new(name).extension()?.to_string_lossy().to_ascii_lowercase();
    if matches!(ext.as_str(), "lnk" | "url") {
        return None;
    }
    DESK_CATEGORIES
        .into_iter()
        .find(|c| c.exts().contains(&ext.as_str()))
}

fn is_organizable_desktop_entry(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    if classify_desktop_name(&name).is_none() {
        return false;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    // HIDDEN | SYSTEM | REPARSE_POINT — never move system or link plumbing.
    const SKIP_ATTRS: u32 = 0x2 | 0x4 | 0x400;
    meta.file_attributes() & SKIP_ATTRS == 0
}

/// Scans ONLY the root of `desktop` (never recurses into folders). Pure local
/// file listing: fast, deterministic (sorted by file name), zero AI calls.
fn plan_desktop_moves_in(desktop: &Path) -> Vec<(PathBuf, DeskCategory)> {
    let mut out: Vec<(PathBuf, DeskCategory)> = std::fs::read_dir(desktop)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter(|entry| is_organizable_desktop_entry(&entry.path()))
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy();
            let cat = classify_desktop_name(&name)?;
            Some((path, cat))
        })
        .collect();
    out.sort_by(|a, b| {
        a.0.file_name()
            .cmp(&b.0.file_name())
    });
    out
}

fn desktop_archive_dir(desktop: &Path) -> PathBuf {
    desktop.join(format!("桌面归档-{}", chrono::Local::now().format("%Y-%m")))
}

fn unique_archive_target(dir: &Path, file_name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = Path::new(file_name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..10_000u32 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    // Last-resort non-colliding name using nanosecond timestamp.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!("{stem}_{stamp}{ext}"))
}

/// Moves each item into `<archive_dir>/<分类>/<文件名>` with collision-safe
/// naming. Returns `Ok`-moves `(original, moved)` and a failure count.
fn execute_desktop_organize(
    archive_dir: &Path,
    items: &[(PathBuf, DeskCategory)],
) -> (Vec<(PathBuf, PathBuf)>, usize) {
    let mut moves = Vec::new();
    let mut failed = 0usize;
    if items.is_empty() {
        return (moves, 0);
    }
    if std::fs::create_dir_all(archive_dir).is_err() {
        return (moves, items.len());
    }
    for (src, cat) in items {
        if !src.exists() {
            failed += 1;
            continue;
        }
        let dest_dir = archive_dir.join(cat.label());
        if std::fs::create_dir_all(&dest_dir).is_err() {
            failed += 1;
            continue;
        }
        let Some(fname) = src.file_name() else {
            failed += 1;
            continue;
        };
        let dest = unique_archive_target(&dest_dir, fname);
        if std::fs::rename(src, &dest).is_ok() {
            moves.push((src.clone(), dest));
        } else {
            failed += 1;
        }
    }
    if moves.is_empty() {
        let _ = std::fs::remove_dir(archive_dir);
    }
    (moves, failed)
}

/// Moves archived files back to their desktop originals in reverse order.
/// Never overwrites a file the user placed on the desktop meanwhile, and only
/// removes archive directories when they are completely empty.
fn undo_desktop_organize_paths(
    archive_dir: &Path,
    moves: &[(PathBuf, PathBuf)],
) -> (usize, usize) {
    let mut restored = 0usize;
    let mut failed = 0usize;
    for (orig, current) in moves.iter().rev() {
        if !current.exists() {
            failed += 1;
            continue;
        }
        let target = if orig.exists() {
            let dir = orig.parent().unwrap_or_else(|| Path::new(""));
            let fname = orig.file_name().unwrap_or_default();
            unique_archive_target(dir, fname)
        } else {
            orig.clone()
        };
        if std::fs::rename(current, &target).is_ok() {
            restored += 1;
        } else {
            failed += 1;
        }
    }
    for cat in DESK_CATEGORIES {
        let _ = std::fs::remove_dir(archive_dir.join(cat.label()));
    }
    // `remove_dir` is non-recursive: it succeeds only when the archive root
    // is empty, so stray files in it are never destroyed.
    let _ = std::fs::remove_dir(archive_dir);
    (restored, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_points_map_from_packed_mouse_lparam() {
        // (100, 50) at 2× scale = (50, 25) logical.
        let packed = ((50u32 << 16) | 100) as isize;
        assert_eq!((((packed & 0xFFFF) as i16 as f32) / 2.0), 50.0);
        assert_eq!((((packed >> 16) & 0xFFFF) as i16 as f32) / 2.0, 25.0);
    }

    #[test]
    fn drop_effect_is_limited_to_what_the_source_allows() {
        let mut effect = DROPEFFECT_COPY;
        answer(&raw mut effect, DROPEFFECT_COPY | DROPEFFECT_MOVE);
        assert_eq!(effect.0, DROPEFFECT_COPY.0);
        let mut effect = DROPEFFECT_MOVE;
        answer(&raw mut effect, DROPEFFECT_COPY);
        assert_eq!(effect.0, 0);
    }

    #[test]
    fn drag_data_object_answers_hdrop_with_the_paths() {
        let paths = vec![
            "C:\\Users\\me\\Desktop\\photo.jpg".to_string(),
            "C:\\a b\\c d.png".to_string(),
        ];
        let data: IDataObject = DesktopDataObject {
            paths: paths.clone(),
        }
        .into();
        assert_eq!(dropped_files(&data), paths);
    }

    #[test]
    fn drag_data_object_answers_text_with_quoted_paths() {
        let data: IDataObject = DesktopDataObject {
            paths: vec!["C:\\a.jpg".to_string(), "C:\\x y\\b.png".to_string()],
        }
        .into();
        // SAFETY: Our own medium, released after reading; the wide buffer is
        // read until its terminator.
        let mut medium = unsafe { data.GetData(&drag_format(FORMAT_TEXT)) }.unwrap();
        let text = unsafe {
            let target = GlobalLock(medium.u.hGlobal).cast::<u16>();
            let mut units = Vec::new();
            let mut index = 0isize;
            while *target.offset(index) != 0 {
                units.push(*target.offset(index));
                index += 1;
            }
            let _ = GlobalUnlock(medium.u.hGlobal);
            String::from_utf16(&units).unwrap()
        };
        // SAFETY: The medium was produced by `global_medium`.
        unsafe { ReleaseStgMedium(&mut medium) };
        assert_eq!(text, "C:\\a.jpg \"C:\\x y\\b.png\"");
    }

    #[test]
    fn drag_data_object_marshals_to_another_apartment() {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, IGlobalInterfaceTable,
        };
        use windows::Win32::System::Ole::OleInitialize;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        };
        use windows::core::{GUID, Interface};

        // CLSID_StdGlobalInterfaceTable: not bound in windows-rs 0.62.
        const CLSID_GIT: GUID = GUID::from_u128(0x00000323_0000_0000_c000_000000000046);
        // SAFETY: Each thread initializes COM for itself.
        unsafe {
            let _ = OleInitialize(None);
            let git: IGlobalInterfaceTable =
                CoCreateInstance(&CLSID_GIT, None, CLSCTX_INPROC_SERVER).unwrap();
            let data: IDataObject = DesktopDataObject {
                paths: vec!["C:\\a.jpg".to_string()],
            }
            .into();
            let cookie = git
                .RegisterInterfaceInGlobal(&data, &IDataObject::IID)
                .expect("the GIT must be able to marshal our data object");
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = done.clone();
            let reader = std::thread::spawn(move || {
                // This thread's own apartment.
                let _ = OleInitialize(None);
                let git: IGlobalInterfaceTable =
                    CoCreateInstance(&CLSID_GIT, None, CLSCTX_INPROC_SERVER).unwrap();
                let mut raw = std::ptr::null_mut();
                git.GetInterfaceFromGlobal(cookie, &IDataObject::IID, &mut raw)
                    .expect("the proxy must unmarshal");
                let proxy = IDataObject::from_raw(raw);
                let files = dropped_files(&proxy);
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                files
            });
            // Service the marshalled calls on this apartment while the reader
            // uses the proxy.
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let mut message = MSG::default();
                // Standard message retrieval for this thread.
                if PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let files = reader.join().unwrap();
            assert_eq!(files, vec!["C:\\a.jpg"]);
            let _ = git.RevokeInterfaceFromGlobal(cookie);
        }
    }

    #[test]
    fn drag_data_object_advertises_hdrop_only() {
        let data: IDataObject = DesktopDataObject {
            paths: vec!["C:\\a.jpg".to_string()],
        }
        .into();
        // SAFETY: OLE-owned enumeration; each entry is copied out.
        let formats = unsafe {
            let enum_formats = data.EnumFormatEtc(DATADIR_GET.0 as u32).unwrap();
            let mut entries = [FORMATETC::default(); 2];
            let mut count = 0u32;
            assert!(enum_formats.Next(&mut entries, Some(&mut count)).is_ok());
            assert_eq!(count, 1);
            entries[0].cfFormat
        };
        assert_eq!(formats, FORMAT_HDROP);
        // Text is still renderable on demand, but not advertised, so the
        // terminal takes its file branch.
        // SAFETY: Our own object and a well-formed FORMATETC.
        assert!(!unsafe { data.QueryGetData(&drag_format(FORMAT_TEXT)) }.is_ok());
    }

    struct TempDesk(PathBuf);
    impl Drop for TempDesk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_desk(tag: &str) -> TempDesk {
        let dir = std::env::temp_dir().join(format!(
            "winova-org-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        TempDesk(dir)
    }

    #[test]
    fn organize_rules_never_move_shortcuts_or_subfolders() {
        use windows::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW,
        };
        let desk = temp_desk("rules");
        for name in [
            "a.pdf", "b.png", "c.exe", "d.zip", "e.mp4", "keep.lnk", "site.url", "desktop.ini",
        ] {
            std::fs::write(desk.0.join(name), b"x").unwrap();
        }
        std::fs::create_dir_all(desk.0.join("已有文件夹")).unwrap();
        std::fs::write(desk.0.join("已有文件夹").join("nested.pdf"), b"y").unwrap();
        std::fs::create_dir_all(desk.0.join("桌面归档-2026-12")).unwrap();
        std::fs::write(desk.0.join("桌面归档-2026-12").join("old.pdf"), b"z").unwrap();
        std::fs::write(desk.0.join("hidden.pdf"), b"h").unwrap();
        unsafe {
            let p = HSTRING::from(desk.0.join("hidden.pdf").as_os_str());
            let _ = SetFileAttributesW(&p, FILE_ATTRIBUTE_HIDDEN);
        }

        let planned = plan_desktop_moves_in(&desk.0);
        let mut names: Vec<String> = planned
            .iter()
            .filter_map(|(p, _)| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["a.pdf", "b.png", "c.exe", "d.zip", "e.mp4"],
            ".lnk/.url/desktop.ini/hidden/folders/archive dirs must never move"
        );
    }

    #[test]
    fn organize_category_table_matches_all_spec_extensions() {
        let cases: &[(&[&str], &str)] = &[
            (&["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "csv"], "文档"),
            (&["png", "jpg", "jpeg", "webp", "gif", "svg", "psd"], "图片"),
            (&["exe", "msi", "msix"], "安装包"),
            (&["zip", "rar", "7z", "tar", "gz"], "压缩包"),
            (&["mp4", "mkv", "mov", "mp3", "flac", "wav"], "音视频"),
        ];
        for (exts, expected) in cases {
            for ext in *exts {
                let name = format!("sample.{}", ext.to_ascii_uppercase());
                let cat = classify_desktop_name(&name).expect(&name);
                assert_eq!(cat.label(), *expected, "ext {ext}");
            }
        }
    }

    #[test]
    fn execute_and_undo_desktop_organize_restores_every_file_in_place() {
        let desk = temp_desk("exec");
        let files = [
            ("报告.pdf", "pdf-bytes"),
            ("照片.png", "png-bytes"),
            ("安装.msi", "msi-bytes"),
            ("资料.zip", "zip-bytes"),
            ("音乐.flac", "flac-bytes"),
        ];
        for (name, content) in files {
            std::fs::write(desk.0.join(name), content).unwrap();
        }
        std::fs::write(desk.0.join("快捷方式.lnk"), b"lnk").unwrap();
        std::fs::create_dir_all(desk.0.join("子目录")).unwrap();
        std::fs::write(desk.0.join("子目录").join("sub.pdf"), b"sub").unwrap();

        let archive = desk.0.join("桌面归档-2027-01");
        // Pre-existing file with the exact same name inside archive forces
        // collision-safe naming instead of overwriting the older file.
        std::fs::create_dir_all(archive.join("文档")).unwrap();
        std::fs::write(archive.join("文档").join("报告.pdf"), b"OLD-ARCHIVED").unwrap();

        let planned = plan_desktop_moves_in(&desk.0);
        assert_eq!(planned.len(), 5);
        let (moves, failed) = execute_desktop_organize(&archive, &planned);
        assert_eq!(failed, 0);
        assert_eq!(moves.len(), 5);

        for (name, _) in files {
            assert!(!desk.0.join(name).exists(), "{name} moved off desktop root");
        }
        assert!(desk.0.join("快捷方式.lnk").exists(), "shortcut stays on desktop");
        assert!(desk.0.join("子目录").join("sub.pdf").exists(), "subfolder untouched");
        assert_eq!(
            std::fs::read(archive.join("文档").join("报告.pdf")).unwrap(),
            b"OLD-ARCHIVED"
        );
        assert!(archive.join("文档").join("报告 (1).pdf").exists(), "collision avoided");

        let (restored, undo_failed) = undo_desktop_organize_paths(&archive, &moves);
        assert_eq!((restored, undo_failed), (5, 0));
        for (name, content) in files {
            assert_eq!(
                std::fs::read_to_string(desk.0.join(name)).unwrap(),
                content,
                "{name} restored with exact content"
            );
        }
        assert_eq!(
            std::fs::read(archive.join("文档").join("报告.pdf")).unwrap(),
            b"OLD-ARCHIVED",
            "pre-existing non-empty archive dir is kept, never wiped"
        );
    }
}
