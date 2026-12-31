//! Browser-based zero-install phone fallback (`/drop`), SVG QR generation and
//! pure-Rust QR encoder (Byte mode, ECC Level L, versions 1..=10).

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};
use crate::http::{HttpResponse, Request, error_json, html_escape, random_hex, safe_file_name};
use crate::localsend::{DropRegistries, SessionFile, run_streamed_upload};

pub struct SharedFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub added: Instant,
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn js_string(s: &str) -> String {
    // serde_json string literal is a valid JS string literal for our subset
    // (escape `<` to avoid closing `</script>`).
    serde_json::to_string(s)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace('<', "\\u003c")
}

pub fn drop_url(lan_ip: &str, port: u16, token: &str, file: Option<&str>) -> String {
    let mut u = format!("http://{lan_ip}:{port}/drop?token={}", url_encode(token));
    if let Some(fid) = file {
        u.push_str("&file=");
        u.push_str(&url_encode(fid));
    }
    u
}

pub fn handle_web<R: Read>(
    token: &str,
    lan_ip: &str,
    port: u16,
    download_dir: &std::path::Path,
    shared: &Arc<Mutex<HashMap<String, SharedFile>>>,
    reg: &Arc<DropRegistries>,
    req: &mut Request<'_, R>,
) -> Option<HttpResponse> {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/drop") => {
            if !req.is_loopback() && !req.token_valid(token) {
                return Some(HttpResponse::html(
                    401,
                    "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>401</title><body style=\"font-family:system-ui;padding:32px\"><h3>需要配对令牌 / Token required</h3><p>请用 Winova 灵动岛或设置页二维码扫描进入。</p></body>".to_owned(),
                ));
            }
            let token_for_page = if req.token_valid(token) || req.is_loopback() {
                token
            } else {
                ""
            };
            let guide = req.is_loopback();
            let html = render_page(
                lan_ip,
                port,
                token_for_page,
                req.query_param("file"),
                guide,
            );
            return Some(HttpResponse::html(200, html));
        }
        ("GET", "/qr") => {
            if !(req.is_loopback() || req.token_valid(token)) {
                return Some(error_json(401, "unauthorized"));
            }
            let link = drop_url(lan_ip, port, token, req.query_param("file"));
            return Some(match qr_svg(&link) {
                Some(svg) => HttpResponse::svg(svg),
                None => HttpResponse::text(500, "QR payload too large"),
            });
        }
        ("POST", "/api/web/upload") => {
            if !(req.is_loopback() || req.token_valid(token)) {
                return Some(error_json(401, "unauthorized"));
            }
            let raw_name = req.query_param("name").unwrap_or("file");
            let safe = safe_file_name(raw_name);
            let synthetic = SessionFile {
                token: String::new(),
                file_name: safe.clone(),
                size: req.body.expected_length().unwrap_or(0),
            };
            let sid = format!("web-{}", &random_hex(4));
            let fid = "web-file".to_owned();
            return Some(run_streamed_upload(
                reg,
                download_dir,
                &sid,
                &fid,
                &synthetic,
                &mut req.body,
            ));
        }
        ("GET", "/api/web/files") => {
            if !(req.is_loopback() || req.token_valid(token)) {
                return Some(error_json(401, "unauthorized"));
            }
            let mut list: Vec<(String, String, u64, Instant)> = Vec::new();
            if let Ok(map) = shared.lock() {
                for (id, f) in map.iter() {
                    list.push((id.clone(), f.name.clone(), f.size, f.added));
                }
            }
            list.sort_by(|a, b| b.3.cmp(&a.3));
            let items: Vec<Value> = list
                .into_iter()
                .take(100)
                .map(|(id, name, size, _)| {
                    json!({
                        "id": id,
                        "name": name,
                        "size": size,
                        "url": format!("/api/web/download/{id}?token={}", url_encode(token)),
                    })
                })
                .collect();
            return Some(HttpResponse::ok_json(&json!({ "files": items })));
        }
        ("GET", p) if p.starts_with("/api/web/download/") => {
            if !(req.is_loopback() || req.token_valid(token)) {
                return Some(error_json(401, "unauthorized"));
            }
            let id = p.trim_start_matches("/api/web/download/").trim_end_matches('/');
            if id.is_empty() || id.contains('/') || id.contains('\\') || id == ".." {
                return Some(error_json(400, "bad file id"));
            }
            let found = shared
                .lock()
                .ok()
                .and_then(|m| m.get(id).map(|f| (f.path.clone(), f.name.clone(), f.size)));
            let Some((path, name, _size)) = found else {
                return Some(error_json(404, "file not found or expired"));
            };
            if !path.exists() {
                return Some(error_json(404, "source file moved or deleted"));
            }
            return Some(match HttpResponse::file(&path, "application/octet-stream") {
                Ok(mut r) => {
                    // Ensure Content-Disposition uses the registered display name.
                    let disp = crate::http::content_disposition(&name);
                    r.extra_headers
                        .retain(|(k, _)| !k.eq_ignore_ascii_case("content-disposition"));
                    r.extra_headers.push(("Content-Disposition".into(), disp));
                    r
                }
                Err(e) => error_json(404, &format!("cannot open file: {e}")),
            });
        }
        _ => {}
    }
    None
}

fn render_page(lan_ip: &str, port: u16, token: &str, focus_file: Option<&str>, guide: bool) -> String {
    let mut html = String::with_capacity(20 * 1024);
    let title = "Winova 轻互通";
    html.push_str(&format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<meta name="color-scheme" content="light dark">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; --bg:#0b0d12; --card:#161922; --line:#262b38; --ink:#f2f4f8; --sub:#9aa3b5; --acc:#3b82f6; --ok:#22c55e; --err:#ef4444; }}
@media (prefers-color-scheme: light) {{
  :root {{ --bg:#f4f6fa; --card:#ffffff; --line:#e3e7ef; --ink:#141824; --sub:#5a6478; --acc:#2563eb; }}
}}
* {{ box-sizing:border-box; }}
body {{ margin:0; padding:20px 14px 48px; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif; background:var(--bg); color:var(--ink); max-width:640px; margin-left:auto; margin-right:auto; }}
h1 {{ font-size:21px; margin:4px 0 4px; font-weight:700; letter-spacing:-0.02em; }}
.sub {{ color:var(--sub); font-size:13px; margin-bottom:18px; }}
.card {{ background:var(--card); border:1px solid var(--line); border-radius:18px; padding:18px; margin-bottom:14px; box-shadow:0 4px 20px rgba(0,0,0,.06); }}
.card h2 {{ font-size:16px; margin:0 0 12px; font-weight:650; }}
.dropzone {{ border:2px dashed var(--line); border-radius:14px; padding:28px 12px; text-align:center; cursor:pointer; transition:border-color .15s; }}
.dropzone.drag {{ border-color:var(--acc); }}
.btn {{ display:inline-block; border:0; border-radius:11px; padding:10px 16px; font-size:14px; font-weight:600; background:var(--acc); color:#fff; cursor:pointer; text-decoration:none; }}
.btn.sec {{ background:transparent; color:var(--ink); border:1px solid var(--line); }}
.btn:disabled {{ opacity:.5; }}
input[type=text] {{ width:100%; padding:11px 12px; border-radius:10px; border:1px solid var(--line); background:transparent; color:var(--ink); font-size:15px; margin-bottom:8px; }}
textarea {{ width:100%; min-height:92px; padding:11px 12px; border-radius:10px; border:1px solid var(--line); background:transparent; color:var(--ink); font-size:15px; resize:vertical; margin-bottom:10px; }}
.item {{ display:flex; align-items:center; justify-content:space-between; gap:10px; padding:10px 0; border-bottom:1px solid var(--line); font-size:14px; }}
.item:last-child {{ border-bottom:0; }}
.bar {{ height:6px; background:var(--line); border-radius:99px; overflow:hidden; margin-top:8px; }}
.bar > i {{ display:block; height:100%; width:0%; background:var(--acc); transition:width .12s; }}
.muted {{ color:var(--sub); font-size:12px; }}
#status {{ position:sticky; top:8px; z-index:5; padding:11px 14px; border-radius:12px; background:var(--card); border:1px solid var(--line); margin-bottom:12px; font-size:13px; display:none; }}
code {{ font-family:ui-monospace,Consolas,monospace; font-size:12px; word-break:break-all; }}
pre {{ background:rgba(127,127,127,.09); padding:10px; border-radius:10px; overflow-x:auto; font-size:12px; white-space:pre-wrap; word-break:break-all; }}
.qrbox {{ background:#fff; border-radius:14px; padding:12px; width:220px; margin:0 auto 10px; }}
.qrbox svg {{ width:100%; height:auto; display:block; }}
</style>
</head>
<body>
<h1>Winova 轻互通</h1>
<div class="sub">无损闪传 · 剪贴板互通 · 短信验证码 · 局域网直连</div>
<div id="status"></div>

<div class="card">
  <h2>发送到电脑</h2>
  <div class="dropzone" id="dz">点击选择文件，或拖放文件到这里<br><span class="muted">支持多选 · 大文件流式传输</span></div>
  <input id="file" type="file" multiple style="display:none">
  <div id="uploads"></div>
</div>

<div class="card">
  <h2>从电脑下载</h2>
  <div id="files"><span class="muted">加载中…</span></div>
</div>

<div class="card">
  <h2>剪贴板秒传</h2>
  <textarea id="clip" placeholder="输入文字发送到电脑剪贴板，或读取电脑剪贴板…"></textarea>
  <div style="display:flex;gap:8px;flex-wrap:wrap">
    <button class="btn" id="sendClip">发送到电脑剪贴板</button>
    <button class="btn sec" id="readClip">读取电脑剪贴板</button>
  </div>
</div>
"#,
        title = title
    ));

    if guide {
        let url = drop_url(lan_ip, port, token, focus_file);
        let sms_url = format!("http://{lan_ip}:{port}/api/sms?token={}", url_encode(token));
        let call_url = format!("http://{lan_ip}:{port}/api/call?token={}", url_encode(token));
        let call_action_url = format!(
            "http://{lan_ip}:{port}/api/call/pending-action?token={}",
            url_encode(token)
        );
        let svg = qr_svg(&url).unwrap_or_default();
        html.push_str(&format!(
            r#"<div class="card">
  <h2>手机扫码直达</h2>
  <div class="qrbox">{svg}</div>
  <div class="muted" style="text-align:center"><code>{u}</code></div>
</div>
<div class="card">
  <h2>短信验证码秒弹灵动岛 · 一步配置</h2>
  <p style="font-size:13px;line-height:1.6">Webhook 地址（iPhone「快捷指令」与 Android「SmsForwarder」通用）：<br><code>{sms}</code></p>
  <p style="font-size:13px;font-weight:600;margin-bottom:4px">iPhone 快捷指令（自动化）：</p>
  <pre>1. 打开「快捷指令」→ 自动化 → + →「信息」→ 信息包含「验证码」或「code」→ 立即运行
2. 添加操作「获取 URL 内容」→ 方法选 POST → URL 填上面的 Webhook 地址
3. 展开「显示更多」→ 请求体类型选 JSON → 添加文本字段 key=<code>text</code>，值选变量「信息内容」</pre>
  <p style="font-size:13px;font-weight:600;margin-bottom:4px">Android SmsForwarder（转发规则）：</p>
  <pre>转发方式选「Webhook」→ URL 填上面的地址 → 请求方法 POST → 消息模板（JSON）：
{{"text":"[sms]","sender":"[from]"}}</pre>
  <h2 style="margin-top:16px">来电提醒 Webhook</h2>
  <p style="font-size:13px;line-height:1.6">来电推送地址（POST JSON <code>{{"state":"ringing|answered|ended","caller":"姓名","number":"号码"}}</code>）：<br><code>{call}</code></p>
  <p style="font-size:13px;line-height:1.6">电脑接听/挂断轮询地址（GET 返回并消费 <code>{{"action":"answer|reject|null"}}</code>，30 秒有效）：<br><code>{call_action}</code></p>
  <p class="muted">兼容 LocalSend v2 客户端：手机安装 LocalSend 后在同一局域网可自动发现「Winova PC」直接互传文件。</p>
</div>"#,
            svg = svg,
            u = html_escape(&url),
            sms = html_escape(&sms_url),
            call = html_escape(&call_url),
            call_action = html_escape(&call_action_url),
        ));
    }

    html.push_str(&format!(
        r#"<script>
const TOKEN = {token};
const FOCUS_FILE = {focus};
function hdrs() {{ return {{ 'X-Winova-Token': TOKEN }}; }}
function show(msg, bad) {{
  const el = document.getElementById('status');
  el.textContent = msg;
  el.style.display = 'block';
  el.style.borderColor = bad ? 'var(--err)' : 'var(--ok)';
  clearTimeout(window._st);
  window._st = setTimeout(() => {{ el.style.display = 'none'; }}, 4000);
}}
function fmtSize(n) {{
  if (n < 1024) return n + ' B';
  if (n < 1048576) return (n/1024).toFixed(1) + ' KB';
  return (n/1048576).toFixed(2) + ' MB';
}}
const dz = document.getElementById('dz'), fi = document.getElementById('file');
dz.onclick = () => fi.click();
dz.ondragover = e => {{ e.preventDefault(); dz.classList.add('drag'); }};
dz.ondragleave = () => dz.classList.remove('drag');
dz.ondrop = e => {{ e.preventDefault(); dz.classList.remove('drag'); uploadFiles(e.dataTransfer.files); }};
fi.onchange = () => uploadFiles(fi.files);
function uploadFiles(list) {{
  for (const file of list) {{
    const row = document.createElement('div');
    row.style.marginTop = '12px';
    row.innerHTML = '<div style="display:flex;justify-content:space-between;font-size:13px"><span></span><span class="muted">0%</span></div><div class="bar"><i></i></div>';
    row.querySelector('span').textContent = file.name + ' (' + fmtSize(file.size) + ')';
    document.getElementById('uploads').appendChild(row);
    const label = row.querySelectorAll('span')[1];
    const bar = row.querySelector('i');
    const xhr = new XMLHttpRequest();
    xhr.open('POST', '/api/web/upload?token=' + encodeURIComponent(TOKEN) + '&name=' + encodeURIComponent(file.name));
    xhr.setRequestHeader('Content-Type', 'application/octet-stream');
    xhr.upload.onprogress = e => {{
      if (e.lengthComputable) {{
        const pct = Math.round(e.loaded / e.total * 100);
        label.textContent = pct + '%';
        bar.style.width = pct + '%';
      }}
    }};
    xhr.onload = () => {{
      if (xhr.status >= 200 && xhr.status < 300) {{
        bar.style.width = '100%'; bar.style.background = 'var(--ok)';
        label.textContent = '已送达'; show('已发送：' + file.name, false);
      }} else {{
        bar.style.background = 'var(--err)'; label.textContent = '失败'; show('发送失败：' + file.name, true);
      }}
    }};
    xhr.onerror = () => {{ bar.style.background = 'var(--err)'; label.textContent = '网络错误'; }};
    xhr.send(file);
  }}
}}
function loadFiles() {{
  fetch('/api/web/files?token=' + encodeURIComponent(TOKEN)).then(r => r.json()).then(d => {{
    const box = document.getElementById('files');
    box.innerHTML = '';
    if (!d.files || !d.files.length) {{ box.innerHTML = '<span class="muted">暂无电脑分享的待下载文件</span>'; return; }}
    d.files.forEach(f => {{
      const div = document.createElement('div');
      div.className = 'item';
      if (FOCUS_FILE && f.id === FOCUS_FILE) div.style.background = 'rgba(59,130,246,.12)';
      const left = document.createElement('div');
      const nm = document.createElement('div'); nm.textContent = f.name;
      const sz = document.createElement('div'); sz.className = 'muted'; sz.textContent = fmtSize(f.size);
      left.appendChild(nm); left.appendChild(sz);
      const a = document.createElement('a'); a.className = 'btn'; a.textContent = '下载'; a.href = f.url;
      div.appendChild(left); div.appendChild(a);
      box.appendChild(div);
    }});
  }}).catch(() => {{ document.getElementById('files').innerHTML = '<span class="muted">加载失败</span>'; }});
}}
loadFiles();
setInterval(loadFiles, 8000);
document.getElementById('sendClip').onclick = async () => {{
  const text = document.getElementById('clip').value;
  if (!text) return show('请输入文字', true);
  const r = await fetch('/api/clipboard?token=' + encodeURIComponent(TOKEN), {{
    method: 'POST', headers: Object.assign({{'Content-Type':'application/json'}}, hdrs()), body: JSON.stringify({{text}})
  }});
  show(r.status === 200 ? '已写入电脑剪贴板' : '发送失败（HTTP ' + r.status + '）', r.status !== 200);
}};
document.getElementById('readClip').onclick = async () => {{
  const r = await fetch('/api/clipboard?token=' + encodeURIComponent(TOKEN), {{ headers: hdrs() }});
  if (r.status === 200) {{ const d = await r.json(); document.getElementById('clip').value = d.text || ''; show('已读取电脑剪贴板', false); }}
  else show('读取失败（HTTP ' + r.status + '）', true);
}};
</script>
</body>
</html>"#,
        token = js_string(token),
        focus = js_string(focus_file.unwrap_or("")),
    ));
    html
}

/* ------------------------------------------------------------------ QR */

/// Generates a self-contained crisp SVG QR code for `text` (quiet zone included).
pub fn qr_svg(text: &str) -> Option<String> {
    let matrix = qr::encode(text.as_bytes())?;
    let size = matrix.len();
    let quiet = 4usize;
    let dim = size + quiet * 2;
    let mut path = String::new();
    for y in 0..size {
        let row = &matrix[y];
        let mut x = 0usize;
        while x < size {
            if row[x] {
                let start = x;
                while x < size && row[x] {
                    x += 1;
                }
                let run = x - start;
                path.push_str(&format!("M{} {}h{}v1h-{}z", start + quiet, y + quiet, run, run));
            } else {
                x += 1;
            }
        }
    }
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {dim} {dim}\" shape-rendering=\"crispEdges\"><rect width=\"100%\" height=\"100%\" fill=\"#FFFFFF\"/><path d=\"{path}\" fill=\"#000000\"/></svg>"
    ))
}

pub(crate) mod qr {
    /// ECC Level L block layout: (data_codewords_total, ecc_per_block, [(count, data_len_per_block)])
    const BLOCKS: [(usize, usize, &[(usize, usize)]); 10] = [
        (19, 7, &[(1, 19)]),
        (34, 10, &[(1, 34)]),
        (55, 15, &[(1, 55)]),
        (80, 20, &[(1, 80)]),
        (108, 26, &[(1, 108)]),
        (136, 18, &[(2, 68)]),
        (156, 20, &[(2, 78)]),
        (194, 24, &[(2, 97)]),
        (232, 30, &[(2, 116)]),
        (274, 18, &[(2, 68), (2, 69)]),
    ];

    const ALIGN_POS: [&[usize]; 10] = [
        &[],
        &[6, 18],
        &[6, 22],
        &[6, 26],
        &[6, 30],
        &[6, 34],
        &[6, 22, 38],
        &[6, 24, 42],
        &[6, 26, 46],
        &[6, 28, 50],
    ];

    pub fn encode(bytes: &[u8]) -> Option<Vec<Vec<bool>>> {
        let mut version = None;
        let mut cap = 0;
        for (idx, (data_total, _, _)) in BLOCKS.iter().enumerate() {
            let v = idx + 1;
            let cc_bits = if v <= 9 { 8 } else { 16 };
            let usable = (data_total * 8 - 4 - cc_bits) / 8;
            if bytes.len() <= usable {
                version = Some(v);
                cap = *data_total;
                break;
            }
        }
        let version = version?;
        let cc_bits = if version <= 9 { 8 } else { 16 };

        // Bit stream.
        let mut bits: Vec<bool> = Vec::with_capacity(cap * 8);
        let push_bits = |bits: &mut Vec<bool>, val: u32, n: usize| {
            for i in (0..n).rev() {
                bits.push(((val >> i) & 1) != 0);
            }
        };
        push_bits(&mut bits, 0b0100, 4); // Byte mode
        push_bits(&mut bits, bytes.len() as u32, cc_bits);
        for &b in bytes {
            push_bits(&mut bits, u32::from(b), 8);
        }
        let term = (cap * 8).saturating_sub(bits.len()).min(4);
        for _ in 0..term {
            bits.push(false);
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let mut data = Vec::with_capacity(cap);
        for chunk in bits.chunks(8) {
            let mut v = 0u8;
            for &b in chunk {
                v = (v << 1) | u8::from(b);
            }
            data.push(v);
        }
        let mut pad_toggle = true;
        while data.len() < cap {
            data.push(if pad_toggle { 0xEC } else { 0x11 });
            pad_toggle = !pad_toggle;
        }

        // Split blocks + ECC + interleave.
        let (_, ecc_len, spec) = BLOCKS[version - 1];
        let mut data_blocks: Vec<Vec<u8>> = Vec::new();
        let mut ecc_blocks: Vec<Vec<u8>> = Vec::new();
        let mut offset = 0usize;
        for &(count, len) in spec {
            for _ in 0..count {
                let slice = &data[offset..offset + len];
                offset += len;
                data_blocks.push(slice.to_vec());
                ecc_blocks.push(rs_encode(slice, ecc_len));
            }
        }
        let max_block = data_blocks.iter().map(Vec::len).max().unwrap_or(0);
        let mut interleaved = Vec::new();
        for i in 0..max_block {
            for b in &data_blocks {
                if i < b.len() {
                    interleaved.push(b[i]);
                }
            }
        }
        for i in 0..ecc_len {
            for e in &ecc_blocks {
                if i < e.len() {
                    interleaved.push(e[i]);
                }
            }
        }

        // Build matrix.
        let size = version * 4 + 17;
        let mut m = Matrix {
            size,
            modules: vec![false; size * size],
            is_func: vec![false; size * size],
        };
        m.draw_function_patterns(version);

        // Zigzag data placement.
        let mut bit_idx = 0usize;
        let total_bits = interleaved.len() * 8;
        let mut upward = true;
        let mut right = size as isize - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vert in 0..size {
                let y = if upward { size - 1 - vert } else { vert };
                for j in 0..2 {
                    let x = (right - j as isize) as usize;
                    if !m.is_func[y * size + x] {
                        let mut val = false;
                        if bit_idx < total_bits {
                            val = ((interleaved[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0;
                            bit_idx += 1;
                        }
                        m.modules[y * size + x] = val;
                    }
                }
            }
            upward = !upward;
            right -= 2;
        }

        // Choose best mask (0..8) by penalty score.
        let mut best_mask = 0usize;
        let mut best_penalty = u32::MAX;
        for mask in 0..8usize {
            m.apply_mask(mask);
            m.draw_format_bits(mask);
            let p = m.penalty();
            if p < best_penalty {
                best_penalty = p;
                best_mask = mask;
            }
            m.apply_mask(mask); // undo XOR
        }
        m.apply_mask(best_mask);
        m.draw_format_bits(best_mask);

        // Convert to 2D row-major `Vec<Vec<bool>>` for rendering and tests.
        let mut out = Vec::with_capacity(size);
        for y in 0..size {
            out.push(m.modules[y * size..(y + 1) * size].to_vec());
        }
        Some(out)
    }

    struct Matrix {
        size: usize,
        modules: Vec<bool>,
        is_func: Vec<bool>,
    }

    impl Matrix {
        fn set_fn(&mut self, x: usize, y: usize, dark: bool) {
            if x < self.size && y < self.size {
                self.modules[y * self.size + x] = dark;
                self.is_func[y * self.size + x] = true;
            }
        }

        fn draw_function_patterns(&mut self, version: usize) {
            // Timing patterns first.
            for i in 0..self.size {
                self.set_fn(6, i, i % 2 == 0);
                self.set_fn(i, 6, i % 2 == 0);
            }
            let last = self.size - 4;
            self.draw_finder(3, 3);
            self.draw_finder(last, 3);
            self.draw_finder(3, last);
            // Alignment patterns, skipping the 3 finder corners by index.
            let positions = ALIGN_POS[version - 1];
            for (i, &px) in positions.iter().enumerate() {
                for (j, &py) in positions.iter().enumerate() {
                    let last_idx = positions.len() - 1;
                    let corner = (i == 0 && j == 0)
                        || (i == 0 && j == last_idx)
                        || (i == last_idx && j == 0);
                    if !corner {
                        self.draw_alignment(px, py);
                    }
                }
            }
            self.draw_format_bits(0);
            self.draw_version(version);
        }

        fn draw_finder(&mut self, cx: usize, cy: usize) {
            for dy in -4isize..=4 {
                for dx in -4isize..=4 {
                    let x = cx as isize + dx;
                    let y = cy as isize + dy;
                    if x >= 0 && y >= 0 && x < self.size as isize && y < self.size as isize {
                        let dist = dx.unsigned_abs().max(dy.unsigned_abs());
                        let dark = dist != 2 && dist != 4;
                        self.set_fn(x as usize, y as usize, dark);
                    }
                }
            }
        }

        fn draw_alignment(&mut self, cx: usize, cy: usize) {
            for dy in -2isize..=2 {
                for dx in -2isize..=2 {
                    let dist = dx.unsigned_abs().max(dy.unsigned_abs());
                    let x = (cx as isize + dx) as usize;
                    let y = (cy as isize + dy) as usize;
                    self.set_fn(x, y, dist != 1);
                }
            }
        }

        fn draw_format_bits(&mut self, mask: usize) {
            // ECC Level L indicator bits = 0b01 (1).
            let data = (1u32 << 3) | mask as u32;
            let bits = format_bch(data);
            let bit = |i: usize| ((bits >> i) & 1) != 0;
            for i in 0..6 {
                self.set_fn(8, i, bit(i));
            }
            self.set_fn(8, 7, bit(6));
            self.set_fn(8, 8, bit(7));
            self.set_fn(7, 8, bit(8));
            for i in 9..15 {
                self.set_fn(14 - i, 8, bit(i));
            }
            for i in 0..8 {
                self.set_fn(self.size - 1 - i, 8, bit(i));
            }
            for i in 8..15 {
                self.set_fn(8, self.size - 15 + i, bit(i));
            }
            self.set_fn(8, self.size - 8, true);
        }

        fn draw_version(&mut self, version: usize) {
            if version < 7 {
                return;
            }
            let bits = version_bch(version as u32);
            for i in 0..18 {
                let b = ((bits >> i) & 1) != 0;
                let a = self.size - 11 + i % 3;
                let c = i / 3;
                self.set_fn(a, c, b);
                self.set_fn(c, a, b);
            }
        }

        fn apply_mask(&mut self, mask: usize) {
            for y in 0..self.size {
                for x in 0..self.size {
                    if !self.is_func[y * self.size + x] && mask_bit(mask, x, y) {
                        self.modules[y * self.size + x] ^= true;
                    }
                }
            }
        }

        fn penalty(&self) -> u32 {
            let mut score = 0u32;
            // N1: runs of >=5 in rows/cols.
            for y in 0..self.size {
                let mut run_color = self.modules[y * self.size];
                let mut run_len = 1u32;
                for x in 1..self.size {
                    let c = self.modules[y * self.size + x];
                    if c == run_color {
                        run_len += 1;
                    } else {
                        if run_len >= 5 {
                            score += 3 + (run_len - 5);
                        }
                        run_color = c;
                        run_len = 1;
                    }
                }
                if run_len >= 5 {
                    score += 3 + (run_len - 5);
                }
            }
            for x in 0..self.size {
                let mut run_color = self.modules[x];
                let mut run_len = 1u32;
                for y in 1..self.size {
                    let c = self.modules[y * self.size + x];
                    if c == run_color {
                        run_len += 1;
                    } else {
                        if run_len >= 5 {
                            score += 3 + (run_len - 5);
                        }
                        run_color = c;
                        run_len = 1;
                    }
                }
                if run_len >= 5 {
                    score += 3 + (run_len - 5);
                }
            }
            // N2: 2x2 blocks.
            for y in 0..self.size - 1 {
                for x in 0..self.size - 1 {
                    let c = self.modules[y * self.size + x];
                    if self.modules[y * self.size + x + 1] == c
                        && self.modules[(y + 1) * self.size + x] == c
                        && self.modules[(y + 1) * self.size + x + 1] == c
                    {
                        score += 3;
                    }
                }
            }
            // N3: finder-like 1:1:3:1:1 with 4 light on either side.
            let pat_a = 0b00001011101u32;
            let pat_b = 0b10111010000u32;
            for y in 0..self.size {
                let mut w = 0u32;
                for x in 0..self.size {
                    w = ((w << 1) | u32::from(self.modules[y * self.size + x])) & 0x7FF;
                    if x >= 10 && (w == pat_a || w == pat_b) {
                        score += 40;
                    }
                }
            }
            for x in 0..self.size {
                let mut w = 0u32;
                for y in 0..self.size {
                    w = ((w << 1) | u32::from(self.modules[y * self.size + x])) & 0x7FF;
                    if y >= 10 && (w == pat_a || w == pat_b) {
                        score += 40;
                    }
                }
            }
            // N4: dark ratio.
            let dark = self.modules.iter().filter(|&&b| b).count() as i64;
            let total = (self.size * self.size) as i64;
            let percent = dark * 100 / total;
            let k = ((percent - 50).unsigned_abs() as u32) / 5;
            score += k * 10;
            score
        }
    }

    fn mask_bit(mask: usize, x: usize, y: usize) -> bool {
        match mask {
            0 => (x + y) % 2 == 0,
            1 => y % 2 == 0,
            2 => x % 3 == 0,
            3 => (x + y) % 3 == 0,
            4 => (x / 3 + y / 2) % 2 == 0,
            5 => (x * y) % 2 + (x * y) % 3 == 0,
            6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
            7 => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
            _ => false,
        }
    }

    fn format_bch(data: u32) -> u32 {
        let mut rem = data << 10;
        let g = 0x537u32;
        for i in (10..=14).rev() {
            if (rem >> i) & 1 != 0 {
                rem ^= g << (i - 10);
            }
        }
        ((data << 10) | rem) ^ 0x5412
    }

    fn version_bch(v: u32) -> u32 {
        let mut rem = v << 12;
        let g = 0x1F25u32;
        for i in (12..=17).rev() {
            if (rem >> i) & 1 != 0 {
                rem ^= g << (i - 12);
            }
        }
        (v << 12) | rem
    }

    fn gf_mul(mut x: u8, mut y: u8) -> u8 {
        let mut z = 0u8;
        for _ in 0..8 {
            if y & 1 != 0 {
                z ^= x;
            }
            let carry = x & 0x80 != 0;
            x <<= 1;
            if carry {
                x ^= 0x1D; // 0x11D low byte
            }
            y >>= 1;
        }
        z
    }

    fn gf_pow2(exp: usize) -> u8 {
        let mut r = 1u8;
        for _ in 0..exp {
            r = gf_mul(r, 2);
        }
        r
    }

    fn poly_mul(p: &[u8], q: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; p.len() + q.len() - 1];
        for (i, &a) in p.iter().enumerate() {
            for (j, &b) in q.iter().enumerate() {
                out[i + j] ^= gf_mul(a, b);
            }
        }
        out
    }

    fn rs_generator(degree: usize) -> Vec<u8> {
        let mut poly = vec![1u8];
        for i in 0..degree {
            let factor = [1u8, gf_pow2(i)];
            poly = poly_mul(&poly, &factor);
        }
        poly
    }

    fn rs_encode(data: &[u8], ecc_len: usize) -> Vec<u8> {
        let poly = rs_generator(ecc_len);
        let mut rem = vec![0u8; ecc_len];
        for &b in data {
            let factor = b ^ rem[0];
            rem.rotate_left(1);
            if let Some(last) = rem.last_mut() {
                *last = 0;
            }
            for i in 0..ecc_len {
                rem[i] ^= gf_mul(poly[i + 1], factor);
            }
        }
        rem
    }

    #[cfg(test)]
    pub fn gf_mul_test(a: u8, b: u8) -> u8 {
        gf_mul(a, b)
    }

    #[cfg(test)]
    pub fn rs_codewords_test(data: &[u8], ecc: usize) -> Vec<u8> {
        let mut full = data.to_vec();
        full.extend_from_slice(&rs_encode(data, ecc));
        full
    }

    #[cfg(test)]
    pub fn poly_eval_at_pow2(coeffs: &[u8], exp: usize) -> u8 {
        let x = gf_pow2(exp);
        let mut y = 0u8;
        for &c in coeffs {
            y = gf_mul(y, x) ^ c;
        }
        y
    }

    #[cfg(test)]
    pub fn format_bch_test(mask: usize) -> u32 {
        format_bch((1u32 << 3) | mask as u32)
    }

    #[cfg(test)]
    pub fn version_bch_test(v: u32) -> u32 {
        version_bch(v)
    }
}

#[cfg(test)]
mod qr_tests {
    use super::{qr, qr_svg};

    #[test]
    fn bch_constants_match_iso_reference() {
        assert_eq!(qr::format_bch_test(0), 0x77c4);
        assert_eq!(qr::version_bch_test(7), 0x7c94);
        // All 32 format strings must be distinct and have pairwise Hamming >= 7? (>=3 guaranteed by BCH).
        let mut all = Vec::new();
        for m in 0..8 {
            let b = qr::format_bch_test(m);
            all.push(b);
        }
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                if i != j {
                    assert!((a ^ b).count_ones() >= 3);
                }
            }
        }
    }

    #[test]
    fn reed_solomon_codewords_have_zero_syndromes() {
        for ecc in [7usize, 10, 15, 18, 20, 26, 30] {
            let data: Vec<u8> = (0..68).map(|i| (i * 37 + 11) as u8).collect();
            let full = qr::rs_codewords_test(&data[..data.len().min(68)], ecc);
            for root in 0..ecc {
                assert_eq!(qr::poly_eval_at_pow2(&full, root), 0, "syndrome at {root}");
            }
        }
        // Known GF(256) sanity: alpha^8 == alpha^4 + alpha^3 + alpha^2 + 1 -> 0x1D.
        assert_eq!(qr::gf_mul_test(2, 0x80), 0x1D);
    }

    #[test]
    fn qr_svg_structure_and_quiet_zone_and_url_capacity() {
        let url = "http://192.168.31.128:53317/drop?token=a1b2c3d4e5f60718&file=9f8e7d6c5b4a";
        let svg = qr_svg(url).expect("svg generated");
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("fill=\"#FFFFFF\""));
        assert!(svg.contains("fill=\"#000000\""));
        assert!(qr_svg(&"x".repeat(271)).is_some()); // max v10-L capacity
        assert!(qr_svg(&"x".repeat(272)).is_none());
    }

    #[test]
    fn qr_matrix_finder_timing_and_format_are_valid() {
        for text in ["HELLO 123", "http://192.168.1.5:53317/drop?token=abc&file=1"] {
            let svg = qr_svg(text).unwrap();
            assert!(svg.contains("<path d=\""));
        }
        let m = qr::encode(b"http://192.168.1.5:53317/drop?token=abc&file=1").unwrap();
        let size = m.len();
        // Finder check top-left 7x7 core.
        for y in 0..7 {
            for x in 0..7 {
                let expected = x == 0 || x == 6 || y == 0 || y == 6 || ((2..=4).contains(&x) && (2..=4).contains(&y));
                assert_eq!(m[y][x], expected, "finder at ({x},{y})");
            }
        }
        // Timing row 6 and col 6 from 8..size-8 alternate.
        for i in 8..size - 8 {
            assert_eq!(m[6][i], i % 2 == 0);
            assert_eq!(m[i][6], i % 2 == 0);
        }
        // Format info bits (15 LSB-first at top-left positions) match one of 8 valid BCH strings with XOR xor mask.
        let read15 = {
            let mut bits = 0u32;
            let set = |idx: usize, b: bool, bits: &mut u32| {
                if b {
                    *bits |= 1 << idx;
                }
            };
            for i in 0..6 {
                set(i, m[i][8], &mut bits);
            }
            set(6, m[7][8], &mut bits);
            set(7, m[8][8], &mut bits);
            set(8, m[8][7], &mut bits);
            for i in 9..15 {
                set(i, m[8][14 - i], &mut bits);
            }
            bits
        };
        let mut found = false;
        for mask in 0..8 {
            if read15 == qr::format_bch_test(mask) {
                found = true;
            }
        }
        assert!(found, "format info bits {read15:b} must match valid L-mask BCH");
    }
}
