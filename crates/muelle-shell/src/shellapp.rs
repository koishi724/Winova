//! The immersive shell runtime.
//!
//! UWP file activation — and everything built on it: Settings, Photos, the
//! media player, the touch keyboard — is answered by a COM server that Windows
//! ships in `ShellAppRuntime.exe`. While Explorer runs, the shipped shell starts
//! that process on demand. With our own shell nothing does, and
//! `ActivateForFile` does not even fail cleanly: it blocks for twenty seconds
//! and only then answers `0x80040900` (`ERROR_SHELL_NOT_RUNNING`).
//!
//! Starting it is the whole difference. Measured here (build 26300, Explorer
//! stopped): without the runtime, opening an `.mp4` hangs past twenty seconds
//! and Settings cannot activate; with it, the same file opens in 0.4 s and
//! Settings paints its home page normally. Same binary, same permissions.
//!
//! This is not Shell Launcher: no Enterprise licence, no product policy, no
//! registry. `ShellAppRuntime.exe` is the process the Microsoft shell itself
//! uses since the immersive shell was moved out of Explorer, so a third-party
//! shell is allowed to run it too.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use windows::{
    core::{PCWSTR, w},
    Win32::{
        Foundation::CloseHandle,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                CreateProcessW, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
                PROCESS_TERMINATE, STARTUPINFOW, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
    },
};

use crate::shell_startup::{explorer_running, process_running};

/// The image Windows ships for this job.
const IMAGE: &str = "ShellAppRuntime.exe";

/// Where that image lives.
#[must_use]
pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32")
        .join(IMAGE)
}

/// `true` while the runtime is running.
#[must_use]
pub fn running() -> bool {
    process_running(IMAGE)
}

/// The process that owns the `Progman` window right now.
fn progman_owner() -> Option<u32> {
    // SAFETY: read-only lookup and pid query; the window is left untouched.
    unsafe {
        let window = FindWindowW(w!("Progman"), PCWSTR::null()).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// Every process running this image.
fn pids() -> Vec<u32> {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = Vec::new();
    // SAFETY: `entry` has its size set and lives through the enumeration.
    unsafe {
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name = &entry.szExeFile;
                let len = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
                if String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case(IMAGE) {
                    found.push(entry.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// Whether the runtime owns the desktop.
///
/// It only can when it was started while no desktop had an owner: it then
/// creates a `Progman` of its own (measured 2026-11-30). That window has no
/// `WorkerW` child, so the wallpaper host and the desktop drop target cannot
/// exist while it holds the class.
#[must_use]
pub fn owns_desktop() -> bool {
    progman_owner().is_some_and(|owner| pids().contains(&owner))
}

/// Takes the desktop class back from the runtime.
///
/// Only the process holding `Progman` is ended, and only after `owns_desktop`
/// said it was ours to end. Callers create their host afterwards and then call
/// [`ensure_running`] again: with a `Progman` already on screen the runtime
/// leaves it alone, which is the whole reason this dance is worth it.
///
/// Returns whether the class is free afterwards.
pub fn yield_desktop() -> bool {
    let Some(owner) = progman_owner() else {
        return true;
    };
    if !pids().contains(&owner) {
        return false;
    }
    // SAFETY: the handle is closed on both paths. Ending this process is the
    // point: it is the one that took the desktop class from us.
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, owner) {
            let _ = TerminateProcess(process, 1);
            let _ = CloseHandle(process);
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while progman_owner().is_some() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    true
}

/// Starts the runtime unless it is already there.
///
/// Callers ask before activating a package: the alternative is discovering the
/// problem by waiting twenty seconds for an activation that cannot succeed.
pub fn ensure_running() -> Result<()> {
    if running() {
        return Ok(());
    }
    wait_for_desktop();
    let exe = path();
    if !exe.exists() {
        bail!("este Windows no trae {}", exe.display());
    }
    let image: Vec<u16> = exe
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: the image name is NUL-terminated and outlives the call; every
    // out-parameter points at a local, and both handles are closed below.
    unsafe {
        CreateProcessW(
            PCWSTR(image.as_ptr()),
            None,
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &startup,
            &mut info,
        )
        .with_context(|| format!("no se pudo iniciar {IMAGE}"))?;
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
    }
    Ok(())
}

/// Ends the runtime when it holds the desktop class.
///
/// Called when Winova steps aside (a clean quit, a shell restore). Between our
/// `Progman` going away and Explorer creating its own there is a window in
/// which the runtime — still running — creates a `Progman` of its own; measured
/// within a second of a `--quit`. Explorer then finds the class taken and never
/// builds a desktop, which is the half-alive shell seen on 2026-11-30. Ending
/// it here closes that window; Explorer starts it again on demand for the next
/// packaged app, exactly as it does after a reboot.
pub fn release_desktop() {
    if owns_desktop() {
        let _ = yield_desktop();
    }
}

/// Starts the runtime only when Explorer is gone.
///
/// With Explorer running the shipped shell owns that process, and starting a
/// second copy would be us fixing a machine that is not broken. With Explorer
/// gone, whoever opens a packaged app next needs it, so it goes up now.
pub fn ready_without_explorer() {
    if explorer_running() {
        return;
    }
    if let Err(error) = ensure_running() {
        eprintln!("winova: {error:#}");
    }
}

/// How long a launch waits for the desktop to get an owner.
const DESKTOP_WAIT: std::time::Duration = std::time::Duration::from_millis(800);

/// Waits, briefly, for an owned desktop before the runtime is started.
///
/// The runtime creates a `Progman` with no `WorkerW` child when none exists
/// (measured 2026-11-30: it held the class 1.2 s after launch and kept it), and
/// from then on the wallpaper host can never be created. Right after logon the
/// dock builds its own host within a frame or two, so waiting is enough. If
/// nothing appears the runtime is started anyway: an unowned desktop is not
/// something a file launch can repair, and refusing to open the file would be
/// worse than a desktop without wallpaper.
fn wait_for_desktop() {
    let deadline = std::time::Instant::now() + DESKTOP_WAIT;
    while !crate::desktop_host::progman_present() {
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}
