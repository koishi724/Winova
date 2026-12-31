//! Zero-config, event-driven AI agent activity watcher using Win32
//! `ReadDirectoryChangesW` (0% idle CPU, zero polling).
//!
//! Watches local session log directories of Claude Code, Codex, Antigravity,
//! OpenCode, and WorkBuddy. When a session log is modified, reads only the
//! last ~8 KB tail to classify the turn state (`Running`, `Waiting`, `Done`)
//! and emits a [`winova_island_ipc::IslandEvent::AgentState`] event.

use std::{
    collections::HashMap,
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use serde_json::Value;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
        FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING, ReadDirectoryChangesW,
    },
    System::IO::CancelIoEx,
};
use windows::core::PCWSTR;
use winova_island_ipc::{AgentRunState, AgentTool, IslandEvent};

/// Maximum bytes read from the tail of a modified session log.
/// Large enough to cover long thinking/tool-call JSONL lines without truncation.
const TAIL_BYTES: u64 = 64 * 1024;
/// Quiet period after which OpenCode logs without an explicit end marker settle to `Done`.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Buffer size for `ReadDirectoryChangesW`.
const WATCH_BUF_BYTES: usize = 16 * 1024;

/// A handle to a running background watcher. Dropping it cleanly cancels I/O
/// and joins all watcher threads.
pub struct AgentWatch {
    stop: Arc<AtomicBool>,
    dir_handles: Vec<isize>,
    settle_wake: Arc<(Mutex<SettleState>, Condvar)>,
    threads: Vec<JoinHandle<()>>,
}

#[derive(Default)]
struct SettleState {
    pending: HashMap<AgentTool, PendingSettle>,
}

#[derive(Clone)]
struct PendingSettle {
    deadline: Instant,
    title: String,
    subtitle: String,
    window_hint: Option<String>,
}

struct WatchTarget {
    tool: AgentTool,
    dir: PathBuf,
}

#[derive(Default)]
struct SharedState {
    last_emit: HashMap<AgentTool, AgentRunState>,
    seen_sizes: HashMap<PathBuf, u64>,
    start_time: Option<SystemTime>,
}

impl AgentWatch {
    /// Starts watching all existing local AI agent directories.
    /// Files modified before `start()` are ignored so stale history never fires.
    pub fn start(on_event: impl Fn(IslandEvent) + Send + Sync + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let callback: Arc<dyn Fn(IslandEvent) + Send + Sync + 'static> = Arc::new(on_event);
        let shared = Arc::new(Mutex::new(SharedState {
            start_time: Some(SystemTime::now()),
            ..SharedState::default()
        }));
        let settle_wake = Arc::new((Mutex::new(SettleState::default()), Condvar::new()));

        let mut dir_handles = Vec::new();
        let mut threads = Vec::new();

        for target in discover_targets() {
            let Some(raw_handle) = open_watch_dir(&target.dir) else {
                continue;
            };
            dir_handles.push(raw_handle);

            let stop_flag = Arc::clone(&stop);
            let cb = Arc::clone(&callback);
            let state = Arc::clone(&shared);
            let settle = Arc::clone(&settle_wake);
            let tool = target.tool;
            let dir = target.dir;

            if let Ok(handle) = thread::Builder::new()
                .name(format!("winova-agent-watch-{}", tool_slug(&tool)))
                .spawn(move || {
                    watch_dir_loop(tool, dir, raw_handle, stop_flag, state, settle, cb);
                })
            {
                threads.push(handle);
            } else {
                // SAFETY: Handle was opened above and no thread owns it.
                unsafe {
                    let _ = CloseHandle(HANDLE(raw_handle as *mut _));
                }
                dir_handles.pop();
            }
        }

        // Dedicated quiet-settle thread (blocks on Condvar when idle => 0% CPU).
        let stop_flag = Arc::clone(&stop);
        let cb = Arc::clone(&callback);
        let state = Arc::clone(&shared);
        let settle = Arc::clone(&settle_wake);
        if let Ok(handle) = thread::Builder::new()
            .name("winova-agent-watch-settle".into())
            .spawn(move || settle_loop(stop_flag, state, settle, cb))
        {
            threads.push(handle);
        }

        Self {
            stop,
            dir_handles,
            settle_wake,
            threads,
        }
    }
}

impl Drop for AgentWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for &raw in &self.dir_handles {
            let h = HANDLE(raw as *mut _);
            // SAFETY: Cancelling pending `ReadDirectoryChangesW` on our handle
            // wakes the worker thread immediately so `join()` never blocks.
            unsafe {
                let _ = CancelIoEx(h, None);
            }
        }
        let (_, cvar) = &*self.settle_wake;
        cvar.notify_all();

        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
        for raw in self.dir_handles.drain(..) {
            // SAFETY: All worker threads have exited before closing handles.
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut _));
            }
        }
    }
}

fn discover_targets() -> Vec<WatchTarget> {
    let mut targets = Vec::new();
    let Some(home) = env::var_os("USERPROFILE").map(PathBuf::from) else {
        return targets;
    };

    let claude_root = env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"));
    let codex_root = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));

    let candidates = [
        (AgentTool::ClaudeCode, claude_root.join("projects")),
        (AgentTool::Codex, codex_root.join("sessions")),
        (
            AgentTool::Antigravity,
            home.join(".gemini").join("antigravity").join("brain"),
        ),
        (
            AgentTool::OpenCode,
            home.join(".local").join("share").join("opencode"),
        ),
        (AgentTool::WorkBuddy, home.join(".workbuddy").join("projects")),
    ];

    for (tool, dir) in candidates {
        if dir.is_dir() {
            targets.push(WatchTarget { tool, dir });
        }
    }
    targets
}

fn open_watch_dir(dir: &Path) -> Option<isize> {
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: Opening an existing directory with `FILE_LIST_DIRECTORY` and
    // `FILE_FLAG_BACKUP_SEMANTICS` for `ReadDirectoryChangesW`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    Some(handle.0 as isize)
}

fn watch_dir_loop(
    tool: AgentTool,
    dir: PathBuf,
    raw_handle: isize,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    settle_wake: Arc<(Mutex<SettleState>, Condvar)>,
    on_event: Arc<dyn Fn(IslandEvent) + Send + Sync + 'static>,
) {
    let handle = HANDLE(raw_handle as *mut _);
    // Align buffer for `FILE_NOTIFY_INFORMATION` (4-byte alignment).
    let mut buffer = vec![0u32; WATCH_BUF_BYTES / 4];
    let filter =
        FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_FILE_NAME;

    while !stop.load(Ordering::Acquire) {
        let mut bytes_returned = 0u32;
        let byte_slice = unsafe {
            std::slice::from_raw_parts_mut(
                buffer.as_mut_ptr().cast::<u8>(),
                buffer.len() * std::mem::size_of::<u32>(),
            )
        };
        // SAFETY: `handle` is an open directory handle and `byte_slice` stays
        // live until `ReadDirectoryChangesW` returns (or `CancelIoEx` cancels it).
        let ok = unsafe {
            ReadDirectoryChangesW(
                handle,
                byte_slice.as_mut_ptr().cast(),
                byte_slice.len() as u32,
                true,
                filter,
                Some(&raw mut bytes_returned),
                None,
                None,
            )
        };
        if ok.is_err() || stop.load(Ordering::Acquire) {
            break;
        }
        if bytes_returned == 0 {
            continue;
        }

        let rel_paths = parse_notify_buffer(&byte_slice[..bytes_returned as usize]);
        for rel in rel_paths {
            let full_path = dir.join(rel);
            if !is_relevant_log(&tool, &full_path) {
                continue;
            }
            handle_modified_file(&tool, &full_path, &shared, &settle_wake, &on_event);
        }
    }
}

fn parse_notify_buffer(buf: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let header_size = std::mem::size_of::<FILE_NOTIFY_INFORMATION>();
    while offset + header_size <= buf.len() {
        // SAFETY: Buffer is allocated from `Vec<u32>` and offset stays aligned
        // per `NextEntryOffset` documented contract.
        let info = unsafe {
            std::ptr::read_unaligned(buf[offset..].as_ptr().cast::<FILE_NOTIFY_INFORMATION>())
        };
        let name_bytes = info.FileNameLength as usize;
        let name_start = offset + std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
        if name_start + name_bytes <= buf.len() && name_bytes >= 2 {
            let units_len = name_bytes / 2;
            let mut units = Vec::with_capacity(units_len);
            for i in 0..units_len {
                let lo = buf[name_start + i * 2];
                let hi = buf[name_start + i * 2 + 1];
                units.push(u16::from_le_bytes([lo, hi]));
            }
            out.push(PathBuf::from(String::from_utf16_lossy(&units)));
        }
        if info.NextEntryOffset == 0 {
            break;
        }
        let next = offset.saturating_add(info.NextEntryOffset as usize);
        if next <= offset {
            break;
        }
        offset = next;
    }
    out
}

fn is_relevant_log(tool: &AgentTool, path: &Path) -> bool {
    let file_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(n) => n.to_ascii_lowercase(),
        None => return false,
    };
    if file_name.ends_with(".tmp") || file_name.ends_with(".lock") {
        return false;
    }
    match tool {
        AgentTool::Antigravity => file_name == "transcript.jsonl",
        AgentTool::ClaudeCode | AgentTool::Codex | AgentTool::WorkBuddy => {
            file_name.ends_with(".jsonl")
        }
        AgentTool::OpenCode => file_name.ends_with(".jsonl") || file_name.ends_with(".json"),
        AgentTool::Custom(_) => false,
    }
}

fn handle_modified_file(
    tool: &AgentTool,
    path: &Path,
    shared: &Arc<Mutex<SharedState>>,
    settle_wake: &Arc<(Mutex<SettleState>, Condvar)>,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync + 'static>,
) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    let modified = meta.modified().ok();
    let len = meta.len();
    if len == 0 {
        return;
    }

    // Ignore startup history and unchanged sizes.
    {
        let mut st = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let (Some(start), Some(m)) = (st.start_time, modified)
            && m < start
        {
            return;
        }
        if let Some(&prev_len) = st.seen_sizes.get(path)
            && prev_len == len
        {
            return;
        }
        st.seen_sizes.insert(path.to_path_buf(), len);
    }

    let Some(tail) = read_tail(path, len) else {
        return;
    };
    let Some(parsed) = classify_tail(tool, &tail) else {
        return;
    };

    // Only OpenCode (whose older builds may omit explicit turn-end markers) uses
    // the quiet-settle fallback. Antigravity, Claude Code, Codex, and WorkBuddy
    // all emit explicit turn-end markers — using a short timer on them causes
    // false Running <-> Done oscillation during multi-second tool calls.
    if matches!(tool, AgentTool::OpenCode) {
        let (lock, cvar) = &**settle_wake;
        let mut pending = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if parsed.state == AgentRunState::Running && !parsed.explicit_end {
            pending.pending.insert(
                tool.clone(),
                PendingSettle {
                    deadline: Instant::now() + SETTLE_TIMEOUT,
                    title: default_title(tool, AgentRunState::Done).to_owned(),
                    subtitle: parsed.subtitle.clone(),
                    window_hint: parsed.window_hint.clone(),
                },
            );
            cvar.notify_one();
        } else {
            pending.pending.remove(tool);
        }
    }

    emit_throttled(tool, parsed, shared, on_event);
}

fn settle_loop(
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    settle_wake: Arc<(Mutex<SettleState>, Condvar)>,
    on_event: Arc<dyn Fn(IslandEvent) + Send + Sync + 'static>,
) {
    let (lock, cvar) = &*settle_wake;
    while !stop.load(Ordering::Acquire) {
        let ready: Vec<(AgentTool, PendingSettle)> = {
            let mut st = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if stop.load(Ordering::Acquire) {
                break;
            }
            if st.pending.is_empty() {
                drop(cvar.wait(st));
                continue;
            }
            let now = Instant::now();
            let next_deadline = st.pending.values().map(|p| p.deadline).min();
            if let Some(deadline) = next_deadline
                && deadline > now
            {
                drop(cvar.wait_timeout(st, deadline - now));
                continue;
            }
            let expired: Vec<AgentTool> = st
                .pending
                .iter()
                .filter(|(_, p)| p.deadline <= now)
                .map(|(t, _)| t.clone())
                .collect();
            expired
                .into_iter()
                .filter_map(|t| st.pending.remove(&t).map(|p| (t, p)))
                .collect()
        };

        for (tool, info) in ready {
            let parsed = ParsedState {
                state: AgentRunState::Done,
                title: info.title,
                subtitle: info.subtitle,
                window_hint: info.window_hint,
                explicit_end: true,
            };
            emit_throttled(&tool, parsed, &shared, &on_event);
        }
    }
}

fn emit_throttled(
    tool: &AgentTool,
    parsed: ParsedState,
    shared: &Arc<Mutex<SharedState>>,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync + 'static>,
) {
    {
        let mut st = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Suppress redundant emissions when the tool stays in the same state
        // (e.g. continuous tool outputs while `Running`), preventing animation
        // jitter and repeated glow triggers.
        if st.last_emit.get(tool) == Some(&parsed.state) {
            return;
        }
        st.last_emit.insert(tool.clone(), parsed.state);
    }

    on_event(IslandEvent::AgentState {
        tool: tool.clone(),
        state: parsed.state,
        title: parsed.title,
        subtitle: parsed.subtitle,
        window_hint: parsed.window_hint,
        artifact_path: None,
    });
}

fn read_tail(path: &Path, len: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::with_capacity((len - start).min(TAIL_BYTES) as usize);
    file.read_to_end(&mut bytes).ok()?;
    // Drop a leading partial UTF-8/JSON line when seeking into the middle of a file.
    let slice = if start > 0 {
        match bytes.iter().position(|&b| b == b'\n') {
            Some(idx) => &bytes[idx + 1..],
            None => &bytes[..],
        }
    } else {
        &bytes[..]
    };
    Some(String::from_utf8_lossy(slice).into_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedState {
    pub state: AgentRunState,
    pub title: String,
    pub subtitle: String,
    pub window_hint: Option<String>,
    pub explicit_end: bool,
}

pub(crate) fn classify_tail(tool: &AgentTool, tail: &str) -> Option<ParsedState> {
    match tool {
        AgentTool::ClaudeCode => classify_claude_tail(tail),
        AgentTool::Codex => classify_codex_tail(tail),
        AgentTool::Antigravity => classify_antigravity_tail(tail),
        AgentTool::OpenCode => classify_opencode_tail(tail),
        AgentTool::WorkBuddy => classify_workbuddy_tail(tail),
        AgentTool::Custom(_) => None,
    }
}

fn default_title(tool: &AgentTool, state: AgentRunState) -> &'static str {
    match (tool, state) {
        (t, AgentRunState::Done) => match t {
            AgentTool::ClaudeCode => "Claude Code 已完成",
            AgentTool::Codex => "Codex 已完成",
            AgentTool::Antigravity => "Antigravity 已完成",
            AgentTool::OpenCode => "OpenCode 已完成",
            AgentTool::WorkBuddy => "WorkBuddy 已完成",
            AgentTool::Custom(_) => "任务已完成",
        },
        (t, AgentRunState::Waiting) => match t {
            AgentTool::ClaudeCode => "Claude Code 等待确认",
            AgentTool::Codex => "Codex 等待确认",
            AgentTool::Antigravity => "Antigravity 等待确认",
            AgentTool::OpenCode => "OpenCode 等待确认",
            AgentTool::WorkBuddy => "WorkBuddy 等待确认",
            AgentTool::Custom(_) => "等待确认",
        },
        (t, _) => match t {
            AgentTool::ClaudeCode => "Claude Code 运行中",
            AgentTool::Codex => "Codex 运行中",
            AgentTool::Antigravity => "Antigravity 运行中",
            AgentTool::OpenCode => "OpenCode 运行中",
            AgentTool::WorkBuddy => "WorkBuddy 运行中",
            AgentTool::Custom(_) => "运行中",
        },
    }
}

fn cwd_basename(cwd: Option<&str>) -> String {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw)
        .to_owned()
}

fn make_state(
    tool: &AgentTool,
    state: AgentRunState,
    subtitle: String,
    explicit_end: bool,
) -> ParsedState {
    let window_hint = (!subtitle.is_empty()).then(|| subtitle.clone());
    ParsedState {
        state,
        title: default_title(tool, state).to_owned(),
        subtitle,
        window_hint,
        explicit_end,
    }
}

pub(crate) fn classify_claude_tail(tail: &str) -> Option<ParsedState> {
    let mut last_cwd: Option<String> = None;
    let mut result: Option<(AgentRunState, bool)> = None;

    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if last_cwd.is_none() {
            last_cwd = v.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");

        // Trailing metadata records carry no turn transition.
        if matches!(typ, "cost-state" | "last-prompt" | "tools-used" | "file-history-snapshot") {
            continue;
        }
        if typ == "system" && subtype == "turn_duration" {
            result = Some((AgentRunState::Done, true));
            break;
        }
        if typ == "system"
            && matches!(subtype, "permission_request" | "ask_user" | "waiting_for_input")
        {
            result = Some((AgentRunState::Waiting, false));
            break;
        }
        if typ == "assistant" {
            let stop_reason = v
                .pointer("/message/stop_reason")
                .and_then(Value::as_str)
                .unwrap_or("");
            if stop_reason == "end_turn" || stop_reason == "stop_sequence" {
                result = Some((AgentRunState::Done, true));
                break;
            }
            if stop_reason == "tool_use" {
                result = Some((AgentRunState::Running, false));
                break;
            }
            if v.pointer("/message/content")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|item| item.get("type").and_then(Value::as_str) == Some("tool_use"))
                })
            {
                result = Some((AgentRunState::Running, false));
                break;
            }
            result = Some((AgentRunState::Running, false));
            break;
        }
        if typ == "user" && !v.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
            result = Some((AgentRunState::Running, false));
            break;
        }
    }

    let (state, explicit_end) = result?;
    Some(make_state(
        &AgentTool::ClaudeCode,
        state,
        cwd_basename(last_cwd.as_deref()),
        explicit_end,
    ))
}

pub(crate) fn classify_codex_tail(tail: &str) -> Option<ParsedState> {
    let mut last_cwd: Option<String> = None;
    let mut result: Option<(AgentRunState, bool)> = None;

    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if last_cwd.is_none() {
            last_cwd = v
                .pointer("/payload/cwd")
                .or_else(|| v.get("cwd"))
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        let payload_type = v
            .pointer("/payload/type")
            .and_then(Value::as_str)
            .unwrap_or("");

        if matches!(
            payload_type,
            "task_complete" | "turn_complete" | "turn_aborted"
        ) {
            result = Some((AgentRunState::Done, true));
            break;
        }
        if matches!(
            payload_type,
            "approval_request" | "permission_request" | "waiting_for_approval" | "exec_approval_request"
        ) {
            result = Some((AgentRunState::Waiting, false));
            break;
        }
        if typ == "response_item" {
            if matches!(
                payload_type,
                "function_call" | "function_call_output" | "local_shell_call" | "custom_tool_call" | "reasoning" | "message"
            ) {
                result = Some((AgentRunState::Running, false));
                break;
            }
        }
        if matches!(
            payload_type,
            "task_started" | "user_message" | "token_count" | "agent_reasoning" | "exec_command_begin" | "agent_message"
        ) {
            result = Some((AgentRunState::Running, false));
            break;
        }
    }

    let (state, explicit_end) = result?;
    Some(make_state(
        &AgentTool::Codex,
        state,
        cwd_basename(last_cwd.as_deref()),
        explicit_end,
    ))
}

pub(crate) fn classify_antigravity_tail(tail: &str) -> Option<ParsedState> {
    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        let status = v.get("status").and_then(Value::as_str).unwrap_or("");

        if matches!(
            status,
            "WAITING" | "WAITING_FOR_USER" | "WAITING_FOR_APPROVAL" | "NEEDS_APPROVAL"
        ) {
            return Some(make_state(
                &AgentTool::Antigravity,
                AgentRunState::Waiting,
                String::new(),
                false,
            ));
        }

        if typ == "PLANNER_RESPONSE" {
            let has_tool_calls = v
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());
            if has_tool_calls {
                return Some(make_state(
                    &AgentTool::Antigravity,
                    AgentRunState::Running,
                    String::new(),
                    false,
                ));
            }
            if status == "DONE" {
                return Some(make_state(
                    &AgentTool::Antigravity,
                    AgentRunState::Done,
                    String::new(),
                    true,
                ));
            }
            return Some(make_state(
                &AgentTool::Antigravity,
                AgentRunState::Running,
                String::new(),
                false,
            ));
        }

        if matches!(typ, "GENERIC" | "USER_INPUT" | "USER_REQUEST" | "TOOL_CALL") {
            return Some(make_state(
                &AgentTool::Antigravity,
                AgentRunState::Running,
                String::new(),
                false,
            ));
        }
    }
    None
}

pub(crate) fn classify_opencode_tail(tail: &str) -> Option<ParsedState> {
    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        let status = v.get("status").and_then(Value::as_str).unwrap_or("");
        let role = v.get("role").and_then(Value::as_str).unwrap_or("");
        let stop_reason = v
            .get("stop_reason")
            .or_else(|| v.pointer("/message/stop_reason"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let subtitle = cwd_basename(v.get("cwd").and_then(Value::as_str));

        if matches!(typ, "permission_request" | "waiting" | "approval")
            || matches!(status, "waiting" | "pending_approval")
        {
            return Some(make_state(
                &AgentTool::OpenCode,
                AgentRunState::Waiting,
                subtitle,
                false,
            ));
        }
        if matches!(stop_reason, "end_turn" | "stop" | "stop_sequence")
            || matches!(typ, "turn_complete" | "step_finish" | "done")
            || matches!(status, "completed" | "done")
        {
            return Some(make_state(
                &AgentTool::OpenCode,
                AgentRunState::Done,
                subtitle,
                true,
            ));
        }
        if matches!(typ, "tool_use" | "step_start" | "function_call")
            || matches!(role, "user")
            || matches!(status, "running" | "in_progress")
        {
            return Some(make_state(
                &AgentTool::OpenCode,
                AgentRunState::Running,
                subtitle,
                false,
            ));
        }
    }
    None
}

pub(crate) fn classify_workbuddy_tail(tail: &str) -> Option<ParsedState> {
    let mut last_cwd: Option<String> = None;
    let mut result: Option<(AgentRunState, bool)> = None;

    for line in tail.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if last_cwd.is_none() {
            last_cwd = v.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        let typ = v.get("type").and_then(Value::as_str).unwrap_or("");
        let status = v.get("status").and_then(Value::as_str).unwrap_or("");
        let role = v.get("role").and_then(Value::as_str).unwrap_or("");

        // Trailing usage/snapshot metadata records carry no turn transition.
        if matches!(typ, "context-usage" | "file-history-snapshot") {
            continue;
        }
        if typ == "acp-terminal-state" {
            result = Some((AgentRunState::Done, true));
            break;
        }
        if matches!(typ, "permission_request" | "approval_request")
            || matches!(status, "waiting" | "pending_approval")
        {
            result = Some((AgentRunState::Waiting, false));
            break;
        }
        if matches!(typ, "function_call" | "function_call_result")
            || (typ == "message" && matches!(role, "user" | "assistant"))
        {
            result = Some((AgentRunState::Running, false));
            break;
        }
    }

    let (state, explicit_end) = result?;
    Some(make_state(
        &AgentTool::WorkBuddy,
        state,
        cwd_basename(last_cwd.as_deref()),
        explicit_end,
    ))
}

fn tool_slug(tool: &AgentTool) -> &'static str {
    match tool {
        AgentTool::ClaudeCode => "claude",
        AgentTool::Codex => "codex",
        AgentTool::Antigravity => "antigravity",
        AgentTool::OpenCode => "opencode",
        AgentTool::WorkBuddy => "workbuddy",
        AgentTool::Custom(_) => "custom",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_tail_skips_trailing_metadata_and_detects_done() {
        let tail = r#"{"type":"assistant","cwd":"G:\\CodeProject\\AdvancedUI","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"done"}]}}
{"type":"system","subtype":"turn_duration","durationMs":1234,"cwd":"G:\\CodeProject\\AdvancedUI"}
{"type":"cost-state","totalCostUSD":0.01}
{"type":"last-prompt","lastPrompt":"hi"}
{"type":"tools-used","tools":["Read"]}"#;
        let parsed = classify_claude_tail(tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Done);
        assert!(parsed.explicit_end);
        assert_eq!(parsed.subtitle, "AdvancedUI");
    }

    #[test]
    fn claude_tail_detects_tool_use_as_running() {
        let tail = r#"{"type":"assistant","cwd":"C:\\work\\demo","message":{"role":"assistant","stop_reason":"tool_use","content":[{"type":"tool_use","name":"Bash"}]}}"#;
        let parsed = classify_claude_tail(tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Running);
        assert!(!parsed.explicit_end);
        assert_eq!(parsed.subtitle, "demo");
    }

    #[test]
    fn codex_tail_detects_task_complete_and_running() {
        let done_tail = r#"{"type":"event_msg","payload":{"type":"task_complete","cwd":"G:\\CodeProject\\App"}}"#;
        let parsed = classify_codex_tail(done_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Done);
        assert!(parsed.explicit_end);
        assert_eq!(parsed.subtitle, "App");

        let running_tail = r#"{"type":"response_item","payload":{"type":"function_call","name":"shell"}}"#;
        let parsed = classify_codex_tail(running_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Running);

        let wait_tail = r#"{"type":"event_msg","payload":{"type":"exec_approval_request"}}"#;
        let parsed = classify_codex_tail(wait_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Waiting);
    }

    #[test]
    fn antigravity_tail_distinguishes_tool_calls_from_final_reply() {
        let tool_tail = r#"{"step_index":12,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command"}]}"#;
        let parsed = classify_antigravity_tail(tool_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Running);
        assert!(!parsed.explicit_end);

        let final_tail = r#"{"step_index":13,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"All set"}"#;
        let parsed = classify_antigravity_tail(final_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Done);
        assert!(parsed.explicit_end);

        let wait_tail = r#"{"step_index":14,"source":"MODEL","type":"PLANNER_RESPONSE","status":"WAITING_FOR_USER"}"#;
        let parsed = classify_antigravity_tail(wait_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Waiting);
    }

    #[test]
    fn opencode_tail_handles_running_waiting_done() {
        assert_eq!(
            classify_opencode_tail(r#"{"type":"step_start","cwd":"G:\\repo"}"#)
                .unwrap()
                .state,
            AgentRunState::Running
        );
        assert_eq!(
            classify_opencode_tail(r#"{"type":"permission_request"}"#)
                .unwrap()
                .state,
            AgentRunState::Waiting
        );
        assert_eq!(
            classify_opencode_tail(r#"{"type":"turn_complete","status":"completed"}"#)
                .unwrap()
                .state,
            AgentRunState::Done
        );
    }

    #[test]
    fn workbuddy_tail_skips_context_usage_and_detects_terminal_state() {
        let done_tail = r#"{"type":"message","role":"assistant","status":"completed","cwd":"G:\\CodeProject\\AdvancedUI"}
{"type":"acp-terminal-state","stopReason":"end_turn","attempt":1,"cwd":"G:\\CodeProject\\AdvancedUI"}
{"type":"context-usage","contextTokens":123206}"#;
        let parsed = classify_workbuddy_tail(done_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Done);
        assert!(parsed.explicit_end);
        assert_eq!(parsed.subtitle, "AdvancedUI");

        let run_tail = r#"{"type":"function_call","name":"read_file","cwd":"G:\\CodeProject\\AdvancedUI"}"#;
        let parsed = classify_workbuddy_tail(run_tail).unwrap();
        assert_eq!(parsed.state, AgentRunState::Running);
    }
}
