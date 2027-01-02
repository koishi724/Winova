# Winova Agent CLI (`winova-mcp.exe`)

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
