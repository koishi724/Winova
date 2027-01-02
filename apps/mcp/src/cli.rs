//! CLI-First frontend for `winova-mcp`: compact, token-lean output by default,
//! optional `--json` for machine consumers. `tree` and `act` prefer the warm
//! 60-second pipe daemon and fall back to in-process UIA without erroring.

use serde_json::{Value, json};

use crate::{approval, artifacts, capture, daemon, protocol, uia};

pub const SKILL_MD: &str = r#"# Winova Agent CLI (`winova-mcp.exe`)

Zero-schema way for AI agents to read and drive Windows apps silently (UI Automation only; never moves the physical mouse or steals focus).

## Core loop (preferred: compact text saves ~60% tokens vs JSON)

1. `winova-mcp windows [--filter <kw>] [--json]` — list windows: `[hwnd] process | title (WxH) [FG]`.
2. `winova-mcp tree <hwnd> [--filter <kw>] [--depth <N>] [--max <N>] [--json]` — indented snapshot:
   `[e2] Edit "搜索" val="" [Value]` (refs like `e2` stay valid in the 60s background cache daemon).
3. `winova-mcp act <hwnd> <e-ref-or-name> <action> [value] [--role <Role>] [--reason <why>]`
   - actions: `invoke` | `set-value` | `toggle` | `select` | `expand` | `collapse`
   - examples: `winova-mcp act 123456 e2 set-value "hello"` / `winova-mcp act 123456 "发送" invoke --role Button`
   - pass an `e<N>` ref from `tree` for exact targeting, or pass a visible control name (works across separate processes).
   - High-risk actions (`删除`/`发送`/`支付`/`uninstall`/banking/password apps) pop a Winova Dynamic Island approval card for 60s.
   - After approval, target is re-located by runtime id then `(automationId, role, name)` fallback. No synthetic input fallback.
4. `winova-mcp shot <hwnd> [--out <file.png>]` — offscreen PrintWindow screenshot (works on background windows; never brings to front).

## Human approval, status and phone delivery

- `winova-mcp approve "<title>" [--detail "<text>"] [--tool <name>] [--timeout <secs>]` — ask user Allow/Deny on Dynamic Island; prints JSON (`approved: true/false`), exit code 0 if approved else 1.
- `winova-mcp notify <running|waiting|done|toast> "<title>" [--subtitle "<text>"] [--tool <name>]` — push progress state to Dynamic Island.
- `winova-mcp share <file1> [file2 ...] [--title "<title>"]` — share result files to phone (requires Winova 设置 -> 手机互联 -> 局域网闪传 enabled).

## Exit codes and output flags

- exit code `0` = success, `1` = execution failure or approval denied, `2` = CLI argument parse error (stderr).
- every list/tree command accepts `--json` when you need coordinates (`bounds.x/y/w/h`), `automationId`, `pid`, or `enabled`.

## Rules & compatibility

- Chromium / Electron / WebView2 windows are auto-awoken via `WM_GETOBJECT` on first read — no focus stealing.
- `windows` / `tree` / `act` auto-start a short-lived `\\.\pipe\WinovaAgentCli` daemon (exits after 60s idle; falls back in-process if unavailable).
- Legacy MCP stdio mode: run with no args or `--mcp` (7 tools: `winova_list_windows`, `winova_ui_tree`, `winova_ui_action`, `winova_capture_window`, `winova_request_approval`, `winova_notify_island`, `winova_share_artifacts`).
- `--print-skill` prints this guide.
- `--status` / `--install-client <claude|codex|opencode|cursor>` / `--uninstall-client <name>` configure MCP client config files in place.
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Windows {
        filter: String,
        json: bool,
    },
    Tree {
        hwnd: i64,
        filter: String,
        depth: usize,
        max: usize,
        json: bool,
    },
    Act {
        hwnd: i64,
        target: String,
        action: String,
        value: String,
        role: String,
        reason: String,
        json: bool,
    },
    Shot {
        hwnd: i64,
        out: Option<String>,
    },
    Approve {
        title: String,
        detail: String,
        tool: String,
        timeout_secs: u32,
    },
    Share {
        files: Vec<String>,
        title: Option<String>,
    },
    Notify {
        kind: String,
        title: String,
        subtitle: String,
        tool: String,
    },
    PrintSkill,
    Daemon,
}

fn usage() -> String {
    "usage: winova-mcp windows|tree|act|shot|approve|share|notify ... (or --print-skill, --mcp)".to_owned()
}

struct Opts {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
    json: bool,
}

fn parse_opts(args: &[String], value_flags: &[&str]) -> Result<Opts, String> {
    let mut positional = Vec::new();
    let mut flags = Vec::new();
    let mut json_flag = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--json" {
            json_flag = true;
        } else if value_flags.contains(&a) {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("flag {a} requires a value"))?
                .clone();
            flags.push((a.to_owned(), Some(val)));
            i += 1;
        } else if a.starts_with("--") {
            return Err(format!("unknown flag {a}"));
        } else {
            positional.push(a.to_owned());
        }
        i += 1;
    }
    Ok(Opts {
        positional,
        flags,
        json: json_flag,
    })
}

fn flag<'a>(opts: &'a Opts, name: &str) -> Option<&'a str> {
    opts.flags
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .and_then(|(_, v)| v.as_deref())
}

fn parse_hwnd(raw: Option<&String>, cmd: &str) -> Result<i64, String> {
    let s = raw.ok_or_else(|| format!("{cmd} requires <hwnd>"))?;
    s.parse::<i64>()
        .map_err(|_| format!("invalid hwnd '{s}': expected integer from `winova-mcp windows`"))
}

pub fn parse_cli(args: &[String]) -> Result<CliCommand, String> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(usage());
    };
    let rest = &args[1..];
    match sub {
        "--print-skill" => Ok(CliCommand::PrintSkill),
        "--daemon" => Ok(CliCommand::Daemon),
        "windows" => {
            let o = parse_opts(rest, &["--filter"])?;
            Ok(CliCommand::Windows {
                filter: flag(&o, "--filter").unwrap_or("").to_owned(),
                json: o.json,
            })
        }
        "tree" => {
            let o = parse_opts(rest, &["--filter", "--depth", "--max"])?;
            let hwnd = parse_hwnd(o.positional.first(), "tree")?;
            let depth = flag(&o, "--depth")
                .map(|s| s.parse::<usize>().map_err(|_| format!("invalid --depth {s}")))
                .transpose()?
                .unwrap_or(4)
                .clamp(1, 8);
            let max = flag(&o, "--max")
                .map(|s| s.parse::<usize>().map_err(|_| format!("invalid --max {s}")))
                .transpose()?
                .unwrap_or(120)
                .clamp(1, 300);
            Ok(CliCommand::Tree {
                hwnd,
                filter: flag(&o, "--filter").unwrap_or("").to_owned(),
                depth,
                max,
                json: o.json,
            })
        }
        "act" => {
            let o = parse_opts(rest, &["--role", "--reason"])?;
            let hwnd = parse_hwnd(o.positional.first(), "act")?;
            let target = o
                .positional
                .get(1)
                .cloned()
                .ok_or_else(|| "act requires <ref-or-name>".to_owned())?;
            let raw_action = o
                .positional
                .get(2)
                .map(String::as_str)
                .ok_or_else(|| "act requires <action>".to_owned())?;
            let action = match raw_action {
                "invoke" | "toggle" | "select" | "expand" | "collapse" => raw_action.to_owned(),
                "set-value" | "set_value" => "set_value".to_owned(),
                other => {
                    return Err(format!(
                        "unsupported action '{other}' (expected invoke|set-value|toggle|select|expand|collapse)"
                    ));
                }
            };
            let value = if action == "set_value" {
                o.positional.get(3).cloned().ok_or_else(|| {
                    "set-value requires a [value] argument (wrap text in quotes)".to_owned()
                })?
            } else {
                String::new()
            };
            Ok(CliCommand::Act {
                hwnd,
                target,
                action,
                value,
                role: flag(&o, "--role").unwrap_or("").to_owned(),
                reason: flag(&o, "--reason").unwrap_or("").to_owned(),
                json: o.json,
            })
        }
        "shot" => {
            let o = parse_opts(rest, &["--out"])?;
            Ok(CliCommand::Shot {
                hwnd: parse_hwnd(o.positional.first(), "shot")?,
                out: flag(&o, "--out").map(str::to_owned),
            })
        }
        "approve" => {
            let o = parse_opts(rest, &["--detail", "--tool", "--timeout"])?;
            let title = o
                .positional
                .first()
                .cloned()
                .ok_or_else(|| "approve requires <title>".to_owned())?;
            let timeout_secs = flag(&o, "--timeout")
                .map(|s| s.parse::<u32>().map_err(|_| format!("invalid --timeout {s}")))
                .transpose()?
                .unwrap_or(60)
                .clamp(5, 300);
            Ok(CliCommand::Approve {
                title,
                detail: flag(&o, "--detail").unwrap_or("").to_owned(),
                tool: flag(&o, "--tool").unwrap_or("").to_owned(),
                timeout_secs,
            })
        }
        "share" => {
            let o = parse_opts(rest, &["--title"])?;
            if o.positional.is_empty() {
                return Err("share requires at least one <file> path".to_owned());
            }
            let title = flag(&o, "--title").map(str::to_owned);
            Ok(CliCommand::Share {
                files: o.positional,
                title,
            })
        }
        "notify" => {
            let o = parse_opts(rest, &["--subtitle", "--tool"])?;
            let kind = o
                .positional
                .first()
                .cloned()
                .ok_or_else(|| "notify requires <running|waiting|done|toast>".to_owned())?;
            if !matches!(kind.as_str(), "running" | "waiting" | "done" | "toast") {
                return Err(format!(
                    "invalid notify kind '{kind}' (expected running|waiting|done|toast)"
                ));
            }
            let title = o
                .positional
                .get(1)
                .cloned()
                .ok_or_else(|| "notify requires <title>".to_owned())?;
            Ok(CliCommand::Notify {
                kind,
                title,
                subtitle: flag(&o, "--subtitle").unwrap_or("").to_owned(),
                tool: flag(&o, "--tool").unwrap_or("").to_owned(),
            })
        }
        other => Err(format!("unknown subcommand '{other}'. {}", usage())),
    }
}

fn escape_inline(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n', '\t'], " ")
}

/// Compact one-line-per-window table: `[hwnd] process | title (WxH) [FG]`.
#[must_use]
pub fn format_windows_text(wins: &Value) -> String {
    let Some(arr) = wins.as_array() else {
        return String::new();
    };
    let mut lines = Vec::with_capacity(arr.len());
    for w in arr {
        let hwnd = w.get("hwnd").and_then(Value::as_i64).unwrap_or(0);
        let proc = w.get("process").and_then(Value::as_str).unwrap_or("");
        let title = w.get("title").and_then(Value::as_str).unwrap_or("");
        let ww = w.get("rect").and_then(|r| r.get("w")).and_then(Value::as_i64).unwrap_or(0);
        let hh = w.get("rect").and_then(|r| r.get("h")).and_then(Value::as_i64).unwrap_or(0);
        let fg = if w.get("isForeground").and_then(Value::as_bool).unwrap_or(false) {
            " [FG]"
        } else {
            ""
        };
        lines.push(format!("[{hwnd}] {proc} | {title} ({ww}x{hh}){fg}"));
    }
    lines.join("\n")
}

/// Compact indented UIA snapshot: `[e2] Edit "搜索" val="" [Value]`.
#[must_use]
pub fn format_tree_text(tree: &Value) -> String {
    let Some(nodes) = tree.get("nodes").and_then(Value::as_array) else {
        return String::new();
    };
    let base_depth = nodes
        .iter()
        .filter_map(|n| n.get("depth").and_then(Value::as_u64))
        .min()
        .unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        let depth = (n.get("depth").and_then(Value::as_u64).unwrap_or(0) as usize)
            .saturating_sub(base_depth);
        let indent = "  ".repeat(depth);
        let id = n.get("id").and_then(Value::as_str).unwrap_or("?");
        let role = n.get("role").and_then(Value::as_str).unwrap_or("Control");
        let name = escape_inline(n.get("name").and_then(Value::as_str).unwrap_or(""));
        let value = escape_inline(n.get("value").and_then(Value::as_str).unwrap_or(""));
        let patterns: Vec<&str> = n
            .get("patterns")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let mut line = format!("{indent}[{id}] {role} \"{name}\"");
        if role == "Window" {
            let ww = n.get("bounds").and_then(|b| b.get("w")).and_then(Value::as_i64).unwrap_or(0);
            let hh = n.get("bounds").and_then(|b| b.get("h")).and_then(Value::as_i64).unwrap_or(0);
            line.push_str(&format!(" ({ww}x{hh})"));
        }
        if !value.is_empty() || patterns.iter().any(|p| *p == "Value") {
            line.push_str(&format!(" val=\"{value}\""));
        }
        if !patterns.is_empty() {
            line.push_str(&format!(" [{}]", patterns.join(",")));
        }
        out.push(line);
    }
    out.join("\n")
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

fn run_tree(hwnd: i64, depth: usize, max: usize, filter: &str) -> (Value, bool) {
    let req = json!({
        "op": "tree",
        "args": { "hwnd": hwnd, "max_depth": depth, "max_nodes": max, "name_filter": filter },
    });
    if let Some(resp) = daemon::query_daemon(&req) {
        let is_err = resp.get("error").is_some();
        return (resp, is_err);
    }
    uia::ui_tree(hwnd, depth, max, (!filter.is_empty()).then_some(filter))
}

fn run_act(_hwnd: i64, args: &Value, action: &str) -> (Value, bool) {
    let mut req_args = args.clone();
    req_args["action"] = json!(action);
    let req = json!({ "op": "act", "args": req_args });
    if let Some(resp) = daemon::query_daemon(&req) {
        let is_err = resp.get("error").is_some()
            || resp.get("ok").and_then(Value::as_bool) == Some(false);
        return (resp, is_err);
    }
    protocol::dispatch_tool("winova_ui_action", &req_args)
}

/// Runs a parsed CLI command and returns `(stdout_text, exit_code)`.
pub fn execute(cmd: CliCommand) -> (String, i32) {
    match cmd {
        CliCommand::PrintSkill => (SKILL_MD.trim_end_matches('\n').to_owned(), 0),
        CliCommand::Daemon => {
            daemon::run_daemon();
            (String::new(), 0)
        }
        CliCommand::Windows { filter, json } => {
            let wins = uia::list_windows(&filter, false);
            if json {
                (pretty(&wins), 0)
            } else {
                (format_windows_text(&wins), 0)
            }
        }
        CliCommand::Tree {
            hwnd,
            filter,
            depth,
            max,
            json: as_json,
        } => {
            let (v, is_err) = run_tree(hwnd, depth, max, &filter);
            if is_err {
                return (pretty(&v), 1);
            }
            if as_json {
                (pretty(&v), 0)
            } else {
                (format_tree_text(&v), 0)
            }
        }
        CliCommand::Act {
            hwnd,
            target,
            action,
            value,
            role,
            reason,
            json: as_json,
        } => {
            let looks_ref = target.strip_prefix('e').is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
                || target.strip_prefix("el_").is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
            let mut args = json!({
                "hwnd": hwnd,
                "action": action,
                "value": value,
                "reason": reason,
            });
            if looks_ref {
                args["element_id"] = json!(target);
            } else {
                args["name"] = json!(target);
            }
            if !role.is_empty() {
                args["role"] = json!(role);
            }
            let (v, is_err) = run_act(hwnd, &args, &action);
            if as_json {
                return (pretty(&v), if is_err { 1 } else { 0 });
            }
            if is_err {
                return (
                    v.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("action failed")
                        .to_owned(),
                    1,
                );
            }
            if v.get("approved").and_then(Value::as_bool) == Some(false) {
                return (
                    format!("cancelled: {}", v["message"].as_str().unwrap_or("not approved")),
                    1,
                );
            }
            (
                format!(
                    "ok {} \"{}\"",
                    action.replace('_', "-"),
                    escape_inline(v["elementName"].as_str().unwrap_or(&target))
                ),
                0,
            )
        }
        CliCommand::Shot { hwnd, out } => match capture::capture_window(hwnd, out.as_deref()) {
            Ok(v) => {
                let path = v["path"].as_str().unwrap_or("").to_owned();
                (format!("saved {path} ({}x{})", v["width"], v["height"]), 0)
            }
            Err(e) => (format!("shot failed: {e}"), 1),
        },
        CliCommand::Approve {
            title,
            detail,
            tool,
            timeout_secs,
        } => {
            let v = approval::request_approval_value(
                &title,
                &detail,
                (!tool.is_empty()).then_some(tool.as_str()),
                timeout_secs,
            );
            let approved = v["approved"].as_bool().unwrap_or(false);
            (pretty(&v), if approved { 0 } else { 1 })
        }
        CliCommand::Share { files, title } => {
            let (v, is_err) = artifacts::share_artifacts(title.as_deref(), &files);
            (pretty(&v), if is_err { 1 } else { 0 })
        }
        CliCommand::Notify {
            kind,
            title,
            subtitle,
            tool,
        } => {
            let ok = approval::notify_island(
                &kind,
                (!tool.is_empty()).then_some(tool.as_str()),
                &title,
                &subtitle,
            );
            if ok {
                ("notified".to_owned(), 0)
            } else {
                ("notify failed: Dynamic Island pipe unavailable".to_owned(), 1)
            }
        }
    }
}

/// Entry point from `main`: prints stdout and returns process exit code.
pub fn run(args: &[String]) -> i32 {
    match parse_cli(args) {
        Ok(cmd) => {
            let (out, code) = execute(cmd);
            if !out.is_empty() {
                use std::io::Write;
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{out}");
                let _ = stdout.flush();
            }
            code
        }
        Err(msg) => {
            eprintln!("winova-mcp: {msg}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn parses_all_cli_subcommands_and_normalizes_actions() {
        assert_eq!(
            parse_cli(&s(&["windows", "--filter", "微信"])).unwrap(),
            CliCommand::Windows { filter: "微信".into(), json: false }
        );
        let t = parse_cli(&s(&["tree", "12345", "--depth", "3", "--max", "50", "--json"])).unwrap();
        assert!(matches!(t, CliCommand::Tree { hwnd: 12345, depth: 3, max: 50, json: true, .. }));

        let a = parse_cli(&s(&["act", "100", "e2", "set-value", "你好 世界", "--role", "Edit", "--reason", "fill"])).unwrap();
        assert_eq!(
            a,
            CliCommand::Act {
                hwnd: 100,
                target: "e2".into(),
                action: "set_value".into(),
                value: "你好 世界".into(),
                role: "Edit".into(),
                reason: "fill".into(),
                json: false,
            }
        );
        assert!(matches!(
            parse_cli(&s(&["act", "1", "OK", "invoke"])).unwrap(),
            CliCommand::Act { action, target, .. } if action == "invoke" && target == "OK"
        ));
        assert!(parse_cli(&s(&["act", "1", "OK", "click"])).is_err());
        assert!(parse_cli(&s(&["act", "1", "Box", "set-value"])).is_err());

        assert!(matches!(
            parse_cli(&s(&["notify", "done", "构建完成", "--subtitle", "3m12s"])).unwrap(),
            CliCommand::Notify { kind, title, subtitle, .. } if kind == "done" && title == "构建完成" && subtitle == "3m12s"
        ));
        assert!(parse_cli(&s(&["notify", "badkind", "x"])).is_err());
        assert!(parse_cli(&s(&["share"])).is_err());
        assert!(matches!(parse_cli(&s(&["--print-skill"])).unwrap(), CliCommand::PrintSkill));
        assert!(matches!(parse_cli(&s(&["--daemon"])).unwrap(), CliCommand::Daemon));
    }

    #[test]
    fn windows_text_is_compact_and_marks_foreground() {
        let v = json!([
            {"hwnd": 42, "process": "WeChat.exe", "title": "微信", "rect": {"w": 1280, "h": 760}, "isForeground": true},
            {"hwnd": 43, "process": "chrome.exe", "title": "Docs", "rect": {"w": 800, "h": 600}, "isForeground": false}
        ]);
        assert_eq!(
            format_windows_text(&v),
            "[42] WeChat.exe | 微信 (1280x760) [FG]\n[43] chrome.exe | Docs (800x600)"
        );
    }

    #[test]
    fn tree_text_indents_refs_values_and_patterns() {
        let v = json!({
            "nodes": [
                {"id": "e1", "depth": 0, "role": "Window", "name": "微信", "value": "", "bounds": {"w": 1280, "h": 760}, "patterns": []},
                {"id": "e2", "depth": 1, "role": "Edit", "name": "搜索", "value": "", "bounds": {"w": 200, "h": 24}, "patterns": ["Value"]},
                {"id": "e3", "depth": 1, "role": "Button", "name": "发\"送", "value": "", "bounds": {"w": 40, "h": 24}, "patterns": ["Invoke"]}
            ]
        });
        let out = format_tree_text(&v);
        assert_eq!(
            out,
            "[e1] Window \"微信\" (1280x760)\n  [e2] Edit \"搜索\" val=\"\" [Value]\n  [e3] Button \"发\\\"送\" [Invoke]"
        );
    }

    #[test]
    fn skill_guide_is_short_and_covers_core_commands() {
        let lines = SKILL_MD.lines().count();
        assert!((30..=42).contains(&lines), "SKILL_MD lines = {lines}");
        for needle in ["winova-mcp windows", "winova-mcp tree", "winova-mcp act", "winova-mcp shot", "--print-skill", "approve", "notify", "share"] {
            assert!(SKILL_MD.contains(needle), "missing {needle}");
        }
    }
}
