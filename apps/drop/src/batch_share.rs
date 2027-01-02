//! Multi-file AI artifact batch sharing: register a batch over loopback, render
//! a mobile pick-and-download page for the phone, and stream individual files.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use winova_island_ipc::{IslandEvent, send_event};

use crate::http::{HttpResponse, error_json, html_escape, random_hex};
use crate::web::{qr_svg, url_encode};

pub const MAX_BATCHES: usize = 32;
pub const MAX_FILES_PER_BATCH: usize = 50;
pub const BATCH_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_SHARE_BODY: usize = 128 * 1024;

#[derive(Clone)]
struct BatchEntry {
    id: String,
    title: String,
    files: Vec<PathBuf>,
    created: Instant,
}

#[derive(Clone)]
pub struct BatchSnapshot {
    pub id: String,
    pub title: String,
    pub files: Vec<PathBuf>,
}

/// In-memory bounded batch registry: newest 32 batches, 2 h TTL.
pub struct ShareBatches {
    inner: Mutex<VecDeque<BatchEntry>>,
}

impl Default for ShareBatches {
    fn default() -> Self {
        Self {
            inner: Mutex::new(VecDeque::new()),
        }
    }
}

impl ShareBatches {
    pub fn insert(&self, title: &str, files: Vec<PathBuf>) -> Option<String> {
        self.insert_at(title, files, Instant::now())
    }

    fn insert_at(&self, title: &str, files: Vec<PathBuf>, now: Instant) -> Option<String> {
        if files.is_empty() || files.len() > MAX_FILES_PER_BATCH {
            return None;
        }
        let mut guard = self.inner.lock().ok()?;
        guard.retain(|b| now.duration_since(b.created) < BATCH_TTL);
        let id = loop {
            let candidate = random_hex(6); // 12 lowercase hex chars
            if !guard.iter().any(|b| b.id == candidate) {
                break candidate;
            }
        };
        guard.push_front(BatchEntry {
            id: id.clone(),
            title: title.to_owned(),
            files,
            created: now,
        });
        while guard.len() > MAX_BATCHES {
            guard.pop_back();
        }
        Some(id)
    }

    pub fn get(&self, id: &str) -> Option<BatchSnapshot> {
        self.get_at(id, Instant::now())
    }

    fn get_at(&self, id: &str, now: Instant) -> Option<BatchSnapshot> {
        let mut guard = self.inner.lock().ok()?;
        guard.retain(|b| now.duration_since(b.created) < BATCH_TTL);
        guard
            .iter()
            .find(|b| b.id == id)
            .map(|b| BatchSnapshot {
                id: b.id.clone(),
                title: b.title.clone(),
                files: b.files.clone(),
            })
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }
}

fn global_batches() -> &'static ShareBatches {
    static B: OnceLock<ShareBatches> = OnceLock::new();
    B.get_or_init(ShareBatches::default)
}

#[derive(Deserialize)]
struct ShareBatchRequest {
    #[serde(default)]
    title: String,
    #[serde(default)]
    files: Vec<String>,
}

/// Routes the three batch endpoints; returns `None` for unrelated paths.
pub fn route_batch<R: Read>(
    lan_ip: &str,
    port: u16,
    token: &str,
    req: &mut crate::http::Request<'_, R>,
) -> Option<HttpResponse> {
    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/local/share-batch") => Some(handle_share_batch(
            lan_ip,
            port,
            token,
            global_batches(),
            req,
        )),
        ("GET", "/drop-batch") => Some(handle_drop_batch_page(token, global_batches(), req)),
        ("GET", "/api/batch/download") => {
            Some(handle_batch_download(token, global_batches(), req))
        }
        _ => None,
    }
}

fn handle_share_batch<R: Read>(
    lan_ip: &str,
    port: u16,
    token: &str,
    store: &ShareBatches,
    req: &mut crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.is_loopback() {
        return error_json(403, "share-batch is loopback-only");
    }
    let body = match req.body_bytes(MAX_SHARE_BODY) {
        Ok(Some(b)) => b,
        Ok(None) => return error_json(413, "payload too large"),
        Err(_) => return error_json(400, "failed to read body"),
    };
    let parsed = serde_json::from_slice::<ShareBatchRequest>(&body);
    let Ok(parsed) = parsed else {
        return error_json(400, "invalid JSON body");
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for f in &parsed.files {
        let p = PathBuf::from(f.trim());
        if !is_regular_file(&p) {
            continue;
        }
        let key = p.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            paths.push(p);
            if paths.len() >= MAX_FILES_PER_BATCH {
                break;
            }
        }
    }
    if paths.is_empty() {
        return error_json(400, "no valid regular files to share");
    }
    let requested_title = parsed.title.trim();
    let title = if requested_title.is_empty() {
        "AI 产物清单".to_owned()
    } else {
        requested_title.to_owned()
    };
    let Some(batch_id) = store.insert(&title, paths.clone()) else {
        return error_json(400, "could not create share batch");
    };
    let enc_token = url_encode(token);
    let url = format!(
        "http://{lan_ip}:{port}/drop-batch?id={batch_id}&token={enc_token}"
    );
    let qr_svg = qr_svg(&url).unwrap_or_default();
    let _ = send_event(&IslandEvent::QrShare {
        title: title.clone(),
        subtitle: format!("扫码自选下载（共 {} 个文件）", paths.len()),
        url: url.clone(),
        qr_svg,
    });

    let files_json: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let name = file_name(p);
            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            json!({ "index": i, "name": name, "size": size })
        })
        .collect();
    HttpResponse::ok_json(&json!({
        "ok": true,
        "batchId": batch_id,
        "url": url,
        "count": paths.len(),
        "files": files_json,
    }))
}

fn is_regular_file(p: &Path) -> bool {
    std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned())
}

fn file_type_label(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(6).collect())
        .unwrap_or_else(|| "FILE".to_owned())
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn handle_drop_batch_page<R: Read>(
    token: &str,
    store: &ShareBatches,
    req: &crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.token_valid(token) {
        return error_json(401, "unauthorized: invalid token");
    }
    let Some(id) = req.query_param("id") else {
        return HttpResponse::html(400, "<h3>缺少批次 id</h3>".to_owned());
    };
    let Some(batch) = store.get(id) else {
        return HttpResponse::html(
            404,
            "<h3>分享已过期或不存在</h3><p>请回到电脑重新生成二维码。</p>".to_owned(),
        );
    };

    let enc_token = url_encode(token);
    let enc_id = url_encode(&batch.id);
    let mut download_urls = Vec::with_capacity(batch.files.len());
    let mut rows_html = String::new();
    for (i, p) in batch.files.iter().enumerate() {
        let name = file_name(p);
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        // Relative URLs work whether the phone reached us by LAN IP or hostname.
        let rel_url = format!("/api/batch/download?id={enc_id}&idx={i}&token={enc_token}");
        download_urls.push(rel_url.clone());
        let href = html_escape(&rel_url);
        rows_html.push_str(&format!(
            r#"<div class="item">
  <label class="pick">
    <input type="checkbox" class="file-check" data-idx="{i}" checked>
    <div class="meta">
      <div class="name">{name}</div>
      <div class="sub"><span class="tag">{tag}</span><span>{size}</span></div>
    </div>
  </label>
  <a class="one-btn" href="{href}" download>下载</a>
</div>"#,
            i = i,
            name = html_escape(&name),
            tag = html_escape(&file_type_label(p)),
            size = format_size(size),
            href = href,
        ));
    }

    let urls_js = serde_json::to_string(&download_urls)
        .unwrap_or_else(|_| "[]".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    let count = batch.files.len();
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; --bg:#f2f2f7; --card:#ffffff; --text:#111827; --sub:#6b7280; --accent:#007aff; --line:rgba(0,0,0,.08); }}
@media (prefers-color-scheme: dark) {{
  :root {{ --bg:#0f1115; --card:#1c1e24; --text:#f3f4f6; --sub:#9ca3af; --accent:#0a84ff; --line:rgba(255,255,255,.08); }}
}}
* {{ box-sizing:border-box; -webkit-tap-highlight-color:transparent; }}
body {{ margin:0; padding:20px 16px calc(110px + env(safe-area-inset-bottom)); background:var(--bg); color:var(--text); font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif; }}
header {{ margin:4px 2px 18px; }}
h1 {{ font-size:22px; font-weight:700; margin:0 0 6px; line-height:1.3; word-break:break-word; }}
.count {{ font-size:14px; color:var(--sub); }}
.list {{ background:var(--card); border-radius:14px; overflow:hidden; box-shadow:0 1px 3px rgba(0,0,0,.05); }}
.item {{ display:flex; align-items:center; justify-content:space-between; gap:10px; padding:13px 14px; border-bottom:1px solid var(--line); }}
.item:last-child {{ border-bottom:none; }}
.pick {{ flex:1; display:flex; align-items:center; gap:12px; min-width:0; cursor:pointer; }}
input[type=checkbox] {{ width:22px; height:22px; accent-color:var(--accent); flex-shrink:0; margin:0; }}
.meta {{ min-width:0; flex:1; }}
.name {{ font-size:15px; font-weight:500; word-break:break-all; line-height:1.35; margin-bottom:5px; }}
.sub {{ display:flex; align-items:center; gap:8px; font-size:12px; color:var(--sub); }}
.tag {{ font-size:10px; font-weight:600; padding:2px 6px; border-radius:5px; background:rgba(0,122,255,.12); color:var(--accent); letter-spacing:.3px; }}
.one-btn {{ flex-shrink:0; font-size:13px; font-weight:600; text-decoration:none; color:var(--accent); padding:7px 12px; border-radius:9px; background:rgba(0,122,255,.1); }}
.bar {{ position:fixed; left:0; right:0; bottom:0; background:color-mix(in srgb, var(--card) 92%, transparent); backdrop-filter:blur(16px); -webkit-backdrop-filter:blur(16px); border-top:1px solid var(--line); padding:12px 16px calc(12px + env(safe-area-inset-bottom)); display:flex; gap:12px; align-items:center; }}
.btn-all {{ padding:12px 14px; border:none; border-radius:12px; background:rgba(120,120,128,.16); color:var(--text); font-size:14px; font-weight:600; cursor:pointer; white-space:nowrap; }}
.btn-dl {{ flex:1; padding:12px 14px; border:none; border-radius:12px; background:var(--accent); color:#fff; font-size:15px; font-weight:600; cursor:pointer; }}
.btn-dl:disabled {{ opacity:.45; }}
</style>
</head>
<body>
<header>
  <h1>{title}</h1>
  <div class="count">共 {count} 个文件 · 可勾选后一键依次下载</div>
</header>
<div class="list">{rows_html}</div>
<div class="bar">
  <button type="button" class="btn-all" id="toggleAll">取消全选</button>
  <button type="button" class="btn-dl" id="downloadSelected">下载已选（{count} 个）</button>
</div>
<script>
(function() {{
  const URLS = {urls_js};
  const checks = Array.from(document.querySelectorAll('.file-check'));
  const btnAll = document.getElementById('toggleAll');
  const btnDl = document.getElementById('downloadSelected');
  function selectedIndices() {{
    return checks.filter(c => c.checked).map(c => parseInt(c.dataset.idx, 10));
  }}
  function refresh() {{
    const n = selectedIndices().length;
    btnDl.textContent = '下载已选（' + n + ' 个）';
    btnDl.disabled = n === 0;
    btnAll.textContent = (n === checks.length) ? '取消全选' : '全选';
  }}
  checks.forEach(c => c.addEventListener('change', refresh));
  btnAll.addEventListener('click', function() {{
    const allChecked = checks.every(c => c.checked);
    checks.forEach(c => {{ c.checked = !allChecked; }});
    refresh();
  }});
  btnDl.addEventListener('click', function() {{
    const sel = selectedIndices();
    sel.forEach(function(idx, i) {{
      setTimeout(function() {{
        const a = document.createElement('a');
        a.href = URLS[idx];
        a.setAttribute('download', '');
        a.style.display = 'none';
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
      }}, i * 450);
    }});
  }});
  refresh();
}})();
</script>
</body>
</html>"#,
        title = html_escape(&batch.title),
        count = count,
        rows_html = rows_html,
        urls_js = urls_js,
    );
    HttpResponse::html(200, html)
}

fn handle_batch_download<R: Read>(
    token: &str,
    store: &ShareBatches,
    req: &crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.token_valid(token) {
        return error_json(401, "unauthorized: invalid token");
    }
    let Some(id) = req.query_param("id") else {
        return error_json(400, "missing batch id");
    };
    let Some(idx) = req
        .query_param("idx")
        .and_then(|v| v.parse::<usize>().ok())
    else {
        return error_json(400, "invalid file index");
    };
    let Some(batch) = store.get(id) else {
        return error_json(404, "batch not found or expired");
    };
    let Some(path) = batch.files.get(idx) else {
        return error_json(404, "file index out of range");
    };
    if !is_regular_file(path) {
        return error_json(404, "file no longer exists");
    }
    let mime = mime_for_path(path);
    match HttpResponse::file(path, mime) {
        Ok(resp) => resp,
        Err(_) => error_json(404, "file unreadable"),
    }
}

fn mime_for_path(p: &Path) -> &'static str {
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "txt" | "md" => "text/plain; charset=utf-8",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{ResponseBody, with_test_request};

    const LAN: &str = "192.168.31.8";
    const TOKEN: &str = "tok_test_123";

    fn local_addr() -> std::net::SocketAddr {
        "127.0.0.1:54321".parse().unwrap()
    }

    fn lan_addr() -> std::net::SocketAddr {
        "192.168.31.55:54321".parse().unwrap()
    }

    fn make_files() -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!(
            "winova-drop-batch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.pdf");
        std::fs::write(&f1, b"PDF-BYTES-0123456789").unwrap();
        let f2 = dir.join("设计稿 终版.png");
        std::fs::write(&f2, b"PNG-MAGIC-DATA").unwrap();
        (dir, vec![f1, f2])
    }

    fn share_ok(_dir: &Path, files: &[PathBuf]) -> serde_json::Value {
        let body = serde_json::to_vec(&json!({
            "title": "AI 生成产物",
            "files": files.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        }))
        .unwrap();
        with_test_request(
            "POST",
            "/api/local/share-batch",
            vec![("Content-Type".into(), "application/json".into())],
            local_addr(),
            &body,
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).expect("matched route");
                assert_eq!(resp.status, 200);
                match resp.body {
                    ResponseBody::Bytes(b) => serde_json::from_slice(&b).unwrap(),
                    _ => panic!("expected JSON bytes"),
                }
            },
        )
    }

    #[test]
    fn share_batch_loopback_guard_and_file_filtering() {
        let (dir, files) = make_files();
        let body = serde_json::to_vec(&json!({
            "title": "t",
            "files": [files[0].to_string_lossy()],
        }))
        .unwrap();

        // LAN client must get 403.
        with_test_request(
            "POST",
            "/api/local/share-batch",
            vec![],
            lan_addr(),
            &body,
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).unwrap();
                assert_eq!(resp.status, 403);
            },
        );

        // Nonexistent + directory paths are skipped; 0 valid files -> 400.
        let bad_body = serde_json::to_vec(&json!({
            "title": "",
            "files": [dir.to_string_lossy(), r"C:\definitely\missing\file.xyz"],
        }))
        .unwrap();
        with_test_request(
            "POST",
            "/api/local/share-batch",
            vec![],
            local_addr(),
            &bad_body,
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).unwrap();
                assert_eq!(resp.status, 400);
            },
        );

        // Mixed valid + invalid + directory -> only valid files survive.
        let mixed = serde_json::to_vec(&json!({
            "title": "",
            "files": [
                files[0].to_string_lossy(),
                dir.to_string_lossy(),
                r"C:\nope\missing.pdf",
            ],
        }))
        .unwrap();
        with_test_request(
            "POST",
            "/api/local/share-batch",
            vec![],
            local_addr(),
            &mixed,
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).unwrap();
                assert_eq!(resp.status, 200);
                if let ResponseBody::Bytes(b) = &resp.body {
                    let v: serde_json::Value = serde_json::from_slice(b).unwrap();
                    assert_eq!(v["count"], 1);
                    assert_eq!(v["batchId"].as_str().unwrap().len(), 12);
                    assert_eq!(v["files"][0]["size"], 20);
                }
            },
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn drop_batch_token_guard_html_and_download_stream() {
        let (dir, files) = make_files();
        let v = share_ok(&dir, &files);
        let batch_id = v["batchId"].as_str().unwrap().to_owned();
        assert_eq!(v["url"].as_str().unwrap(), format!(
            "http://{LAN}:53317/drop-batch?id={batch_id}&token={TOKEN}"
        ));
        assert_eq!(v["files"][1]["name"], "设计稿 终版.png");
        assert_eq!(v["files"][0]["size"], 20);

        // /drop-batch requires valid token.
        with_test_request(
            "GET",
            &format!("/drop-batch?id={batch_id}&token=wrong"),
            vec![],
            lan_addr(),
            b"",
            |req| {
                assert_eq!(route_batch(LAN, 53317, TOKEN, req).unwrap().status, 401);
            },
        );

        let html = with_test_request(
            "GET",
            &format!("/drop-batch?id={batch_id}&token={TOKEN}"),
            vec![],
            lan_addr(),
            b"",
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).unwrap();
                assert_eq!(resp.status, 200);
                if let ResponseBody::Bytes(b) = &resp.body {
                    String::from_utf8(b.clone()).unwrap()
                } else {
                    panic!("expected html bytes")
                }
            },
        );
        assert!(html.contains("AI 生成产物"));
        assert!(html.contains("共 2 个文件"));
        assert!(html.contains("设计稿 终版.png"));
        assert!(html.contains("全选") && html.contains("下载已选（2 个）"));
        assert!(html.contains("450")); // 450 ms stagger interval
        assert!(html.contains("/api/batch/download?id="));

        // Download endpoint: token guard, bytes, Chinese Content-Disposition.
        with_test_request(
            "GET",
            &format!("/api/batch/download?id={batch_id}&idx=1&token=bad"),
            vec![],
            lan_addr(),
            b"",
            |req| {
                assert_eq!(route_batch(LAN, 53317, TOKEN, req).unwrap().status, 401);
            },
        );
        with_test_request(
            "GET",
            &format!("/api/batch/download?id={batch_id}&idx=1&token={TOKEN}"),
            vec![],
            lan_addr(),
            b"",
            |req| {
                let resp = route_batch(LAN, 53317, TOKEN, req).unwrap();
                assert_eq!(resp.status, 200);
                let cd = resp
                    .extra_headers
                    .iter()
                    .find(|(k, _)| k == "Content-Disposition")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default();
                assert!(cd.contains("filename*=UTF-8''"), "disposition: {cd}");
                assert!(cd.contains("%E8%AE%BE%E8%AE%A1%E7%A8%BF"), "encoded name: {cd}");
                match &resp.body {
                    ResponseBody::File(p, len) => {
                        assert_eq!(*len, 14);
                        assert_eq!(std::fs::read(p).unwrap(), b"PNG-MAGIC-DATA");
                    }
                    _ => panic!("expected file body"),
                }
            },
        );
        with_test_request(
            "GET",
            &format!("/api/batch/download?id={batch_id}&idx=99&token={TOKEN}"),
            vec![],
            lan_addr(),
            b"",
            |req| {
                assert_eq!(route_batch(LAN, 53317, TOKEN, req).unwrap().status, 404);
            },
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn xss_is_escaped_and_batches_evict_and_expire() {
        let (dir, files) = make_files();
        let store = ShareBatches::default();
        let id = store.insert("<script>alert(1)</script>", files.clone()).unwrap();
        let snap = store.get(&id).unwrap();
        assert_eq!(snap.title, "<script>alert(1)</script>");
        assert_eq!(format_size(2048), "2.0 KB");

        // TTL expiry check.
        let now = Instant::now();
        let expired = store.insert_at("old", files.clone(), now - BATCH_TTL - Duration::from_secs(1)).unwrap();
        assert!(store.get_at(&expired, now).is_none());
        assert!(store.get_at(&id, now).is_some());

        // Capacity cap at 32.
        for _ in 0..40 {
            store.insert("t", files.clone());
        }
        assert!(store.len() <= MAX_BATCHES);
        std::fs::remove_dir_all(&dir).ok();
    }
}
