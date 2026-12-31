//! Pure backend helpers for Fileman's Phone Share and Smart Organize features:
//! localhost HTTP client, timeout-bounded `winova-ai.exe` runner, JSON plan
//! parsing, and transactional batch rename / reverse-order undo with cleanup
//! of newly created empty subdirectories.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct OrganizeRow {
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub reason: String,
    pub source: String,
    pub checked: bool,
}

pub fn parse_plan_json(text: &str) -> Result<Vec<OrganizeRow>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("JSON 解析失败：{e}"))?;
    let arr = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "JSON 缺少 items 数组".to_owned())?;
    let mut seen_old: HashSet<String> = HashSet::new();
    let mut rows = Vec::new();
    for item in arr.iter().take(5000) {
        let old_s = item.get("oldPath").and_then(Value::as_str).unwrap_or("");
        let new_s = item.get("newPath").and_then(Value::as_str).unwrap_or("");
        if old_s.trim().is_empty() || new_s.trim().is_empty() || old_s == new_s {
            continue;
        }
        let key = old_s.replace('/', "\\").to_ascii_lowercase();
        if !seen_old.insert(key) {
            continue;
        }
        rows.push(OrganizeRow {
            old_path: PathBuf::from(old_s),
            new_path: PathBuf::from(new_s),
            reason: item
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            source: item
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("local_rule")
                .to_owned(),
            checked: true,
        });
    }
    Ok(rows)
}

/// Locates `winova-ai.exe` next to `winova-fileman.exe` first (deployment
/// layout), with dev-tree `target/release` fallback when running quick builds.
pub fn find_ai_exe() -> Option<PathBuf> {
    find_sidecar_named("winova-ai.exe")
}

fn find_sidecar_named(name: &str) -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    let dir = cur.parent()?;
    let primary = dir.join(name);
    if primary.is_file() {
        return Some(primary);
    }
    if let Some(target_root) = dir.parent() {
        let rel = target_root.join("release").join(name);
        if rel.is_file() {
            return Some(rel);
        }
    }
    let manifest_rel = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target/release")
        .join(name);
    if manifest_rel.is_file() {
        return Some(manifest_rel);
    }
    None
}

fn configure_no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Runs `winova-ai.exe organize <dir> [--files ...] --json` with a hard deadline
/// (default 30s from caller). Stdout is drained on a separate reader thread so
/// a large JSON plan can never fill the pipe buffer and deadlock the process.
pub fn run_ai_organize(
    exe: &Path,
    dir: &Path,
    files: &[PathBuf],
    timeout: Duration,
) -> Result<Vec<OrganizeRow>, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("organize").arg(dir);
    if !files.is_empty() {
        cmd.arg("--files");
        for f in files {
            cmd.arg(f);
        }
    }
    cmd.arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("无法启动 winova-ai.exe：{e}"))?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Err("无法读取子进程输出".to_owned());
    };
    let reader = thread::Builder::new()
        .name("winova-ai-stdout".into())
        .spawn(move || {
            let mut text = String::new();
            let _ = stdout.read_to_string(&mut text);
            text
        })
        .map_err(|e| format!("无法启动输出读取线程：{e}"))?;

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().unwrap_or_default();
                if !status.success() {
                    let short: String = out.trim().chars().take(160).collect();
                    return Err(format!(
                        "分析子进程退出码 {:?} {}",
                        status.code(),
                        short
                    ));
                }
                return parse_plan_json(&out);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("智能整理分析超时（{} 秒）", timeout.as_secs()));
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("查询子进程状态失败：{e}"));
            }
        }
    }
}

/// Minimal blocking HTTP/1.1 POST to `127.0.0.1:<port>` (loopback only — phone
/// share never sends file data over the network, only registers a local path).
pub fn post_json_localhost(
    port: u16,
    path: &str,
    body: &str,
    read_timeout: Duration,
) -> Result<String, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("连接 127.0.0.1:{port} 失败：{e}"))?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(read_timeout));
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.as_bytes().len(),
        body
    );
    stream
        .write_all(req.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| format!("发送请求失败：{e}"))?;

    let mut bytes = Vec::new();
    stream
        .take(8 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取响应失败：{e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let status_line = text.lines().next().unwrap_or("");
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_start = text.find("\r\n\r\n").map(|i| i + 4).unwrap_or(0);
    let resp_body = text[body_start..].to_owned();
    if (200..300).contains(&code) {
        Ok(resp_body)
    } else {
        Err(format!("HTTP {code}：{resp_body}"))
    }
}

/// Registers a file with `winova-drop` and opens the returned local QR/download
/// page in the user's default browser (non-blocking spawn).
pub fn send_file_to_phone(path: &Path) -> Result<String, String> {
    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .ok_or_else(|| "无法读取配置文件".to_owned())?;
    if !cfg.phone_sync.enabled {
        return Err("手机轻互通未开启，请先在「设置 → 智能与互通」打开开关".to_owned());
    }
    let port = cfg.phone_sync.port;
    let body = serde_json::json!({ "path": path.to_string_lossy() }).to_string();
    let resp = post_json_localhost(port, "/api/local/share", &body, Duration::from_secs(6))
        .map_err(|e| format!("winova-drop 未响应，请检查「手机轻互通」开关或端口设置（{e}）"))?;
    let v: Value =
        serde_json::from_str(&resp).map_err(|e| format!("解析分享链接失败：{e}"))?;
    let url = v
        .get("localUrl")
        .or_else(|| v.get("url"))
        .and_then(Value::as_str)
        .ok_or_else(|| "服务未返回下载链接".to_owned())?
        .to_owned();

    // `winova-drop` emits `IslandEvent::QrShare` so Winova pops its native
    // floating QR code card directly on screen — no web browser launch needed!
    Ok(url)
}

/// Executes checked renames, recording newly created directories and skipping
/// failures or occupied targets without clobbering existing files.
pub fn execute_batch_rename(
    pairs: &[(PathBuf, PathBuf)],
) -> (Vec<(PathBuf, PathBuf)>, Vec<PathBuf>, Vec<String>) {
    let mut moved = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let mut errors = Vec::new();

    for (old, new) in pairs {
        if old == new {
            continue;
        }
        if !old.exists() {
            errors.push(format!("源文件不存在：{}", short_name(old)));
            continue;
        }
        if new.exists() {
            errors.push(format!("目标名称已被占用：{}", short_name(new)));
            continue;
        }
        if let Some(parent) = new.parent() {
            let mut missing_chain: Vec<PathBuf> = Vec::new();
            let mut cur = Some(parent);
            while let Some(dir) = cur {
                if dir.exists() {
                    break;
                }
                missing_chain.push(dir.to_owned());
                cur = dir.parent();
            }
            if let Err(e) = fs::create_dir_all(parent) {
                errors.push(format!("无法创建子目录 {}：{e}", short_name(parent)));
                continue;
            }
            for dir in missing_chain {
                if dir.is_dir() && !created_dirs.contains(&dir) {
                    created_dirs.push(dir);
                }
            }
        }
        match fs::rename(old, new) {
            Ok(()) => moved.push((old.clone(), new.clone())),
            Err(e) => errors.push(format!("重命名 {} 失败：{e}", short_name(old))),
        }
    }
    (moved, created_dirs, errors)
}

fn short_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// Reverses `new_path -> old_path` in exact **reverse** order of execution (so
/// chains like `a->sub/b` and `c->a` never collide), then removes only the
/// empty subdirectories created by this batch (never recursive deletion).
pub fn undo_batch_rename(
    moved: &[(PathBuf, PathBuf)],
    created_dirs: &[PathBuf],
) -> (usize, Vec<String>) {
    let mut restored = 0usize;
    let mut errors = Vec::new();
    for (old, new) in moved.iter().rev() {
        if !new.exists() {
            errors.push(format!("撤回目标已不存在：{}", short_name(new)));
            continue;
        }
        if old.exists() {
            errors.push(format!("原名称已被占用：{}", short_name(old)));
            continue;
        }
        if let Some(parent) = old.parent()
            && !parent.exists()
            && let Err(e) = fs::create_dir_all(parent)
        {
            errors.push(format!("无法恢复原目录 {}：{e}", short_name(parent)));
            continue;
        }
        match fs::rename(new, old) {
            Ok(()) => restored += 1,
            Err(e) => errors.push(format!("撤回 {} 失败：{e}", short_name(old))),
        }
    }

    let mut dirs: Vec<PathBuf> = created_dirs.to_vec();
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    dirs.dedup();
    for dir in dirs {
        // `remove_dir` ONLY removes empty directories; if the user dropped new
        // files inside meanwhile, it safely fails and leaves their data intact.
        let _ = fs::remove_dir(&dir);
    }
    (restored, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winova-fileman-so-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn plan_json_parser_filters_and_tags() {
        let json = r#"{"items":[
            {"oldPath":"C:\\d\\a.pdf","newPath":"C:\\d\\发票.pdf","reason":"发票","source":"invoice"},
            {"oldPath":"C:\\d\\same.txt","newPath":"C:\\d\\same.txt","reason":"x","source":"local_rule"},
            {"oldPath":"C:\\d\\a.pdf","newPath":"C:\\d\\dup.pdf","reason":"dup","source":"ai"}
        ]}"#;
        let rows = parse_plan_json(json).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, "invoice");
        assert!(rows[0].checked);
        assert!(parse_plan_json("not json").is_err());
    }

    #[test]
    fn execute_and_undo_batch_rename_reverse_restores_chains_and_subdirs() {
        let dir = scratch("chain");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        let c = dir.join("c.txt");
        fs::write(&a, b"CONTENT_A").unwrap();
        fs::write(&b, b"CONTENT_B").unwrap();
        fs::write(&c, b"CONTENT_C").unwrap();

        let sub_b = dir.join("发票").join("renamed_a.txt");
        let new_c = dir.join("renamed_c.txt");
        let taken_a = dir.join("a.txt"); // c moves onto a's freed name!
        let pairs = vec![
            (a.clone(), sub_b.clone()),
            (b.clone(), new_c.clone()),
            (c.clone(), taken_a.clone()),
        ];
        let (moved, created_dirs, errors) = execute_batch_rename(&pairs);
        assert_eq!(errors.len(), 0, "{errors:?}");
        assert_eq!(moved.len(), 3);
        assert_eq!(created_dirs.len(), 1);
        assert!(sub_b.exists());
        assert!(dir.join("a.txt").exists()); // now holds CONTENT_C
        assert!(!dir.join("c.txt").exists());

        // Undo in reverse order via pure undo function (same one `undo_last` calls).
        let (restored, errs) = undo_batch_rename(&moved, &created_dirs);
        assert_eq!(errs.len(), 0, "{errs:?}");
        assert_eq!(restored, 3);
        assert_eq!(fs::read(&a).unwrap(), b"CONTENT_A");
        assert_eq!(fs::read(&b).unwrap(), b"CONTENT_B");
        assert_eq!(fs::read(&c).unwrap(), b"CONTENT_C");
        assert!(!sub_b.exists());
        assert!(!new_c.exists());
        // Created `发票` subfolder was empty and must be cleaned up.
        assert!(!dir.join("发票").exists(), "newly created empty folder not cleaned");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_never_deletes_nonempty_created_folder_or_overwrites() {
        let dir = scratch("safety");
        let a = dir.join("doc.pdf");
        fs::write(&a, b"PDF").unwrap();
        let target_dir = dir.join("发票");
        let pairs = vec![(a.clone(), target_dir.join("2026-12-29_电子发票.pdf"))];
        let (moved, created_dirs, errs) = execute_batch_rename(&pairs);
        assert!(errs.is_empty());
        assert_eq!(moved.len(), 1);

        // Simulate user dropping another file into that folder afterwards.
        fs::write(target_dir.join("用户自己的文件.txt"), b"keep me").unwrap();
        let (restored, _) = undo_batch_rename(&moved, &created_dirs);
        assert_eq!(restored, 1);
        assert_eq!(fs::read(&a).unwrap(), b"PDF");
        assert!(target_dir.exists(), "non-empty folder must be preserved");
        assert!(target_dir.join("用户自己的文件.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_http_post_client_sends_body_and_parses_status() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.starts_with("POST /api/local/share HTTP/1.1"));
            assert!(req.contains(r#""path":"G:\\test.pdf""#));
            let resp = "{\"ok\":true,\"url\":\"http://x/drop\"}";
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}",
                resp.len()
            )
            .unwrap();
        });
        let out = post_json_localhost(port, "/api/local/share", r#"{"path":"G:\\test.pdf"}"#, Duration::from_secs(2)).unwrap();
        assert!(out.contains("http://x/drop"));
        handle.join().unwrap();

        // 401 path returns Err.
        let l2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p2 = l2.local_addr().unwrap().port();
        let h2 = thread::spawn(move || {
            let (mut s, _) = l2.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            write!(s, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno").unwrap();
        });
        assert!(post_json_localhost(p2, "/x", "{}", Duration::from_secs(2)).is_err());
        h2.join().unwrap();
    }
}
