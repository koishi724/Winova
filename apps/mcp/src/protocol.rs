//! Standard MCP stdio JSON-RPC 2.0 framing and tool schema definitions.
//! Only JSON-RPC lines go to stdout; diagnostics must use stderr.

use std::io::BufRead;

use serde_json::{Value, json};

use crate::{approval, artifacts, capture, uia};

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_PARSE: i64 = -32700;

/// Runs the blocking stdin -> stdout JSON-RPC loop until stdin closes.
pub fn run_stdio() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let reader = std::io::BufReader::new(stdin.lock());
    for line in reader.split(b'\n') {
        let Ok(bytes) = line else { break };
        let text = String::from_utf8_lossy(&bytes);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(trimmed) {
            Ok(msg) => handle_message(&msg),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": ERR_PARSE, "message": format!("Parse error: {e}") }
            })),
        };
        if let Some(resp) = reply {
            if let Ok(mut s) = serde_json::to_string(&resp) {
                s.push('\n');
                if std::io::Write::write_all(&mut stdout, s.as_bytes()).is_err() {
                    break;
                }
                let _ = std::io::Write::flush(&mut stdout);
            }
        }
    }
}

/// Handles one parsed JSON-RPC message. Notifications return `None` (no reply).
pub fn handle_message(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let id = msg.get("id").cloned();
    // Notifications have no `id` and must never receive a response.
    let Some(id) = id.filter(|v| !v.is_null()) else {
        return None;
    };
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "winova-mcp",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let empty = json!({});
            let args = params.get("arguments").unwrap_or(&empty);
            if name.is_empty() {
                Err(("missing tool name".to_owned(), ERR_INVALID_PARAMS))
            } else {
                let (value, is_error) = dispatch_tool(name, args);
                let text = if let Some(s) = value.as_str() {
                    s.to_owned()
                } else {
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
                };
                Ok(json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error,
                }))
            }
        }
        "" => Err(("missing method".to_owned(), ERR_INVALID_PARAMS)),
        other => Err((format!("Method not found: {other}"), ERR_METHOD_NOT_FOUND)),
    };

    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((msg_text, code)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg_text }
        }),
    })
}

fn s_param(desc: &str) -> Value {
    json!({ "type": "string", "description": desc })
}

/// Full JSON Schemas for the 7 official Winova MCP tools.
#[must_use]
pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "winova_list_windows",
            "description": "List visible top-level application windows on the Windows desktop (title, process, pid, rect, foreground/minimized state) without stealing focus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "filter": s_param("Optional case-insensitive substring matched against window title or process name."),
                    "include_minimized": { "type": "boolean", "description": "Include minimized windows (default false).", "default": false }
                }
            }
        }),
        json!({
            "name": "winova_ui_tree",
            "description": "Inspect a window's UI Automation control tree via IUIAutomation. Returns short element ids usable by winova_ui_action. Never moves the mouse or changes focus.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Target top-level window handle (HWND as integer)." },
                    "max_depth": { "type": "integer", "default": 4, "minimum": 1, "maximum": 8 },
                    "max_nodes": { "type": "integer", "default": 120, "minimum": 1, "maximum": 300 },
                    "name_filter": s_param("Optional case-insensitive substring; returns matching nodes and their direct parent.")
                },
                "required": ["hwnd"]
            }
        }),
        json!({
            "name": "winova_ui_action",
            "description": "Perform a silent UI Automation pattern action (invoke/set_value/toggle/select/expand/collapse) on a control. Never falls back to synthetic mouse/keyboard input; never steals physical cursor. High-risk actions require Dynamic Island user approval.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Window handle containing the element." },
                    "element_id": s_param("Element id from winova_ui_tree (preferred; re-resolved via RuntimeId)."),
                    "name": s_param("Element accessible Name (used when element_id is omitted)."),
                    "role": s_param("Optional role filter such as Button, Edit, CheckBox, MenuItem."),
                    "action": {
                        "type": "string",
                        "enum": ["invoke", "set_value", "toggle", "select", "expand", "collapse"]
                    },
                    "value": s_param("Text value for set_value."),
                    "reason": s_param("Short reason shown on the Dynamic Island approval card if approval is required.")
                },
                "required": ["hwnd", "action"]
            }
        }),
        json!({
            "name": "winova_capture_window",
            "description": "Capture one window offscreen via PrintWindow into a PNG file without bringing it to front or stealing focus. Minimized windows are rejected clearly.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "hwnd": { "type": "integer", "description": "Window handle to capture." },
                    "save_path": s_param("Optional destination .png path; defaults to %TEMP%\\winova-mcp-captures\\win_<hwnd>_<ts>.png.")
                },
                "required": ["hwnd"]
            }
        }),
        json!({
            "name": "winova_request_approval",
            "description": "Ask the human user for explicit approval in the Winova Dynamic Island and block up to timeout_secs for their Allow/Deny decision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": s_param("Short approval title shown on the Dynamic Island."),
                    "detail": s_param("Optional detail message explaining what will run."),
                    "tool": s_param("Originating agent tool name (e.g. claude_code, codex, workbuddy)."),
                    "timeout_secs": { "type": "integer", "default": 60, "minimum": 5, "maximum": 300 }
                },
                "required": ["title"]
            }
        }),
        json!({
            "name": "winova_notify_island",
            "description": "Push an agent activity state (running/waiting/done) or toast notification to the Winova Dynamic Island.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["running", "waiting", "done", "toast"] },
                    "tool": s_param("Agent tool name (default custom AI)."),
                    "title": s_param("Primary status/title text."),
                    "subtitle": s_param("Optional secondary subtitle text.")
                },
                "required": ["kind", "title"]
            }
        }),
        json!({
            "name": "winova_share_artifacts",
            "description": "Share a list of generated artifact files to the user's phone via winova-drop LAN Light-Sync: pops a QR code on the Dynamic Island and opens a mobile checklist page on scan.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": s_param("Optional batch title (default: AI 产物清单)."),
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Absolute file paths of artifacts to share."
                    }
                },
                "required": ["files"]
            }
        })
    ]
}

/// Executes a tool by name. Returns `(json_value, is_error)`.
pub fn dispatch_tool(name: &str, args: &Value) -> (Value, bool) {
    match name {
        "winova_list_windows" => {
            let filter = args.get("filter").and_then(Value::as_str).unwrap_or("");
            let include_min = args
                .get("include_minimized")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let wins = uia::list_windows(filter, include_min);
            (wins, false)
        }
        "winova_ui_tree" => {
            let hwnd = args.get("hwnd").and_then(Value::as_i64).unwrap_or(0);
            if hwnd == 0 {
                return (json!({ "error": "hwnd must be a non-zero integer" }), true);
            }
            let depth = args.get("max_depth").and_then(Value::as_u64).unwrap_or(4) as usize;
            let max_nodes = args.get("max_nodes").and_then(Value::as_u64).unwrap_or(120) as usize;
            let filter = args.get("name_filter").and_then(Value::as_str);
            uia::ui_tree(hwnd, depth, max_nodes, filter)
        }
        "winova_ui_action" => {
            let hwnd = args.get("hwnd").and_then(Value::as_i64).unwrap_or(0);
            let action = args.get("action").and_then(Value::as_str).unwrap_or("");
            if hwnd == 0 || action.is_empty() {
                return (json!({ "error": "hwnd and action are required" }), true);
            }
            let res = uia::ui_action(hwnd, args, action);
            match res {
                Ok(v) => (v, false),
                Err(e) => (json!({ "ok": false, "error": e }), true),
            }
        }
        "winova_capture_window" => {
            let hwnd = args.get("hwnd").and_then(Value::as_i64).unwrap_or(0);
            let save = args.get("save_path").and_then(Value::as_str);
            match capture::capture_window(hwnd, save) {
                Ok(v) => (v, false),
                Err(e) => (json!({ "ok": false, "error": e }), true),
            }
        }
        "winova_request_approval" => {
            let title = args.get("title").and_then(Value::as_str).unwrap_or("");
            if title.trim().is_empty() {
                return (json!({ "approved": false, "reason": "empty_title" }), true);
            }
            let detail = args.get("detail").and_then(Value::as_str).unwrap_or("");
            let tool = args.get("tool").and_then(Value::as_str);
            let timeout = args.get("timeout_secs").and_then(Value::as_u64).unwrap_or(60) as u32;
            (approval::request_approval_value(title, detail, tool, timeout), false)
        }
        "winova_notify_island" => {
            let kind = args.get("kind").and_then(Value::as_str).unwrap_or("toast");
            let tool = args.get("tool").and_then(Value::as_str);
            let title = args.get("title").and_then(Value::as_str).unwrap_or("");
            let subtitle = args.get("subtitle").and_then(Value::as_str).unwrap_or("");
            let ok = approval::notify_island(kind, tool, title, subtitle);
            (json!({ "ok": ok }), !ok)
        }
        "winova_share_artifacts" => {
            let files: Vec<String> = args
                .get("files")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default();
            if files.is_empty() {
                return (json!({ "ok": false, "error": "files must be a non-empty array" }), true);
            }
            let title = args.get("title").and_then(Value::as_str);
            artifacts::share_artifacts(title, &files)
        }
        other => (json!({ "error": format!("unknown tool: {other}") }), true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_and_ping_and_notifications_contract() {
        let init = handle_message(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }))
        .expect("init response");
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "winova-mcp");
        assert!(init["result"]["capabilities"]["tools"].is_object());

        let ping = handle_message(&json!({"jsonrpc":"2.0","id":"p","method":"ping"})).unwrap();
        assert_eq!(ping["result"], json!({}));

        assert!(handle_message(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
    }

    #[test]
    fn tools_list_has_seven_complete_schemas() {
        let r = handle_message(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        let tools = r["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 7);
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "winova_list_windows",
            "winova_ui_tree",
            "winova_ui_action",
            "winova_capture_window",
            "winova_request_approval",
            "winova_notify_island",
            "winova_share_artifacts",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
        for t in tools {
            assert!(t["inputSchema"]["type"] == "object");
        }
    }

    #[test]
    fn unknown_method_returns_32601_and_tools_call_wraps_content() {
        let err = handle_message(&json!({"jsonrpc":"2.0","id":9,"method":"nonexistent/method"})).unwrap();
        assert_eq!(err["error"]["code"], ERR_METHOD_NOT_FOUND);

        let cap = handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "winova_capture_window",
                "arguments": { "hwnd": -999999 }
            }
        }))
        .unwrap();
        assert_eq!(cap["result"]["isError"], true);
        assert_eq!(cap["result"]["content"][0]["type"], "text");
    }

    #[test]
    fn high_risk_words_and_action_classification() {
        assert!(uia::is_high_risk_action("invoke", "删除文件", "记事本", "notepad.exe", ""));
        assert!(uia::is_high_risk_action("invoke", "Send", "Terminal", "pwsh.exe", ""));
        assert!(uia::is_high_risk_action("invoke", "确认付款", "收银台", "pay.exe", ""));
        assert!(!uia::is_high_risk_action("set_value", "正文输入框", "记事本", "notepad.exe", ""));
        assert!(!uia::is_high_risk_action("toggle", "自动换行", "记事本", "notepad.exe", ""));
    }
}
