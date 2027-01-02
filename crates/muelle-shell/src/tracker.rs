//! Open windows and the apps they belong to.
//!
//! An app identifier is a shell name that can be opened and resolved to an icon
//! and display name: the lowercase executable path or, for packaged (Store) apps,
//! `shell:AppsFolder\<AppUserModelID>`.

use std::collections::HashMap;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Gdi::{
                DEVMODEW, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow,
            },
        },
        Storage::{
            EnhancedStorage::PKEY_AppUserModel_ID, Packaging::Appx::GetApplicationUserModelId,
        },
        System::Threading::{
            GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::{
            Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
            WindowsAndMessaging::{
                EnumWindows, GW_OWNER, GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
                GetForegroundWindow, GetTopWindow, GetWindow, GetWindowLongW, GetWindowPlacement,
                GetWindowRect, GetWindowTextLengthW,
                GetWindowTextW, GetWindowThreadProcessId, GetGUIThreadInfo, GUI_INMENUMODE,
                GUITHREADINFO, IsHungAppWindow, IsIconic, IsWindow,
                IsWindowVisible, IsZoomed, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SMTO_ABORTIFHUNG,
                SMTO_BLOCK, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
                SW_RESTORE, SendMessageTimeoutW, SetWindowPos, ShowWindowAsync, WINDOWPLACEMENT,
                WM_GETTEXT, WM_GETTEXTLENGTH, WPF_RESTORETOMAXIMIZED, WS_EX_APPWINDOW,
                WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WS_EX_TOOLWINDOW, WS_MAXIMIZE, WS_POPUP,
                WS_THICKFRAME,
            },
        },
    },
    core::{BOOL, PWSTR},
};

const APPS_FOLDER: &str = "shell:AppsFolder\\";
const FRAME_HOST_CLASS: &str = "ApplicationFrameWindow";

/// How long a window gets to answer a title query.
///
/// `GetWindowTextLengthW` and `GetWindowTextW` look like read-only queries but
/// send `WM_GETTEXTLENGTH` / `WM_GETTEXT` to the window's own thread, and they
/// wait for it with no deadline of their own. One app that stopped pumping
/// messages — a browser busy loading, a suspended UWP window — therefore froze
/// the entire shell while the tracker walked the window list, with the dock
/// stuck inside `NtUserMessageCall` and every surface dead until it answered.
/// A real window replies in well under a millisecond, so this deadline only
/// ever costs time on a window that is already misbehaving.
const TITLE_TIMEOUT_MS: u32 = 30;

/// Dev aid: `WINOVA_TRACKER_PROBE=1` prints every cross-process title query
/// with how long it took, which is how a stalled enumeration is spotted.
fn probe() -> bool {
    std::env::var_os("WINOVA_TRACKER_PROBE").is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedWindow {
    pub hwnd: isize,
    pub app_id: String,
    pub minimized: bool,
    /// The process that owned the window when it was read.
    ///
    /// Part of the record, not a detail of the lookup: Windows reuses window
    /// handles, so the same handle seen twice can be two different windows.
    /// Keeping the process makes that visible — a recycled handle fails
    /// [`TrackedWindow`] equality, which is what tells the dock to read the
    /// list again instead of holding the closed app's dot.
    pub pid: u32,
}

/// Subprocess executables whose top-level windows belong to a parent app.
/// Folding them to the host executable keeps the dock icon, localized name,
/// running indicator, and window activation unified.
const HELPER_HOSTS: &[(&str, &str)] = &[("steamwebhelper.exe", "steam.exe")];

#[must_use]
pub fn normalize_id(id: &str) -> String {
    if id.starts_with(APPS_FOLDER) {
        id.to_owned()
    } else {
        id.to_lowercase()
    }
}

fn fold_helper_with(exe_path: &str, exists: impl Fn(&std::path::Path) -> bool) -> String {
    let path = std::path::Path::new(exe_path);
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        for &(helper, host) in HELPER_HOSTS {
            if name.eq_ignore_ascii_case(helper) {
                for parent in path.ancestors().skip(1).take(6) {
                    let candidate = parent.join(host);
                    if exists(&candidate) {
                        return normalize_id(&candidate.to_string_lossy());
                    }
                }
            }
        }
    }
    normalize_id(exe_path)
}

fn fold_helper_executable(exe_path: &str) -> String {
    fold_helper_with(exe_path, |candidate| candidate.is_file())
}

/// Lists app windows and tracks which app each window belongs to.
///
/// Identifying a window's app requires opening its process or querying shell
/// properties, which makes each lookup expensive. The cache limits this to once
/// per window, when it appears.
#[derive(Debug, Default)]
pub struct WindowTracker {
    /// Window handle to the app that owned it when it was identified.
    ///
    /// The process is kept beside the name because a handle is not an
    /// identity: Windows recycles them, and the window that takes a dead
    /// app's handle used to inherit its name. The closed app then kept a
    /// running dot — its "window" was still there, only it was somebody
    /// else's — and the app that actually owned the handle lost its tile.
    /// Two numbers per window is nothing; mislabelling a whole app is not.
    app_ids: HashMap<isize, (u32, String)>,
}

/// The process a window belongs to, or `0` if the handle is already gone.
///
/// One read, no message to the window's thread: cheap enough to ask about
/// every window the dock holds on every reconcile tick.
#[must_use]
pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: A read-only query on a handle we just enumerated.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

impl WindowTracker {
    pub fn list(&mut self) -> Vec<TrackedWindow> {
        unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
            // SAFETY: `list` points to the Vec passed by `list` and remains
            // alive for the entire synchronous enumeration.
            unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
            true.into()
        }

        let mut all: Vec<HWND> = Vec::new();
        // SAFETY: The Vec pointer remains valid until EnumWindows returns.
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&raw mut all as isize));
        }

        let total = all.len();
        let windows: Vec<TrackedWindow> = all
            .into_iter()
            .filter(|&hwnd| is_app_window(hwnd))
            .filter_map(|hwnd| {
                let key = hwnd.0 as isize;
                let pid = window_pid(hwnd);
                let app_id = match self.app_ids.get(&key) {
                    // Same handle *and* same process: the window is still the
                    // one that was named. A different process means the handle
                    // was recycled and the name belongs to the closed app.
                    Some((owner, id)) if *owner == pid => id.clone(),
                    // The newly created UWP app has not declared an identifier
                    // yet; do not cache it so the lookup can be retried.
                    _ => {
                        let id = app_id(hwnd, pid)?;
                        self.app_ids.insert(key, (pid, id.clone()));
                        id
                    }
                };
                Some(TrackedWindow {
                    hwnd: key,
                    app_id,
                    minimized: unsafe { IsIconic(hwnd).as_bool() },
                    pid,
                })
            })
            .collect();

        // Remove closed windows because Windows reuses their handles.
        self.app_ids
            .retain(|hwnd, _| windows.iter().any(|window| window.hwnd == *hwnd));
        if probe() {
            eprintln!(
                "[track] list -> {} windows of {} top-level",
                windows.len(),
                total
            );
        }
        windows
    }
}

#[must_use]
pub fn title(hwnd: isize) -> String {
    window_text(HWND(hwnd as *mut _))
}

/// Whether `hwnd` carries a title, without ever waiting on it indefinitely.
///
/// See [`TITLE_TIMEOUT_MS`]: a cross-process title query is a blocking
/// `SendMessage`, so it goes through `SendMessageTimeoutW`. A window the system
/// already flags as hung is assumed to have one instead: the app keeps its
/// tile, and the query would only spend the whole deadline.
fn has_title(hwnd: HWND) -> bool {
    // SAFETY: Read-only queries on a live top-level window; nothing is stored.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            // Same process: the read never crosses a thread boundary.
            return GetWindowTextLengthW(hwnd) > 0;
        }
        if IsHungAppWindow(hwnd).as_bool() {
            return true;
        }
        let mut length = 0usize;
        let started = std::time::Instant::now();
        let answered = SendMessageTimeoutW(
            hwnd,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            TITLE_TIMEOUT_MS,
            Some(&mut length),
        );
        if probe() {
            eprintln!(
                "[track] title len hwnd={:?} answered={} len={} in {:?}",
                hwnd.0,
                answered.0,
                length,
                started.elapsed()
            );
        }
        // No answer means "busy for a moment", not "no title": dropping the
        // window would make its app vanish from the dock until the next sync.
        answered.0 == 0 || length > 0
    }
}

/// The window's title, or an empty string if it does not answer in time.
fn window_text(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buffer = [0u16; 256];
    // SAFETY: The buffer stays alive for the call, which writes at most its
    // length; the cross-process case is bounded by `TITLE_TIMEOUT_MS`.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            let len = GetWindowTextW(hwnd, &mut buffer);
            return String::from_utf16_lossy(&buffer[..len.max(0) as usize]);
        }
        if IsHungAppWindow(hwnd).as_bool() {
            return String::new();
        }
        let mut copied = 0usize;
        let answered = SendMessageTimeoutW(
            hwnd,
            WM_GETTEXT,
            WPARAM(buffer.len()),
            LPARAM(buffer.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            TITLE_TIMEOUT_MS,
            Some(&mut copied),
        );
        if answered.0 == 0 {
            return String::new();
        }
        let len = copied.min(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    }
}

/// Restored-state rectangle of a window, also valid while it is minimized.
/// Workspace coordinates match screen coordinates here: the work area starts at
/// the screen's top-left corner because the dock reserves only the bottom edge.
#[must_use]
pub fn normal_rect(hwnd: isize) -> Option<RECT> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure has its size initialized and lives for the call.
    unsafe { GetWindowPlacement(HWND(hwnd as *mut _), &mut placement) }.ok()?;
    // Placement uses workspace coordinates, whose origin is the top-left
    // corner of the work area: below the menu bar when it is shown.
    let (dx, dy) = crate::system::primary_monitor().map_or((0, 0), |monitor| {
        (
            monitor.work_left - monitor.screen.left,
            monitor.work_top - monitor.screen.top,
        )
    });
    let local = placement.rcNormalPosition;
    let rect = RECT {
        left: local.left + dx,
        top: local.top + dy,
        right: local.right + dx,
        bottom: local.bottom + dy,
    };
    (rect.right > rect.left && rect.bottom > rect.top).then_some(rect)
}

/// Where a window is on screen now, and whether it is maximized; `None`
/// while it is minimized. Taken whenever the dock looks at its windows, so a
/// minimize knows where a snapped window was: Windows keeps a snapped
/// window's pre-snap rectangle as its "normal" one.
#[must_use]
pub fn screen_rect(hwnd: isize) -> Option<(RECT, bool)> {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only queries on a window handle.
    unsafe {
        if IsIconic(window).as_bool() {
            return None;
        }
        let mut rect = RECT::default();
        GetWindowRect(window, &mut rect).ok()?;
        Some((rect, IsZoomed(window).as_bool()))
    }
}

/// Where a window that has just started minimizing was on screen, which by
/// then it no longer says itself: it is already at -32000.
///
/// Returns the whole window, invisible resize borders included (where its
/// live thumbnail goes), and the part that was visible on screen (what the
/// genie copies and flies). `last_seen` is the [`screen_rect`] taken while
/// it was not maximized, if any.
///
/// A maximized window fills its monitor's work area, plus its borders: its
/// "normal" rectangle is the smaller one it returns to when un-maximized,
/// and flying from it made the genie jump first.
#[must_use]
pub fn rect_before_minimize(hwnd: isize, last_seen: Option<RECT>) -> Option<(RECT, RECT)> {
    use windows::Win32::{
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
    };
    let window = HWND(hwnd as *mut _);
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure has its size initialized and lives for the call.
    unsafe { GetWindowPlacement(window, &mut placement) }.ok()?;
    if placement.flags.0 & WPF_RESTORETOMAXIMIZED.0 == 0 {
        let rect = last_seen.or_else(|| normal_rect(hwnd))?;
        return Some((rect, rect));
    }
    // SAFETY: Read-only monitor, DPI and style queries.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let work = info.rcWork;
        // Windows maximizes a resizable window with its borders past the
        // work area's edges, so that only the window itself shows.
        let resizable = GetWindowLongW(window, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0;
        let border = if resizable {
            let dpi = GetDpiForWindow(window);
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
        } else {
            0
        };
        let whole = RECT {
            left: work.left - border,
            top: work.top - border,
            right: work.right + border,
            bottom: work.bottom + border,
        };
        Some((whole, work))
    }
}

#[must_use]
pub fn foreground_window() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

/// The visible, non-minimized app windows, in enumeration order, using the
/// same filter as the dock's tracker: no tool windows, no shell/desktop, none
/// of our own process. These are the windows "show desktop" minimizes.
#[must_use]
pub fn minimizable_windows() -> Vec<isize> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` points to the Vec passed below and stays alive for the
        // whole synchronous enumeration.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: The Vec pointer remains valid until EnumWindows returns.
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&raw mut all as isize));
    }
    all.into_iter()
        .filter(|&hwnd| is_app_window(hwnd))
        // SAFETY: Read-only query on an enumerated handle.
        .filter(|&hwnd| !unsafe { IsIconic(hwnd).as_bool() })
        .map(|hwnd| hwnd.0 as isize)
        .collect()
}

/// Moves a minimized window's stand-in off screen.
///
/// With a taskbar running, a minimized window sits at `-32000` and nothing is
/// drawn for it: the taskbar button represents it. Without a shell, the window
/// manager falls back to the Windows 3.x behaviour and lays the window out as
/// a small title bar stacked in the bottom-left corner of the screen. Winova is
/// the shell in that state, so it has to take the stand-in away.
///
/// Only the position changes. The window stays `IsIconic`, `IsWindowVisible`
/// remains true (so the tracker still reports it) and `rcNormalPosition` is
/// untouched, which is what a later restore uses.
pub fn park_iconic_window(hwnd: isize) {
    let window = HWND(hwnd as *mut _);
    // SAFETY: Read-only queries plus a queued position request on a live
    // window; a dead handle fails without effect.
    unsafe {
        if !IsIconic(window).as_bool() {
            return;
        }
        let mut rect = RECT::default();
        if GetWindowRect(window, &mut rect).is_err() {
            return;
        }
        // Already off screen: Explorer is running (position is -32000), or the
        // window was parked on an earlier pass.
        if rect.left <= -16_000 || rect.top <= -16_000 {
            return;
        }
        let _ = SetWindowPos(
            window,
            None,
            -32_000,
            -32_000,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}

/// Brings back the windows "show desktop" minimized. A handle that closed or
/// was already restored by the user is skipped, so a stale handle never
/// restores a different window. Returns the handles actually restored.
pub fn restore_minimized(windows: &[isize]) -> Vec<isize> {
    let mut restored = Vec::new();
    for &raw in windows {
        let hwnd = HWND(raw as *mut _);
        // SAFETY: Queries and an async show on another window; they fail
        // without effect once the handle is gone. No synthetic input.
        unsafe {
            if IsWindow(Some(hwnd)).as_bool()
                && IsIconic(hwnd).as_bool()
                && ShowWindowAsync(hwnd, SW_RESTORE).as_bool()
            {
                restored.push(raw);
            }
        }
    }
    restored
}

/// Returns `true` if the foreground window covers the entire `screen`
/// (for example, video, presentation, or game). The desktop does not count,
/// and neither does a maximized window: when nothing reserves screen space
/// (auto-hide), it covers the screen too, but it still has its sizing frame,
/// which apps drop when they go full screen.
#[must_use]
pub fn foreground_is_fullscreen(screen: RECT) -> bool {
    // SAFETY: Read-only queries on the foreground window.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || is_desktop(hwnd) || is_task_switcher(hwnd) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let maximized = WS_MAXIMIZE.0 | WS_THICKFRAME.0;
        if style & maximized == maximized {
            return false;
        }
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).is_ok() && covers(rect, screen)
    }
}

/// `true` when the foreground window of another process covers `screen`,
/// **whatever frame style it kept**.
///
/// [`foreground_is_fullscreen`] answers the shell's question — "is this a game
/// that should be left alone, display mode and all" — and a maximized window
/// is deliberately not that. A flyout asks a different one: "will drawing
/// myself here take the focus off what the user is doing?" A borderless game
/// keeps `WS_MAXIMIZE` and a sizing frame while covering every pixel, and a
/// topmost card drawn over it is what throws it back to the desktop (measured
/// 2026-12-06, volume card over a game). Coverage alone answers that.
///
/// The desktop, the task switcher and this process's own windows never count:
/// they are the shell's own surfaces, and a card over them is the point.
#[must_use]
pub fn foreground_covers(screen: RECT) -> bool {
    // SAFETY: Read-only queries on the foreground window.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || is_desktop(hwnd) || is_task_switcher(hwnd) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).is_ok() && covers(rect, screen)
    }
}

/// `true` if another process has a popup window over `bar`'s rectangle.
///
/// `menu_in_mode` only knows about native menus, because only they set
/// `GUI_INMENUMODE`. An app that draws its own menu — Electron shells,
/// launchers, tray helpers — puts up a plain `WS_POPUP` window and never sets
/// that flag, so the bar came back into the topmost band about a second after
/// the menu appeared and landed on top of it. This asks the Z order instead:
/// any visible popup of another process that overlaps the bar is somebody's
/// menu, no matter who drew it.
#[must_use]
pub fn foreign_popup_over(bar: HWND) -> bool {
    if bar.is_invalid() {
        return false;
    }
    // SAFETY: read-only queries on windows that are only read, never messaged.
    unsafe {
        let mut bar_rect = RECT::default();
        if GetWindowRect(bar, &mut bar_rect).is_err() {
            return false;
        }
        // The top of the Z order, walked down until the bar itself: everything
        // above the bar is what a topmost claim would draw over.
        let Ok(mut hwnd) = GetTopWindow(None) else {
            return false;
        };
        let own = GetCurrentProcessId();
        // A shell window is a few dozen windows at most; the cap only exists
        // so a destroyed chain cannot spin this loop.
        for _ in 0..512 {
            if hwnd.is_invalid() || hwnd == bar {
                return false;
            }
            if is_foreign_popup(hwnd, own, &bar_rect) {
                return true;
            }
            match GetWindow(hwnd, GW_HWNDNEXT) {
                Ok(next) => hwnd = next,
                Err(_) => return false,
            }
        }
        false
    }
}

/// One window of the walk in [`foreign_popup_over`].
fn is_foreign_popup(hwnd: HWND, own: u32, bar: &RECT) -> bool {
    // SAFETY: the caller has a live desktop; every call here only reads.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own {
            return false;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        // DWM keeps cloaked windows visible on paper: they are not on screen.
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // Electron tray menus (QQ) are plain top-level windows marked
        // topmost instead of WS_POPUP, and Tauri tray menus (Yuanbao) also
        // carry WS_EX_APPWINDOW, so neither style check can be required.
        // Requiring WS_POPUP missed QQ, and excluding WS_EX_APPWINDOW missed
        // Yuanbao, so the bar re-entered the topmost band and covered the
        // menu; Chromium popups that do carry WS_POPUP (WorkBuddy) were
        // unaffected.
        let popup_style = style & WS_POPUP.0 != 0;
        let topmost_popup = ex_style & WS_EX_TOPMOST.0 != 0;
        if !popup_style && !topmost_popup {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        if rect.right - rect.left < 8 || rect.bottom - rect.top < 8 {
            return false;
        }
        // A foreign popup (menu, flyout) only blocks the bar from claiming
        // topmost when it actually overlaps the bar's rectangle. Matching any
        // unrelated WS_EX_TOPMOST window anywhere on screen (e.g. WeType IME
        // status bar, PiP video, Always-on-Top Task Manager) permanently kept
        // the bar out of topmost for the full 15 s tray timer. Tray menus that
        // open below the bar without touching it (QQ, Yuanbao) are tracked by
        // their owning process via [`process_tray_popup_open`] instead.
        rect.left < bar.right && rect.right > bar.left && rect.top < bar.bottom && rect.bottom > bar.top
    }
}

/// Visible, non-cloaked top-level windows currently shown by `pid` (excluding
/// tiny helper/message windows smaller than 8x8). Snapshot this right before
/// forwarding a tray click so [`process_tray_popup_open`] can detect both newly
/// created menu windows (QQ, Yuanbao, Clash) and reused hidden-to-visible popup
/// windows (WeChat Qt5) without ever being fooled by unrelated topmost windows
/// of other processes (such as WeType IME status bars).
#[must_use]
pub fn visible_windows_of(pid: u32) -> Vec<isize> {
    if pid == 0 {
        return Vec::new();
    }
    struct Collect {
        pid: u32,
        hwnds: Vec<isize>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` points to our local `Collect` for the duration of `EnumWindows`.
        let state = unsafe { &mut *(param.0 as *mut Collect) };
        if is_visible_for_pid(hwnd, state.pid).is_some() {
            state.hwnds.push(hwnd.0 as isize);
        }
        BOOL::from(true)
    }
    let mut state = Collect {
        pid,
        hwnds: Vec::new(),
    };
    // SAFETY: read-only enumeration; `state` outlives `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM((&raw mut state) as isize));
    }
    state.hwnds
}

/// Closes a tray application's menu when the user clicks outside it.
///
/// A native menu only dismisses itself on an outside click while its owner
/// window is the foreground. Some tray apps (Wallpaper Engine, ...) never win
/// the foreground from a `WS_EX_NOACTIVATE` bar, so their menu keeps the
/// screen until a menu item is picked. Explorer is not in the way here to
/// dismiss it, so the shell does: if a mouse button went down since the last
/// call and the cursor is outside every popup the process opened after
/// `pre_visible` (and outside every `#32768` menu), `WM_CANCELMODE` goes to
/// the process's top-level windows, which ends the menu loop (and makes Qt
/// close its popups). No input is synthesized.
///
/// Call this on every poll so the explicit edge detector stays in step with
/// the physical button state; returns `true` when a cancel was sent.
/// `was_down` tracks the previous poll's button state across calls.
pub fn cancel_tray_popup_on_outside_click(
    pid: u32,
    pre_visible: &[isize],
    armed: bool,
    was_down: &mut bool,
) -> bool {
    use windows::Win32::UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON},
        WindowsAndMessaging::{
            GetCursorPos, PostMessageW, WA_INACTIVE, WM_ACTIVATE, WM_CANCELMODE,
        },
    };
    // SAFETY: read-only key state queries. Only the high-order bit (physical
    // state right now) is used — `& 0x8001` fired on stale since-last-call bits
    // long after the click had ended.
    let down = unsafe {
        [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
            .iter()
            .any(|key| (GetAsyncKeyState(i32::from(key.0)) as u16 & 0x8000) != 0)
    };
    let edge = rising_edge(down, was_down);
    if !edge || !armed || pid == 0 {
        return false;
    }
    let mut cursor = POINT::default();
    // SAFETY: `cursor` is a valid output parameter.
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        return false;
    }
    struct Scan<'a> {
        pid: u32,
        pre_visible: &'a [isize],
        cursor: POINT,
        inside: bool,
        owners: Vec<HWND>,
        popups: Vec<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` points to our local `Scan` for the whole `EnumWindows`.
        let state = unsafe { &mut *(param.0 as *mut Scan<'_>) };
        // SAFETY: read-only queries on a live top-level window.
        unsafe {
            let mut owner_pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut owner_pid));
            let menu = is_win32_menu_class(hwnd);
            if owner_pid == state.pid {
                state.owners.push(hwnd);
            }
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL::from(true);
            }
            let ours = owner_pid == state.pid && !state.pre_visible.contains(&(hwnd.0 as isize));
            if ours && !menu {
                // Self-drawn menus (Electron / Tauri / Qt) that never won the
                // foreground: collect them so they also get a synthetic
                // `WM_ACTIVATE(WA_INACTIVE)` notification below. Match popup
                // styles broadly — QQ is topmost without WS_POPUP, Tauri menus
                // can omit WS_POPUP too, so accept either like `popup_over`.
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                if (style & WS_POPUP.0) != 0 || (ex_style & WS_EX_TOPMOST.0) != 0 {
                    state.popups.push(hwnd);
                }
            }
            if !(menu || ours) {
                return BOOL::from(true);
            }
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok()
                && state.cursor.x >= rect.left
                && state.cursor.x < rect.right
                && state.cursor.y >= rect.top
                && state.cursor.y < rect.bottom
            {
                state.inside = true;
            }
        }
        BOOL::from(true)
    }
    let mut scan = Scan {
        pid,
        pre_visible,
        cursor,
        inside: false,
        owners: Vec::new(),
        popups: Vec::new(),
    };
    // SAFETY: read-only enumeration; `scan` outlives `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM((&raw mut scan) as isize));
    }
    if scan.inside {
        return false;
    }
    for hwnd in scan.owners {
        // SAFETY: plain notification message without pointers.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
        }
    }
    for hwnd in scan.popups {
        // SAFETY: plain notification messages without pointers; WA_INACTIVE /
        // WM_ACTIVATEAPP(0) / WM_KILLFOCUS(0) cover Electron, Chromium, Qt,
        // Tauri/WebView2 and custom Win32 popups.
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{WM_ACTIVATEAPP, WM_KILLFOCUS};
            let _ = PostMessageW(
                Some(hwnd),
                WM_ACTIVATE,
                WPARAM(WA_INACTIVE as usize),
                LPARAM(0),
            );
            let _ = PostMessageW(Some(hwnd), WM_ACTIVATEAPP, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_KILLFOCUS, WPARAM(0), LPARAM(0));
        }
    }
    true
}

/// Pure rising-edge state machine: `true` only on the transition from released
/// to pressed, updating `was_down` on every sample.
fn rising_edge(down: bool, was_down: &mut bool) -> bool {
    let edge = down && !*was_down;
    *was_down = down;
    edge
}

/// `true` while `pid` has a visible popup/menu window that was **not** visible
/// in `pre_visible` (the snapshot taken right before the tray icon was clicked).
#[must_use]
pub fn process_tray_popup_open(pid: u32, pre_visible: &[isize]) -> bool {
    if pid == 0 {
        return false;
    }
    struct Check<'a> {
        pid: u32,
        pre_visible: &'a [isize],
        found: bool,
    }
    unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` points to our local `Check` for the duration of `EnumWindows`.
        let state = unsafe { &mut *(param.0 as *mut Check<'_>) };
        if state.pre_visible.contains(&(hwnd.0 as isize)) {
            return BOOL::from(true);
        }
        let Some((style, ex_style)) = is_visible_for_pid(hwnd, state.pid) else {
            return BOOL::from(true);
        };
        let is_popup_like = (style & WS_POPUP.0) != 0
            || (ex_style & WS_EX_TOPMOST.0) != 0
            || (ex_style & WS_EX_TOOLWINDOW.0) != 0
            || is_win32_menu_class(hwnd);
        if is_popup_like {
            state.found = true;
            return BOOL::from(false);
        }
        BOOL::from(true)
    }
    let mut state = Check {
        pid,
        pre_visible,
        found: false,
    };
    // SAFETY: read-only enumeration; `state` outlives `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM((&raw mut state) as isize));
    }
    state.found
}

fn is_visible_for_pid(hwnd: HWND, target_pid: u32) -> Option<(u32, u32)> {
    // SAFETY: read-only queries on a live window handle.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != target_pid || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        if rect.right - rect.left < 8 || rect.bottom - rect.top < 8 {
            return None;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        Some((style, ex_style))
    }
}

fn is_win32_menu_class(hwnd: HWND) -> bool {
    let mut buf = [0u16; 16];
    // SAFETY: `buf` is a local writable UTF-16 buffer of its reported length.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    len == 6 && String::from_utf16_lossy(&buf[..len as usize]) == "#32768"
}

/// Returns `true` when `hwnd` is a Win32 popup menu window (`#32768`).
#[must_use]
pub fn is_win32_menu(hwnd: HWND) -> bool {
    is_win32_menu_class(hwnd)
}

/// Schedules an asynchronous repaint of a single `#32768` popup menu window
/// without blocking the caller's UI thread (no `RDW_UPDATENOW`).
pub fn redraw_win32_menu_async(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: `RedrawWindow` without `RDW_UPDATENOW` only marks invalid regions
    // asynchronously and safely fails if `hwnd` has already been destroyed.
    unsafe {
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }
}

/// Asynchronously invalidates every currently visible Win32 `#32768` menu
/// window (main menus and nested submenus). Works around a Windows 11
/// `SPI_GETMENUFADE` blank-white initial paint bug when `explorer.exe` is not
/// hosting the shell.
pub fn redraw_visible_win32_menus() {
    unsafe extern "system" fn visit(hwnd: HWND, _param: LPARAM) -> BOOL {
        // SAFETY: read-only queries + async invalidation on live top-level windows.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && is_win32_menu_class(hwnd) {
                redraw_win32_menu_async(hwnd);
            }
        }
        BOOL::from(true)
    }
    // SAFETY: read-only enumeration callback; no shared mutable state.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(0));
    }
}

/// `true` while a menu is up on the foreground window's thread.
///
/// The tray icons belong to other processes: a right click makes *that* process
/// show the menu, so the menu is an ordinary window of its own, not topmost. A
/// topmost menu bar lands over it and hides it. Polling this lets the bar step
/// out of the topmost band for exactly as long as the menu is open.
#[must_use]
pub fn menu_in_mode() -> bool {
    // SAFETY: Read-only queries on the foreground window and its thread.
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.is_invalid() {
            return false;
        }
        let thread = GetWindowThreadProcessId(foreground, None);
        if thread == 0 {
            return false;
        }
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(thread, &mut info).is_ok() && info.flags.0 & GUI_INMENUMODE.0 != 0
    }
}

/// `true` if `point` is on the minimize, maximize or close button of the
/// window under it. `screen` is the monitor the point is on.
pub fn caption_button_at(point: POINT, screen: RECT) -> bool {
    use windows::Win32::{
        Foundation::WPARAM,
        Graphics::Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DwmGetWindowAttribute},
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                GA_ROOT, GetAncestor, GetWindowRect, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
                WM_NCHITTEST, WindowFromPoint,
            },
        },
    };
    const HTMINBUTTON: usize = 8;
    const HTMAXBUTTON: usize = 9;
    const HTCLOSE: usize = 20;
    const HTHELP: usize = 21;
    /// Windows' caption buttons are 46 logical pixels wide, three of them.
    const BUTTONS_WIDTH: i32 = 3 * 46;
    // SAFETY: Read-only queries; the message has a short timeout and is
    // abandoned if the window does not answer.
    unsafe {
        let window = GetAncestor(WindowFromPoint(point), GA_ROOT);
        let mut frame = RECT::default();
        if window.is_invalid() || is_desktop(window) || GetWindowRect(window, &mut frame).is_err() {
            return false;
        }
        // A maximized window's frame overflows the screen by its border, so
        // its buttons reach the screen edge: the corner pixel is "close".
        let visible_right = frame.right.min(screen.right);
        let (x, y) = (point.x - frame.left, point.y - frame.top);

        // The buttons DWM draws for standard title bars.
        let mut buttons = RECT::default();
        if DwmGetWindowAttribute(
            window,
            DWMWA_CAPTION_BUTTON_BOUNDS,
            (&raw mut buttons).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok()
            && buttons.right > buttons.left
        {
            let right = buttons.right.min(visible_right - frame.left);
            if x >= buttons.left && x <= right && y < buttons.bottom.max(1) {
                return true;
            }
        }
        // Apps that draw their own title bar (browsers, Office) answer with
        // the same hit-test codes, which Windows needs for Snap layouts.
        let position = ((point.y as u32 & 0xFFFF) << 16 | (point.x as u32 & 0xFFFF)) as isize;
        let mut hit = 0usize;
        let answered = SendMessageTimeoutW(
            window,
            WM_NCHITTEST,
            WPARAM(0),
            LPARAM(position),
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut hit),
        );
        if answered.0 != 0 && matches!(hit, HTMINBUTTON | HTMAXBUTTON | HTCLOSE | HTHELP) {
            return true;
        }
        // Some draw them in web content and answer "client area" (Electron
        // apps). Every Windows app keeps them in the top-right corner, so a
        // window touching the top edge keeps that corner free of the bar.
        let width = BUTTONS_WIDTH * GetDpiForWindow(window).max(96) as i32 / 96;
        frame.top >= screen.top - 16 && point.x >= visible_right - width
    }
}

/// The Alt+Tab switcher (and, on Windows 11, Task View and Snap Assist,
/// which share its window class). It covers the screen but is not a
/// full-screen app.
pub fn is_task_switcher(hwnd: HWND) -> bool {
    matches!(
        class_name(hwnd).as_str(),
        "XamlExplorerHostIslandWindow" | "MultitaskingViewFrame"
    )
}

/// A window that is briefly in front while Windows switches between two
/// others (Alt+Tab passes through it), never the user's choice.
pub fn is_switch_transient(hwnd: HWND) -> bool {
    is_task_switcher(hwnd) || class_name(hwnd) == "ForegroundStaging"
}

/// The task switcher in front: `Some(true)` once on screen, `Some(false)`
/// while it is still appearing (it comes to the front some 50 ms before it
/// shows) or after it closed, `None` when another window is in front.
pub fn task_switcher_state() -> Option<bool> {
    // SAFETY: Read-only queries on the foreground window.
    unsafe {
        let front = GetForegroundWindow();
        is_task_switcher(front).then(|| IsWindowVisible(front).as_bool())
    }
}

/// Hidden by the system although "visible": on another virtual desktop, or
/// a suspended Store app.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: `cloaked` is a valid 4-byte output.
    unsafe {
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
    }
    cloaked != 0
}

/// Whether a window still counts as one of the app's live windows.
///
/// The dock caches the list it read and uses this to notice that one of its
/// windows has stopped being an app window — which is not the same as being
/// destroyed. Closing a Store app suspends it: the frame window stays, still
/// flagged visible, and is only *cloaked*. The window list skips cloaked
/// windows, so a cached entry for one is a dot under an app the user has
/// closed. It has to be caught here, because no event says it happened and
/// the app is not gone: it is just not on screen.
#[must_use]
pub fn is_live_window(hwnd: HWND) -> bool {
    // SAFETY: read-only queries on a handle the caller got from the window list.
    unsafe {
        IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && !is_cloaked(hwnd)
    }
}

/// The desktop and the (hidden) taskbar: shell windows, not apps.
pub fn is_desktop(hwnd: HWND) -> bool {
    matches!(
        class_name(hwnd).as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd"
    )
}

fn covers(window: RECT, screen: RECT) -> bool {
    window.left <= screen.left
        && window.top <= screen.top
        && window.right >= screen.right
        && window.bottom >= screen.bottom
}

/// `true` when a window is sized to a display mode, which is what a game does
/// when it takes the screen for itself.
///
/// Such a window is not a window in the shell's sense. Everything the shell
/// does to an app window — forcing DWM transitions off, registering a
/// thumbnail for the dock preview, flying a genie stand-in — writes to state
/// the game restores into, and a full-screen game that comes back into a
/// window the shell has been composing restores at the size it minimized at
/// while switching the display to its own mode. The two disagree afterwards,
/// and the game maps the pointer through the wrong one.
///
/// The size is compared against every mode the display supports, not just the
/// current one: a game that minimized has already handed the display back to
/// the desktop mode, so its own resolution is no longer the current one.
#[must_use]
pub fn is_display_sized(rect: RECT) -> bool {
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW,
    };
    let width = (rect.right - rect.left).max(0) as u32;
    let height = (rect.bottom - rect.top).max(0) as u32;
    if width == 0 || height == 0 {
        return false;
    }
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` is a `DEVMODEW` that declares its own size, and the call
    // only writes into it.
    if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool()
        && mode.dmPelsWidth == width
        && mode.dmPelsHeight == height
    {
        return true;
    }
    for index in 0..256u32 {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: As above; the index just walks the display's mode list.
        if !unsafe { EnumDisplaySettingsW(None, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode) }
            .as_bool()
        {
            break;
        }
        if mode.dmPelsWidth == width && mode.dmPelsHeight == height {
            return true;
        }
    }
    false
}

/// Every size the display can be switched to. Asked once for a scan over all
/// windows: the enumeration is dozens of driver calls, too many to repeat per
/// window on a path that runs whenever a window changes.
#[must_use]
pub fn display_sizes() -> Vec<(i32, i32)> {
    if let Ok(cache) = DISPLAY_SIZE_CACHE.lock()
        && let Some((at, sizes)) = cache.as_ref()
        && at.elapsed() < DISPLAY_SIZE_TTL
    {
        return sizes.clone();
    }
    let sizes = query_display_sizes();
    if let Ok(mut cache) = DISPLAY_SIZE_CACHE.lock() {
        *cache = Some((Instant::now(), sizes.clone()));
    }
    sizes
}

/// Drops the cached mode list; the next `display_sizes` asks the driver again.
pub fn invalidate_display_sizes() {
    if let Ok(mut cache) = DISPLAY_SIZE_CACHE.lock() {
        *cache = None;
    }
}

/// Enumerating the driver's modes is a few dozen calls; every window on a sync
/// path wants the same answer, so it is kept for a moment. A display change
/// invalidates it explicitly.
static DISPLAY_SIZE_CACHE: Mutex<Option<(Instant, Vec<(i32, i32)>)>> = Mutex::new(None);
const DISPLAY_SIZE_TTL: Duration = Duration::from_secs(2);

fn query_display_sizes() -> Vec<(i32, i32)> {
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW,
    };
    let mut sizes = Vec::new();
    let mut current = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `current` declares its own size and the call only writes into it.
    if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut current) }.as_bool() {
        sizes.push((
            current.dmPelsWidth as i32,
            current.dmPelsHeight as i32,
        ));
    }
    for index in 0..256u32 {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: As above; the index just walks the display's mode list.
        if !unsafe { EnumDisplaySettingsW(None, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode) }
            .as_bool()
        {
            break;
        }
        let size = (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32);
        if !sizes.contains(&size) {
            sizes.push(size);
        }
    }
    sizes
}

/// Whether a rectangle has the size of one of the display's modes.
#[must_use]
pub fn display_sized_rect(rect: RECT, sizes: &[(i32, i32)]) -> bool {
    let width = (rect.right - rect.left).max(0);
    let height = (rect.bottom - rect.top).max(0);
    width > 0 && height > 0 && sizes.iter().any(|&(w, h)| w == width && h == height)
}

/// The rectangle a window rests at: its current one, or — minimized or
/// maximized — the one it returns to.
#[must_use]
pub fn resting_rect(hwnd: isize) -> Option<RECT> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `placement` declares its own size and the call only writes into it.
    unsafe { GetWindowPlacement(HWND(hwnd as *mut _), &mut placement) }
        .ok()
        .map(|()| placement.rcNormalPosition)
}

/// Whether a window is sized like a display mode — the shape a game takes when
/// it owns the screen.
///
/// Read from the resting rectangle, which is what a minimized window still
/// reports: a game that has just been Alt+Tabbed away is exactly the window
/// this has to recognize, or the shell treats it as an ordinary app and puts
/// its preview (a DWM thumbnail) over a full-screen game.
#[must_use]
pub fn display_sized_window(hwnd: isize) -> bool {
    let sizes = display_sizes();
    resting_rect(hwnd).is_some_and(|rect| display_sized_rect(rect, &sizes))
}

/// Whether the window carries an ordinary app frame: a title bar and a
/// resizable border.
///
/// A window can be exactly the size of the display and still be a normal
/// window. Photoshop restored at 1920×1080 and dragged half off the screen
/// reports that size from its resting rectangle, which is all
/// [`display_sized_window`] looks at — so the shell took it for a game and ran
/// the mode "repair" every time it came back to the front. That repair switches
/// the display and switches it back, and each switch blanks the whole screen;
/// dragging a photo editor was enough to trigger it.
#[must_use]
pub fn has_window_frame(hwnd: isize) -> bool {
    // SAFETY: Read-only query; a destroyed window answers zero.
    let style = unsafe { GetWindowLongW(HWND(hwnd as *mut _), GWL_STYLE) } as u32;
    let framed = WS_CAPTION.0 | WS_THICKFRAME.0;
    style & framed == framed
}

/// Whether a window is minimized, which is also how a full-screen game sits
/// while the user is on the desktop.
#[must_use]
pub fn is_iconic(hwnd: isize) -> bool {    // SAFETY: Read-only query; a destroyed window just answers false.
    unsafe { IsIconic(HWND(hwnd as *mut _)).as_bool() }
}

/// The inside size of a window, which is what a game draws against and what
/// its pointer arithmetic is exact in.
#[must_use]
pub fn client_size(hwnd: isize) -> Option<(i32, i32)> {
    use windows::Win32::Foundation::RECT as ClientRect;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let mut rect = ClientRect::default();
    // SAFETY: `rect` is a plain out-parameter.
    unsafe { GetClientRect(HWND(hwnd as *mut _), &mut rect) }
        .ok()
        .map(|()| (rect.right - rect.left, rect.bottom - rect.top))
}

/// Moves and sizes a window from outside, without taking it over.
///
/// Asynchronous: a game that has just been Alt+Tabbed may not be pumping
/// messages yet, and a synchronous `SetWindowPos` would block on it. `false`
/// only means the request could not be posted.
#[must_use]
pub fn set_window_rect(hwnd: isize, x: i32, y: i32, width: i32, height: i32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };
    // SAFETY: Another process's window, moved the way Alt+Tab would move it.
    unsafe {
        SetWindowPos(
            HWND(hwnd as *mut _),
            None,
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .is_ok()
}

/// The size a window currently reports, as an ordinary width and height.
#[must_use]
pub fn window_size(hwnd: isize) -> Option<(i32, i32)> {
    resting_rect(hwnd).map(|rect| (rect.right - rect.left, rect.bottom - rect.top))
}

/// The pixel size the display is switched to right now, which for a game in
/// full screen is the size its window should have.
pub fn current_mode_size() -> Option<(i32, i32)> {
    current_mode().map(|mode| (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32))
}

/// The size the desktop goes back to on its own — the registered mode, which is
/// what the display returns to when a game lets go of it.
#[must_use]
pub fn desktop_mode_size() -> Option<(i32, i32)> {
    use windows::Win32::Graphics::Gdi::{ENUM_REGISTRY_SETTINGS, EnumDisplaySettingsW};
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` declares its own size and the call only writes into it.
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_REGISTRY_SETTINGS, &mut mode) }.as_bool();
    (ok && mode.dmPelsWidth > 0 && mode.dmPelsHeight > 0)
        .then_some((mode.dmPelsWidth as i32, mode.dmPelsHeight as i32))
}

/// Switches the display to `width` x `height`, keeping the refresh rate it has
/// now where the driver lists that size at it.
///
/// This is the game's own resolution, put back for it: a game that comes back
/// from Alt+Tab at the desktop's size was left with a window it never resized,
/// and it only draws and hit-tests in step again once the screen is the size it
/// asked for. `CDS_FULLSCREEN`, so nothing is written to the registry.
#[must_use]
pub fn set_display_mode(width: i32, height: i32) -> bool {
    use windows::Win32::Graphics::Gdi::{
        CDS_FULLSCREEN, ChangeDisplaySettingsExW, DISP_CHANGE_SUCCESSFUL,
    };
    let refresh = current_mode().map_or(0, |mode| mode.dmDisplayFrequency);
    let wanted = modes()
        .into_iter()
        .filter(|mode| {
            mode.dmPelsWidth as i32 == width && mode.dmPelsHeight as i32 == height
        })
        .min_by_key(|mode| mode.dmDisplayFrequency.abs_diff(refresh));
    let Some(mode) = wanted else {
        return false;
    };
    // SAFETY: `mode` came from the driver's own list and describes a mode it
    // offers; a null device name means the primary display.
    let change = unsafe {
        ChangeDisplaySettingsExW(
            windows::core::PCWSTR::null(),
            Some(&mode),
            None,
            CDS_FULLSCREEN,
            None,
        )
    };
    change == DISP_CHANGE_SUCCESSFUL
}

/// The whole mode the display is in right now: size, depth and refresh, as
/// `EnumDisplaySettingsW` reports it. This is what a mode switch has to put
/// back afterwards, so it is kept as the driver described it rather than
/// rebuilt from a size.
fn current_mode() -> Option<DEVMODEW> {
    use windows::Win32::Graphics::Gdi::{ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `mode` declares its own size and the call only writes into it.
    let ok = unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool();
    (ok && mode.dmPelsWidth > 0 && mode.dmPelsHeight > 0).then_some(mode)
}

/// Every mode the display offers, as the driver lists them.
fn modes() -> Vec<DEVMODEW> {
    use windows::Win32::Graphics::Gdi::{ENUM_DISPLAY_SETTINGS_MODE, EnumDisplaySettingsW};
    let mut modes = Vec::new();
    for index in 0..256u32 {
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: As in `display_sizes`; the index just walks the mode list.
        if !unsafe { EnumDisplaySettingsW(None, ENUM_DISPLAY_SETTINGS_MODE(index), &mut mode) }
            .as_bool()
        {
            break;
        }
        modes.push(mode);
    }
    modes
}

/// A mode to pass through on the way back to `current`.
///
/// It has to differ in resolution — a game notices a size, not a depth — and
/// it should be as close to the current one as the display allows, because the
/// screen blanks for every switch and the whole point is to be over quickly.
/// Same shape first, so the desktop does not reflow wildly underneath; the
/// nearest size at all as a fallback. Nothing below 800x600: a detour that
/// small would cost more than the offset it is meant to fix.
fn detour_mode(current: &DEVMODEW) -> Option<DEVMODEW> {
    let (width, height) = (current.dmPelsWidth, current.dmPelsHeight);
    let area = u64::from(width) * u64::from(height);
    let aspect = f64::from(width) / f64::from(height);
    let listed = modes();
    let mut shaped = Vec::new();
    let mut others = Vec::new();
    for mode in &listed {
        let (w, h) = (mode.dmPelsWidth, mode.dmPelsHeight);
        if (w == width && h == height) || w < 800 || h < 600 {
            continue;
        }
        if ((f64::from(w) / f64::from(h)) - aspect).abs() < 0.02 {
            shaped.push(mode);
        }
        others.push(mode);
    }
    let nearest = |pool: &[&DEVMODEW]| {
        pool.iter()
            .min_by_key(|mode| {
                (u64::from(mode.dmPelsWidth) * u64::from(mode.dmPelsHeight)).abs_diff(area)
            })
            .map(|mode| **mode)
    };
    nearest(&shaped).or_else(|| nearest(&others))
}

/// Takes the display through another mode and straight back, which is the only
/// way to make a game rebuild what it draws against the screen.
///
/// A game that comes back from Alt+Tab with the desktop's window over its own
/// mode maps the pointer through the window while drawing through the mode,
/// and it stays that way until the game runs its mode set again — which is why
/// switching the resolution inside the game fixes it by hand. Doing the same
/// from outside is the closest thing to that, and unlike resizing the window it
/// survives: the game answers the display change by re-creating its swap chain,
/// and this time the window and the mode agree.
///
/// The switch is `CDS_FULLSCREEN`, so nothing is written to the registry: a
/// crash halfway leaves no mode behind. Blocking — the caller runs it off the
/// UI thread. `false` when the display would not go back, which callers treat
/// as "no repair", not as "call again".
#[must_use]
pub fn bounce_display_mode() -> bool {
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return false;
    }
    let back = switch_mode_and_return();
    IN_FLIGHT.store(false, Ordering::SeqCst);
    back
}

/// The switch itself: out to a [`detour_mode`] and back to where the display
/// was.
fn switch_mode_and_return() -> bool {
    use windows::Win32::Graphics::Gdi::{
        CDS_FULLSCREEN, CDS_TYPE, ChangeDisplaySettingsExW, DISP_CHANGE_SUCCESSFUL,
    };
    let Some(current) = current_mode() else {
        return false;
    };
    let Some(detour) = detour_mode(&current) else {
        return false;
    };
    // SAFETY: Both structures outlive the calls and describe modes the display
    // listed itself; a null device name means the primary display.
    let to = unsafe {
        ChangeDisplaySettingsExW(
            windows::core::PCWSTR::null(),
            Some(&detour),
            None,
            CDS_FULLSCREEN,
            None,
        )
    };
    if to != DISP_CHANGE_SUCCESSFUL {
        return false;
    }
    // The game has to see the mode applied: a switch undone within the same
    // refresh cycle is coalesced away and changes nothing.
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..3 {
        // SAFETY: As above.
        let from = unsafe {
            ChangeDisplaySettingsExW(
                windows::core::PCWSTR::null(),
                Some(&current),
                None,
                CDS_FULLSCREEN,
                None,
            )
        };
        if from == DISP_CHANGE_SUCCESSFUL {
            return true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    // Never leave the screen on the detour: hand it back to the mode Windows
    // keeps for the desktop, which is where the user was.
    // SAFETY: A null mode with no flags is the documented "restore the
    // registry's mode" request; it reads no pointers.
    unsafe {
        ChangeDisplaySettingsExW(windows::core::PCWSTR::null(), None, None, CDS_TYPE(0), None);
    }
    false
}

/// Whether a top-level window is one a user thinks of as an app window.
///
/// Shared with the search panel, which must offer the same set the Dock shows.
pub(crate) fn is_app_window(hwnd: HWND) -> bool {
    is_app_window_cheap(hwnd) && has_title(hwnd)
}

/// The same test without the one query that leaves this process.
///
/// Kept as the single definition of "an app window" so the census below and
/// the window list can never drift apart: the title is the last thing
/// [`is_app_window`] asks for and the only cross-process call, so it is the
/// only step this leaves out.
fn is_app_window_cheap(hwnd: HWND) -> bool {
    // SAFETY: Read-only queries; calls on a destroyed `hwnd` have no effect.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let has =
            |flag: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE| style & flag.0 != 0;
        if has(WS_EX_TOOLWINDOW) {
            return false;
        }
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
        if (owned || has(WS_EX_NOACTIVATE)) && !has(WS_EX_APPWINDOW) {
            return false;
        }
        // Windows hidden by the system, such as on other virtual desktops or suspended apps.
        if is_cloaked(hwnd) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != GetCurrentProcessId()
    }
}

/// How many windows the dock would call app windows, counted as cheaply as
/// possible.
///
/// The window events are the dock's fast path and they are not a guarantee: a
/// notification that never arrives, a hook that dies, a window created while
/// the dock is busy all leave the same trace, which is none. This is the net
/// under them: one walk of the top-level windows, the same style, owner and
/// pid tests as [`is_app_window`] and no cross-process query, so it costs a
/// few microseconds per window and can be asked often.
#[must_use]
pub fn app_window_census() -> usize {
    unsafe extern "system" fn count(hwnd: HWND, total: LPARAM) -> BOOL {
        if is_app_window_cheap(hwnd) {
            // SAFETY: `total` points at the counter owned by `app_window_census`
            // for the whole synchronous enumeration.
            unsafe { (*(total.0 as *mut usize)) += 1 };
        }
        true.into()
    }
    let mut total = 0usize;
    // SAFETY: the counter outlives `EnumWindows`.
    unsafe {
        let _ = EnumWindows(Some(count), LPARAM(&raw mut total as isize));
    }
    total
}

fn app_id(hwnd: HWND, pid: u32) -> Option<String> {
    if class_name(hwnd) == FRAME_HOST_CLASS {
        return window_aumid(hwnd).map(|aumid| format!("{APPS_FOLDER}{aumid}"));
    }
    if pid == 0 {
        return None;
    }

    // SAFETY: The process handle is closed before leaving the block, and the
    // buffers have the declared lengths.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;

        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let id = if GetApplicationUserModelId(process, &mut len, Some(PWSTR(buffer.as_mut_ptr())))
            .is_ok()
        {
            // `len` includes the null terminator.
            let aumid = String::from_utf16_lossy(&buffer[..len.saturating_sub(1) as usize]);
            Some(format!("{APPS_FOLDER}{aumid}"))
        } else {
            len = buffer.len() as u32;
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
            .ok()
            .map(|()| fold_helper_executable(&String::from_utf16_lossy(&buffer[..len as usize])))
        };
        let _ = CloseHandle(process);
        id
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: The buffer remains alive during the call, which returns the number of characters written.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

fn window_aumid(hwnd: HWND) -> Option<String> {
    // SAFETY: COM calls use pointers that remain valid for the duration of each call.
    let value = unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        store.GetValue(&PKEY_AppUserModel_ID).ok()?
    };
    let aumid = value.to_string();
    (!aumid.is_empty()).then_some(aumid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };

    #[test]
    fn covers_should_accept_window_exactly_the_size_of_the_screen() {
        assert!(covers(SCREEN, SCREEN));
    }

    #[test]
    fn covers_should_reject_maximized_window_above_the_dock() {
        // A maximized window extends a few pixels beyond the sides and top, but
        // ends above the strip reserved by the dock.
        let maximized = RECT {
            left: -8,
            top: -8,
            right: 1928,
            bottom: 985,
        };
        assert!(!covers(maximized, SCREEN));
    }

    #[test]
    fn normalize_id_should_lowercase_executable_paths() {
        assert_eq!(
            normalize_id("C:\\Windows\\Explorer.EXE"),
            "c:\\windows\\explorer.exe"
        );
    }

    #[test]
    fn normalize_id_should_keep_packaged_app_ids_untouched() {
        let id = "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App";
        assert_eq!(normalize_id(id), id);
    }

    #[test]
    fn helper_executable_folds_steamwebhelper_to_ancestor_steam() {
        let webhelper = r"C:\Program Files (x86)\Steam\bin\cef\cef.win7x64\steamwebhelper.exe";
        let expected_steam = r"C:\Program Files (x86)\Steam\steam.exe";
        let folded = fold_helper_with(webhelper, |p| p == std::path::Path::new(expected_steam));
        assert_eq!(folded, r"c:\program files (x86)\steam\steam.exe");
    }

    #[test]
    fn helper_executable_keeps_unrelated_or_missing_host_paths() {
        let other = r"C:\Tools\MyApp\helper.exe";
        assert_eq!(
            fold_helper_with(other, |_| true),
            r"c:\tools\myapp\helper.exe"
        );
        let orphan = r"C:\Temp\steamwebhelper.exe";
        assert_eq!(
            fold_helper_with(orphan, |_| false),
            r"c:\temp\steamwebhelper.exe"
        );
    }

    #[test]
    fn outside_click_edge_fires_once_per_press() {
        let mut was_down = false;
        assert!(super::rising_edge(true, &mut was_down), "press edge fires");
        assert!(!super::rising_edge(true, &mut was_down), "held button does not re-fire");
        assert!(!super::rising_edge(true, &mut was_down), "still held, still no fire");
        assert!(!super::rising_edge(false, &mut was_down), "release does not fire");
        assert!(!was_down, "release resets tracker");
        assert!(super::rising_edge(true, &mut was_down), "next press fires again");
    }
}
