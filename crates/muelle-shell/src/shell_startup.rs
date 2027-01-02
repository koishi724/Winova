//! `Winlogon\Shell` ownership: point the login shell at Winova, keep a backup,
//! and put `explorer.exe` back when the guard decides to bail out.
//!
//! Windows reads `Shell` from the `Winlogon` key of both hives: `HKCU` first
//! for the current user, `HKLM` as the machine default. The per-user value can
//! be written without administrator rights, so that is the one Winova uses;
//! `HKLM` is attempted too and reported as denied when it fails, never fatal.
//!
//! Nothing here runs on its own. The dock calls [`install`] only after the user
//! asks for it, and the guard calls [`restore`] (guarded by [`is_ours`]) when
//! the dock exits or hangs, before starting Explorer again. A missing backup
//! means Winova never took the shell over, so the guard must leave everything
//! alone.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
                REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW,
                RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
            },
        },
        UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId},
    },
    core::{PCWSTR, w},
};

/// Both hives use the same path; only the root differs.
const WINLOGON: PCWSTR = w!(r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon");
const SHELL_VALUE: PCWSTR = w!("Shell");
const EXPLORER: &str = "explorer.exe";
const TRAY: PCWSTR = w!("Shell_TrayWnd");

/// The `Shell` values found before Winova took over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Original {
    pub machine: Option<String>,
    pub user: Option<String>,
}

/// What happened to one hive during [`install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// The value was created or changed.
    Written,
    /// The hive could not be written (usually missing elevation); the value
    /// there is unchanged.
    Denied(String),
    /// The value already pointed at our program, so nothing was written.
    Skipped,
}

/// Result of taking the shell over, one outcome per hive.
#[derive(Debug)]
pub struct Report {
    pub machine: WriteOutcome,
    pub user: WriteOutcome,
    pub backup: PathBuf,
}

/// Failures that must not be silent: without a backup, [`restore`] cannot work.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("el programa del shell no puede estar vacío")]
    EmptyProgram,
    #[error("no se pudo leer {hive}: {reason}")]
    Read { hive: &'static str, reason: String },
    #[error("no se pudo guardar la copia en {path}: {source}")]
    Save {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("no se pudo leer la copia {path}: {source}")]
    Load {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("la copia {path} no es válida: {source}")]
    Corrupt {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("no se pudo restaurar {hive}: {reason}")]
    Restore { hive: &'static str, reason: String },
}

pub type Result<T> = std::result::Result<T, Error>;

/// `%LOCALAPPDATA%\Winova\shell-original.json`, next to the taskbar backup.
#[must_use]
pub fn backup_path() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Winova")
        .join("shell-original.json")
}

/// Reads both hives without touching them. A hive that cannot be read is
/// reported as absent; [`install`] is stricter and aborts instead of saving a
/// wrong backup.
#[must_use]
pub fn original() -> Original {
    original_at(&Target::system()).unwrap_or_default()
}

/// Points the login shell at `program`: backs the current values up (once),
/// writes `HKCU` and tries `HKLM`. Only a missing backup is fatal; a denied
/// `HKLM` is reported in the [`Report`].
pub fn install(program: &str) -> Result<Report> {
    install_at(&Target::system(), program)
}

/// Puts both hives back the way the backup describes, deleting values that did
/// not exist before, and removes the backup. Idempotent: `Ok(false)` when
/// there is nothing to restore.
pub fn restore() -> Result<bool> {
    restore_at(&Target::system())
}

/// `true` when either hive points at `program` (ignoring quotes, arguments and
/// case). The guard uses this before touching the registry: on a normal run,
/// when the shell was never taken over, it must do nothing.
#[must_use]
pub fn is_ours(program: &str) -> bool {
    is_ours_at(&Target::system(), program)
}

/// `true` while an `explorer.exe` process exists.
///
/// Uses the process list rather than `Shell_TrayWnd`: Explorer can be running
/// with its taskbar hidden, which is exactly the state Winova creates, so a
/// window probe would report it missing right before starting a second one.
#[must_use]
pub fn explorer_running() -> bool {
    process_running(EXPLORER)
}

/// `true` while a process with this image name exists.
///
/// The login-shell bail-out uses it to tell "Winova is still loading" apart
/// from "Winova never started": a shell that fails to launch at all leaves
/// nothing behind, while a slow one is visible here long before its window is.
#[must_use]
pub fn process_running(exe_name: &str) -> bool {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return false;
    };
    let wanted = exe_name.trim();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut running = false;
    // SAFETY: `entry` has its size set and lives through the enumeration.
    unsafe {
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name = &entry.szExeFile;
                let len = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
                if String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case(wanted) {
                    running = true;
                    break;
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    running
}

/// One process with the name of the process that started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub parent_name: String,
    /// The full command line, when the target is this user's to read. `None`
    /// means "unavailable", never "launched with no arguments" — the
    /// difference decides what the Fileman shim has to parse.
    pub command: Option<String>,
    /// Ancestors from the immediate parent upwards, as image names. The whole
    /// chain matters: a `svchost.exe` that is really an app's broker looks
    /// nothing like its caller.
    pub ancestors: Vec<String>,
}

/// Every process with this image name, plus who launched it.
///
/// Shadow mode uses this to record *which program* starts Explorer and with
/// what arguments; more than one instance can exist while Explorer forwards a
/// new command line to the instance already running.
#[must_use]
pub fn processes_named(exe_name: &str) -> Vec<ProcessInfo> {
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    let wanted = exe_name.trim();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut matches: Vec<(u32, u32)> = Vec::new();
    let mut table: Vec<(u32, u32, String)> = Vec::new();
    // SAFETY: `entry` has its size set and lives through the enumeration.
    unsafe {
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name = wide_name(&entry.szExeFile);
                if name.eq_ignore_ascii_case(wanted) {
                    matches.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }
                table.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }
    matches
        .into_iter()
        .map(|(pid, parent_pid)| {
            let name_of = |candidate: u32| {
                table
                    .iter()
                    .find(|(candidate_pid, _, _)| *candidate_pid == candidate)
                    .map(|(_, _, name)| name.clone())
                    .unwrap_or_default()
            };
            ProcessInfo {
                pid,
                parent_pid,
                parent_name: name_of(parent_pid),
                command: crate::procs::command_line(pid),
                ancestors: ancestor_names(parent_pid, &table),
            }
        })
        .collect()
}

/// Walks the parent links from `pid` to the root, stopping on a cycle.
///
/// Toolhelp reports a recycled or exiting parent as a pid with no entry, which
/// ends the walk; the `seen` set covers the rarer case of a real loop.
fn ancestor_names(pid: u32, table: &[(u32, u32, String)]) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = Vec::new();
    let mut current = pid;
    while current != 0 && !seen.contains(&current) && names.len() < 16 {
        seen.push(current);
        let Some((_, parent, name)) = table.iter().find(|(candidate, _, _)| *candidate == current)
        else {
            break;
        };
        names.push(name.clone());
        current = *parent;
    }
    names
}

fn wide_name(buffer: &[u16]) -> String {
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

/// `true` when `Shell_TrayWnd` exists and belongs to another process, i.e.
/// Explorer came back while Winova is running.
///
/// The dock uses this to yield: unregister its AppBar, drop out of the
/// top-most band and hide, or both taskbars fight over the work area. Asked per
/// `our_pid`, not for the current process, so it can be called from the UI
/// thread with the dock's own pid.
#[must_use]
pub fn foreign_shell_present(our_pid: u32) -> bool {
    // SAFETY: Read-only window query with a static class name.
    unsafe {
        let Ok(tray) = FindWindowW(TRAY, None) else {
            return false;
        };
        let mut owner = 0u32;
        GetWindowThreadProcessId(tray, Some(&mut owner));
        owner != 0 && owner != our_pid
    }
}

/// Prepares a path for `Winlogon\Shell`: paths with spaces must be quoted or
/// Windows splits them at the first space. Values that are already quoted are
/// returned unchanged.
#[must_use]
pub fn quote(program: &str) -> String {
    let trimmed = program.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return trimmed.to_owned();
    }
    if trimmed.contains(' ') {
        return format!("\"{trimmed}\"");
    }
    trimmed.to_owned()
}

/// The two hives plus where the backup goes. Tests pass their own keys and a
/// temporary file so they never touch the real `Winlogon` values.
struct Target {
    machine: HKEY,
    machine_key: PCWSTR,
    user: HKEY,
    user_key: PCWSTR,
    backup: PathBuf,
}

impl Target {
    fn system() -> Self {
        Self {
            machine: HKEY_LOCAL_MACHINE,
            machine_key: WINLOGON,
            user: HKEY_CURRENT_USER,
            user_key: WINLOGON,
            backup: backup_path(),
        }
    }
}

/// On-disk backup. `program` records what was installed so a later reader can
/// tell which shell the backup belongs to; `machine` and `user` are the values
/// to put back, `null` meaning "there was no value".
#[derive(Debug, Serialize, Deserialize)]
struct BackupFile {
    machine: Option<String>,
    user: Option<String>,
    program: String,
    created: String,
}

fn install_at(target: &Target, program: &str) -> Result<Report> {
    if program.trim().is_empty() {
        return Err(Error::EmptyProgram);
    }
    let command = quote(program);
    // Only the first install writes the backup. Re-running (e.g. after an
    // update moved the exe) would otherwise record our own value as the
    // original and there would be no way back.
    if !target.backup.exists() {
        let original = original_at(target)?;
        save_backup(
            &target.backup,
            &BackupFile {
                machine: original.machine,
                user: original.user,
                program: command.clone(),
                created: timestamp(),
            },
        )?;
    }
    Ok(Report {
        machine: apply(target.machine, target.machine_key, &command),
        user: apply(target.user, target.user_key, &command),
        backup: target.backup.clone(),
    })
}

fn restore_at(target: &Target) -> Result<bool> {
    let path = &target.backup;
    if !path.exists() {
        return Ok(false);
    }
    let bytes = fs::read(path).map_err(|source| Error::Load {
        path: path.clone(),
        source,
    })?;
    let backup: BackupFile = serde_json::from_slice(&bytes).map_err(|source| Error::Corrupt {
        path: path.clone(),
        source,
    })?;
    // The user hive is the one install can always write, so it must be restored
    // even when the machine hive refuses. `install` already reports a denied
    // HKLM as non-fatal, and a value that still matches the backup needs no
    // write at all — treating that as failure left the per-user value pointing
    // at Winova with no way to undo it without elevation.
    let machine = restore_hive(target.machine, target.machine_key, backup.machine.as_deref(), "HKLM");
    let user = restore_hive(target.user, target.user_key, backup.user.as_deref(), "HKCU");
    user?;
    match machine {
        Ok(()) => {}
        Err(error) => {
            if !hive_matches(target.machine, target.machine_key, backup.machine.as_deref()) {
                return Err(error);
            }
        }
    }
    let _ = fs::remove_file(path);
    Ok(true)
}

/// Whether a hive already holds the value the backup describes.
fn hive_matches(hive: HKEY, key: PCWSTR, original: Option<&str>) -> bool {
    match (read_shell(hive, key), original) {
        (Ok(Some(current)), Some(wanted)) => matches(&current, wanted),
        (Ok(None), None) => true,
        _ => false,
    }
}

fn is_ours_at(target: &Target, program: &str) -> bool {
    if program.trim().is_empty() {
        return false;
    }
    let points_at_us = |hive, key| {
        read_shell(hive, key)
            .ok()
            .flatten()
            .is_some_and(|value| matches(&value, program))
    };
    points_at_us(target.machine, target.machine_key) || points_at_us(target.user, target.user_key)
}

fn original_at(target: &Target) -> Result<Original> {
    let read = |hive: HKEY, key: PCWSTR, name: &'static str| {
        read_shell(hive, key).map_err(|error| Error::Read {
            hive: name,
            reason: error.to_string(),
        })
    };
    Ok(Original {
        machine: read(target.machine, target.machine_key, "HKLM")?,
        user: read(target.user, target.user_key, "HKCU")?,
    })
}

fn apply(hive: HKEY, key: PCWSTR, command: &str) -> WriteOutcome {
    let current = read_shell(hive, key).ok().flatten();
    if current.is_some_and(|value| matches(&value, command)) {
        return WriteOutcome::Skipped;
    }
    match write_shell(hive, key, command) {
        Ok(()) => WriteOutcome::Written,
        Err(error) => WriteOutcome::Denied(error.to_string()),
    }
}

fn restore_hive(
    hive: HKEY,
    key: PCWSTR,
    original: Option<&str>,
    name: &'static str,
) -> Result<()> {
    let result = match original {
        Some(value) => write_shell(hive, key, value),
        None => delete_shell(hive, key),
    };
    result.map_err(|error| Error::Restore {
        hive: name,
        reason: error.to_string(),
    })
}

/// Reads `Shell`, expanding `REG_EXPAND_SZ` values (the SDK converts them to a
/// plain string, which is what we want). `Ok(None)` means there is no value.
fn read_shell(hive: HKEY, key: PCWSTR) -> windows::core::Result<Option<String>> {
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut bytes = 0u32;
    // SAFETY: Size query only; no buffer is passed.
    let status = unsafe {
        RegGetValueW(
            hive,
            key,
            SHELL_VALUE,
            flags,
            None,
            None,
            Some(&mut bytes),
        )
    };
    if missing(status) {
        return Ok(None);
    }
    status.ok()?;
    // The size includes the terminating NUL; round up in case of odd data.
    let mut buffer = vec![0u16; (bytes as usize).div_ceil(2) + 1];
    let mut capacity = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` can hold `capacity` bytes.
    let status = unsafe {
        RegGetValueW(
            hive,
            key,
            SHELL_VALUE,
            flags,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut capacity),
        )
    };
    if missing(status) {
        return Ok(None);
    }
    status.ok()?;
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    Ok(Some(String::from_utf16_lossy(&buffer[..len])))
}

/// Writes `Shell` as `REG_SZ`, creating the key when it is absent (needed for
/// the test keys; the real `Winlogon` keys always exist).
fn write_shell(hive: HKEY, key: PCWSTR, value: &str) -> windows::core::Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `data` lives through the call.
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), data.len() * 2) };
    let mut handle = HKEY::default();
    // SAFETY: The key is closed before returning; a denied hive (no elevation)
    // fails here without changing anything.
    unsafe {
        RegCreateKeyExW(
            hive,
            key,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        )
        .ok()?;
        let status = RegSetValueExW(handle, SHELL_VALUE, None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(handle);
        status.ok()
    }
}

fn delete_shell(hive: HKEY, key: PCWSTR) -> windows::core::Result<()> {
    let mut handle = HKEY::default();
    // SAFETY: The key is closed before returning; only a missing key/value is
    // treated as already clean, never `ERROR_ACCESS_DENIED` (otherwise an
    // unelevated restore would delete the backup while stranding HKLM\Shell).
    unsafe {
        let open_status = RegOpenKeyExW(hive, key, None, KEY_SET_VALUE, &mut handle);
        if open_status.is_err() {
            if missing(open_status) {
                return Ok(());
            }
            return open_status.ok();
        }
        let status = RegDeleteValueW(handle, SHELL_VALUE);
        let _ = RegCloseKey(handle);
        if missing(status) {
            return Ok(());
        }
        status.ok()
    }
}

fn missing(status: WIN32_ERROR) -> bool {
    status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND
}

/// The program named by a `Shell` value: quotes removed, arguments dropped.
///
/// An unquoted path that ends in `.exe` is taken whole: callers also pass a
/// bare program path, which may contain spaces, and splitting it at the first
/// space would compare `C:\Program` against `C:\Program Files\...`.
fn command_path(value: &str) -> &str {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest);
    }
    if value.to_ascii_lowercase().ends_with(".exe") {
        return value;
    }
    value.split_whitespace().next().unwrap_or("")
}

fn matches(shell: &str, program: &str) -> bool {
    let ours = command_path(program);
    !ours.is_empty() && command_path(shell).eq_ignore_ascii_case(ours)
}

fn save_backup(path: &Path, backup: &BackupFile) -> Result<()> {
    let save = |source: io::Error| Error::Save {
        path: path.to_path_buf(),
        source,
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(save)?;
    }
    let json = serde_json::to_vec_pretty(backup).map_err(|source| Error::Corrupt {
        path: path.to_path_buf(),
        source,
    })?;
    // Write beside the target and rename, so a crash never leaves a truncated
    // backup that `restore` would misread as "there was no value".
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!("{name}.tmp"));
    fs::write(&temporary, json).map_err(save)?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        // Another install won the race; keeping its backup is correct.
        if !path.exists() {
            return Err(save(error));
        }
    }
    Ok(())
}

fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let clock = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        clock / 3_600,
        clock / 60 % 60,
        clock % 60
    )
}

/// Days since the Unix epoch to a Gregorian date (Howard Hinnant's
/// `civil_from_days`, public domain). Avoids pulling a date crate in for one
/// timestamp.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

// ---------------------------------------------------------------------------
// Login-shell Startup folder proxy (`run_user_startup_items`)
// ---------------------------------------------------------------------------

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ProcessIdToSessionId(dwprocessid: u32, psessionid: *mut u32) -> i32;
}

/// Pure filter for Startup folder entries: `.lnk`/`.exe`/`.bat`/`.cmd` only,
/// skipping `desktop.ini`, directories, and Winova itself.
fn is_startup_candidate(path: &Path, current_exe: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    if name.eq_ignore_ascii_case("desktop.ini") {
        return false;
    }
    let Some(ext) = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    if !matches!(ext.as_str(), "lnk" | "exe" | "bat" | "cmd") {
        return false;
    }
    if name.eq_ignore_ascii_case("winova.exe") || path == current_exe {
        return false;
    }
    !path.is_dir()
}

fn startup_dir(file: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let pw = windows::Win32::UI::Shell::SHGetKnownFolderPath(file, Default::default(), None).ok()?;
        if pw.0.is_null() {
            return None;
        }
        let path = pw.to_string().ok().map(PathBuf::from);
        windows::Win32::System::Com::CoTaskMemFree(Some(pw.0 as *const core::ffi::c_void));
        path
    }
}

/// Runs user Startup shortcuts/programs when Winova is the login shell
/// (`!explorer_running()`). Guarded by both a session named mutex and a
/// per-session marker file so restarting Winova never relaunches user items.
/// Returns the number of items successfully handed to `ShellExecuteW`.
pub fn run_user_startup_items() -> usize {
    if explorer_running() {
        return 0;
    }
    // SAFETY: Named local mutex prevents concurrent double execution inside
    // overlapping processes; handle intentionally lives for the process.
    unsafe {
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        match CreateMutexW(None, true, w!("Local\\WinovaStartupRan")) {
            Ok(h) if GetLastError() != ERROR_ALREADY_EXISTS => {
                let _ = Box::leak(Box::new(h));
            }
            _ => return 0,
        }
    }

    let mut session_id = 0u32;
    let pid = std::process::id();
    // SAFETY: Plain Win32 query writing one u32.
    let marker = unsafe {
        if ProcessIdToSessionId(pid, &mut session_id) != 0 {
            env::temp_dir().join(format!("winova-startup-{session_id}.done"))
        } else {
            env::temp_dir().join(format!("winova-startup-pid-{pid}.done"))
        }
    };
    if marker.exists() {
        return 0;
    }

    let current_exe = env::current_exe().unwrap_or_default();
    let mut candidates: Vec<PathBuf> = Vec::new();
    for id in [
        &windows::Win32::UI::Shell::FOLDERID_Startup,
        &windows::Win32::UI::Shell::FOLDERID_CommonStartup,
    ] {
        let Some(dir) = startup_dir(id) else {
            continue;
        };
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if is_startup_candidate(&p, &current_exe) {
                    candidates.push(p);
                }
            }
        }
    }
    candidates.sort();
    candidates.dedup();

    let mut launched = 0usize;
    for path in candidates {
        let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        // SAFETY: NUL-terminated UTF-16 buffers live across the call; ShellExecuteW is async.
        let hinst = unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if hinst.0 as usize > 32 {
            launched += 1;
        }
    }
    let _ = fs::write(&marker, format!("launched={launched}\n"));
    launched
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{KEY_ALL_ACCESS, RegDeleteKeyW, RegDeleteTreeW};

    // Every test owns a key under `HKCU\Software\Winova\Test`. None of them
    // touches the real `Winlogon` keys, and each removes its key on the way
    // out. The "machine" hive is simulated with a second key in `HKCU`, so a
    // write that would need elevation is never attempted.
    const KEY_A: PCWSTR = w!(r"Software\Winova\Test\ShellA");
    const KEY_A_MACHINE: PCWSTR = w!(r"Software\Winova\Test\ShellA-machine");
    const KEY_B: PCWSTR = w!(r"Software\Winova\Test\ShellB");
    const KEY_C: PCWSTR = w!(r"Software\Winova\Test\ShellC");
    const KEY_C_MACHINE: PCWSTR = w!(r"Software\Winova\Test\ShellC-machine");
    const KEY_D: PCWSTR = w!(r"Software\Winova\Test\ShellD");

    fn target(name: &str, machine: PCWSTR, user: PCWSTR) -> Target {
        Target {
            machine: HKEY_CURRENT_USER,
            machine_key: machine,
            user: HKEY_CURRENT_USER,
            user_key: user,
            backup: env::temp_dir()
                .join(format!("winova-shell-test-{name}"))
                .join("shell-original.json"),
        }
    }

    fn cleanup(target: &Target) {
        // SAFETY: Removes only keys under `HKCU\Software\Winova\Test`.
        unsafe {
            for key in [target.machine_key, target.user_key] {
                let mut handle = HKEY::default();
                if RegOpenKeyExW(HKEY_CURRENT_USER, key, None, KEY_ALL_ACCESS, &mut handle).is_ok() {
                    let _ = RegDeleteTreeW(handle, PCWSTR::null());
                    let _ = RegCloseKey(handle);
                }
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, key);
            }
        }
        if let Some(parent) = target.backup.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    fn shell(target: &Target, machine: bool) -> Option<String> {
        let (hive, key) = if machine {
            (target.machine, target.machine_key)
        } else {
            (target.user, target.user_key)
        };
        read_shell(hive, key).unwrap_or_default()
    }

    #[test]
    fn paths_with_spaces_are_quoted() {
        assert_eq!(quote("C:\\Program Files\\Winova\\winova.exe"), "\"C:\\Program Files\\Winova\\winova.exe\"");
        assert_eq!(quote("explorer.exe"), "explorer.exe");
        assert_eq!(quote("C:\\Winova\\winova.exe"), "C:\\Winova\\winova.exe");
    }

    #[test]
    fn already_quoted_paths_are_left_alone() {
        assert_eq!(
            quote("\"C:\\Program Files\\Winova\\winova.exe\""),
            "\"C:\\Program Files\\Winova\\winova.exe\""
        );
        // Whitespace around the value is dropped, the quotes stay.
        assert_eq!(quote("  \"C:\\Winova\\winova.exe\"  "), "\"C:\\Winova\\winova.exe\"");
    }

    #[test]
    fn a_shell_value_survives_a_write_and_a_delete() {
        let target = target("roundtrip", KEY_B, KEY_B);
        cleanup(&target);
        let command = quote("C:\\Program Files\\Winova\\winova.exe");
        assert!(write_shell(target.user, target.user_key, &command).is_ok());
        assert_eq!(shell(&target, false).as_deref(), Some(command.as_str()));
        assert!(delete_shell(target.user, target.user_key).is_ok());
        assert_eq!(shell(&target, false), None);
        // Deleting twice is still fine.
        assert!(delete_shell(target.user, target.user_key).is_ok());
        cleanup(&target);
    }

    #[test]
    fn install_then_restore_puts_both_hives_back() {
        let target = target("install", KEY_A_MACHINE, KEY_A);
        cleanup(&target);
        let old_machine = "C:\\Old Shell\\shell.exe";
        let old_user = "explorer.exe";
        assert!(write_shell(target.machine, target.machine_key, old_machine).is_ok());
        assert!(write_shell(target.user, target.user_key, old_user).is_ok());

        let program = "C:\\Program Files\\Winova\\winova.exe";
        let report = install_at(&target, program).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(report.machine, WriteOutcome::Written);
        assert_eq!(report.user, WriteOutcome::Written);
        assert!(report.backup.exists());
        // The backup is atomic: no temporary file is left behind.
        assert!(!report.backup.with_file_name("shell-original.json.tmp").exists());
        assert_eq!(shell(&target, true).as_deref(), Some(quote(program).as_str()));
        assert_eq!(shell(&target, false).as_deref(), Some(quote(program).as_str()));
        assert!(is_ours_at(&target, program), "machine={:?} user={:?} command_path={:?}", shell(&target, true), shell(&target, false), command_path(program));

        // A second install must not overwrite the backup with our own values.
        assert!(install_at(&target, program).is_ok());
        let saved: BackupFile = fs::read(&target.backup)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| panic!("no backup"));
        assert_eq!(saved.machine.as_deref(), Some(old_machine));
        assert_eq!(saved.user.as_deref(), Some(old_user));
        assert!(saved.program.contains("winova.exe"));

        assert_eq!(restore_at(&target).ok(), Some(true));
        assert_eq!(shell(&target, true).as_deref(), Some(old_machine));
        assert_eq!(shell(&target, false).as_deref(), Some(old_user));
        assert!(!target.backup.exists());
        assert!(!is_ours_at(&target, program));
        // Nothing left to restore the second time.
        assert_eq!(restore_at(&target).ok(), Some(false));
        cleanup(&target);
    }

    #[test]
    fn restore_deletes_values_that_did_not_exist_before() {
        let target = target("absent", KEY_C_MACHINE, KEY_C);
        cleanup(&target);
        // Create the keys without a Shell value: the key exists, the value
        // does not.
        assert!(write_shell(target.machine, target.machine_key, "explorer.exe").is_ok());
        assert!(write_shell(target.user, target.user_key, "explorer.exe").is_ok());
        assert!(delete_shell(target.machine, target.machine_key).is_ok());
        assert!(delete_shell(target.user, target.user_key).is_ok());
        assert_eq!(original_at(&target).unwrap_or_default(), Original::default());

        let program = "C:\\Winova\\winova.exe";
        assert!(install_at(&target, program).is_ok());
        assert_eq!(shell(&target, true).as_deref(), Some(program));
        assert_eq!(restore_at(&target).ok(), Some(true));
        assert_eq!(shell(&target, true), None);
        assert_eq!(shell(&target, false), None);
        cleanup(&target);
    }

    #[test]
    fn an_expand_sz_value_is_read_like_a_plain_one() {
        let target = target("expand", KEY_D, KEY_D);
        cleanup(&target);
        use windows::Win32::System::Registry::REG_EXPAND_SZ;
        let data: Vec<u16> = "%SystemRoot%\\explorer.exe\0".encode_utf16().collect();
        // SAFETY: `data` lives through the call; the key exists after the
        // first write.
        unsafe {
            assert!(write_shell(target.user, target.user_key, "").is_ok());
            let mut handle = HKEY::default();
            assert!(
                RegOpenKeyExW(HKEY_CURRENT_USER, target.user_key, None, KEY_SET_VALUE, &mut handle)
                    .is_ok()
            );
            let bytes = std::slice::from_raw_parts(data.as_ptr().cast(), data.len() * 2);
            let status = RegSetValueExW(handle, SHELL_VALUE, None, REG_EXPAND_SZ, Some(bytes));
            let _ = RegCloseKey(handle);
            assert!(status.is_ok());
        }
        let value = shell(&target, false).unwrap_or_default();
        assert!(value.to_lowercase().ends_with("explorer.exe"), "{value}");
        cleanup(&target);
    }

    #[test]
    fn an_empty_program_is_refused() {
        let target = target("empty", KEY_D, KEY_D);
        assert!(matches!(install_at(&target, "  "), Err(Error::EmptyProgram)));
    }

    #[test]
    fn command_paths_ignore_quotes_arguments_and_case() {
        assert!(matches("\"C:\\Winova\\winova.exe\"", "c:\\winova\\WINOVA.EXE"));
        assert!(!matches("explorer.exe", "C:\\Winova\\winova.exe"));
        assert!(!matches("", ""));
    }

    #[test]
    fn startup_candidates_accept_launchables_and_skip_desktop_ini_and_self() {
        let cur = PathBuf::from(r"C:\Winova\winova.exe");
        assert!(is_startup_candidate(Path::new(r"C:\Startup\WeChat.lnk"), &cur));
        assert!(is_startup_candidate(Path::new(r"C:\Startup\tool.EXE"), &cur));
        assert!(is_startup_candidate(Path::new(r"C:\Startup\run.bat"), &cur));
        assert!(is_startup_candidate(Path::new(r"C:\Startup\run.cmd"), &cur));
        assert!(!is_startup_candidate(Path::new(r"C:\Startup\desktop.ini"), &cur));
        assert!(!is_startup_candidate(Path::new(r"C:\Startup\readme.txt"), &cur));
        assert!(!is_startup_candidate(Path::new(r"C:\Startup\note"), &cur));
        assert!(!is_startup_candidate(Path::new(r"C:\Winova\winova.exe"), &cur));
        assert!(!is_startup_candidate(Path::new(r"D:\Other\winova.exe"), &cur));
    }

    #[test]
    fn timestamps_use_the_gregorian_calendar() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        // 2024-01-01 is 19 723 days after the epoch.
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(&timestamp()[4..5], "-");
    }
}
