//! Opening folders: points the `Folder` / `Directory` verbs at our file
//! manager, and puts them back.
//!
//! Windows resolves `HKCR\Folder\shell\open\command` first through
//! `HKCU\Software\Classes`, and that hive needs no administrator rights, so
//! this is the only place the association is written. Measured 2026-11-26: the
//! machine value is `C:\WINDOWS\Explorer.exe`, which is what launched Explorer
//! on every `start .` and every double-clicked folder.
//!
//! `Folder` covers filesystem folders, drives and virtual folders; `Directory`
//! is the more specific class for real directories and wins where it exists,
//! so both are claimed. Virtual folders (`shell:::{CLSID}`) do not use these
//! verbs — they have their own CLSID handlers — so they keep working.
//!
//! Nothing here runs on its own: the dock calls [`install`] only when asked,
//! and [`restore`] is idempotent and removes the keys it created.

use std::{
    env, fs, io,
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE,
            REG_OPTION_NON_VOLATILE, REG_SZ, REG_CREATE_KEY_DISPOSITION, RegCloseKey,
            RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW,
        },
    },
    core::PCWSTR,
};

/// Where the classes live in the per-user hive.
const CLASSES: &str = r"Software\Classes";

/// The image-file execution options key for `explorer.exe`.
///
/// A `Debugger` value here makes every `CreateProcess` of `explorer.exe` run our
/// command instead, appending the original command line as arguments — which is
/// the only way to catch `explorer.exe /select,<file>`; those calls never go
/// through the `Folder` verbs. Writing it needs administrator rights, and while
/// it is in place **nothing can start Explorer**, so it belongs to take-over
/// mode, not to the side-by-side setup.
const IFEO_KEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe";

/// Name of the value Explorer reads under [`IFEO_KEY`].
const IFEO_VALUE: &str = "Debugger";

/// The two classes whose `open` verb is claimed, in this order.
const CLASSES_CLAIMED: [&str; 2] = ["Folder", "Directory"];

/// The COM class for `IShellWindows` (`CLSID_ShellWindows`) that apps query
/// during `SHOpenFolderAndSelectItems` ("在文件夹中显示").
const SHELLHOST_CLSID: &str = "{9BA05972-F6A8-11CF-A442-00A0C90A8F39}";

fn shellhost_clsid_key() -> String {
    format!(r"{CLASSES}\CLSID\{SHELLHOST_CLSID}")
}

fn shellhost_inproc_key() -> String {
    format!(r"{CLASSES}\CLSID\{SHELLHOST_CLSID}\InProcServer32")
}

/// Registers `winova_shellhost.dll` in per-user `HKCU` so `SHOpenFolderAndSelectItems`
/// ("在文件夹中显示") routes directly to Winova Fileman without Explorer.
pub fn install_shellhost(dll_path: &str) -> Result<()> {
    let key = shellhost_inproc_key();
    write_value_at(HKEY_CURRENT_USER, &key, "", dll_path)?;
    write_value_at(HKEY_CURRENT_USER, &key, "ThreadingModel", "Both")?;
    Ok(())
}

/// Ensures the per-user `IShellWindows` COM registration points at `dll_path`
/// when that DLL exists on disk. Returns `true` if a write was performed.
pub fn ensure_shellhost(dll_path: &std::path::Path) -> Result<bool> {
    if !dll_path.is_file() {
        return Ok(false);
    }
    let wanted = dll_path.to_string_lossy();
    let key = shellhost_inproc_key();
    let current = read_value_at(HKEY_CURRENT_USER, &key, "")?.unwrap_or_default();
    let threading = read_value_at(HKEY_CURRENT_USER, &key, "ThreadingModel")?.unwrap_or_default();
    if current.eq_ignore_ascii_case(wanted.as_ref()) && threading.eq_ignore_ascii_case("Both") {
        return Ok(false);
    }
    install_shellhost(wanted.as_ref())?;
    Ok(true)
}

/// Removes our per-user `IShellWindows` COM override only when it points to
/// `winova_shellhost.dll`.
pub fn restore_shellhost() -> Result<bool> {
    let key = shellhost_inproc_key();
    let current = read_value_at(HKEY_CURRENT_USER, &key, "")?.unwrap_or_default();
    if !current.to_ascii_lowercase().contains("winova_shellhost.dll") {
        return Ok(false);
    }
    delete_key(&key)?;
    delete_key(&shellhost_clsid_key())?;
    Ok(true)
}

/// The COM class an earlier build pointed `DelegateExecute` at.
///
/// Only used to clean it up: see [`remove_legacy_delegate`].
const LEGACY_EXECUTE_FOLDER_CLSID: &str = "{7b1f5d3c-2a84-4c69-9f1e-3d5a8b0c7e21}";

/// What the association looked like before [`install`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Original {
    /// Default value of `Folder\shell\open\command`, `None` when absent.
    pub folder: Option<String>,
    /// Same for `Directory`.
    pub directory: Option<String>,
}

/// Removes the `DelegateExecute` claim an earlier build wrote.
///
/// That build pointed both folder verbs at a COM handler in the file manager.
/// Measured 2026-12-02: with `command` and `DelegateExecute` both present the
/// shell runs `command`, and `SHOpenFolderAndSelectItems` never reads the verb
/// at all — so the registration could not fire and only added hive entries.
/// Kept as a migration step: machines that ran that build still have them.
fn remove_legacy_delegate() -> Result<()> {
    for class in CLASSES_CLAIMED {
        delete_value_at(
            HKEY_CURRENT_USER,
            &format!(r"{CLASSES}\{class}\shell\open"),
            "DelegateExecute",
        )?;
    }
    let clsid = format!(r"{CLASSES}\CLSID\{LEGACY_EXECUTE_FOLDER_CLSID}");
    delete_key(&format!(r"{clsid}\LocalServer32"))?;
    delete_key(&clsid)?;
    Ok(())
}

/// What the `explorer.exe` image-file execution options held before
/// [`install_ifeo`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfeoOriginal {
    /// The `Debugger` value, `None` when the key had no `Debugger`.
    pub debugger: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no se pudo leer {key}: {reason}")]
    Read { key: String, reason: String },
    #[error("no se pudo escribir {key}: {reason}")]
    Write { key: String, reason: String },
    /// Writing under `HKLM` without elevation; the caller turns this into
    /// "run as administrator" instead of a raw status code.
    #[error("hacen falta permisos de administrador para escribir {key}")]
    Denied { key: String },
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
}

pub type Result<T> = std::result::Result<T, Error>;

/// `%LOCALAPPDATA%\Winova\assoc-original.json`, next to the shell backup.
#[must_use]
pub fn backup_path() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Winova")
        .join("assoc-original.json")
}

/// `%LOCALAPPDATA%\Winova\ifeo-original.json`, the `Debugger` value before
/// [`install_ifeo`]. A separate file so one restore never clobbers the other.
#[must_use]
pub fn ifeo_backup_path() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("Winova")
        .join("ifeo-original.json")
}

/// The command line Windows will run for a folder.
///
/// `"%1"` is quoted by the caller (Windows passes the path unquoted inside the
/// argument), and the executable is quoted because the path can contain
/// spaces.
#[must_use]
pub fn command_for(exe: &str) -> String {
    format!("\"{exe}\" \"%1\"")
}

/// The `Debugger` command line for `explorer.exe`.
///
/// Windows always calls a debugger as `"<debugger>" "<image>" <arguments…>`, so
/// the exe is quoted and nothing else is appended: the original command line
/// arrives as the following arguments.
#[must_use]
pub fn ifeo_command_for(exe: &str) -> String {
    format!("\"{exe}\"")
}

/// Reads the current `Debugger` value; `None` when the key, the value or the
/// right to read it is missing.
#[must_use]
pub fn ifeo_current() -> Option<String> {
    read_value_at(HKEY_LOCAL_MACHINE, IFEO_KEY, IFEO_VALUE).unwrap_or_default()
}

/// `true` when `explorer.exe` already launches `exe` through the debugger hook.
#[must_use]
pub fn ifeo_is_ours(exe: &str) -> bool {
    ifeo_current().is_some_and(|value| same_command(&value, &ifeo_command_for(exe)))
}

/// Points `explorer.exe` at `exe`, saving the previous `Debugger` first.
///
/// Needs administrator rights; without them this returns [`Error::Denied`].
/// The backup is written before the hive is touched, so a failed install can
/// still be undone.
pub fn install_ifeo(exe: &str) -> Result<IfeoOriginal> {
    let original = IfeoOriginal {
        debugger: ifeo_current(),
    };
    let path = ifeo_backup_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| Error::Save {
            path: path.clone(),
            source,
        })?;
    }
    let json = serde_json::to_vec_pretty(&original).map_err(|source| Error::Save {
        path: path.clone(),
        source: io::Error::other(source),
    })?;
    fs::write(&path, json).map_err(|source| Error::Save { path, source })?;

    write_value_at(
        HKEY_LOCAL_MACHINE,
        IFEO_KEY,
        IFEO_VALUE,
        &ifeo_command_for(exe),
    )
    .map_err(|error| {
        // A backup without the hook it describes would make `restore_ifeo`
        // rewrite a value that never changed, so it goes with the failure.
        fs::remove_file(ifeo_backup_path()).ok();
        error
    })?;
    Ok(original)
}

/// Puts the `Debugger` value back: the saved one when there was one, nothing
/// when the key had none.
///
/// `Ok(false)` means there was no backup, so this never armed the hook.
/// Removing the value (not the key) keeps any other image options the machine
/// already set for `explorer.exe`.
pub fn restore_ifeo() -> Result<bool> {
    let path = ifeo_backup_path();
    let Ok(bytes) = fs::read(&path) else {
        return Ok(false);
    };
    let original: IfeoOriginal = serde_json::from_slice(&bytes).map_err(|source| Error::Load {
        path: path.clone(),
        source: io::Error::other(source),
    })?;
    match original.debugger {
        Some(command) => write_value_at(HKEY_LOCAL_MACHINE, IFEO_KEY, IFEO_VALUE, &command)?,
        None => delete_value_at(HKEY_LOCAL_MACHINE, IFEO_KEY, IFEO_VALUE)?,
    }
    fs::remove_file(&path).ok();
    Ok(true)
}

/// Reads both verb commands without touching them.
#[must_use]
pub fn current() -> Original {
    read_at().unwrap_or_default()
}

/// `true` when both verbs already point at `exe`.
#[must_use]
pub fn is_ours(exe: &str) -> bool {
    let want = command_for(exe);
    let now = current();
    let matches = |value: Option<String>| value.is_some_and(|value| same_command(&value, &want));
    matches(now.folder) && matches(now.directory)
}

/// Points both verbs at `exe`, saving the previous values first.
///
/// The backup is written even when the verbs already point at us, so [`restore`]
/// always has something to work with. Running it twice is harmless.
pub fn install(exe: &str) -> Result<Original> {
    let original = read_at()?;
    let path = backup_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| Error::Save {
            path: path.clone(),
            source,
        })?;
    }
    let json = serde_json::to_vec_pretty(&original).map_err(|source| Error::Save {
        path: path.clone(),
        source: io::Error::other(source),
    })?;
    fs::write(&path, json).map_err(|source| Error::Save { path, source })?;

    let command = command_for(exe);
    for class in CLASSES_CLAIMED {
        let key = format!(r"{CLASSES}\{class}\shell\open\command");
        write_default(&key, &command)?;
    }
    remove_legacy_delegate()?;
    Ok(original)
}

/// Puts both verbs back: the saved value when there was one, nothing when the
/// class had no `open` hook of its own.
///
/// `Ok(false)` means there was no backup, so Winova never claimed the
/// association and nothing was touched.
pub fn restore() -> Result<bool> {
    let path = backup_path();
    let Ok(bytes) = fs::read(&path) else {
        return Ok(false);
    };
    let original: Original = serde_json::from_slice(&bytes).map_err(|source| Error::Load {
        path: path.clone(),
        source: io::Error::other(source),
    })?;

    let saved = [
        ("Folder", original.folder.clone()),
        ("Directory", original.directory.clone()),
    ];
    for (class, value) in saved {
        let command_key = format!(r"{CLASSES}\{class}\shell\open\command");
        match value {
            Some(command) => write_default(&command_key, &command)?,
            // Our key only ever held the default value, so removing the key is
            // exactly "put it back the way it was".
            None => delete_key(&command_key)?,
        }
    }
    remove_legacy_delegate()?;
    fs::remove_file(&path).ok();
    Ok(true)
}

/// Compares two commands ignoring case, quoting style and surrounding blanks.
#[must_use]
pub fn same_command(left: &str, right: &str) -> bool {
    let clean = |value: &str| {
        value
            .chars()
            .filter(|c| !matches!(c, '"' | '\''))
            .map(|c| if c == '/' { '\\' } else { c })
            .collect::<String>()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    clean(left) == clean(right)
}

fn key_path(class: &str) -> String {
    format!(r"{CLASSES}\{class}\shell\open\command")
}

fn read_at() -> Result<Original> {
    Ok(Original {
        folder: read_default(&key_path("Folder"))?,
        directory: read_default(&key_path("Directory"))?,
    })
}

/// Reads the default value of a class key (per-user hive).
fn read_default(key: &str) -> Result<Option<String>> {
    read_value_at(HKEY_CURRENT_USER, key, "")
}

/// Reads `name` under `key`; an empty name is the key's default value.
fn read_value_at(root: HKEY, key: &str, name: &str) -> Result<Option<String>> {
    let mut handle = HKEY::default();
    let wide = to_wide(key);
    // SAFETY: `wide` is NUL-terminated and outlives the call; `handle` is a
    // valid out-parameter released below.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(wide.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut handle,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(Error::Read {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        });
    }
    let name_wide = to_wide(name);
    let value_name = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(name_wide.as_ptr())
    };
    let mut size = 0u32;
    // SAFETY: a size query with a null buffer is the documented way to ask.
    let status = unsafe { RegQueryValueExW(handle, value_name, None, None, None, Some(&mut size)) };
    if status != ERROR_SUCCESS {
        // SAFETY: the handle was opened above and is not used again.
        let _ = unsafe { RegCloseKey(handle) };
        return Ok(None);
    }
    let mut bytes = vec![0u8; size as usize];
    // SAFETY: `bytes` is sized to what the query reported, and `size` is the
    // live count of bytes it can hold.
    let status = unsafe {
        RegQueryValueExW(
            handle,
            value_name,
            None,
            None,
            Some(bytes.as_mut_ptr()),
            Some(&mut size),
        )
    };
    // SAFETY: as above; the handle is done either way.
    let _ = unsafe { RegCloseKey(handle) };
    if status != ERROR_SUCCESS {
        return Ok(None);
    }
    bytes.truncate(size as usize);
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    Ok(Some(String::from_utf16_lossy(&units)))
}

/// Writes the default value of a class key (per-user hive).
fn write_default(key: &str, value: &str) -> Result<()> {
    write_value_at(HKEY_CURRENT_USER, key, "", value)
}

/// Writes `name` under `key`; an empty name is the key's default value.
fn write_value_at(root: HKEY, key: &str, name: &str, value: &str) -> Result<()> {
    let wide = to_wide(key);
    let mut handle = HKEY::default();
    let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
    // SAFETY: `wide` is NUL-terminated; `handle` and `disposition` are valid
    // out-parameters; the handle is released below.
    let status = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(wide.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut handle,
            Some(&mut disposition),
        )
    };
    if status == ERROR_ACCESS_DENIED {
        return Err(Error::Denied { key: key.to_owned() });
    }
    if status != ERROR_SUCCESS {
        return Err(Error::Write {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        });
    }
    let name_wide = to_wide(name);
    let value_name = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(name_wide.as_ptr())
    };
    let units: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the buffer length is given in bytes and covers `units`.
    let status = unsafe {
        RegSetValueExW(
            handle,
            value_name,
            None,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                units.as_ptr().cast::<u8>(),
                units.len() * 2,
            )),
        )
    };
    // SAFETY: the handle was opened above and is not used again.
    let _ = unsafe { RegCloseKey(handle) };
    if status == ERROR_ACCESS_DENIED {
        return Err(Error::Denied { key: key.to_owned() });
    }
    if status != ERROR_SUCCESS {
        return Err(Error::Write {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        });
    }
    Ok(())
}

/// Removes `name` under `key`; a missing key or value is already the goal.
fn delete_value_at(root: HKEY, key: &str, name: &str) -> Result<()> {
    let wide = to_wide(key);
    let mut handle = HKEY::default();
    // SAFETY: `wide` is NUL-terminated; `handle` is a valid out-parameter.
    let status = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(wide.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut handle,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if status != ERROR_SUCCESS {
        return Err(Error::Write {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        });
    }
    let name_wide = to_wide(name);
    let value_name = if name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(name_wide.as_ptr())
    };
    // SAFETY: the handle was opened above and covers `value_name`.
    let status = unsafe { RegDeleteValueW(handle, value_name) };
    // SAFETY: the handle is done.
    let _ = unsafe { RegCloseKey(handle) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(Error::Write {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        })
    }
}

fn delete_key(key: &str) -> Result<()> {
    let wide = to_wide(key);
    // SAFETY: `wide` is NUL-terminated; deleting a missing key is harmless and
    // reported through the status.
    let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(wide.as_ptr())) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(Error::Write {
            key: key.to_owned(),
            reason: format!("{status:?}"),
        })
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_quotes_both_the_program_and_the_argument() {
        let command = command_for(r"C:\Program Files\Winova\winova-fileman.exe");
        assert_eq!(
            command,
            r#""C:\Program Files\Winova\winova-fileman.exe" "%1""#
        );
    }

    #[test]
    fn comparison_ignores_quoting_case_and_slashes() {
        let ours = r#""C:\Apps\winova-fileman.exe" "%1""#;
        assert!(same_command(ours, r#"C:\Apps\Winova-Fileman.exe "%1""#));
        assert!(same_command(ours, r#""C:/Apps/winova-fileman.exe" "%1""#));
        assert!(!same_command(ours, r#""C:\Windows\explorer.exe" "%1""#));
    }

    #[test]
    fn key_paths_are_class_specific() {
        assert_eq!(key_path("Folder"), r"Software\Classes\Folder\shell\open\command");
        assert_eq!(
            key_path("Directory"),
            r"Software\Classes\Directory\shell\open\command"
        );
    }
}
