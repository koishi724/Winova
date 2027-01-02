//! Lightweight local Named Pipe IPC protocol and clipboard helpers shared
//! between `winova.exe` (Dynamic Island), `winova-drop.exe` (Phone Light-Sync),
//! `winova-ai.exe` (AI Office Assistant), and CLI hooks (`Claude Code`, `Codex`,
//! `OpenCode`).
//!
//! Design goals:
//! - Zero background polling: server blocks in `ConnectNamedPipe` (0% idle CPU).
//! - Fire-and-forget JSON-lines over `\\.\pipe\WinovaIsland`.
//! - Sensitive clipboard writes set Microsoft's standard exclusion formats so
//!   SMS OTPs never pollute Winova's clipboard history or cloud clipboard.

use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_CONNECTED, GENERIC_WRITE, GetLastError, HANDLE,
    HGLOBAL, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows::core::{PCWSTR, w};

/// Named pipe path listened on by `winova.exe` when the Dynamic Island is on.
pub const PIPE_NAME: &str = r"\\.\pipe\WinovaIsland";

/// Reverse control pipe used by the Dynamic Island to send Answer/Reject/Dismiss
/// commands back to the on-demand Bluetooth bridge (`winova-bt.exe`).
pub const BT_CONTROL_PIPE: &str = r"\\.\pipe\WinovaBtControl";

/// Control command sent from the Dynamic Island to `winova-bt.exe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BtControlCommand {
    AnswerCall,
    RejectCall,
    DismissNotification { uid: u32 },
}

const CF_UNICODETEXT: u32 = 13;

/// Supported AI coding/office agent tools displayed in the Dynamic Island.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTool {
    ClaudeCode,
    Codex,
    WorkBuddy,
    Antigravity,
    OpenCode,
    Custom(String),
}

impl AgentTool {
    /// Parses loose tool names from CLI hooks, notifications, or process names.
    #[must_use]
    pub fn from_loose(raw: &str) -> Self {
        let low = raw.trim().to_ascii_lowercase();
        if low.contains("claude") {
            Self::ClaudeCode
        } else if low.contains("codex") || low.contains("openai") {
            Self::Codex
        } else if low.contains("workbuddy") || low.contains("work_buddy") || low.contains("work buddy") {
            Self::WorkBuddy
        } else if low.contains("antigravity") || low.contains("agy") {
            Self::Antigravity
        } else if low.contains("opencode") || low.contains("open_code") || low.contains("open code") {
            Self::OpenCode
        } else if low.is_empty() {
            Self::Custom("AI".to_owned())
        } else {
            Self::Custom(raw.trim().to_owned())
        }
    }

    /// Detects whether a notification app name / app_id belongs to a known AI tool.
    #[must_use]
    pub fn detect_from_app(app: &str, app_id: &str, title: &str) -> Option<Self> {
        let combined = format!("{app} {app_id} {title}").to_ascii_lowercase();
        if combined.contains("antigravity") {
            Some(Self::Antigravity)
        } else if combined.contains("workbuddy") || combined.contains("work buddy") {
            Some(Self::WorkBuddy)
        } else if combined.contains("claude code") || combined.contains("claude") {
            Some(Self::ClaudeCode)
        } else if combined.contains("codex") {
            Some(Self::Codex)
        } else if combined.contains("opencode") {
            Some(Self::OpenCode)
        } else {
            None
        }
    }

    /// Human-readable short display name.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::WorkBuddy => "WorkBuddy",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// Compact 1–2 char monogram badge drawn inside the circular/squircle pill.
    #[must_use]
    pub fn monogram(&self) -> &str {
        match self {
            Self::ClaudeCode => "C",
            Self::Codex => "Cx",
            Self::WorkBuddy => "W",
            Self::Antigravity => "A",
            Self::OpenCode => "OC",
            Self::Custom(name) => name.get(..1).unwrap_or("A"),
        }
    }

    /// Signature RGB brand accent color `(r, g, b)`.
    #[must_use]
    pub fn accent_rgb(&self) -> (u8, u8, u8) {
        match self {
            Self::ClaudeCode => (217, 119, 87),   // Anthropic terracotta
            Self::Codex => (16, 163, 127),        // OpenAI emerald
            Self::WorkBuddy => (99, 102, 241),    // Indigo
            Self::Antigravity => (66, 133, 244),  // Google blue
            Self::OpenCode => (168, 85, 247),     // Vivid violet
            Self::Custom(_) => (56, 189, 248),    // Sky cyan
        }
    }

    /// Whether a foreground window title or executable name corresponds to this
    /// agent tool (used to auto-dismiss `[AI | ✓]` when the user switches back).
    #[must_use]
    pub fn matches_foreground(&self, title: &str, exe: &str, hint: Option<&str>) -> bool {
        let t = title.to_ascii_lowercase();
        let e = exe.to_ascii_lowercase();
        if let Some(h) = hint {
            let hl = h.trim().to_ascii_lowercase();
            if !hl.is_empty() && (t.contains(&hl) || e.contains(&hl)) {
                return true;
            }
        }
        match self {
            Self::ClaudeCode => {
                t.contains("claude")
                    || e.contains("claude")
                    || (t.contains("claude") && is_terminal_exe(&e))
            }
            Self::Codex => t.contains("codex") || e.contains("codex"),
            Self::WorkBuddy => t.contains("workbuddy") || e.contains("workbuddy"),
            Self::Antigravity => t.contains("antigravity") || e.contains("antigravity"),
            Self::OpenCode => t.contains("opencode") || e.contains("opencode"),
            Self::Custom(name) => {
                let nl = name.to_ascii_lowercase();
                !nl.is_empty() && (t.contains(&nl) || e.contains(&nl))
            }
        }
    }
}

fn is_terminal_exe(exe_lower: &str) -> bool {
    exe_lower.contains("windowsterminal")
        || exe_lower.contains("pwsh")
        || exe_lower.contains("powershell")
        || exe_lower.contains("wezterm")
        || exe_lower.contains("alacritty")
        || exe_lower.contains("code.exe")
        || exe_lower.contains("cursor.exe")
}

/// Lifecycle state of an AI agent activity in the Dynamic Island.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunState {
    Running,
    Waiting,
    Done,
    Clear,
}

impl AgentRunState {
    #[must_use]
    pub fn from_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" | "start" | "working" | "busy" | "in_progress" => Self::Running,
            "waiting" | "approval" | "confirm" | "permission" | "input" | "ask" => Self::Waiting,
            "done" | "complete" | "completed" | "finished" | "stop" | "success" => Self::Done,
            "clear" | "dismiss" | "cancel" | "idle" => Self::Clear,
            _ => Self::Running,
        }
    }
}

/// Visual category for transient Dynamic Island toasts / progress cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastKind {
    Bluetooth,
    Focus,
    Drop,
    Clipboard,
    Ai,
    Sms,
    Call,
    Lock,
    Info,
}

/// Lifecycle state of an incoming phone call mirrored to the Dynamic Island.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallState {
    Ringing,
    Answered,
    Ended,
}

/// A single event pushed to the Dynamic Island over `\\.\pipe\WinovaIsland`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IslandEvent {
    AgentState {
        tool: AgentTool,
        state: AgentRunState,
        #[serde(default)]
        title: String,
        #[serde(default)]
        subtitle: String,
        #[serde(default)]
        window_hint: Option<String>,
        #[serde(default)]
        artifact_path: Option<String>,
    },
    SmsOtp {
        sender: String,
        code: String,
        #[serde(default)]
        preview: String,
        #[serde(default)]
        auto_copied: bool,
    },
    Toast {
        kind: ToastKind,
        title: String,
        #[serde(default)]
        subtitle: String,
        #[serde(default = "default_toast_ms")]
        duration_ms: u32,
    },
    Progress {
        id: String,
        kind: ToastKind,
        title: String,
        #[serde(default)]
        subtitle: String,
        /// `0.0..=1.0`, or negative for indeterminate pulse.
        #[serde(default)]
        fraction: f32,
        #[serde(default)]
        done: bool,
        #[serde(default)]
        artifact_path: Option<String>,
    },
    IncomingCall {
        caller: String,
        #[serde(default)]
        number: String,
        state: CallState,
    },
    LockCountdown {
        /// Remaining seconds before auto-lock (`0` clears/cancels the countdown).
        seconds_left: u32,
        #[serde(default)]
        device_name: String,
    },
    QrShare {
        title: String,
        #[serde(default)]
        subtitle: String,
        url: String,
        #[serde(default)]
        qr_svg: String,
    },
    Clear {
        #[serde(default)]
        id: Option<String>,
    },
    /// High-risk AI Agent action awaiting explicit user approval in the Dynamic Island.
    AgentApprovalRequest {
        /// Unique request id; reply pipe is `\\.\pipe\WinovaApproval_<id>`.
        id: String,
        tool: AgentTool,
        title: String,
        #[serde(default)]
        detail: String,
        #[serde(default = "default_approval_timeout")]
        timeout_secs: u32,
    },
}

fn default_toast_ms() -> u32 {
    2400
}

/// Default approval timeout in seconds (used by serde and MCP tool defaults).
#[must_use]
pub fn default_approval_timeout() -> u32 {
    60
}

/// Parses CLI hook arguments after `--island-hook`, e.g.:
/// `winova --island-hook claude_code done "构建完成" "3 个文件已更新"`
/// `winova --island-hook --tool codex --state waiting --title "需要确认"`
/// `winova --island-hook --json '{"type":"agent_state",...}'`
#[must_use]
pub fn parse_cli_hook_args(args: &[&str]) -> Option<IslandEvent> {
    if args.is_empty() {
        return None;
    }
    if args.len() >= 2 && args[0] == "--json" {
        return serde_json::from_str::<IslandEvent>(args[1]).ok();
    }
    if args[0].starts_with('{') {
        return serde_json::from_str::<IslandEvent>(args[0]).ok();
    }
    let mut tool: Option<String> = None;
    let mut state: Option<String> = None;
    let mut title = String::new();
    let mut subtitle = String::new();
    let mut window_hint: Option<String> = None;
    let mut artifact_path: Option<String> = None;
    let mut positional: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--tool" | "-t" if i + 1 < args.len() => {
                tool = Some(args[i + 1].to_owned());
                i += 2;
            }
            "--state" | "-s" if i + 1 < args.len() => {
                state = Some(args[i + 1].to_owned());
                i += 2;
            }
            "--title" | "-m" if i + 1 < args.len() => {
                title = args[i + 1].to_owned();
                i += 2;
            }
            "--subtitle" if i + 1 < args.len() => {
                subtitle = args[i + 1].to_owned();
                i += 2;
            }
            "--window" if i + 1 < args.len() => {
                window_hint = Some(args[i + 1].to_owned());
                i += 2;
            }
            "--artifact" if i + 1 < args.len() => {
                artifact_path = Some(args[i + 1].to_owned());
                i += 2;
            }
            other => {
                positional.push(other);
                i += 1;
            }
        }
    }

    let tool_str = tool
        .as_deref()
        .or_else(|| positional.first().copied())
        .unwrap_or("claude_code");
    let state_str = state
        .as_deref()
        .or_else(|| positional.get(1).copied())
        .unwrap_or("done");
    if title.is_empty()
        && let Some(t) = positional.get(2)
    {
        title = (*t).to_owned();
    }
    if subtitle.is_empty()
        && let Some(s) = positional.get(3)
    {
        subtitle = (*s).to_owned();
    }

    Some(IslandEvent::AgentState {
        tool: AgentTool::from_loose(tool_str),
        state: AgentRunState::from_loose(state_str),
        title,
        subtitle,
        window_hint,
        artifact_path,
    })
}

/// Sends a single `IslandEvent` to the running `winova.exe` Dynamic Island pipe.
/// Returns quickly with an error if the Dynamic Island is disabled or not running.
pub fn send_event(event: &IslandEvent) -> io::Result<()> {
    send_json_line(PIPE_NAME, event)
}

/// Sends a control command from the Dynamic Island to `winova-bt.exe`.
/// Fails fast when `winova-bt.exe` is not running.
pub fn send_bt_control(cmd: &BtControlCommand) -> io::Result<()> {
    send_json_line(BT_CONTROL_PIPE, cmd)
}

fn send_json_line<T: Serialize>(pipe_name: &str, payload: &T) -> io::Result<()> {
    let mut line = serde_json::to_string(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    line.push('\n');

    let pipe_wide = wide_null(pipe_name);
    // Brief wait (up to 150ms) in case a previous client is disconnecting.
    // SAFETY: `pipe_wide` is NUL-terminated UTF-16.
    let _ = unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), 150) };

    // SAFETY: Opening a local named pipe with write access.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(pipe_wide.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| io::Error::new(io::ErrorKind::NotConnected, e))?;

    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "invalid named pipe handle",
        ));
    }

    let bytes = line.as_bytes();
    let mut written = 0u32;
    // SAFETY: `handle` is valid and `bytes` stays live for the call.
    let write_res = unsafe { WriteFile(handle, Some(bytes), Some(&raw mut written), None) };
    // SAFETY: Flushing and closing our own handle.
    unsafe {
        let _ = FlushFileBuffers(handle);
        let _ = CloseHandle(handle);
    }
    write_res.map_err(|e| io::Error::other(e))?;
    Ok(())
}

/// Background Named Pipe server inside `winova-bt.exe` receiving
/// [`BtControlCommand`]s from the Dynamic Island with 0% idle CPU.
pub struct BtControlServer {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl BtControlServer {
    pub fn start(on_cmd: impl Fn(BtControlCommand) + Send + 'static) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("winova-bt-control".into())
            .spawn(move || run_bt_control_loop(stop_flag, on_cmd))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }
}

impl Drop for BtControlServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let pipe_wide = wide_null(BT_CONTROL_PIPE);
        // SAFETY: Unblocking our own listener pipe.
        unsafe {
            if let Ok(h) = CreateFileW(
                PCWSTR(pipe_wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            ) && h != INVALID_HANDLE_VALUE
            {
                let _ = CloseHandle(h);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn run_bt_control_loop(
    stop: Arc<AtomicBool>,
    on_cmd: impl Fn(BtControlCommand) + Send + 'static,
) {
    let pipe_wide = wide_null(BT_CONTROL_PIPE);
    while !stop.load(Ordering::Acquire) {
        // SAFETY: Standard inbound byte-stream named pipe creation.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_INBOUND.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                0,
                8 * 1024,
                0,
                None,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }

        // SAFETY: Blocking wait for a client connection; 0% CPU while idle.
        let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;

        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(handle);
                let _ = CloseHandle(handle);
            }
            break;
        }

        if connected {
            let mut acc = Vec::<u8>::with_capacity(256);
            let mut buf = [0u8; 1024];
            loop {
                let mut read = 0u32;
                // SAFETY: Reading into stack buffer from valid connected pipe.
                let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&raw mut read), None) };
                if ok.is_err() || read == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..read as usize]);
                while let Some(nl) = acc.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = acc.drain(..=nl).collect();
                    if let Ok(text) = std::str::from_utf8(&line)
                        && let Ok(cmd) = serde_json::from_str::<BtControlCommand>(text.trim())
                    {
                        on_cmd(cmd);
                    }
                }
                if acc.len() > 32 * 1024 {
                    acc.clear();
                }
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// Background Named Pipe server receiving `IslandEvent` JSON lines with 0% idle CPU.
pub struct PipeServer {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PipeServer {
    pub fn start(on_event: impl Fn(IslandEvent) + Send + 'static) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("winova-island-ipc".into())
            .spawn(move || run_pipe_loop(stop_flag, on_event))?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Unblock `ConnectNamedPipe` by briefly connecting as a dummy client.
        let pipe_wide = wide_null(PIPE_NAME);
        // SAFETY: Unblocking our own listener pipe.
        unsafe {
            if let Ok(h) = CreateFileW(
                PCWSTR(pipe_wide.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            ) && h != INVALID_HANDLE_VALUE
            {
                let _ = CloseHandle(h);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn run_pipe_loop(stop: Arc<AtomicBool>, on_event: impl Fn(IslandEvent) + Send + 'static) {
    let pipe_wide = wide_null(PIPE_NAME);
    while !stop.load(Ordering::Acquire) {
        // SAFETY: Standard inbound byte-stream named pipe creation.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_wide.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_INBOUND.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                0,
                16 * 1024,
                0,
                None,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            // Back off briefly if pipe creation fails (e.g. during shutdown).
            thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }

        // SAFETY: Blocking wait for a client connection; 0% CPU while idle.
        let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;

        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(handle);
                let _ = CloseHandle(handle);
            }
            break;
        }

        if connected {
            let mut acc = Vec::<u8>::with_capacity(512);
            let mut buf = [0u8; 2048];
            loop {
                let mut read = 0u32;
                // SAFETY: Reading into stack buffer from valid connected pipe.
                let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&raw mut read), None) };
                if ok.is_err() {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_BROKEN_PIPE {
                        break;
                    }
                    break;
                }
                if read == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..read as usize]);
                if acc.len() > 256 * 1024 {
                    break;
                }
            }
            if let Ok(text) = std::str::from_utf8(&acc) {
                for line in text.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(event) = serde_json::from_str::<IslandEvent>(trimmed) {
                        on_event(event);
                    }
                }
            }
        }

        // SAFETY: Releasing per-connection pipe instance.
        unsafe {
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// Writes UTF-8 text to the Windows clipboard. When `sensitive` is true (e.g.
/// SMS OTP), also writes Microsoft's `ExcludeClipboardContentFromMonitorProcessing`
/// and `CanIncludeInClipboardHistory = 0` so Winova's clipboard history and
/// Windows Cloud Clipboard never store the secret.
pub fn copy_text_to_clipboard(text: &str, sensitive: bool) -> io::Result<()> {
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    for _ in 0..8 {
        // SAFETY: Opening system clipboard for current process.
        if unsafe { OpenClipboard(None) }.is_ok() {
            let res = (|| -> io::Result<()> {
                // SAFETY: Clipboard is open.
                unsafe { EmptyClipboard().map_err(|e| io::Error::other(e))? };
                set_global_bytes(CF_UNICODETEXT, unsafe {
                    std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), byte_len)
                })?;
                if sensitive {
                    let zero = 0u32.to_ne_bytes();
                    let exclude = unsafe {
                        RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"))
                    };
                    if exclude != 0 {
                        let _ = set_global_bytes(exclude, &zero);
                    }
                    let history =
                        unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
                    if history != 0 {
                        let _ = set_global_bytes(history, &zero);
                    }
                    let cloud =
                        unsafe { RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")) };
                    if cloud != 0 {
                        let _ = set_global_bytes(cloud, &zero);
                    }
                }
                Ok(())
            })();
            // SAFETY: Balanced with `OpenClipboard`.
            unsafe {
                let _ = CloseClipboard();
            }
            return res;
        }
        thread::sleep(std::time::Duration::from_millis(12));
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "could not open clipboard",
    ))
}

/// Reads plain Unicode text from the Windows clipboard, if present.
#[must_use]
pub fn read_clipboard_text() -> Option<String> {
    for _ in 0..6 {
        // SAFETY: Opening clipboard for read-only inspection.
        if unsafe { OpenClipboard(None) }.is_ok() {
            let out = (|| -> Option<String> {
                let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }.ok()?;
                if handle.is_invalid() {
                    return None;
                }
                let hglobal = HGLOBAL(handle.0);
                let size = unsafe { GlobalSize(hglobal) };
                if size < 2 {
                    return None;
                }
                let ptr = unsafe { GlobalLock(hglobal) };
                if ptr.is_null() {
                    return None;
                }
                let units = unsafe {
                    std::slice::from_raw_parts(ptr.cast::<u16>(), size / 2)
                };
                let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let text = String::from_utf16_lossy(&units[..len]);
                let _ = unsafe { GlobalUnlock(hglobal) };
                Some(text)
            })();
            unsafe {
                let _ = CloseClipboard();
            }
            return out;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    None
}

fn set_global_bytes(format: u32, bytes: &[u8]) -> io::Result<()> {
    // SAFETY: Allocates moveable global memory transferred to the clipboard.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
        .map_err(|e| io::Error::other(e))?;
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err(io::Error::other("GlobalLock failed"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(hglobal);
        SetClipboardData(format, Some(HANDLE(hglobal.0))).map_err(|e| io::Error::other(e))?;
    }
    Ok(())
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reverse reply payload sent by the Dynamic Island when the user clicks
/// Allow / Deny on an `AgentApprovalRequest` card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalReply {
    pub id: String,
    pub approved: bool,
    #[serde(default)]
    pub reason: String,
}

/// Named pipe path for the reverse approval reply of request `id`.
/// Sanitizes the id to ASCII alphanumeric / `-` / `_` (max 48 chars) so path
/// separators or pipe wildcards can never escape the pipe namespace.
#[must_use]
pub fn approval_reply_pipe_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    format!(r"\\.\pipe\WinovaApproval_{safe}")
}

/// Sends one `ApprovalReply` line to the approval requester's reverse pipe.
/// Waits up to 800 ms for the listener to create the pipe instance.
pub fn send_approval_reply(reply: &ApprovalReply) -> bool {
    let pipe_name = approval_reply_pipe_name(&reply.id);
    let pipe_wide = wide_null(&pipe_name);
    // SAFETY: read-only wait for a local named pipe instance.
    let _ = unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), 800) };
    send_json_line(&pipe_name, reply).is_ok()
}

fn timeout_reply(id: &str, reason: &str) -> ApprovalReply {
    ApprovalReply {
        id: id.to_owned(),
        approved: false,
        reason: reason.to_owned(),
    }
}

fn wake_named_pipe(pipe_name: &str) {
    let pipe_wide = wide_null(pipe_name);
    // SAFETY: briefly connect and close our own listening pipe to unblock
    // `ConnectNamedPipe` so the reader thread can exit without leaking.
    unsafe {
        if let Ok(h) = CreateFileW(
            PCWSTR(pipe_wide.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) && h != INVALID_HANDLE_VALUE
        {
            let _ = CloseHandle(h);
        }
    }
}

/// Pre-created single-shot approval reply pipe. The pipe exists in the kernel
/// immediately after construction, so callers can safely send the Dynamic
/// Island event without racing a user click against pipe creation.
pub struct ApprovalPipe {
    id: String,
    pipe_name: String,
    rx: std::sync::mpsc::Receiver<ApprovalReply>,
    join: Option<JoinHandle<()>>,
}

impl ApprovalPipe {
    /// Blocks up to `timeout` for a reply. On timeout returns
    /// `{ approved: false, reason: "timeout" }` and deterministically joins
    /// the pipe reader thread (no leaked threads or pipe handles).
    #[must_use]
    pub fn wait(mut self, timeout: std::time::Duration) -> ApprovalReply {
        match self.rx.recv_timeout(timeout) {
            Ok(mut reply) => {
                if reply.id.is_empty() {
                    reply.id.clone_from(&self.id);
                }
                self.finish();
                reply
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                self.finish();
                timeout_reply(&self.id, "timeout")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                self.finish();
                timeout_reply(&self.id, "pipe_closed")
            }
        }
    }

    fn finish(&mut self) {
        wake_named_pipe(&self.pipe_name);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for ApprovalPipe {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.finish();
        }
    }
}

/// Creates the single-instance reply pipe synchronously and starts a blocked
/// reader thread that accepts exactly one JSON-line `ApprovalReply`.
pub fn prepare_approval_pipe(id: &str) -> io::Result<ApprovalPipe> {
    use std::sync::mpsc;

    let pipe_name = approval_reply_pipe_name(id);
    let pipe_wide = wide_null(&pipe_name);
    // SAFETY: creating a local inbound byte-mode named pipe owned by the reader thread.
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(pipe_wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_INBOUND.0),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            16 * 1024,
            16 * 1024,
            0,
            None,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let raw_addr = handle.0 as usize;
    let (tx, rx) = mpsc::channel::<ApprovalReply>();
    let join = thread::Builder::new()
        .name("winova-approval-reply".into())
        .spawn(move || {
            use windows::Win32::Foundation::HANDLE;
            let handle = HANDLE(raw_addr as *mut core::ffi::c_void);
            // SAFETY: valid pipe handle owned exclusively by this thread.
            let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
                || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if connected {
                let mut acc = Vec::<u8>::with_capacity(512);
                let mut buf = [0u8; 2048];
                loop {
                    let mut read = 0u32;
                    let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&raw mut read), None) };
                    if ok.is_err() || read == 0 {
                        break;
                    }
                    acc.extend_from_slice(&buf[..read as usize]);
                    if acc.contains(&b'\n') || acc.len() > 64 * 1024 {
                        break;
                    }
                }
                if let Ok(text) = std::str::from_utf8(&acc) {
                    for line in text.lines() {
                        let t = line.trim();
                        if t.is_empty() {
                            continue;
                        }
                        if let Ok(reply) = serde_json::from_str::<ApprovalReply>(t) {
                            let _ = tx.send(reply);
                            break;
                        }
                    }
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(handle);
                let _ = CloseHandle(handle);
            }
        });
    match join {
        Ok(j) => Ok(ApprovalPipe {
            id: id.to_owned(),
            pipe_name,
            rx,
            join: Some(j),
        }),
        Err(e) => {
            // SAFETY: pipe handle was not moved into a thread on spawn failure.
            unsafe {
                let _ = CloseHandle(handle);
            }
            Err(e)
        }
    }
}

/// Convenience wrapper: prepares the reverse pipe and waits up to `timeout`.
/// Prefer [`prepare_approval_pipe`] when sending the event after listener creation.
#[must_use]
pub fn wait_approval_reply(id: &str, timeout: std::time::Duration) -> ApprovalReply {
    match prepare_approval_pipe(id) {
        Ok(pipe) => pipe.wait(timeout),
        Err(_) => timeout_reply(id, "pipe_create_failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_event_roundtrip_json() {
        let ev = IslandEvent::AgentState {
            tool: AgentTool::ClaudeCode,
            state: AgentRunState::Done,
            title: "Build succeeded".into(),
            subtitle: "3 files updated".into(),
            window_hint: Some("WindowsTerminal".into()),
            artifact_path: Some(r"C:\Workspace\report.md".into()),
        };
        let json = serde_json::to_string(&ev).expect("serialize");
        let back: IslandEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(ev, back);
    }

    #[test]
    fn parse_cli_hook_positional_and_flags() {
        let ev = parse_cli_hook_args(&["claude", "done", "Task complete", "0 errors"]).unwrap();
        assert_eq!(
            ev,
            IslandEvent::AgentState {
                tool: AgentTool::ClaudeCode,
                state: AgentRunState::Done,
                title: "Task complete".into(),
                subtitle: "0 errors".into(),
                window_hint: None,
                artifact_path: None,
            }
        );

        let ev2 = parse_cli_hook_args(&[
            "--tool",
            "opencode",
            "--state",
            "waiting",
            "--title",
            "Confirm shell command",
        ])
        .unwrap();
        assert_eq!(
            ev2,
            IslandEvent::AgentState {
                tool: AgentTool::OpenCode,
                state: AgentRunState::Waiting,
                title: "Confirm shell command".into(),
                subtitle: String::new(),
                window_hint: None,
                artifact_path: None,
            }
        );
    }

    #[test]
    fn detect_ai_tools_from_notification_metadata() {
        assert_eq!(
            AgentTool::detect_from_app("Antigravity", "com.google.antigravity", "Done"),
            Some(AgentTool::Antigravity)
        );
        assert_eq!(
            AgentTool::detect_from_app("WorkBuddy", "", "任务已完成"),
            Some(AgentTool::WorkBuddy)
        );
        assert_eq!(
            AgentTool::detect_from_app("WeChat", "Tencent.WeChat", "你好"),
            None
        );
    }

    #[test]
    fn approval_reply_pipe_name_sanitizes_untrusted_ids() {
        let p = approval_reply_pipe_name(r"..\\evil/..:..|*?<>{}");
        assert!(p.starts_with(r"\\.\pipe\WinovaApproval_"));
        let suffix = p.strip_prefix(r"\\.\pipe\WinovaApproval_").unwrap_or("");
        assert!(suffix.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_eq!(approval_reply_pipe_name("abc-123_XYZ"), r"\\.\pipe\WinovaApproval_abc-123_XYZ");
        assert!(approval_reply_pipe_name(&"a".repeat(100)).len() <= r"\\.\pipe\WinovaApproval_".len() + 48);
    }

    #[test]
    fn agent_approval_event_json_contract() {
        let ev = IslandEvent::AgentApprovalRequest {
            id: "req-1".into(),
            tool: AgentTool::ClaudeCode,
            title: "删除文件".into(),
            detail: "确认删除 report.pdf".into(),
            timeout_secs: default_approval_timeout(),
        };
        let j = serde_json::to_string(&ev).expect("ser");
        assert!(j.contains(r#""type":"agent_approval_request""#));
        let v: serde_json::Value = serde_json::from_str(&j).expect("val");
        assert_eq!(v["tool"], "claude_code");
        assert_eq!(v["timeout_secs"], 60);

        // Serde default fills timeout_secs when omitted by older callers.
        let back: IslandEvent = serde_json::from_str(
            r#"{"type":"agent_approval_request","id":"r2","tool":"codex","title":"t"}"#,
        )
        .expect("de");
        match back {
            IslandEvent::AgentApprovalRequest { timeout_secs, detail, .. } => {
                assert_eq!(timeout_secs, 60);
                assert!(detail.is_empty());
            }
            _ => panic!("expected AgentApprovalRequest"),
        }
    }

    #[test]
    fn approval_pipe_end_to_end_approved_and_rejected() {
        // Scenario 1: approved.
        let id1 = format!("test-ok-{}", std::process::id());
        let listener1 = prepare_approval_pipe(&id1).expect("prepare 1");
        let rid1 = id1.clone();
        let sender1 = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            send_approval_reply(&ApprovalReply {
                id: rid1,
                approved: true,
                reason: "user clicked allow".into(),
            })
        });
        let r1 = listener1.wait(std::time::Duration::from_secs(3));
        assert!(sender1.join().unwrap_or(false), "send_approval_reply #1 failed");
        assert!(r1.approved, "expected approved, got {r1:?}");
        assert_eq!(r1.reason, "user clicked allow");

        // Scenario 2: rejected via convenience wrapper.
        let id2 = format!("test-no-{}", std::process::id());
        let rid2 = id2.clone();
        let sender2 = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            send_approval_reply(&ApprovalReply {
                id: rid2,
                approved: false,
                reason: "deny".into(),
            })
        });
        let r2 = wait_approval_reply(&id2, std::time::Duration::from_secs(3));
        assert!(sender2.join().unwrap_or(false), "send_approval_reply #2 failed");
        assert!(!r2.approved);
        assert_eq!(r2.reason, "deny");
    }

    #[test]
    fn approval_pipe_short_timeout_150ms_returns_timeout_without_leaking() {
        let id = format!("test-timeout-{}", std::process::id());
        let start = std::time::Instant::now();
        let r = wait_approval_reply(&id, std::time::Duration::from_millis(150));
        let elapsed = start.elapsed();
        assert!(!r.approved);
        assert_eq!(r.reason, "timeout");
        assert_eq!(r.id, id);
        assert!(elapsed < std::time::Duration::from_secs(2), "timeout join took {elapsed:?}");
    }

    #[test]
    fn approval_pipe_drop_before_reply_wakes_and_joins_thread() {
        let id = format!("test-drop-{}", std::process::id());
        let pipe = prepare_approval_pipe(&id).expect("prepare drop");
        let start = std::time::Instant::now();
        drop(pipe);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }
}
