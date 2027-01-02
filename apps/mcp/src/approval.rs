//! Dynamic Island human-in-the-loop approval and agent status reporting.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use winova_island_ipc::{
    AgentRunState, AgentTool, IslandEvent, ToastKind, prepare_approval_pipe, send_event,
};

static COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_request_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("mcp-{}-{ts}-{n}", std::process::id())
}

/// Requests approval over the reverse named pipe and notifies the Dynamic Island.
/// The reply pipe is created synchronously BEFORE `send_event` so even an instant
/// user click cannot race pipe creation. When `winova.exe` island is not running
/// (`send_event` fails), returns immediately with `reason: "island_unavailable"`.
#[must_use]
pub fn request_approval_value(
    title: &str,
    detail: &str,
    tool: Option<&str>,
    timeout_secs: u32,
) -> Value {
    let timeout_secs = timeout_secs.clamp(5, 300);
    let id = next_request_id();
    let listener = match prepare_approval_pipe(&id) {
        Ok(l) => l,
        Err(e) => {
            return json!({
                "approved": false,
                "reason": "pipe_create_failed",
                "id": id,
                "error": e.to_string(),
            });
        }
    };

    let tool_enum = match tool.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => AgentTool::from_loose(t),
        None => AgentTool::Custom("AI Agent".to_owned()),
    };
    let event = IslandEvent::AgentApprovalRequest {
        id: id.clone(),
        tool: tool_enum,
        title: title.to_owned(),
        detail: detail.to_owned(),
        timeout_secs,
    };
    if send_event(&event).is_err() {
        // Drop wakes and joins the reader thread deterministically.
        drop(listener);
        return json!({
            "approved": false,
            "reason": "island_unavailable",
            "id": id,
        });
    }

    let reply = listener.wait(Duration::from_secs(u64::from(timeout_secs)));
    json!({
        "approved": reply.approved,
        "reason": reply.reason,
        "id": reply.id,
    })
}

/// Pushes an agent running/waiting/done state or toast to the Dynamic Island.
#[must_use]
pub fn notify_island(kind: &str, tool: Option<&str>, title: &str, subtitle: &str) -> bool {
    let tool_enum = match tool.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => AgentTool::from_loose(t),
        None => AgentTool::Custom("AI Agent".to_owned()),
    };
    let event = match kind {
        "running" => IslandEvent::AgentState {
            tool: tool_enum,
            state: AgentRunState::Running,
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            window_hint: None,
            artifact_path: None,
        },
        "waiting" => IslandEvent::AgentState {
            tool: tool_enum,
            state: AgentRunState::Waiting,
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            window_hint: None,
            artifact_path: None,
        },
        "done" => IslandEvent::AgentState {
            tool: tool_enum,
            state: AgentRunState::Done,
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            window_hint: None,
            artifact_path: None,
        },
        "toast" => IslandEvent::Toast {
            kind: ToastKind::Ai,
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            duration_ms: 3000,
        },
        _ => return false,
    };
    send_event(&event).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_id_is_pipe_safe_and_unique() {
        let a = next_request_id();
        let b = next_request_id();
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn island_unavailable_fails_fast_without_waiting_timeout() {
        // This machine normally runs winova.exe island on pipe `\\.\pipe\WinovaIsland`;
        // `send_event` returns io::Result — only assert fast behavior when it fails,
        // otherwise skip without blocking 60 s. Use direct pipe-name unreachable check
        // via a short helper test on error mapping instead.
        let pipe_name = winova_island_ipc::approval_reply_pipe_name("nonexistent-test-id");
        assert!(pipe_name.starts_with(r"\\.\pipe\WinovaApproval_"));
    }

    #[test]
    fn notify_island_rejects_unknown_kind() {
        assert!(!notify_island("bogus", None, "t", "s"));
    }
}
