//! Starting Winova when the user signs in, with the `Run` registry key: what
//! most desktop apps use, and what security software expects from them.
//!
//! Versions 0.1.7 and 0.1.8 used a logon scheduled task instead, created by
//! running `schtasks.exe` hidden. That looks like a trojan setting itself up
//! to persist, and some antivirus programs deleted Winova for it. Those tasks
//! are moved back to `Run` once (`migrate_legacy`), deleting the task through
//! the Task Scheduler API rather than another hidden process.
//!
//! Whether autostart is on is also written to `HKCU\Software\Winova`, so the
//! watchdog knows it instantly while Windows shuts down.

use std::env;

use windows::{
    Win32::{
        Foundation::WIN32_ERROR,
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
            RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
            RegGetValueW, RegOpenKeyExW, RegSetValueExW,
        },
    },
    core::{PCWSTR, w},
};

const RUN_VALUE: PCWSTR = w!("Winova");
/// Separate value for the login-shell watchdog. It only exists while Winova
/// owns the shell, so a machine that never enabled P3 has no extra entry.
const GUARD_VALUE: PCWSTR = w!("WinovaGuard");
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const MUELLE_KEY: PCWSTR = w!(r"Software\Winova");
const MARKER_VALUE: PCWSTR = w!("Autostart");

/// Starts `exe` at every sign-in, or stops doing so (`None`).
pub fn set(exe: Option<&str>) -> windows::core::Result<()> {
    match exe {
        Some(exe) => set_run_value(exe)?,
        None => {
            delete_run_value()?;
            // A task left by 0.1.7 or 0.1.8 must not keep starting Winova.
            delete_legacy_task();
        }
    }
    set_marker(exe.is_some())
}

/// `true` if Winova is set to start when the user signs in. Reads only the
/// registry, so it is instant and works while Windows shuts down.
#[must_use]
pub fn is_enabled() -> bool {
    marker() || run_value_exists()
}

/// Registers the login-shell watchdog, `winova.exe --guard-shell`, to start at
/// sign-in (`Some(exe)`), or removes it (`None`).
///
/// This is the black-screen bail-out: when Winova is the login shell and the
/// dock never manages to create its window, nothing else would ever run. The
/// watchdog lives in a `Run` value rather than the shell so it starts even
/// then, and takes itself out of the way once the dock is up.
pub fn set_shell_guard(exe: Option<&str>) -> windows::core::Result<()> {
    with_run_key(|key| match exe {
        Some(exe) => write_value(key, GUARD_VALUE, &format!("\"{exe}\" --guard-shell")),
        None => delete_value(key, GUARD_VALUE),
    })
}

/// `true` when the login-shell watchdog is registered.
#[must_use]
pub fn shell_guard_enabled() -> bool {
    // SAFETY: Only asks whether the value exists; no buffers are passed.
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, GUARD_VALUE, RRF_RT_REG_SZ, None, None, None)
            .is_ok()
    }
}

/// Moves the logon task of Winova 0.1.7 and 0.1.8 back to the `Run` key:
/// autostart is on (the marker) but there is no `Run` value. Updates keep
/// the user's choice and never re-register it, so the dock does it once.
pub fn migrate_legacy() {
    if !marker() || run_value_exists() {
        return;
    }
    let Ok(exe) = env::current_exe() else {
        return;
    };
    if set_run_value(&exe.to_string_lossy()).is_ok() {
        delete_legacy_task();
    }
}

/// Removes the logon task older versions created, through the Task
/// Scheduler's own API. Fails harmlessly if there is none.
fn delete_legacy_task() {
    use windows::{
        Win32::System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            TaskScheduler::{ITaskService, TaskScheduler},
            Variant::VARIANT,
        },
        core::BSTR,
    };
    // One task per user, since task names are shared by the whole PC.
    let name = format!("Winova ({})", env::var("USERNAME").unwrap_or_default());
    // SAFETY: COM is initialized for this call and released after; the
    // service and folder are released before.
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let deleted = (|| -> windows::core::Result<()> {
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            service.Connect(&none, &none, &none, &none)?;
            service
                .GetFolder(&BSTR::from("\\"))?
                .DeleteTask(&BSTR::from(name), 0)
        })();
        let _ = deleted;
        if initialized {
            CoUninitialize();
        }
    }
}

fn marker() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` describe a valid 4-byte buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            MUELLE_KEY,
            MARKER_VALUE,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && value != 0
}

fn set_marker(on: bool) -> windows::core::Result<()> {
    let mut key = HKEY::default();
    let value = u32::from(on).to_le_bytes();
    // SAFETY: The key is closed before returning; `value` lives through the call.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            MUELLE_KEY,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let result = RegSetValueExW(key, MARKER_VALUE, None, REG_DWORD, Some(&value));
        let _ = RegCloseKey(key);
        result.ok()
    }
}

fn run_value_exists() -> bool {
    // SAFETY: Only asks whether the value exists; no buffers are passed.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}

fn set_run_value(exe: &str) -> windows::core::Result<()> {
    with_run_key(|key| write_value(key, RUN_VALUE, &format!("\"{exe}\"")))
}

fn write_value(key: HKEY, name: PCWSTR, command: &str) -> WIN32_ERROR {
    let wide: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` lives through the call.
    unsafe {
        let bytes = std::slice::from_raw_parts(wide.as_ptr().cast(), wide.len() * 2);
        RegSetValueExW(key, name, None, REG_SZ, Some(bytes))
    }
}

fn delete_run_value() -> windows::core::Result<()> {
    with_run_key(|key| delete_value(key, RUN_VALUE))
}

fn delete_value(key: HKEY, name: PCWSTR) -> WIN32_ERROR {
    // SAFETY: Deletes a value of the open key.
    match unsafe { RegDeleteValueW(key, name) } {
        // Removing a value that does not exist is not an error.
        WIN32_ERROR(2) => WIN32_ERROR(0),
        other => other,
    }
}

fn with_run_key(action: impl FnOnce(HKEY) -> WIN32_ERROR) -> windows::core::Result<()> {
    let mut key = HKEY::default();
    // SAFETY: The key is closed before returning.
    unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key).ok()?;
        let result = action(key);
        let _ = RegCloseKey(key);
        result.ok()
    }
}
