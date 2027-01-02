//! One-click MCP client configuration injection / removal / detection.
//! Preserves every pre-existing key and never touches real user home in tests.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

pub const CLIENTS: [&str; 4] = ["claude", "codex", "opencode", "cursor"];

pub fn default_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default())
}

pub fn current_exe_string() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "winova-mcp.exe".to_owned())
}

#[must_use]
pub fn valid_client(kind: &str) -> bool {
    CLIENTS.contains(&kind)
}

fn config_path_for(home: &Path, kind: &str) -> PathBuf {
    match kind {
        "claude" => home.join(".claude.json"),
        "codex" => home.join(".codex").join("config.toml"),
        "opencode" => home.join(".config").join("opencode").join("opencode.json"),
        "cursor" => home.join(".cursor").join("mcp.json"),
        _ => home.join("unknown.json"),
    }
}

fn container_key(kind: &str) -> &'static str {
    match kind {
        "opencode" => "mcp",
        _ => "mcpServers",
    }
}

fn server_entry(kind: &str, exe: &str) -> Value {
    if kind == "opencode" {
        // OpenCode native schema expects `"type": "local"` and `command` as an argv array.
        json!({ "type": "local", "command": [exe], "enabled": true })
    } else {
        json!({ "command": exe, "args": [] })
    }
}

/// Detects a single client at `home` (pure inspection, no side effects).
#[must_use]
pub fn client_status(home: &Path, kind: &str, exe: &str) -> Value {
    let path = config_path_for(home, kind);
    let file_exists = path.is_file();
    let dir_exists = path.parent().map(|p| p.is_dir()).unwrap_or(false);
    let exists = file_exists || dir_exists;
    let (configured, command_value) = read_winova_command(&path, kind)
        .map(|cmd| (true, Value::String(cmd)))
        .unwrap_or((false, Value::Null));
    json!({
        "client": kind,
        "configPath": path.to_string_lossy(),
        "exists": exists,
        "configFileExists": file_exists,
        "configured": configured,
        "command": command_value,
        "expectedCommand": exe,
    })
}

fn read_winova_command(path: &Path, kind: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    if kind == "codex" {
        let v: toml::Value = text.parse().ok()?;
        return v
            .get("mcp_servers")?
            .get("winova")?
            .get("command")?
            .as_str()
            .map(str::to_owned);
    }
    let v: Value = serde_json::from_str(&text).ok()?;
    let cmd = v.get(container_key(kind))?.get("winova")?.get("command")?;
    if let Some(s) = cmd.as_str() {
        return Some(s.to_owned());
    }
    cmd.as_array()?
        .first()?
        .as_str()
        .map(str::to_owned)
}

/// Installs `winova` MCP server entry preserving all other settings/servers.
pub fn install_client_at(home: &Path, kind: &str, exe: &str) -> Result<(), String> {
    if !valid_client(kind) {
        return Err(format!("unknown client '{kind}' (expected {})", CLIENTS.join("|")));
    }
    let path = config_path_for(home, kind);
    let text = fs::read_to_string(&path).unwrap_or_default();

    if kind == "codex" {
        let mut root: toml::Value = if text.trim().is_empty() {
            toml::Value::Table(toml::map::Map::new())
        } else {
            text.parse::<toml::Value>()
                .map_err(|e| format!("existing Codex TOML is invalid, refusing to overwrite: {e}"))?
        };
        let table = root
            .as_table_mut()
            .ok_or_else(|| "Codex TOML root is not a table".to_owned())?;
        let mcp_servers = table
            .entry("mcp_servers")
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
            .as_table_mut()
            .ok_or_else(|| "mcp_servers is not a TOML table".to_owned())?;
        let mut winova = toml::map::Map::new();
        winova.insert("command".to_owned(), toml::Value::String(exe.to_owned()));
        winova.insert("args".to_owned(), toml::Value::Array(Vec::new()));
        mcp_servers.insert("winova".to_owned(), toml::Value::Table(winova));
        let out = toml::to_string_pretty(&root).map_err(|e| format!("serialize TOML failed: {e}"))?;
        return atomic_write(&path, out.as_bytes());
    }

    let mut root: Map<String, Value> = if text.trim().is_empty() {
        Map::new()
    } else {
        serde_json::from_str::<Value>(&text)
            .map_err(|e| format!("existing JSON is invalid, refusing to overwrite: {e}"))?
            .as_object()
            .cloned()
            .ok_or_else(|| "config JSON root is not an object".to_owned())?
    };
    let entry_obj = root
        .entry(container_key(kind))
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("{} is not an object", container_key(kind)))?;
    entry_obj.insert("winova".to_owned(), server_entry(kind, exe));
    let out = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    atomic_write(&path, format!("{out}\n").as_bytes())
}

/// Removes only the `winova` node; leaves all other settings intact.
pub fn uninstall_client_at(home: &Path, kind: &str) -> Result<(), String> {
    if !valid_client(kind) {
        return Err(format!("unknown client '{kind}'"));
    }
    let path = config_path_for(home, kind);
    if !path.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("read config failed: {e}"))?;

    if kind == "codex" {
        if text.trim().is_empty() {
            return Ok(());
        }
        let mut root: toml::Value = text
            .parse()
            .map_err(|e| format!("parse TOML failed: {e}"))?;
        if let Some(ms) = root.get_mut("mcp_servers").and_then(|v| v.as_table_mut()) {
            ms.remove("winova");
        }
        let out = toml::to_string_pretty(&root).map_err(|e| e.to_string())?;
        return atomic_write(&path, out.as_bytes());
    }

    let mut root: Map<String, Value> = serde_json::from_str::<Value>(&text)
        .map_err(|e| format!("parse JSON failed: {e}"))?
        .as_object()
        .cloned()
        .ok_or_else(|| "root not object".to_owned())?;
    if let Some(obj) = root.get_mut(container_key(kind)).and_then(Value::as_object_mut) {
        obj.remove("winova");
    }
    let out = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())?;
    atomic_write(&path, format!("{out}\n").as_bytes())
}

/// Atomic write via sibling temp file + `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`.
pub fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir {} failed: {e}", parent.display()))?;
    }
    let tmp = target.with_extension(format!(
        "tmp{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("write temp file failed: {e}"))?;

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
        use windows::core::PCWSTR;
        let src: Vec<u16> = tmp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let dst: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let ok = unsafe {
            MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVEFILE_REPLACE_EXISTING)
        };
        if ok.is_err() {
            let _ = fs::remove_file(&tmp);
            return Err("MoveFileExW replace failed".to_owned());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(&tmp, target).map_err(|e| format!("rename failed: {e}"))
    }
}

#[must_use]
pub fn status_all(home: &Path, exe: &str) -> Value {
    Value::Array(CLIENTS.iter().map(|k| client_status(home, k, exe)).collect())
}

/// Handles CLI args. Returns `Some(stdout_text)` when running in CLI mode,
/// `None` when no args are present (MCP stdio mode).
#[must_use]
pub fn handle_cli(args: &[String]) -> Option<String> {
    if args.is_empty() {
        return None;
    }
    let home = default_home();
    let exe = current_exe_string();
    let out = match args[0].as_str() {
        "--status" => status_all(&home, &exe),
        "--install-client" => {
            let kind = args.get(1).map(String::as_str).unwrap_or("");
            match install_client_at(&home, kind, &exe) {
                Ok(()) => client_status(&home, kind, &exe),
                Err(e) => json!({ "ok": false, "client": kind, "error": e }),
            }
        }
        "--uninstall-client" => {
            let kind = args.get(1).map(String::as_str).unwrap_or("");
            match uninstall_client_at(&home, kind) {
                Ok(()) => client_status(&home, kind, &exe),
                Err(e) => json!({ "ok": false, "client": kind, "error": e }),
            }
        }
        // CLI-First subcommands (`windows`, `tree`, `act`, ...) and `--mcp`
        // are dispatched by `main` / `cli`, never answered with an error here.
        _ => return None,
    };
    Some(serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winova-mcp-install-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn claude_cursor_opencode_json_install_preserves_all_other_keys() {
        for kind in ["claude", "cursor", "opencode"] {
            let home = temp_home(kind);
            let path = config_path_for(&home, kind);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let ckey = container_key(kind);
            let initial = json!({
                "theme": "dark",
                "customSetting": { "keep": 123, "nested": [1, 2] },
                ckey: {
                    "other-server": { "command": "node", "args": ["index.js"] }
                }
            });
            fs::write(&path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

            let st_before = client_status(&home, kind, "winova-mcp.exe");
            assert_eq!(st_before["exists"], true);
            assert_eq!(st_before["configured"], false);

            install_client_at(&home, kind, r"C:\Apps\winova-mcp.exe").unwrap();
            install_client_at(&home, kind, r"C:\Apps\winova-mcp.exe").unwrap(); // idempotent
            let after_text = fs::read_to_string(&path).unwrap();
            let after: Value = serde_json::from_str(&after_text).unwrap();
            assert_eq!(after["theme"], "dark");
            assert_eq!(after["customSetting"]["keep"], 123);
            assert_eq!(after[ckey]["other-server"]["command"], "node");
            if kind == "opencode" {
                assert_eq!(after[ckey]["winova"]["type"], "local");
                assert_eq!(after[ckey]["winova"]["command"], json!([r"C:\Apps\winova-mcp.exe"]));
                assert_eq!(after[ckey]["winova"]["enabled"], true);
            } else {
                assert_eq!(after[ckey]["winova"]["command"], r"C:\Apps\winova-mcp.exe");
                assert_eq!(after[ckey]["winova"]["args"], json!([]));
            }
            assert_eq!(client_status(&home, kind, r"C:\Apps\winova-mcp.exe")["configured"], true);

            uninstall_client_at(&home, kind).unwrap();
            let removed: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(removed["theme"], "dark");
            assert!(removed[ckey].get("winova").is_none());
            assert_eq!(removed[ckey]["other-server"]["command"], "node");
            assert_eq!(client_status(&home, kind, "")["configured"], false);
            fs::remove_dir_all(&home).ok();
        }
    }

    #[test]
    fn codex_toml_preserves_tables_and_mcp_servers() {
        let home = temp_home("codex");
        let path = config_path_for(&home, "codex");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"model = "gpt-5"
approval_policy = "on-request"

[mcp_servers.other_tool]
command = "other.exe"
args = ["--flag"]

[profiles.dev]
model = "gpt-4.1"
"#;
        fs::write(&path, original).unwrap();

        install_client_at(&home, "codex", r"C:\Tools\winova-mcp.exe").unwrap();
        let parsed: toml::Value = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5"));
        assert_eq!(parsed["profiles"]["dev"]["model"].as_str(), Some("gpt-4.1"));
        assert_eq!(parsed["mcp_servers"]["other_tool"]["command"].as_str(), Some("other.exe"));
        assert_eq!(parsed["mcp_servers"]["winova"]["command"].as_str(), Some(r"C:\Tools\winova-mcp.exe"));
        assert_eq!(client_status(&home, "codex", r"C:\Tools\winova-mcp.exe")["configured"], true);

        uninstall_client_at(&home, "codex").unwrap();
        let after: toml::Value = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert!(after["mcp_servers"].get("winova").is_none());
        assert_eq!(after["mcp_servers"]["other_tool"]["command"].as_str(), Some("other.exe"));
        assert_eq!(after["model"].as_str(), Some("gpt-5"));
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn invalid_existing_json_refuses_to_clobber_user_config() {
        let home = temp_home("broken");
        let path = config_path_for(&home, "claude");
        fs::write(&path, "{ not valid json ").unwrap();
        let res = install_client_at(&home, "claude", "winova-mcp.exe");
        assert!(res.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not valid json ");
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn status_array_reports_all_four_clients() {
        let home = temp_home("status4");
        let arr = status_all(&home, "winova-mcp.exe");
        let list = arr.as_array().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0]["client"], "claude");
        assert_eq!(list[1]["client"], "codex");
        assert_eq!(list[2]["client"], "opencode");
        assert_eq!(list[3]["client"], "cursor");
        fs::remove_dir_all(&home).ok();
    }
}
