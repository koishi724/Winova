//! Lightweight 60-second idle cache daemon for CLI `tree` / `act` / `windows`.
//!
//! Listens on `\\.\pipe\WinovaAgentCli`, one length-prefixed JSON request and
//! response per connection. Keeps the MTA UIA thread and its `e1`/`e2` element
//! reference cache warm across short CLI invocations, then exits after 60s of
//! inactivity so an idle machine carries zero resident footprint.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, SetNamedPipeHandleState,
};
use windows::core::PCWSTR;

pub const PIPE_NAME: &str = r"\\.\pipe\WinovaAgentCli";
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_WAIT_BUDGET: Duration = Duration::from_millis(400);
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_frame(w: &mut File, value: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|e| std::io::Error::other(e.to_string()))?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

fn read_frame(r: &mut File) -> std::io::Result<Value> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr)?;
    let len = u32::from_le_bytes(hdr) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid daemon frame size {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

/// Executes one daemon request through the shared MCP tool dispatcher.
/// Unit-testable without a pipe.
pub fn handle_request(req: &Value) -> Value {
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    let empty = json!({});
    let args = req.get("args").unwrap_or(&empty);
    let tool = match op {
        "windows" => "winova_list_windows",
        "tree" => "winova_ui_tree",
        "act" => "winova_ui_action",
        other => {
            return json!({ "ok": false, "data": { "error": format!("unknown daemon op '{other}'") } });
        }
    };
    let (data, is_err) = crate::protocol::dispatch_tool(tool, args);
    json!({ "ok": !is_err, "data": data })
}

fn create_pipe() -> windows::core::Result<windows::Win32::Foundation::HANDLE> {
    let name = wide_null(PIPE_NAME);
    // SAFETY: Wide NUL-terminated pipe name; fresh server instance per accept.
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT,
            16,
            65536,
            65536,
            0,
            None,
        )
    };
    if h == windows::Win32::Foundation::INVALID_HANDLE_VALUE {
        Err(windows::core::Error::from_thread())
    } else {
        Ok(h)
    }
}

/// Runs the daemon loop until `idle` elapses without any connection.
/// Returns normally when the idle budget expires (never calls `exit` itself).
pub fn run_idle_loop(idle: Duration) {
    let mut last_activity = Instant::now();
    while last_activity.elapsed() < idle {
        let Ok(handle) = create_pipe() else {
            thread::sleep(Duration::from_millis(200));
            continue;
        };
        // SAFETY: `handle` is a freshly created non-blocking pipe instance.
        let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok() || {
            let code = std::io::Error::last_os_error().raw_os_error();
            // ERROR_PIPE_CONNECTED (535) or ERROR_NO_DATA (232, client already connected).
            matches!(code, Some(535) | Some(232))
        };
        if !connected {
            thread::sleep(Duration::from_millis(100));
            // SAFETY: Owned by this iteration, closed exactly once here.
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            continue;
        }

        // Switch the connected instance to blocking mode for deterministic reads.
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE;
        // SAFETY: `handle` is connected and valid.
        unsafe {
            let _ = SetNamedPipeHandleState(handle, Some(&mode), None, None);
        }
        // SAFETY: Ownership of the HANDLE transfers into `File` so `Drop` closes it.
        let mut file: File = unsafe { File::from_raw_handle(handle.0) };
        if let Ok(req) = read_frame(&mut file) {
            let resp = handle_request(&req);
            let _ = write_frame(&mut file, &resp);
        }
        // SAFETY: `file` still owns the handle; disconnect before drop closes it.
        unsafe {
            let _ = DisconnectNamedPipe(windows::Win32::Foundation::HANDLE(
                file.as_raw_handle() as *mut core::ffi::c_void,
            ));
        }
        last_activity = Instant::now();
    }
}

pub fn run_daemon() {
    run_idle_loop(IDLE_TIMEOUT);
    std::process::exit(0);
}

fn try_connect_once() -> Option<File> {
    OpenOptions::new().read(true).write(true).open(Path::new(PIPE_NAME)).ok()
}

fn launch_daemon_process() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe)
            .arg("--daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

/// Sends one request to the warm daemon, auto-starting it (hidden window) if the
/// pipe is absent. Waits at most ~400ms; returns `None` on any failure so the
/// caller can run in-process without ever surfacing a pipe error.
pub fn query_daemon(request: &Value) -> Option<Value> {
    // Retry an existing pipe immediately; spawn at most once if absent.
    if let Some(mut f) = try_connect_once()
        && write_frame(&mut f, request).is_ok()
        && let Ok(resp) = read_frame(&mut f)
    {
        return Some(resp["data"].clone());
    }

    launch_daemon_process();
    let started = Instant::now();
    while started.elapsed() < CONNECT_WAIT_BUDGET {
        if let Some(mut f) = try_connect_once() {
            if write_frame(&mut f, request).is_ok()
                && let Ok(resp) = read_frame(&mut f)
            {
                return Some(resp["data"].clone());
            }
            // Connected instance was still finishing a previous request; retry.
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_router_maps_ops_and_rejects_unknown() {
        let r = handle_request(&json!({"op": "bogus"}));
        assert_eq!(r["ok"], false);
        assert!(r["data"]["error"].as_str().unwrap().contains("unknown daemon op"));

        // Invalid hwnd still routes through the real tool without panicking.
        let r = handle_request(&json!({"op": "tree", "args": {"hwnd": -123456}}));
        assert_eq!(r["ok"], false);
    }

    #[test]
    fn pipe_name_is_fixed_and_idle_is_60s() {
        assert_eq!(PIPE_NAME, r"\\.\pipe\WinovaAgentCli");
        assert_eq!(IDLE_TIMEOUT, Duration::from_secs(60));
        assert_eq!(CONNECT_WAIT_BUDGET, Duration::from_millis(400));
    }
}
