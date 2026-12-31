//! Lossless, idempotent native hook manager for Claude Code, Codex, and OpenCode.
//!
//! - Preserves all existing user keys, comments, and hooks.
//! - Creates a `<config>.winova.bak` backup before the first edit.
//! - Identifies Winova-managed entries with [`HOOK_MARKER`] (`--island-hook`).
//! - On uninstall, removes only Winova entries and restores any original line.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

/// Substring identifying every hook command installed by Winova.
pub const HOOK_MARKER: &str = "--island-hook";
const CODEX_ORIG_PREFIX: &str = "# winova-orig-notify: ";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookStatus {
    pub tool: String,
    pub detected: bool,
    pub installed: bool,
    pub config_path: String,
}

/// Returns detection and hook installation status for Claude Code, Codex, and OpenCode.
pub fn statuses() -> Vec<HookStatus> {
    let claude_path = claude_config_path();
    let codex_path = codex_config_path();
    let opencode_path = opencode_config_path();

    vec![
        claude_status_at(&claude_path),
        codex_status_at(&codex_path),
        opencode_status_at(&opencode_path),
    ]
}

/// Installs Winova Dynamic Island hooks for `tool` (`claude_code`, `codex`, `opencode`).
pub fn install_for(tool: &str, winova_exe: &Path) -> Result<()> {
    match normalize_tool(tool) {
        Some("claude_code") => install_claude_at(&claude_config_path(), winova_exe),
        Some("codex") => install_codex_at(&codex_config_path(), winova_exe),
        Some("opencode") => install_opencode_at(&opencode_config_path(), winova_exe),
        _ => bail!("unsupported hook tool: {tool}"),
    }
}

/// Removes only Winova Dynamic Island hooks for `tool`, preserving all user config.
pub fn uninstall_for(tool: &str) -> Result<()> {
    match normalize_tool(tool) {
        Some("claude_code") => uninstall_claude_at(&claude_config_path()),
        Some("codex") => uninstall_codex_at(&codex_config_path()),
        Some("opencode") => uninstall_opencode_at(&opencode_config_path()),
        _ => bail!("unsupported hook tool: {tool}"),
    }
}

fn normalize_tool(tool: &str) -> Option<&'static str> {
    match tool.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude_code" | "claudecode" | "claude-code" => Some("claude_code"),
        "codex" | "openai" => Some("codex"),
        "opencode" | "open_code" | "open-code" => Some("opencode"),
        _ => None,
    }
}

fn home_dir() -> PathBuf {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn claude_config_path() -> PathBuf {
    env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".claude"))
        .join("settings.json")
}

fn codex_config_path() -> PathBuf {
    env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".codex"))
        .join("config.toml")
}

fn opencode_config_path() -> PathBuf {
    let base = home_dir().join(".config").join("opencode");
    let primary = base.join("opencode.json");
    if primary.exists() {
        primary
    } else {
        base.join("config.json")
    }
}

fn ensure_backup(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let backup = PathBuf::from(format!("{}.winova.bak", path.display()));
    if !backup.exists() {
        fs::copy(path, &backup)
            .with_context(|| format!("failed to create backup {}", backup.display()))?;
    }
    Ok(())
}

fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    Ok(())
}

fn read_json_or_empty(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(Value::Object(Map::new()));
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_str(&raw).with_context(|| format!("invalid JSON in {}", path.display()))
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    ensure_parent_dir(path)?;
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    fs::write(path, text).with_context(|| format!("failed to write {}", path.display()))
}

fn quote_exe(winova_exe: &Path) -> String {
    format!("\"{}\"", winova_exe.display())
}

// ---------------------------------------------------------------------------
// Claude Code (`~/.claude/settings.json`)
// ---------------------------------------------------------------------------

pub fn claude_status_at(path: &Path) -> HookStatus {
    let detected = path.exists() || path.parent().is_some_and(Path::is_dir);
    let installed = fs::read_to_string(path)
        .ok()
        .is_some_and(|text| is_claude_installed(&text));
    HookStatus {
        tool: "claude_code".to_owned(),
        detected,
        installed,
        config_path: path.display().to_string(),
    }
}

pub fn install_claude_at(path: &Path, winova_exe: &Path) -> Result<()> {
    ensure_backup(path)?;
    let mut root = read_json_or_empty(path)?;
    install_claude_json(&mut root, winova_exe)?;
    write_json(path, &root)
}

pub fn uninstall_claude_at(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut root = read_json_or_empty(path)?;
    uninstall_claude_json(&mut root);
    write_json(path, &root)
}

pub fn is_claude_installed(raw_json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw_json) else {
        return false;
    };
    let Some(hooks) = v.get("hooks").and_then(Value::as_object) else {
        return false;
    };
    hooks.values().any(|event_arr| {
        event_arr.as_array().is_some_and(|groups| {
            groups.iter().any(|group| {
                group
                    .get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().any(|item| {
                            item.get("command")
                                .and_then(Value::as_str)
                                .is_some_and(|cmd| cmd.contains(HOOK_MARKER))
                        })
                    })
            })
        })
    })
}

pub fn install_claude_json(root: &mut Value, winova_exe: &Path) -> Result<()> {
    // Remove any existing Winova entries first so re-install is idempotent.
    uninstall_claude_json(root);

    let obj = root
        .as_object_mut()
        .context("Claude settings.json root must be an object")?;
    let hooks_val = obj
        .entry("hooks".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks = hooks_val
        .as_object_mut()
        .context("Claude settings.json 'hooks' must be an object")?;

    let exe = quote_exe(winova_exe);
    let specs = [
        (
            "Stop",
            format!("{exe} {HOOK_MARKER} claude_code done \"Claude Code 已完成\""),
        ),
        (
            "Notification",
            format!("{exe} {HOOK_MARKER} claude_code waiting \"Claude Code 等待确认\""),
        ),
    ];

    for (event, command) in specs {
        let arr_val = hooks
            .entry(event.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        let arr = arr_val
            .as_array_mut()
            .with_context(|| format!("hooks.{event} must be an array"))?;
        arr.push(json!({
            "hooks": [{
                "type": "command",
                "command": command,
            }]
        }));
    }
    Ok(())
}

pub fn uninstall_claude_json(root: &mut Value) {
    let Some(obj) = root.as_object_mut() else {
        return;
    };
    let mut remove_hooks_key = false;
    if let Some(hooks) = obj.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut empty_events = Vec::new();
        for (event, val) in hooks.iter_mut() {
            if let Some(groups) = val.as_array_mut() {
                groups.retain_mut(|group| {
                    if let Some(items) = group.get_mut("hooks").and_then(Value::as_array_mut) {
                        items.retain(|item| {
                            !item
                                .get("command")
                                .and_then(Value::as_str)
                                .is_some_and(|cmd| cmd.contains(HOOK_MARKER))
                        });
                        !items.is_empty()
                    } else {
                        true
                    }
                });
                if groups.is_empty() {
                    empty_events.push(event.clone());
                }
            }
        }
        for key in empty_events {
            hooks.remove(&key);
        }
        if hooks.is_empty() {
            remove_hooks_key = true;
        }
    }
    if remove_hooks_key {
        obj.remove("hooks");
    }
}

// ---------------------------------------------------------------------------
// Codex (`~/.codex/config.toml`)
// ---------------------------------------------------------------------------

pub fn codex_status_at(path: &Path) -> HookStatus {
    let detected = path.exists() || path.parent().is_some_and(Path::is_dir);
    let installed = fs::read_to_string(path)
        .ok()
        .is_some_and(|text| is_codex_installed(&text));
    HookStatus {
        tool: "codex".to_owned(),
        detected,
        installed,
        config_path: path.display().to_string(),
    }
}

pub fn install_codex_at(path: &Path, winova_exe: &Path) -> Result<()> {
    ensure_backup(path)?;
    let existing = if path.exists() {
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?
    } else {
        String::new()
    };
    let updated = install_codex_toml(&existing, winova_exe);
    ensure_parent_dir(path)?;
    fs::write(path, updated).with_context(|| format!("failed to write {}", path.display()))
}

pub fn uninstall_codex_at(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let existing =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let updated = uninstall_codex_toml(&existing);
    fs::write(path, updated).with_context(|| format!("failed to write {}", path.display()))
}

pub fn is_codex_installed(raw_toml: &str) -> bool {
    let mut in_table = false;
    for line in raw_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_table = true;
        }
        if !in_table && is_top_level_notify_line(trimmed) && trimmed.contains(HOOK_MARKER) {
            return true;
        }
    }
    false
}

fn is_top_level_notify_line(trimmed: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix("notify") else {
        return false;
    };
    let rest = rest.trim_start();
    rest.starts_with('=')
}

fn escape_toml_basic(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn install_codex_toml(raw_toml: &str, winova_exe: &Path) -> String {
    let newline = if raw_toml.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let exe = escape_toml_basic(&winova_exe.display().to_string());
    let hook_line = format!(
        "notify = [\"{exe}\", \"{HOOK_MARKER}\", \"codex\", \"done\", \"Codex 已完成\"]"
    );

    let mut lines: Vec<String> = raw_toml.lines().map(str::to_owned).collect();
    let mut in_table = false;
    let mut first_table_idx = lines.len();
    let mut notify_idx = None;
    let mut has_saved_orig = false;

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if !in_table && trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_table = true;
            first_table_idx = i;
        }
        if !in_table {
            if trimmed.starts_with(CODEX_ORIG_PREFIX) {
                has_saved_orig = true;
            }
            if is_top_level_notify_line(trimmed) && notify_idx.is_none() {
                notify_idx = Some(i);
            }
        }
    }

    match notify_idx {
        Some(idx) => {
            if lines[idx].contains(HOOK_MARKER) {
                // Already installed: replace in-place to keep idempotent (and update exe path).
                lines[idx] = hook_line;
            } else {
                // Preserve the user's original `notify = ...` line in a comment so uninstall restores it exactly.
                let original = lines[idx].clone();
                lines[idx] = hook_line;
                if !has_saved_orig {
                    lines.insert(idx, format!("{CODEX_ORIG_PREFIX}{original}"));
                }
            }
        }
        None => {
            lines.insert(first_table_idx, hook_line);
        }
    }

    let mut out = lines.join(newline);
    if raw_toml.is_empty() || raw_toml.ends_with('\n') {
        out.push_str(newline);
    }
    out
}

pub fn uninstall_codex_toml(raw_toml: &str) -> String {
    let newline = if raw_toml.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = Vec::new();
    let mut in_table = false;
    let mut saved_orig: Option<String> = None;

    for line in raw_toml.lines() {
        let trimmed = line.trim();
        if !in_table && trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_table = true;
        }
        if !in_table {
            if let Some(orig) = trimmed.strip_prefix(CODEX_ORIG_PREFIX) {
                saved_orig = Some(orig.to_owned());
                continue;
            }
            if is_top_level_notify_line(trimmed) && trimmed.contains(HOOK_MARKER) {
                if let Some(orig) = saved_orig.take() {
                    lines.push(orig);
                }
                continue;
            }
        }
        lines.push(line.to_owned());
    }

    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join(newline);
    if raw_toml.ends_with('\n') {
        out.push_str(newline);
    }
    out
}

// ---------------------------------------------------------------------------
// OpenCode (`~/.config/opencode/opencode.json` or `config.json`)
// ---------------------------------------------------------------------------

pub fn opencode_status_at(path: &Path) -> HookStatus {
    let detected = path.exists() || path.parent().is_some_and(Path::is_dir);
    let installed = fs::read_to_string(path)
        .ok()
        .is_some_and(|text| is_opencode_installed(&text));
    HookStatus {
        tool: "opencode".to_owned(),
        detected,
        installed,
        config_path: path.display().to_string(),
    }
}

pub fn install_opencode_at(path: &Path, winova_exe: &Path) -> Result<()> {
    ensure_backup(path)?;
    let mut root = read_json_or_empty(path)?;
    install_opencode_json(&mut root, winova_exe)?;
    write_json(path, &root)
}

pub fn uninstall_opencode_at(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut root = read_json_or_empty(path)?;
    uninstall_opencode_json(&mut root);
    write_json(path, &root)
}

pub fn is_opencode_installed(raw_json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(raw_json) else {
        return false;
    };
    v.pointer("/hooks/stop")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|item| {
                item.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|cmd| cmd.contains(HOOK_MARKER))
            })
        })
}

pub fn install_opencode_json(root: &mut Value, winova_exe: &Path) -> Result<()> {
    uninstall_opencode_json(root);

    let obj = root
        .as_object_mut()
        .context("OpenCode config root must be an object")?;
    let hooks_val = obj
        .entry("hooks".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks = hooks_val
        .as_object_mut()
        .context("OpenCode 'hooks' must be an object")?;
    let arr_val = hooks
        .entry("stop".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    let arr = arr_val
        .as_array_mut()
        .context("OpenCode 'hooks.stop' must be an array")?;

    let exe = quote_exe(winova_exe);
    arr.push(json!({
        "type": "command",
        "command": format!("{exe} {HOOK_MARKER} opencode done \"OpenCode 已完成\""),
    }));
    Ok(())
}

pub fn uninstall_opencode_json(root: &mut Value) {
    let Some(obj) = root.as_object_mut() else {
        return;
    };
    let mut remove_hooks = false;
    if let Some(hooks) = obj.get_mut("hooks").and_then(Value::as_object_mut) {
        if let Some(arr) = hooks.get_mut("stop").and_then(Value::as_array_mut) {
            arr.retain(|item| {
                !item
                    .get("command")
                    .and_then(Value::as_str)
                    .is_some_and(|cmd| cmd.contains(HOOK_MARKER))
            });
            if arr.is_empty() {
                hooks.remove("stop");
            }
        }
        if hooks.is_empty() {
            remove_hooks = true;
        }
    }
    if remove_hooks {
        obj.remove("hooks");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "winova-agent-hooks-test-{}-{}-{name}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn claude_install_idempotent_uninstall_preserves_user_hooks_and_keys() {
        let dir = temp_dir("claude");
        let path = dir.join("settings.json");
        let original = json!({
            "language": "chinese",
            "theme": "light",
            "hooks": {
                "Stop": [
                    { "hooks": [{ "type": "command", "command": "echo user-stop" }] }
                ]
            }
        });
        fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let exe = Path::new(r"C:\Apps\Winova\winova.exe");
        install_claude_at(&path, exe).unwrap();
        assert!(PathBuf::from(format!("{}.winova.bak", path.display())).exists());
        assert!(claude_status_at(&path).installed);

        // Idempotent re-install
        let after_first = fs::read_to_string(&path).unwrap();
        install_claude_at(&path, exe).unwrap();
        let after_second = fs::read_to_string(&path).unwrap();
        assert_eq!(after_first, after_second);

        // Uninstall restores exact user JSON object
        uninstall_claude_at(&path).unwrap();
        assert!(!claude_status_at(&path).installed);
        let final_val: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(final_val, original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_preserves_existing_notify_and_restores_byte_for_byte() {
        let dir = temp_dir("codex-existing");
        let path = dir.join("config.toml");
        let original = "model = \"gpt-6\"\nnotify = [\"C:\\\\Tools\\\\notify.exe\", \"turn-ended\"]\n\n[desktop]\nsansFontSize = 14\n";
        fs::write(&path, original).unwrap();

        let exe = Path::new(r"C:\Apps\Winova\winova.exe");
        install_codex_at(&path, exe).unwrap();
        assert!(PathBuf::from(format!("{}.winova.bak", path.display())).exists());
        assert!(codex_status_at(&path).installed);

        let after_first = fs::read_to_string(&path).unwrap();
        install_codex_at(&path, exe).unwrap();
        assert_eq!(after_first, fs::read_to_string(&path).unwrap());

        uninstall_codex_at(&path).unwrap();
        assert!(!codex_status_at(&path).installed);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_without_notify_roundtrips_cleanly() {
        let original = "model = \"gpt-6\"\n\n[windows]\nsandbox = \"elevated\"\n";
        let exe = Path::new(r"C:\Apps\Winova\winova.exe");
        let installed = install_codex_toml(original, exe);
        assert!(is_codex_installed(&installed));
        assert!(installed.contains("[windows]"));

        let uninstalled = uninstall_codex_toml(&installed);
        assert!(!is_codex_installed(&uninstalled));
        assert_eq!(uninstalled, original);
    }

    #[test]
    fn opencode_install_idempotent_uninstall_preserves_user_config() {
        let dir = temp_dir("opencode");
        let path = dir.join("opencode.json");
        let original = json!({
            "model": "anthropic/claude-sonnet",
            "theme": "dark"
        });
        fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        let exe = Path::new(r"C:\Apps\Winova\winova.exe");
        install_opencode_at(&path, exe).unwrap();
        assert!(opencode_status_at(&path).installed);

        let after_first = fs::read_to_string(&path).unwrap();
        install_opencode_at(&path, exe).unwrap();
        assert_eq!(after_first, fs::read_to_string(&path).unwrap());

        uninstall_opencode_at(&path).unwrap();
        assert!(!opencode_status_at(&path).installed);
        let final_val: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(final_val, original);

        let _ = fs::remove_dir_all(&dir);
    }
}
