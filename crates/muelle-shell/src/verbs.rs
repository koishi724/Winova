//! Carrying out the system verbs the search panel offers.
//!
//! Each one is a real Windows call, never a synthetic key press: the shell is
//! the shell, and a locked session or a muted speaker has an API.
//!
//! The two that need a privilege (restart, shut down) ask for
//! `SeShutdownPrivilege` first. An interactive user holds it but has it
//! disabled, and `ExitWindowsEx` fails silently without it — the row would
//! look like it did nothing.

use anyhow::{Result, bail};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND},
    Security::{
        AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    },
    System::{
        Threading::{GetCurrentProcess, OpenProcessToken},
        Shutdown::{
            EWX_FORCEIFHUNG, EWX_LOGOFF, EWX_POWEROFF, EWX_REBOOT, EXIT_WINDOWS_FLAGS,
            ExitWindowsEx, LockWorkStation,
        },
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};
use windows::core::{HSTRING, w};

use crate::search::Action;

/// Runs one verb. Blocking for at most a few milliseconds, except empty-trash,
/// which pumps a dialog and belongs on a worker.
pub fn run(action: Action, owner: HWND) -> Result<()> {
    match action {
        // SAFETY: No arguments, no handles.
        Action::Lock => unsafe { LockWorkStation() }.map_err(Into::into),
        // SAFETY: No handles; the call only asks the power manager.
        Action::Sleep => {
            if unsafe { windows::Win32::System::Power::SetSuspendState(false, false, false) } {
                Ok(())
            } else {
                bail!("电源管理器拒绝了睡眠请求")
            }
        }
        // Hibernation writes RAM to disk and powers off, so it exists only when
        // Windows has the feature enabled. With it off, `SetSuspendState(TRUE)`
        // just returns FALSE — asking the power manager first turns a click that
        // looks broken into a message that says what is missing.
        Action::Hibernate => {
            if !hibernation_enabled() {
                bail!(
                    "本机未启用休眠：需要在管理员命令行执行 powercfg /hibernate on，\
                     它会在系统盘生成约四成内存大小的 hiberfil.sys"
                );
            }
            // SAFETY: No handles; the call only asks the power manager.
            if unsafe { windows::Win32::System::Power::SetSuspendState(true, false, false) } {
                Ok(())
            } else {
                bail!("电源管理器拒绝了休眠请求")
            }
        }
        Action::SignOut => exit_windows(EWX_LOGOFF),
        Action::Restart => exit_windows(EXIT_WINDOWS_FLAGS(EWX_REBOOT.0 | EWX_FORCEIFHUNG.0)),
        Action::Shutdown => exit_windows(EXIT_WINDOWS_FLAGS(EWX_POWEROFF.0 | EWX_FORCEIFHUNG.0)),
        Action::Mute => {
            // COM is initialized on the dock's UI thread; this is the same
            // endpoint the control centre drives.
            let mut watch = crate::status::AudioWatch::new(0, 0)
                .ok_or_else(|| anyhow::anyhow!("找不到默认扬声器"))?;
            watch
                .toggle_mute()
                .map(|_| ())
                .ok_or_else(|| anyhow::anyhow!("音量端点没有响应"))
        }
        Action::EmptyTrash => {
            crate::recycle_bin::empty(owner);
            Ok(())
        }
        Action::TaskManager => shell_exec("taskmgr.exe"),
        Action::ControlPanel => shell_exec("control.exe"),
        Action::Terminal => shell_exec("wt.exe").or_else(|_| shell_exec("cmd.exe")),
    }
}

/// Whether this verb can do anything on this machine.
///
/// Only hibernation has a precondition the system may be missing: with the
/// feature off, `SetSuspendState(TRUE)` reports nothing and returns FALSE, so
/// the row is better shown greyed out than offered as if it worked. Every other
/// verb depends on state the user can change while using it (a speaker that is
/// present, a session that is unlocked), not on a feature that is simply absent.
#[must_use]
pub fn available(action: Action) -> bool {
    match action {
        Action::Hibernate => hibernation_enabled(),
        _ => true,
    }
}

/// Whether Windows has hibernation on: S4 support plus an actual hibernation
/// file. `powercfg /hibernate off` removes the file and leaves `SystemS4` true,
/// which is why both are checked.
fn hibernation_enabled() -> bool {
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: `caps` is a local the call fills; no handles involved.
    let known = unsafe { GetPwrCapabilities(&raw mut caps) };
    // An unreadable capability set is not evidence of a missing feature, so it
    // does not disable the row.
    !known || (caps.SystemS4 && caps.HiberFilePresent)
}

/// Opens a `ms-settings:` page, a classic system tool (`cmd:<exe>[|<args>]`),
/// or any shell URI/path. When a `ms-settings:` URI fails (e.g. `0x80040900` on
/// stripped Windows builds without Settings protocol association), falls back
/// automatically to its classic `.cpl`/`.msc`/`.exe` counterpart if known.
pub fn open_uri(uri: &str) -> Result<()> {
    if let Some(rest) = uri.strip_prefix("cmd:") {
        let (exe, args) = match rest.split_once('|') {
            Some((e, a)) => (e, Some(a)),
            None => (rest, None),
        };
        if shell_exec_with_args(exe, args) {
            return Ok(());
        }
        bail!("无法启动系统工具：{exe}");
    }
    // Disk files go through our in-process association resolver and never
    // fall back to `ShellExecuteExW` (which raises the ghost `OpenWith.exe`).
    let path = std::path::Path::new(uri);
    if path.is_file() {
        return crate::open::open(path)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!("无法打开文件：{uri}（{error:#}）"));
    }
    if shell_exec_with_args(uri, None) {
        return Ok(());
    }
    if let Some(fallback) = crate::search::setting_fallback(uri) {
        return open_uri(fallback);
    }
    bail!("无法打开目标：{uri}")
}

fn shell_exec(file: &str) -> Result<()> {
    if shell_exec_with_args(file, None) {
        Ok(())
    } else {
        bail!("无法启动：{file}")
    }
}

fn shell_exec_with_args(file: &str, args: Option<&str>) -> bool {
    let file_h = HSTRING::from(file);
    let args_h = args.map(HSTRING::from);
    // SAFETY: Local HSTRINGs live for the duration of `ShellExecuteW`.
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &file_h,
            args_h.as_ref().map(|s| windows::core::PCWSTR(s.as_ptr())).unwrap_or(windows::core::PCWSTR::null()),
            None,
            SW_SHOWNORMAL,
        )
    };
    (hinst.0 as isize) > 32
}

/// `ExitWindowsEx` with the shutdown privilege enabled for this process.
fn exit_windows(flags: EXIT_WINDOWS_FLAGS) -> Result<()> {
    enable_shutdown_privilege()?;
    // SAFETY: The privilege is enabled above; the call takes no pointers.
    unsafe { ExitWindowsEx(flags, Default::default()) }.map_err(Into::into)
}

/// Turns on `SeShutdownPrivilege`. It is present but disabled for every
/// interactive user, which is why the call fails with access denied.
fn enable_shutdown_privilege() -> Result<()> {
    // SAFETY: The token is ours and is closed on every path; the privilege
    // name is a static string and the structs outlive their calls.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        )?;
        let result = (|| -> Result<()> {
            let mut luid = Default::default();
            LookupPrivilegeValueW(None, w!("SeShutdownPrivilege"), &raw mut luid)?;
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            AdjustTokenPrivileges(
                token,
                false,
                Some(&raw const privileges),
                0,
                None,
                None,
            )?;
            Ok(())
        })();
        let _ = CloseHandle(token);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_flag_composition_keeps_both_bits() {
        let flags = EXIT_WINDOWS_FLAGS(EWX_REBOOT.0 | EWX_FORCEIFHUNG.0);
        assert_eq!(flags.0, EWX_REBOOT.0 | EWX_FORCEIFHUNG.0);
        assert_ne!(flags.0, EWX_REBOOT.0);
    }
}
