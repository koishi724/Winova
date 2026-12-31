//! Watchdog process: a minimal second `muelle.exe` that waits for the dock to
//! exit (normally, after a failure, or via End Task) and then restores the
//! Windows taskbar.

use std::{
    env,
    os::windows::process::CommandExt,
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use muelle_shell::{
    boot_guard,
    dock_link::DOCK_WINDOW_CLASS,
    file_assoc, power, shadow, shell_startup,
    system::set_window_transitions,
    taskbar,
    tracker::WindowTracker,
};
use windows::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
    },
    System::Threading::{
        CreateMutexW, INFINITE, OpenMutexW, OpenProcess, PROCESS_SYNCHRONIZE, SYNCHRONIZATION_ACCESS_RIGHTS,
        WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT,
        SendMessageTimeoutW, WM_NULL,
    },
};
use windows::core::w;

pub const FLAG: &str = "--guard";
/// Login-shell watchdog, started from the `Run` key while Winova owns the
/// shell. It needs no pid: it only asks "did the dock ever show up?".
pub const SHELL_FLAG: &str = "--guard-shell";

/// Starts without a console in its own process group so Ctrl+C in the dock's
/// terminal does not also terminate the watchdog.
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const HEALTH_INTERVAL_MS: u32 = 5_000;
const PING_TIMEOUT_MS: u32 = 250;
const MISSES_BEFORE_RESTORE: u8 = 4;
/// How long the dock gets to put its window on screen after login.
///
/// With Winova as the login shell a dock that starts and then hangs before
/// creating its UI leaves a black screen and no way to launch anything. After
/// this grace period the guard gives the shell back to Explorer.
const SHELL_GRACE: Duration = Duration::from_secs(15);
/// How long the shell bail-out waits when no `winova.exe` exists at all.
/// Nothing is loading, so the `Shell` value itself is broken.
const SHELL_MISSING_WAIT: Duration = Duration::from_secs(20);
/// Same, while `winova.exe` does exist: a cold first start is allowed to take
/// longer, but not forever, or a dock that hangs before creating its window
/// would own a blank screen with nothing left to click.
const SHELL_LOADING_WAIT: Duration = Duration::from_secs(90);
const SHELL_POLL: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Health {
    missed: u8,
    restored: bool,
}

impl Health {
    fn observe(&mut self, responsive: bool) -> bool {
        if responsive {
            self.missed = 0;
            self.restored = false;
            return false;
        }
        self.missed = self.missed.saturating_add(1);
        if self.missed >= MISSES_BEFORE_RESTORE && !self.restored {
            self.restored = true;
            return true;
        }
        false
    }
}

pub fn spawn() -> Result<()> {
    let exe = env::current_exe().context("no se pudo localizar muelle.exe")?;
    Command::new(exe)
        .args([FLAG, &std::process::id().to_string()])
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .context("no se pudo lanzar el proceso guardián")?;
    Ok(())
}

/// Starts the resident watcher, detached from the dock that is starting it.
///
/// It has to be spawned by the dock it watches, because nothing else knows the
/// dock is supposed to be up. Only one may exist per session — a second copy
/// exits on the named mutex instead of racing the first, which is also what
/// keeps the `Run` key entry and this spawn from becoming two watchers.
pub fn spawn_shell_guard() -> Result<()> {
    let exe = env::current_exe().context("no se pudo localizar muelle.exe")?;
    Command::new(exe)
        .arg(SHELL_FLAG)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .context("no se pudo lanzar el vigilante del shell")?;
    Ok(())
}

/// Watchdog body: restores the taskbar after exit or a sustained UI hang.
pub fn run(pid: u32) -> Result<()> {
    // The watchdog may wait for weeks, so it should not compete for CPU or memory.
    power::run_as_background_process();
    // A fast startup failure can end the dock before this child opens it.
    // The taskbar still needs to be restored in that case.
    let process = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(process) => process,
        Err(error) => {
            eprintln!("muelle: el guardián no pudo abrir el dock: {error}");
            cleanup_after_dock();
            return Ok(());
        }
    };
    let mut health = Health::default();
    let started = Instant::now();
    let mut grace_used = false;
    loop {
        // SAFETY: `process` is a live synchronization handle owned by this guard.
        let wait = unsafe { WaitForSingleObject(process, HEALTH_INTERVAL_MS) };
        if wait == WAIT_OBJECT_0 {
            break;
        }
        if wait != WAIT_TIMEOUT {
            eprintln!("muelle: el guardián no pudo esperar al dock: {wait:?}");
            break;
        }
        // Shadow mode: end Explorer the moment something starts it, and write
        // down who did and with what arguments, which is the only way to learn
        // what still needs it. The command line is the part that decides how
        // the offender is to be served: a plain path is an open, `/select,` is
        // a reveal, and no arguments at all is the logon path.
        if shadow::enabled() {
            for offender in shell_startup::processes_named("explorer.exe") {
                let chain = if offender.ancestors.is_empty() {
                    format!("{:?}", offender.parent_name)
                } else {
                    format!("{:?}", offender.ancestors.join(" <- "))
                };
                let command = offender
                    .command
                    .as_deref()
                    .map_or_else(|| "unavailable".to_owned(), |line| format!("{line:?}"));
                let line = format!(
                    "{} pid={} parent={} chain={} cmd={}",
                    shadow::timestamp(),
                    offender.pid,
                    offender.parent_pid,
                    chain,
                    command
                );
                shadow::note_offender(&line);
                let ended = shadow::terminate(offender.pid);
                eprintln!(
                    "muelle: explorador iniciado por {}; terminado={ended}; {command}",
                    offender.parent_name
                );
            }
        }
        // Login-shell bail-out: if the UI never appeared, hand the shell back
        // instead of leaving a screen with nothing on it.
        if !grace_used && started.elapsed() >= SHELL_GRACE {
            grace_used = true;
            // SAFETY: Read-only lookup by class name.
            if unsafe { FindWindowW(DOCK_WINDOW_CLASS, None) }.is_err() {
                eprintln!(
                    "muelle: sin interfaz tras {:?}; se devuelve el shell",
                    SHELL_GRACE
                );
                restore_shell(true, false);
            }
        }
        if health.observe(ui_responds(pid)) {
            eprintln!("muelle: la interfaz dejó de responder; se restaura la barra de Windows");
            // Keep monitoring this process. An unrelated hung app must not
            // hold the guard in window enumeration while it repairs the shell.
            taskbar::give_back_on_exit();
        }
    }
    // SAFETY: The process handle is no longer used after this point.
    unsafe {
        let _ = CloseHandle(process);
    }
    cleanup_after_dock();
    Ok(())
}

/// Undoes what the dock left on screen, and nothing more.
///
/// Whether the desktop goes back to Explorer or the dock gets restarted is the
/// resident watcher's call — it is the process that outlives the dock. This one
/// is the dock's own child, so it only tidies up: restoring the taskbar here
/// would hand the shell back a moment before the watcher restarts into it.
fn cleanup_after_dock() {
    // If the dock had hidden Explorer's desktop icons for its own layer, put
    // them back so a crash never leaves an icon-less desktop.
    muelle_shell::explorer_icons::show();
    // The dock turns off window transitions while it runs (genie effect); if it
    // died without restoring them, do it here.
    for window in WindowTracker::default().list() {
        set_window_transitions(window.hwnd, true);
    }
}

/// Resident watcher: keeps a shell on screen for the whole session.
///
/// Started from the `Run` key (so it comes up even when the `Shell` value is
/// broken) and also by every dock start, which is why it takes a named mutex —
/// one watcher per session, no matter how many things try to launch it.
///
/// Its rule is the project's rule: **restart Winova first, fall back to Explorer
/// only when Winova cannot stay up.** A dock that vanishes is restarted; a dock
/// that cannot survive `boot_guard::LIMIT` starts in a row is not going to, and
/// only then does the desktop go back to Explorer.
///
/// While a dock is alive this waits on its process handle, which costs nothing.
/// Polling runs only while there is no dock to wait on.
pub fn run_shell_guard() -> Result<()> {
    // A window-less watcher must not compete with the desktop for CPU.
    power::run_as_background_process();
    // SAFETY: the static name is valid and the handle lives until exit.
    let _single = unsafe { CreateMutexW(None, false, w!("Local\\Winova.GuardShell"))? };
    // SAFETY: reads this thread's last error immediately after the call.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }
    let exe = env::current_exe()?;
    let dry_run = env::var_os("WINOVA_SHELL_GUARD_DRY_RUN").is_some();
    let taken_over = shell_startup::is_ours(&shell_startup::quote(&exe.to_string_lossy()));
    let mut started = Instant::now();
    // A shell that failed to come up three times in a row is not slow, it is
    // broken. Waiting again only extends a black screen.
    if taken_over && boot_guard::should_bail_out() {
        eprintln!(
            "muelle: {} arranques fallidos seguidos; se devuelve el shell sin esperar",
            boot_guard::LIMIT
        );
        restore_shell(!dry_run, false);
        if !dry_run {
            boot_guard::note_healthy();
        }
        return Ok(());
    }
    // Whether a window was ever reached. A dock that never showed one is still
    // starting up or never will; a dock that did and then disappeared crashed,
    // and that is a different decision. Kept across restarts: the second crash
    // gets the same treatment as the first, not a fresh ninety-second grace.
    let mut dock_ever_ran = false;
    loop {
        if let Some(pid) = window_pid() {
            if let Ok(process) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
                dock_ever_ran = true;
                // SAFETY: live handle owned by this branch; the wait costs nothing.
                unsafe { WaitForSingleObject(process, INFINITE) };
                // SAFETY: closed once, never used again.
                unsafe {
                    let _ = CloseHandle(process);
                }
                crate::trace::trace!("guard-shell: dock pid={pid} exited");
                // Give the OS a moment to release `Local\Winova.Dock` so the
                // restarted dock does not collide with the exiting process.
                wait_dock_mutex_released();
                if !after_dock_gone(taken_over, dry_run, &exe)? {
                    return Ok(());
                }
                started = Instant::now();
                continue;
            }
        }
        // Check the main dock's mutex rather than `process_running("winova.exe")`
        // — this watcher itself is named `winova.exe`, so process-name probing
        // always returned `true` and never restarted a vanished dock.
        let loading = dock_mutex_held();
        if dock_ever_ran && !loading {
            crate::trace::trace!("guard-shell: dock mutex gone after running");
            if !after_dock_gone(taken_over, dry_run, &exe)? {
                return Ok(());
            }
            started = Instant::now();
            continue;
        }
        if bail_out(started.elapsed(), loading) == BailOut::Restore {
            eprintln!(
                "muelle: el dock no apareció en {:?} (cargando={loading}); se devuelve el shell",
                started.elapsed()
            );
            restore_shell(!dry_run, false);
            return Ok(());
        }
        std::thread::sleep(SHELL_POLL);
    }
}

/// `true` while the main dock process holds `Local\Winova.Dock`.
/// Unlike `process_running("winova.exe")`, this ignores `--guard` and
/// `--guard-shell` processes that share the executable name.
fn dock_mutex_held() -> bool {
    // SAFETY: Read-only probe of the named mutex; closed immediately when opened.
    unsafe {
        match OpenMutexW(
            SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), // SYNCHRONIZE
            false,
            w!("Local\\Winova.Dock"),
        ) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

fn wait_dock_mutex_released() {
    let deadline = Instant::now() + Duration::from_millis(1_000);
    while dock_mutex_held() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Decides what a vanished dock means. `true` keeps the watcher running (the
/// dock was restarted); `false` means this watcher is done.
fn after_dock_gone(taken_over: bool, dry_run: bool, exe: &std::path::Path) -> Result<bool> {
    if boot_guard::take_quit() {
        crate::trace::trace!("guard-shell: intentional quit; staying down");
        // The user explicitly asked to exit Winova: never restart it. If
        // Explorer can be brought back (IFEO not armed), hand the desktop back;
        // if IFEO is armed and requires elevation, simply stay down as requested.
        if !dry_run && (taken_over || !shell_startup::explorer_running()) {
            restore_desktop(false, true);
        }
        return Ok(false);
    }
    if boot_guard::should_bail_out() {
        // `boot_guard::LIMIT` starts in a row that never lasted. Restarting
        // again would just delay a black screen, so this is where the fallback
        // stops being a last resort and becomes the answer.
        eprintln!(
            "muelle: el dock se cayó {} veces seguidas; se devuelve el shell",
            boot_guard::LIMIT
        );
        if taken_over {
            restore_desktop(!dry_run, false);
        }
        if !dry_run {
            boot_guard::note_healthy();
        }
        return Ok(false);
    }
    // Everything else is a crash: bring Winova back instead of handing the
    // desktop away. Falling back is the last resort, not the first one.
    eprintln!("muelle: el dock terminó sin pedirlo; se reinicia");
    crate::trace::trace!("guard-shell: restarting dock {}", exe.display());
    if let Err(error) = restart_dock(exe) {
        eprintln!("muelle: no se pudo reiniciar el dock: {error:#}");
        if taken_over {
            restore_desktop(!dry_run, false);
        }
        return Ok(false);
    }
    Ok(true)
}

/// Starts the dock again, detached, and lets it come up on its own.
fn restart_dock(exe: &std::path::Path) -> Result<()> {
    Command::new(exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .context("no se pudo relanzar el dock")?;
    Ok(())
}

/// The process that owns the dock's window, if the window exists.
fn window_pid() -> Option<u32> {
    // SAFETY: read-only lookup by class name; the handle is only asked for its
    // owning process.
    unsafe {
        let window = FindWindowW(DOCK_WINDOW_CLASS, None).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// What the login-shell watchdog should do on a poll. Split out so the timing
/// rules can be tested without waiting 90 seconds or touching the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BailOut {
    Wait,
    Restore,
}

fn bail_out(elapsed: Duration, loading: bool) -> BailOut {
    let limit = if loading {
        SHELL_LOADING_WAIT
    } else {
        SHELL_MISSING_WAIT
    };
    if elapsed >= limit {
        BailOut::Restore
    } else {
        BailOut::Wait
    }
}

fn ui_responds(pid: u32) -> bool {
    // SAFETY: FindWindow returns an HWND owned by the dock's UI thread. WM_NULL
    // requires no marshalling and the timeout bounds an unresponsive peer.
    unsafe {
        let Ok(window) = FindWindowW(DOCK_WINDOW_CLASS, None) else {
            return false;
        };
        let mut owner = 0u32;
        GetWindowThreadProcessId(window, Some(&mut owner));
        if owner != pid {
            return false;
        }
        SendMessageTimeoutW(
            window,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            PING_TIMEOUT_MS,
            None,
        )
        .0 != 0
    }
}

fn should_restart_on_locked_hook(intentional_quit: bool) -> bool {
    !intentional_quit
}

fn restore_desktop(restore_registry: bool, intentional_quit: bool) {
    // If the dock exited cleanly, repeating its restoration is harmless.
    taskbar::give_back_on_exit();
    // P3 bail-out: only when Winova actually owns the login shell. On a normal
    // run there is no backup and this is a no-op.
    restore_shell(restore_registry, intentional_quit);
    // If the dock had hidden Explorer's desktop icons for its own layer, put
    // them back so a crash never leaves an icon-less desktop.
    muelle_shell::explorer_icons::show();
    // The dock turns off window transitions while it runs (genie effect); if
    // it died without restoring them, do it here.
    for window in WindowTracker::default().list() {
        set_window_transitions(window.hwnd, true);
    }
}

/// How long the recovery keeps retrying before giving up.
///
/// One `spawn` is not a guarantee. Explorer can start and die again, and a
/// single attempt that loses that race leaves the user on a black screen with
/// nothing running that would notice. The guard is already the last line of
/// defence, so it stays for a while and keeps checking instead of firing once
/// and walking away.
const RECOVERY_WINDOW: Duration = Duration::from_secs(30);
const RECOVERY_STEP: Duration = Duration::from_secs(2);

/// Puts `explorer.exe` back as the login shell and starts it, so a crash
/// leaves a usable desktop instead of a black screen.
///
/// The two halves are deliberately independent. Writing the registry value is
/// only ours to do when the value is ours, but *having a shell on screen* is a
/// separate question: a desktop with no `explorer.exe` is black no matter who
/// the `Shell` value points at. Tying the launch to `is_ours` left the one
/// case that matters — Winova running beside Explorer, then both gone — with
/// nothing to click and no process willing to start Explorer.
fn restore_shell(restore_registry: bool, intentional_quit: bool) {
    let ours = restore_registry
        && std::env::current_exe().is_ok_and(|exe| {
            shell_startup::is_ours(&shell_startup::quote(&exe.to_string_lossy()))
        });
    if ours {
        match shell_startup::restore() {
            Ok(_) => {}
            Err(error) => eprintln!("muelle: no se pudo restaurar el shell: {error}"),
        }
    }
    // Taking the desktop back has to start with the hook. While it is armed
    // `explorer.exe` is a name that no longer means Explorer: the kernel starts
    // the file manager instead, which would hand the request straight back to
    // us and keep the screen empty.
    let mut hook_gone = !hook_armed();
    if !hook_gone {
        match file_assoc::restore_ifeo() {
            Ok(true) => eprintln!("muelle: gancho de explorer retirado para devolver el shell"),
            // `false` means no record of the original value, so nothing was
            // written and the hook is still armed.
            Ok(false) => eprintln!("muelle: no hay copia del gancho original"),
            Err(error) => eprintln!("muelle: no se pudo retirar el gancho de explorer: {error}"),
        }
        hook_gone = !hook_armed();
    }
    if !hook_gone {
        if !should_restart_on_locked_hook(intentional_quit) {
            crate::trace::trace!(
                "guard-shell: intentional quit with IFEO armed; staying down without restarting"
            );
            return;
        }
        // Removing the hook needs administrator rights. Without them
        // `explorer.exe` cannot become Explorer no matter how often it is
        // started, so the thirty-second retry below could only stretch the
        // black screen. A dock that starts is a desktop; go straight there.
        eprintln!("muelle: el gancho sigue armado y no se puede retirar; se reinicia Winova");
        if let Ok(exe) = env::current_exe() {
            let _ = restart_dock(&exe);
        }
        return;
    }
    // Shadow mode exists to prove Explorer is not needed. Restoring the shell is
    // the emergency exit — the user asked for Explorer back — so the killer must
    // stand down, or it ends the Explorer this function is about to start and
    // the recovery walks itself into the black screen it was avoiding.
    if shadow::enabled() {
        match shadow::set(false) {
            Ok(()) => eprintln!("muelle: modo sombra desactivado para devolver el escritorio"),
            Err(error) => eprintln!("muelle: no se pudo desactivar el modo sombra: {error}"),
        }
    }
    let deadline = Instant::now() + RECOVERY_WINDOW;
    let mut launches = 0u8;
    // The immersive runtime creates a `Progman` of its own when the desktop is
    // unowned, and Explorer would then find the class taken. Ask it to let go
    // first; Explorer restarts it on demand.
    muelle_shell::shellapp::release_desktop();
    while !shell_startup::explorer_running() {
        if Instant::now() >= deadline {
            eprintln!(
                "muelle: Explorer no arrancó tras {launches} intento(s); se abandona la recuperación"
            );
            break;
        }
        launches = launches.saturating_add(1);
        // Starting Explorer is desktop recovery, not synthetic input.
        if let Err(error) = Command::new("explorer.exe").spawn() {
            eprintln!("muelle: no se pudo iniciar Explorer: {error}");
        }
        std::thread::sleep(RECOVERY_STEP);
    }
    if launches > 1 {
        eprintln!("muelle: Explorer necesitó {launches} intentos para arrancar");
    }
    if !shell_startup::explorer_running()
        && hook_armed()
        && should_restart_on_locked_hook(intentional_quit)
    {
        // Explorer never came up and the hook is still there: the machine has
        // no shell at all. Winova with a broken start is still a desktop with
        // icons and a dock, which beats a black screen.
        eprintln!("muelle: Explorer no arrancó con el gancho puesto; se reinicia Winova");
        if let Ok(exe) = env::current_exe() {
            let _ = restart_dock(&exe);
        }
    }
}

/// Whether `explorer.exe` is currently served by the file manager beside us.
///
/// Read, never written: the value lives in `HKLM` and can only be changed by an
/// elevated process.
fn hook_armed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("winova-fileman.exe")))
        .is_some_and(|fileman| file_assoc::ifeo_is_ours(&fileman.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::{
        BailOut, Health, SHELL_LOADING_WAIT, SHELL_MISSING_WAIT, bail_out,
        should_restart_on_locked_hook,
    };
    use std::time::Duration;

    #[test]
    fn intentional_quit_never_restarts_even_when_ifeo_is_armed() {
        assert!(!should_restart_on_locked_hook(true));
        assert!(should_restart_on_locked_hook(false));
    }

    #[test]
    fn a_missing_shell_is_restored_before_a_slow_one() {
        // No winova.exe at all: the Shell value is broken, do not wait long.
        assert_eq!(bail_out(Duration::from_secs(5), false), BailOut::Wait);
        assert_eq!(bail_out(SHELL_MISSING_WAIT, false), BailOut::Restore);
        // A slow start is still a start: same elapsed time, no restore.
        assert_eq!(bail_out(SHELL_MISSING_WAIT, true), BailOut::Wait);
        assert_eq!(
            bail_out(SHELL_LOADING_WAIT - Duration::from_secs(1), true),
            BailOut::Wait
        );
        assert_eq!(bail_out(SHELL_LOADING_WAIT, true), BailOut::Restore);
    }

    #[test]
    fn intermittent_delay_does_not_restore_the_taskbar() {
        let mut health = Health::default();
        for _ in 0..3 {
            assert!(!health.observe(false));
        }
        assert!(!health.observe(true));
        for _ in 0..3 {
            assert!(!health.observe(false));
        }
    }

    #[test]
    fn sustained_hang_restores_once_until_recovery() {
        let mut health = Health::default();
        for _ in 0..3 {
            assert!(!health.observe(false));
        }
        assert!(health.observe(false));
        assert!(!health.observe(false));
        assert!(!health.observe(true));
        for _ in 0..3 {
            assert!(!health.observe(false));
        }
        assert!(health.observe(false));
    }
}
