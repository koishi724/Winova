//! The shell surfaces a Win tap opens, treated as windows: Start, and the search
//! panel that takes over as soon as a key is typed.
//!
//! A Win key-up that opens the Launchpad also reaches the shell, and the shell
//! reads "Win pressed, nothing else, Win released" as a tap and opens Start on
//! top. The release cannot be withheld — a keyboard hook that swallows it
//! leaves the system believing the modifier is still held, and every later
//! letter arrives as a Win combination — so the menu has to be closed after the
//! fact instead.
//!
//! Which program hosts Start is not stable: Windows 10 and most Windows 11
//! builds use `StartMenuExperienceHost.exe`, current 11 builds hand it to
//! `ShellAppRuntime.exe` as an island window. That program also owns `Progman`
//! and the wallpaper's `WorkerW`s, so the process alone is not enough — the
//! class is what keeps the desktop out of this.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
    System::{
        SystemInformation::GetTickCount64,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook},
        WindowsAndMessaging::{
            EVENT_OBJECT_SHOW, EnumWindows, GetClassNameW, GetForegroundWindow,
            GetWindowThreadProcessId, IsWindowVisible, OBJID_WINDOW, PostMessageW,
            WINEVENT_OUTOFCONTEXT, WM_CLOSE,
        },
    },
};
use windows::core::BOOL;

/// The program that hosts Start on Windows 10 and most Windows 11 builds.
const START_HOST: &str = "startmenuexperiencehost.exe";
/// The program that hosts Start as an island on current Windows 11 builds.
const SHELL_HOST: &str = "shellappruntime.exe";
/// The search panel. Only this one: a launched search takes the foreground and
/// stays there, which strands whatever the user was doing.
const SEARCH_HOST: &str = "searchhost.exe";
/// The window class Start lives in when the shell runtime hosts it. Matched
/// against the class rather than the process because the same process owns the
/// desktop.
const ISLAND: &str = "XamlExplorerHostIslandWindow";

/// The file name of a full path, for comparing against the constants above.
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Whether a window of `process` with window class `class` is one of the
/// surfaces a Win tap leaves behind. Pure, so the rule can be tested without a
/// shell to look at.
fn is_surface(process: &str, class: &str) -> bool {
    if process.eq_ignore_ascii_case(START_HOST) || process.eq_ignore_ascii_case(SEARCH_HOST) {
        return true;
    }
    process.eq_ignore_ascii_case(SHELL_HOST) && class.eq_ignore_ascii_case(ISLAND)
}

/// The full path of the process owning `hwnd`, if it can be read.
fn process_path(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: A read-only query on a live window.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: The handle is closed before returning; the buffer is sized for
    // the call that writes into it.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let read = QueryFullProcessImageNameW(
            process,
            Default::default(),
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &raw mut length,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if !read || length == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..length as usize]))
    }
}

/// The window class of `hwnd`, if it can be read.
fn class_name(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 256];
    // SAFETY: Writes at most `buffer.len()` code units into the buffer.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// Whether the window is one the shell opened for a Win tap.
fn is_shell_surface(hwnd: HWND) -> bool {
    let (Some(path), Some(class)) = (process_path(hwnd), class_name(hwnd)) else {
        return false;
    };
    is_surface(file_name(&path), &class)
}

/// Whether Start or its search panel is the window in front.
#[must_use]
pub fn in_front() -> bool {
    // SAFETY: A read-only query.
    let front = unsafe { GetForegroundWindow() };
    !front.is_invalid() && is_shell_surface(front)
}

/// Whether `hwnd` is one of the surfaces, whatever it is showing.
#[must_use]
pub fn is_surface_window(hwnd: HWND) -> bool {
    is_shell_surface(hwnd)
}

/// The window in front, when it is one of the surfaces.
///
/// The foreground window is the only reliable handle on these XAML islands: the
/// log of a real Win tap shows the search panel in front for two full seconds
/// while `EnumWindows` reported nothing under its program at all, so a close
/// aimed only at enumerated windows misses the one that matters.
fn front_surface() -> Option<HWND> {
    // SAFETY: A read-only query.
    let front = unsafe { GetForegroundWindow() };
    (!front.is_invalid() && is_shell_surface(front)).then_some(front)
}

/// Asks the surface in front to close, enumerated or not.
pub fn close_foreground() -> bool {
    front_surface().is_some_and(|hwnd| {
        // SAFETY: Posts a close request by value; the message carries no
        // pointer into this process.
        unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
    })
}

// Hiding one of these windows was tried and removed on 2026-12-01: a window
// that holds the foreground and is then hidden keeps holding it while it is
// invisible, so every key went into a search panel nobody could see and the
// desktop looked frozen. Closing is the only lever that leaves no such state
// behind.

/// Whether `process` is one of the programs that draw the shell's own UI. The
/// class rule narrows this further; diagnostics print everything under these
/// names so a rule that does not match is visible as such.
fn is_host_process(process: &str) -> bool {
    process.eq_ignore_ascii_case(START_HOST)
        || process.eq_ignore_ascii_case(SEARCH_HOST)
        || process.eq_ignore_ascii_case(SHELL_HOST)
}

/// Every shell surface on screen right now, as `process/class`. Windows under
/// a host program are listed whether or not they match the rule — the point is
/// to see what was there, not what was accepted.
///
/// Diagnostics only: the dismissal reports "nothing found", and the only way to
/// tell a menu that never opened from a rule that does not match is to print
/// what was actually on screen.
#[must_use]
pub fn on_screen() -> Vec<String> {
    struct Seen {
        names: Vec<String>,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `Seen` the caller keeps alive for the whole
        // synchronous enumeration, and every call only reads the window.
        unsafe {
            let seen = &mut *(data.0 as *mut Seen);
            let Some(path) = process_path(hwnd) else {
                return true.into();
            };
            let process = file_name(&path);
            if !is_host_process(process) {
                return true.into();
            }
            let class = class_name(hwnd).unwrap_or_default();
            let accepted = if is_surface(process, &class) { "" } else { " (no)" };
            // Hidden ones are listed too: the search panel is created that way
            // a moment after the tap, and "nothing was on screen" has to be
            // tellable from "the window was there but invisible".
            let hidden = if IsWindowVisible(hwnd).as_bool() {
                ""
            } else {
                " (oculta)"
            };
            seen.names.push(format!("{process}/{class}{accepted}{hidden}"));
            true.into()
        }
    }

    let mut seen = Seen { names: Vec::new() };
    // SAFETY: The callback runs on this thread and `seen` outlives the call.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut seen as isize));
    }
    seen.names
}

/// Asks the surface to close. `true` when one was on screen, which says
/// nothing about whether it honoured the request yet.
pub fn dismiss() -> bool {
    apply(&|hwnd| {
        // SAFETY: Posts a close request by value. The message carries no
        // pointer into this process, so nothing can outlive the call.
        unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
    })
}

/// Whether a window of `process` counts even while it is hidden.
///
/// The search panel is created invisible a moment after the tap and only comes
/// on screen later, and the panel that does come up is that same window. Start
/// is the other way round — it is created when it opens — so only the search
/// host is acted on while hidden.
fn counts_hidden(process: &str) -> bool {
    process.eq_ignore_ascii_case(SEARCH_HOST)
}

/// Runs `act` on every shell surface, visible or not though only the search
/// host is allowed to be hidden, and reports whether there was one.
fn apply(act: &dyn Fn(HWND) -> bool) -> bool {
    struct Found<'a> {
        act: &'a dyn Fn(HWND) -> bool,
        acted: bool,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `Found` the caller keeps alive for the whole
        // synchronous enumeration, and every call only reads the window.
        unsafe {
            let found = &mut *(data.0 as *mut Found);
            let Some(path) = process_path(hwnd) else {
                return true.into();
            };
            let process = file_name(&path);
            if !is_host_process(process) {
                return true.into();
            }
            let visible = IsWindowVisible(hwnd).as_bool();
            if !visible && !counts_hidden(process) {
                return true.into();
            }
            let class = class_name(hwnd).unwrap_or_default();
            if !is_surface(process, &class) {
                return true.into();
            }
            found.acted |= (found.act)(hwnd);
            true.into()
        }
    }

    let mut found = Found { act, acted: false };
    // SAFETY: The callback runs on this thread and `found` outlives the call.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut found as isize));
    }
    found.acted
}

/* ------------------------------------------------------- the show watch */

// Closing the panel after the fact is a race the shell always wins by a frame
// or two: it appears, the poll notices 20–60 ms later, and the user has seen a
// menu flash. The watch below closes it from the event that says "a window was
// shown", which arrives before the first paint — the closest thing to the menu
// never appearing that is available while the shell is the one handling the
// Win key.

/// Where a show event is delivered. Installed once, on the thread that owns the
/// message loop; the callback runs there.
static WATCH: AtomicU32 = AtomicU32::new(0);
/// Until when shows are answered, in `GetTickCount64` milliseconds.
static WATCH_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Closes posted by the watch, so a shell that insists cannot spin forever.
static WATCH_COUNT: AtomicU32 = AtomicU32::new(0);
/// Shows the watch answered, for the caller's log.
static WATCH_CLOSED: AtomicU32 = AtomicU32::new(0);
/// Shows of a host program the watch saw at all while armed — whether or not
/// the window was one of the surfaces. Zero here on a key press means the hook
/// is not reaching this thread; a number means it is, and the rule is what
/// decides the rest.
static WATCH_SEEN: AtomicU32 = AtomicU32::new(0);

/// Shows answered before the watch gives up and leaves the rest to the poll.
const WATCH_BUDGET: u32 = 24;

fn now_ms() -> u64 {
    // SAFETY: No arguments, no state, monotonic by definition.
    unsafe { GetTickCount64() }
}

/// Starts watching, and keeps watching for `ms`.
///
/// Called on the key press and refreshed while the board is up, so the panel
/// the shell shows *after* the board closes — the second pop, measured at
/// +70 ms — is answered as well.
pub fn watch_for(ms: u64) {
    WATCH_UNTIL.store(now_ms() + ms, Ordering::Release);
    if WATCH.swap(1, Ordering::AcqRel) == 0 {
        WATCH_COUNT.store(0, Ordering::Release);
        // SAFETY: A process-wide hook with no module handle and a callback
        // that outlives it. `WINEVENT_OUTOFCONTEXT` needs this thread's
        // message loop, which is where the call is made from.
        let _ = unsafe {
            SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_SHOW,
                None,
                Some(on_show),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // `CHILDID_SELF` is 0: the window itself, not one of its children.
    if event != EVENT_OBJECT_SHOW || id_object != OBJID_WINDOW.0 || id_child != 0 {
        return;
    }
    if now_ms() > WATCH_UNTIL.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: Read-only queries on the window the event named.
    if !is_shell_surface(hwnd) {
        // Still worth counting when the program is one of the hosts: a zero
        // count is the difference between "the hook never fired" and "the rule
        // said no".
        if process_path(hwnd)
            .is_some_and(|path| is_host_process(file_name(&path)))
        {
            WATCH_SEEN.fetch_add(1, Ordering::AcqRel);
        }
        return;
    }
    WATCH_SEEN.fetch_add(1, Ordering::AcqRel);
    if WATCH_COUNT.fetch_add(1, Ordering::AcqRel) >= WATCH_BUDGET {
        return;
    }
    // SAFETY: Posts a close request by value; nothing is borrowed.
    if unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok() {
        WATCH_CLOSED.fetch_add(1, Ordering::AcqRel);
    }
}

/// How many shows the watch answered since the last call.
pub fn take_closes() -> u32 {
    WATCH_CLOSED.swap(0, Ordering::AcqRel)
}

/// Shows seen and closes posted by the watch since the last call.
pub fn take_stats() -> (u32, u32) {
    (
        WATCH_SEEN.swap(0, Ordering::AcqRel),
        WATCH_CLOSED.swap(0, Ordering::AcqRel),
    )
}

#[cfg(test)]
mod tests {
    use super::{counts_hidden, file_name, is_surface};

    #[test]
    fn a_win_tap_leaves_these_surfaces_behind() {
        // Both Start hosts, whatever the window class.
        assert!(is_surface("StartMenuExperienceHost.exe", "Windows.UI.Core.CoreWindow"));
        assert!(is_surface(
            "ShellAppRuntime.exe",
            "XamlExplorerHostIslandWindow"
        ));
        assert!(is_surface("SearchHost.exe", "Windows.UI.Core.CoreWindow"));
    }

    #[test]
    fn the_rest_of_the_shell_is_left_alone() {
        // The same program owns the desktop: closing this would take the
        // wallpaper with it.
        assert!(!is_surface("ShellAppRuntime.exe", "Progman"));
        assert!(!is_surface("ShellAppRuntime.exe", "WorkerW"));
        assert!(!is_surface(
            "ShellAppRuntime.exe",
            "DummyDWMListenerWindow"
        ));
        assert!(!is_surface("explorer.exe", "Progman"));
        // A shared shell host carries the volume flyout.
        assert!(!is_surface(
            "ShellExperienceHost.exe",
            "Windows.UI.Core.CoreWindow"
        ));
        assert!(!is_surface("notepad.exe", "Windows.UI.Core.CoreWindow"));
    }

    #[test]
    fn only_the_search_panel_counts_while_hidden() {
        // It is created invisible a moment after the tap and shown later; the
        // window that shows is that same one.
        assert!(counts_hidden("SearchHost.exe"));
        assert!(!counts_hidden("StartMenuExperienceHost.exe"));
        assert!(!counts_hidden("ShellAppRuntime.exe"));
    }

    #[test]
    fn the_name_comes_from_the_path() {
        assert_eq!(
            file_name(r"C:\Windows\SystemApps\X\ShellAppRuntime.exe"),
            "ShellAppRuntime.exe"
        );
        assert_eq!(file_name("ShellAppRuntime.exe"), "ShellAppRuntime.exe");
    }
}
