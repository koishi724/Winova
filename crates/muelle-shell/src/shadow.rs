//! Shadow mode: while Winova owns the desktop, Explorer may still be started by
//! something that does not know better — an installer, a control panel applet,
//! `explorer.exe /select`, a stale shortcut. This mode ends it immediately and
//! records who asked for it, so the list of offenders is data, not guesswork.
//!
//! Off unless switched on. The flag lives in the registry next to the other
//! Winova settings so a shadow run survives a crash and can be turned off from
//! a recovery prompt without starting the shell.

use std::{
    fs, io,
    path::PathBuf,
};

use windows::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, RegCloseKey,
        RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    },
};

use windows::core::PCWSTR;

const KEY: &str = r"Software\Winova";
const VALUE: &str = "Shadow";

/// Whether shadow mode is on.
#[must_use]
pub fn enabled() -> bool {
    read_dword(VALUE).is_some_and(|value| value != 0)
}

/// Turns shadow mode on or off.
pub fn set(on: bool) -> Result<(), String> {
    let wide: Vec<u16> = KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let name: Vec<u16> = VALUE.encode_utf16().chain(std::iter::once(0)).collect();
    let mut handle = HKEY::default();
    // SAFETY: both strings are NUL-terminated and outlive the call; the handle
    // is released below.
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide.as_ptr()),
            None,
            PCWSTR::null(),
            Default::default(),
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!("no se pudo abrir {KEY}: {status:?}"));
    }
    let data = u32::from(on).to_le_bytes();
    // SAFETY: the buffer is four bytes, which is what `REG_DWORD` means.
    let status = unsafe { RegSetValueExW(handle, PCWSTR(name.as_ptr()), None, REG_DWORD, Some(&data)) };
    // SAFETY: opened above, not used again.
    let _ = unsafe { RegCloseKey(handle) };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("no se pudo escribir {VALUE}: {status:?}"))
    }
}

/// Where the offenders are recorded.
///
/// One line per kill, append-only: `time pid parent_pid parent_name`, so a week
/// of shadow running answers "which programs start Explorer" with a histogram.
#[must_use]
pub fn log_path() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Winova")
        .join("shadow.log")
}

/// `YYYY-MM-DD HH:MM:SS`, local time, for the offender log.
#[must_use]
pub fn timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: no arguments; the returned struct is plain data.
    let now = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}

/// Appends one line to [`log_path`]. Never fails loudly: a full disk must not
/// stop the shell from ending Explorer.
pub fn note_offender(line: &str) {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Always terminated: the file is read back line by line, and an unterminated
    // first entry would swallow the next one.
    let text = format!("{line}\n");
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| io::Write::write_all(&mut file, text.as_bytes()));
}

fn read_dword(name: &str) -> Option<u32> {
    let key: Vec<u16> = KEY.encode_utf16().chain(std::iter::once(0)).collect();
    let value: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut handle = HKEY::default();
    // SAFETY: as above; a missing key yields an error and `None`.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let mut size = 4u32;
    let mut data = [0u8; 4];
    // SAFETY: the buffer holds exactly what a `REG_DWORD` needs.
    let status = unsafe {
        RegQueryValueExW(
            handle,
            PCWSTR(value.as_ptr()),
            None,
            None,
            Some(data.as_mut_ptr()),
            Some(&mut size),
        )
    };
    // SAFETY: opened above, not used again.
    let _ = unsafe { RegCloseKey(handle) };
    (status == ERROR_SUCCESS && size == 4).then(|| u32::from_le_bytes(data))
}

/// Opens a process and ends it. Used only while shadow mode is on.
///
/// Returns whether the call reported success; a process that exits between the
/// enumeration and this call is not an error worth surfacing.
pub fn terminate(pid: u32) -> bool {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    };
    // SAFETY: the handle is closed on both paths; terminating a process the
    // user asked to shadow is the whole point of this module.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, pid) else {
            return false;
        };
        let ended = TerminateProcess(process, 1).is_ok();
        let _ = CloseHandle(process);
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_path_lives_next_to_the_other_state() {
        let path = log_path();
        assert!(path.ends_with("Winova\\shadow.log") || path.ends_with("Winova/shadow.log"));
    }
}
