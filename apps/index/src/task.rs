//! Registering the service with Task Scheduler.
//!
//! A scheduled task rather than a Windows service: this is a single-user
//! desktop, the index is worthless before someone logs in, and a service means
//! `ServiceMain`, a handler table and the SCM handshake — a few hundred lines
//! that fail in ways that are hard to diagnose and easy to avoid.
//!
//! The definition goes through `schtasks /XML` rather than command-line flags
//! because `schtasks /Create` cannot express `ExecutionTimeLimit`. Without
//! `PT0S` the task is killed after seventy-two hours, which for a service that
//! is supposed to run until logout is a silent time bomb.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Name shown in Task Scheduler.
pub const TASK_NAME: &str = "Winova Index";

/// Temporary file the definition is written to before `schtasks` reads it.
const DEFINITION: &str = "winova-index-task.xml";

/// Register the task and start it once.
///
/// # Errors
///
/// If the definition cannot be written or `schtasks` rejects it. Rejection
/// under a normal account is expected: creating a SYSTEM task needs elevation.
pub fn install() -> Result<()> {
    let exe = std::env::current_exe().context("定位自身路径")?;
    let path = std::env::temp_dir().join(DEFINITION);
    write_utf16(&path, &definition(&exe))?;

    let status = Command::new("schtasks")
        .args(["/Create", "/TN", TASK_NAME, "/XML"])
        .arg(&path)
        .arg("/F")
        .status()
        .context("调用 schtasks")?;
    let _ = std::fs::remove_file(&path);

    if !status.success() {
        bail!("schtasks /Create 失败（{status}），该操作需要管理员权限");
    }

    // Start now as well: waiting for the next logon would leave the panel
    // without an index until the user reboots.
    let _ = Command::new("schtasks")
        .args(["/Run", "/TN", TASK_NAME])
        .status();

    println!("已注册计划任务「{TASK_NAME}」并启动。");
    Ok(())
}

/// Stop and unregister the task.
///
/// # Errors
///
/// If `schtasks` reports a failure. A task that does not exist is not treated
/// as an error by `schtasks /Delete /F`, which is what we want.
pub fn uninstall() -> Result<()> {
    let _ = Command::new("schtasks")
        .args(["/End", "/TN", TASK_NAME])
        .status();
    let status = Command::new("schtasks")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .status()
        .context("调用 schtasks")?;
    if !status.success() {
        bail!("schtasks /Delete 失败（{status}）");
    }
    println!("已删除计划任务「{TASK_NAME}」。");
    Ok(())
}

/// Print whether the task exists and when it last ran.
///
/// # Errors
///
/// If `schtasks` cannot be run at all.
pub fn status() -> Result<()> {
    let output = Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME, "/FO", "LIST", "/V"])
        .output()
        .context("调用 schtasks")?;
    if output.status.success() {
        print!("{}", String::from_utf8_lossy(&output.stdout));
    } else {
        println!("未注册计划任务「{TASK_NAME}」。");
    }
    Ok(())
}

fn write_utf16(path: &Path, text: &str) -> Result<()> {
    // `schtasks /XML` expects Unicode; UTF-16LE with a BOM is what Task
    // Scheduler itself exports, and it removes any question about codepage.
    let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(path, bytes).with_context(|| format!("写入 {}", path.display()))
}

fn definition(exe: &Path) -> String {
    let command = escape_xml(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Winova file index</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT15S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>--serve</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_runs_the_binary_in_serve_mode() {
        let xml = definition(Path::new(r"C:\Tools\winova-index.exe"));
        assert!(xml.contains("<Arguments>--serve</Arguments>"));
        assert!(xml.contains(r"<Command>C:\Tools\winova-index.exe</Command>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(xml.contains("<UserId>S-1-5-18</UserId>"));
    }

    #[test]
    fn ampersands_in_paths_are_escaped() {
        let xml = definition(Path::new(r"C:\Tools & Bin\index.exe"));
        assert!(xml.contains(r"C:\Tools &amp; Bin\index.exe"));
        assert!(!xml.contains("Tools & Bin"));
    }
}
