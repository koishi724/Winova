//! WPE-compatible desktop host: a real `Progman` top-level window with a child
//! `WorkerW`, created only when no `Progman` exists yet.
//!
//! Contract source: HANDOFF.md §3.4 — static analysis of `wallpaper64.exe`
//! (host discovery at `0x14003C840`) plus the Phase 1 live run
//! (`spikes/wpe-host`, `G:/Coding/tmp/wpe-phase1/run.py`). Wallpaper Engine
//! does not inject Explorer; it only needs the window hierarchy:
//! `FindWindowW("Progman")` → `SendMessageTimeoutW(0x052C, 0xD, 1)` →
//! `FindWindowExW(progman, NULL, "WorkerW", NULL)`. After claiming the host WPE
//! itself writes `GWL_EXSTYLE = 0x080000A0` and
//! `SetPropW(worker, "WallpaperEngineParent", 1)`; this module never writes
//! either value after creation (坑 27) and only reads them back.
//!
//! Lifecycle: the caller (the dock UI thread) owns the host. When Explorer is
//! coming back — shell restore, guard bail-out, Winova exit — the caller must
//! drop the host *before* Explorer recreates its own `Progman`, so the two
//! shells never fight over the class name (坑 28: Windows auto-restarts
//! Explorer after it is stopped; suppressing that is the caller's job, not
//! this module's).
//!
//! UIPI: this module never elevates; if Winova ran elevated while WPE stays at
//! Medium integrity, UIPI would block WPE's `0x052C` — keep both at the same
//! integrity level (坑 29).
//!
//! Other hard rules honoured here: no injection, no hooks, no registry writes,
//! no input simulation, and no messages ever sent to foreign `Progman`/WPE
//! windows — `0x052C` is receive-only (坑 34). The host windows stay hidden
//! (no `WS_VISIBLE`, no `ShowWindow`); the WPE child renders the wallpaper
//! itself. Create and drop on the same thread that pumps messages: Win32
//! window ownership is per-thread.

use std::sync::atomic::{AtomicU64, Ordering};

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, EnumChildWindows, EnumWindows,
            FindWindowW, GetClassNameW, GetPropW, GetSystemMetrics, IsWindow, RegisterClassW, SetWindowPos,
            UnregisterClassW, CS_HREDRAW, CS_VREDRAW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
            SWP_NOZORDER, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_VISIBLE,
            WS_CLIPSIBLINGS, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::{BOOL, PCWSTR, w},
};

/// The message WPE sends to `Progman` during host discovery. Both observed
/// parameter shapes (`wParam=0xD, lParam=1` and `wParam=0, lParam=0`) must be
/// answered with 0; we answer 0 for any combination.
const WM_WPE_HOST: u32 = 0x052C;

const CLASS_PROGMAN: PCWSTR = w!("Progman");
const CLASS_WORKERW: PCWSTR = w!("WorkerW");
const PROP_WPE_PARENT: PCWSTR = w!("WallpaperEngineParent");
/// Wallpaper Engine's desktop child, by class only — never by title (坑 26).
///
/// Two shapes have been measured. `WPEDesktopDX11Window` is the scene
/// renderer; `WPEVideoWallpaper` is what a video wallpaper creates, and on
/// 2026-12-05 it was the only child present. Either one means the host is in
/// use, and a check that knows just the first reports "never claimed" forever.
const CLASSES_WPE_CHILD: [&str; 2] = ["WPEDesktopDX11Window", "WPEVideoWallpaper"];

/// Explorer's extended style for Progman, validated by the Phase 1 run:
/// `WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP` (`0x00200080`).
const PROGMAN_EX: WINDOW_EX_STYLE = WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOREDIRECTIONBITMAP.0);

/// How many `0x052C` messages our window procedure has answered. Diagnostics
/// only; also lets the unit tests prove the handler ran (DefWindowProcW would
/// return 0 for unknown messages too, so the return value alone proves nothing).
static HOST_MSG_COUNT: AtomicU64 = AtomicU64::new(0);

/// Whether a Wallpaper Engine process is up, either bitness.
///
/// The shell waits for the engine's renderer before building its first window,
/// because a window built onto a backdrop with no wallpaper in it is grey for
/// the rest of the session (measured 2026-12-05, `glass.log`: `claimed=false`
/// at 8026 ms, `(110,110,111)` afterwards). That wait has to end early on a
/// machine that simply does not run the engine — nothing will ever attach, and
/// twenty seconds of black desktop is not a reasonable price. "The engine is
/// not running" is what tells those two cases apart.
#[must_use]
pub fn wpe_running() -> bool {
    crate::shell_startup::process_running("wallpaper64.exe")
        || crate::shell_startup::process_running("wallpaper32.exe")
}

/// Every top-level `Progman` window except `ours`.
///
/// The shell creates its host as soon as it can, and `ShellAppRuntime.exe` can
/// start after that: it creates a `Progman` of its own whenever it starts while
/// no desktop has an owner, without checking whether one appeared a moment ago
/// (measured 2026-12-05). Two `Progman` windows on screen at once means the DWM
/// desktop backdrop can be sampled from the empty one, which leaves every glass
/// surface of the session grey — that was the log-in bug, and `glass.log` shows
/// it: every transparent start has a `runtime_desktop_liberado` line, the grey
/// one is the single start that does not.
///
/// Read-only. The caller decides what to do about the extra window; this module
/// never sends it a message.
#[must_use]
pub fn foreign_progmans(ours: HWND) -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `found` outlives the synchronous enumeration; the callback only
    // compares class names and appends handles.
    unsafe {
        let _ = EnumWindows(
            Some(collect_progman),
            LPARAM(std::ptr::from_mut(&mut found) as isize),
        );
    }
    found.retain(|window| *window != ours);
    found
}

/// Appends every `Progman` the enumeration meets; the caller filters.
unsafe extern "system" fn collect_progman(window: HWND, param: LPARAM) -> BOOL {
    let mut buffer = [0u16; 32];
    // SAFETY: read-only class query into a stack buffer sized for it.
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    if len > 0 && String::from_utf16_lossy(&buffer[..len as usize]) == "Progman" {
        // SAFETY: the pointer was built from a live `Vec<HWND>` in
        // `foreign_progmans` and the enumeration is synchronous.
        unsafe { &mut *(param.0 as *mut Vec<HWND>) }.push(window);
    }
    BOOL(1)
}

/// Whether a `Progman` window currently exists (read-only; usually Explorer's).
#[must_use]
pub fn progman_present() -> bool {
    // SAFETY: read-only lookup by class name; a found window belongs to
    // whoever created it and is left untouched.
    unsafe { FindWindowW(CLASS_PROGMAN, PCWSTR::null()) }.is_ok()
}

/// Pure geometry: host bounds from raw virtual-screen metrics.
///
/// `x`/`y` may be negative (monitors left of / above the primary). Degenerate
/// sizes are clamped to 1 so the host is never zero-sized, and the far edges
/// saturate instead of overflowing.
#[must_use]
pub fn virtual_screen_rect(x: i32, y: i32, width: i32, height: i32) -> RECT {
    let width = width.max(1);
    let height = height.max(1);
    RECT {
        left: x,
        top: y,
        right: x.saturating_add(width),
        bottom: y.saturating_add(height),
    }
}

/// The full virtual desktop (all monitors), in physical pixels.
fn virtual_screen() -> RECT {
    // SAFETY: read-only system metric queries; no handles involved.
    unsafe {
        virtual_screen_rect(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// A hidden `Progman` + child `WorkerW` pair that Wallpaper Engine can claim.
///
/// Not `Send`/`Sync` (raw `HWND`s): create, use and drop on the UI thread that
/// pumps messages. Dropping destroys only the two windows this instance
/// created (WPE's child goes with its parent, as Win32 requires) and
/// unregisters both classes.
#[derive(Debug)]
pub struct DesktopHost {
    progman: HWND,
    worker: HWND,
    instance: HINSTANCE,
    thread: u32,
}

impl DesktopHost {
    /// Create the host pair, or return `None` when a `Progman` already exists
    /// (Explorer running, or another host in this process). There is no
    /// `--force` escape hatch: a second `Progman` would make WPE and other
    /// shell clients pick the wrong host.
    ///
    /// The windows cover the virtual screen and stay hidden — no `ShowWindow`
    /// is ever called; the wallpaper renders through WPE's own child window.
    /// After creation this code never touches `GWL_EXSTYLE` or window props
    /// again, so WPE's claim writes survive untouched (坑 27).
    #[must_use]
    pub fn create_if_absent() -> Option<Self> {
        if progman_present() {
            return None;
        }
        // SAFETY: `GetModuleHandleW(None)` returns the current executable's
        // module without touching its reference count in a harmful way; it
        // stays valid for the process lifetime.
        let module = unsafe { GetModuleHandleW(None) }.ok()?;
        let instance = HINSTANCE(module.0);

        if !register_host_class(CLASS_PROGMAN, instance) {
            return None;
        }
        if !register_host_class(CLASS_WORKERW, instance) {
            unregister_host_class(CLASS_PROGMAN, instance);
            return None;
        }

        let rect = virtual_screen();
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);

        // SAFETY: class names were just registered by this thread with a
        // valid procedure; strings are NUL-terminated `w!` literals; no
        // `WS_VISIBLE` and no `ShowWindow` keeps the host hidden.
        let progman = unsafe {
            CreateWindowExW(
                PROGMAN_EX,
                CLASS_PROGMAN,
                w!("Program Manager"),
                WS_POPUP | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                rect.left,
                rect.top,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .ok()
        .filter(|hwnd| !hwnd.is_invalid());
        let Some(progman) = progman else {
            unregister_host_class(CLASS_WORKERW, instance);
            unregister_host_class(CLASS_PROGMAN, instance);
            return None;
        };

        // SAFETY: same as above; the child is created into our own freshly
        // created parent, at (0,0) in parent client coordinates, same size.
        let worker = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_WORKERW,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                width,
                height,
                Some(progman),
                None,
                Some(instance),
                None,
            )
        }
        .ok()
        .filter(|hwnd| !hwnd.is_invalid());
        let Some(worker) = worker else {
            // SAFETY: `progman` was created by this thread just above.
            unsafe {
                let _ = DestroyWindow(progman);
            }
            unregister_host_class(CLASS_WORKERW, instance);
            unregister_host_class(CLASS_PROGMAN, instance);
            return None;
        };

        // SAFETY: plain thread-id query.
        let thread = unsafe { GetCurrentThreadId() };
        Some(Self {
            progman,
            worker,
            instance,
            thread,
        })
    }

    /// The `Progman` top-level window this host created.
    #[must_use]
    pub fn hwnd(&self) -> HWND {
        self.progman
    }

    /// Shows the host without activating it. Wallpaper Engine's discovery
    /// finds hidden windows too, but its child renderer only paints inside a
    /// visible parent chain, and Explorer's own Progman is visible as well.
    pub fn show(&self) {
        // SAFETY: Our own window; no activation, no focus.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                self.progman,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
    }

    /// The child `WorkerW` WPE claims as its wallpaper parent.
    #[must_use]
    pub fn worker_hwnd(&self) -> HWND {
        self.worker
    }

    /// Resizes the pair to the current virtual screen.
    ///
    /// Called after `WM_DISPLAYCHANGE`. Wallpaper Engine resizes its own child
    /// on that message too, but it does so against the parent it was given at
    /// claim time: a host stuck at the old resolution leaves the wallpaper
    /// painted into the old rect (black band, or a scaled-down image). No
    /// z-order change and no activation, so the claim survives.
    pub fn fit_to_screen(&self) {
        let rect = virtual_screen();
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        // SAFETY: our own two windows; moving them does not touch the props
        // WPE set, and `SWP_NOZORDER` keeps the host at the bottom.
        unsafe {
            for hwnd in [self.progman, self.worker] {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    /// Whether Wallpaper Engine has taken the host.
    ///
    /// Older builds stamp the `WallpaperEngineParent` prop on the `WorkerW`
    /// itself (坑 27) and we only read it. Current ones do not, and a check
    /// that stops at the prop waits for something that never comes. The
    /// renderer window is the proof either way: it only exists under a host
    /// WPE decided to use.
    #[must_use]
    pub fn is_claimed(&self) -> bool {
        // SAFETY: read-only prop query on our own window; a missing prop
        // yields a null handle.
        if !unsafe { GetPropW(self.worker, PROP_WPE_PARENT) }.is_invalid() {
            return true;
        }
        self.claimed_wpe_child().is_some()
    }

    /// The WPE desktop child (`WPEDesktopDX11Window`) under our `WorkerW`, if
    /// WPE has attached one. Identification is class name + parent chain only
    /// (the enumeration is rooted at our `WorkerW`); never the title (坑 26).
    /// Read-only: no message is ever sent to the returned window (坑 34).
    #[must_use]
    pub fn claimed_wpe_child(&self) -> Option<HWND> {
        let mut found = HWND::default();
        // SAFETY: `found` outlives the synchronous enumeration and the
        // callback only writes the first matching handle into it.
        unsafe {
            let _ = EnumChildWindows(
                Some(self.worker),
                Some(match_wpe_child),
                LPARAM(std::ptr::from_mut(&mut found) as isize),
            );
        }
        (!found.is_invalid()).then_some(found)
    }

    /// How many `0x052C` discovery messages this process's host procedure has
    /// answered with 0 (process-wide counter, diagnostics).
    #[must_use]
    pub fn host_message_count() -> u64 {
        HOST_MSG_COUNT.load(Ordering::Relaxed)
    }
}

impl Drop for DesktopHost {
    fn drop(&mut self) {
        // DestroyWindow only works on the creating thread; dropping elsewhere
        // is a caller bug (documented on the struct).
        // SAFETY: plain thread-id query.
        debug_assert_eq!(
            unsafe { GetCurrentThreadId() },
            self.thread,
            "DesktopHost must be dropped on the thread that created it"
        );
        // SAFETY: both handles were created by this instance; `IsWindow`
        // guards against double destruction. Destroying the parent also
        // tears down WPE's cross-process child, which is the intended
        // hand-back when Explorer returns.
        unsafe {
            if IsWindow(Some(self.worker)).as_bool() {
                let _ = DestroyWindow(self.worker);
            }
            if IsWindow(Some(self.progman)).as_bool() {
                let _ = DestroyWindow(self.progman);
            }
        }
        unregister_host_class(CLASS_WORKERW, self.instance);
        unregister_host_class(CLASS_PROGMAN, self.instance);
    }
}

/// Shared procedure for `Progman` and `WorkerW`: answer `0x052C` with 0,
/// everything else goes to `DefWindowProcW`. No `PostQuitMessage` — the
/// message loop belongs to the caller.
unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_WPE_HOST {
        HOST_MSG_COUNT.fetch_add(1, Ordering::Relaxed);
        return LRESULT(0);
    }
    // SAFETY: standard forwarding of unhandled messages with the original
    // parameters; `hwnd` is valid for the duration of this callback.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Register one host class in this process. Fails (returns false) when the
/// class already exists here — e.g. a second `DesktopHost` — which keeps
/// `create_if_absent` idempotent within the process.
fn register_host_class(name: PCWSTR, instance: HINSTANCE) -> bool {
    let class = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(host_wndproc),
        hInstance: instance,
        lpszClassName: name,
        ..Default::default()
    };
    // SAFETY: `class` is fully initialised and `name` is a static NUL-terminated
    // literal; the procedure is a valid `extern "system"` function.
    (unsafe { RegisterClassW(&class) }) != 0
}

fn unregister_host_class(name: PCWSTR, instance: HINSTANCE) {
    // SAFETY: unregistering a class this process registered; failure (e.g.
    // windows still exist) is intentionally non-fatal during teardown.
    let _ = unsafe { UnregisterClassW(name, Some(instance)) };
}

/// `EnumChildWindows` callback: first descendant whose class is exactly
/// `WPEDesktopDX11Window` wins. Class name only — never the title (坑 26).
unsafe extern "system" fn match_wpe_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` was built from a `&mut HWND` that outlives this
    // synchronous enumeration (see `claimed_wpe_child`).
    let found = unsafe { &mut *(lparam.0 as *mut HWND) };
    let mut buf = [0u16; 64];
    // SAFETY: read-only class query into a stack buffer sized for it.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 && CLASSES_WPE_CHILD.contains(&String::from_utf16_lossy(&buf[..len as usize]).as_str()) {
        *found = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SendMessageW, WM_NULL};

    /// Unique class, never `Progman`/`WorkerW`: proves the shared window
    /// procedure answers both observed `0x052C` shapes with 0 without
    /// touching Explorer or WPE. `SendMessageW` to our own window on the same
    /// thread dispatches synchronously, so no message pump is needed.
    #[test]
    fn hidden_probe_answers_both_052c_variants_with_zero() {
        // SAFETY: current executable module, valid for the process lifetime.
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            panic!("GetModuleHandleW failed");
        };
        let instance = HINSTANCE(module.0);
        let class = WNDCLASSW {
            lpfnWndProc: Some(host_wndproc),
            hInstance: instance,
            lpszClassName: w!("WinovaDesktopHostProbe"),
            ..Default::default()
        };
        // SAFETY: fully initialised class with a static name and valid proc.
        assert_ne!(unsafe { RegisterClassW(&class) }, 0, "probe class register");

        // SAFETY: probe class just registered; hidden WS_POPUP, no parent.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("WinovaDesktopHostProbe"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                64,
                48,
                None,
                None,
                Some(instance),
                None,
            )
        };
        let Ok(hwnd) = hwnd else {
            // SAFETY: class registered above by this thread.
            unsafe {
                let _ = UnregisterClassW(w!("WinovaDesktopHostProbe"), Some(instance));
            }
            panic!("probe window creation failed");
        };
        // SAFETY: read-only visibility query on our own hidden window.
        assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool());

        let before = HOST_MSG_COUNT.load(Ordering::Relaxed);
        // SAFETY: synchronous send to our own window on the creating thread.
        let real = unsafe { SendMessageW(hwnd, WM_WPE_HOST, Some(WPARAM(0xD)), Some(LPARAM(1))) };
        // SAFETY: same.
        let zero = unsafe { SendMessageW(hwnd, WM_WPE_HOST, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(real.0, 0, "0x052C(0xD, 1) must return 0");
        assert_eq!(zero.0, 0, "0x052C(0, 0) must return 0");
        assert_eq!(
            HOST_MSG_COUNT.load(Ordering::Relaxed) - before,
            2,
            "both messages must go through the 0x052C handler, not DefWindowProcW"
        );

        // A non-0x052C message falls through to DefWindowProcW (WM_NULL -> 0)
        // without bumping the host counter.
        // SAFETY: synchronous send to our own window.
        let null = unsafe { SendMessageW(hwnd, WM_NULL, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(null.0, 0);
        assert_eq!(HOST_MSG_COUNT.load(Ordering::Relaxed) - before, 2);

        // SAFETY: our own window and class, created on this thread.
        unsafe {
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(w!("WinovaDesktopHostProbe"), Some(instance));
        }
    }

    /// With Explorer running, `Progman` exists and creation must refuse. This
    /// is a safe real-world assertion; when no `Progman` exists we skip the
    /// creation assertion — tests must never create a real `Progman`.
    #[test]
    fn create_if_absent_refuses_when_progman_exists() {
        if progman_present() {
            assert!(DesktopHost::create_if_absent().is_none());
            // The existing Progman (Explorer's) is still there, untouched.
            assert!(progman_present());
        } else {
            eprintln!("skipping creation assertion: no Progman on this machine");
        }
    }

    #[test]
    fn virtual_rect_single_screen() {
        assert_eq!(
            virtual_screen_rect(0, 0, 1920, 1080),
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        );
    }

    #[test]
    fn virtual_rect_negative_origin_multi_monitor() {
        // Secondary monitor left of and above the primary.
        assert_eq!(
            virtual_screen_rect(-1920, -200, 3840, 1280),
            RECT {
                left: -1920,
                top: -200,
                right: 1920,
                bottom: 1080,
            }
        );
    }

    #[test]
    fn virtual_rect_clamps_degenerate_sizes() {
        assert_eq!(
            virtual_screen_rect(10, 20, 0, -5),
            RECT {
                left: 10,
                top: 20,
                right: 11,
                bottom: 21,
            }
        );
    }

    #[test]
    fn virtual_rect_saturates_far_edges() {
        let rect = virtual_screen_rect(i32::MAX - 1, i32::MAX - 1, 100, 100);
        assert_eq!(rect.right, i32::MAX);
        assert_eq!(rect.bottom, i32::MAX);
    }

    #[test]
    fn live_virtual_screen_is_non_degenerate() {
        let rect = virtual_screen();
        assert!(rect.right > rect.left);
        assert!(rect.bottom > rect.top);
    }
}