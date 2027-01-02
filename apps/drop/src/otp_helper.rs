//! Phone SMS verification-code helper:
//! - loopback `POST /api/local/otp-helper`: ensures a cached SmsForwarder APK
//!   (GitHub → `gh-proxy.com` / `ghfast.top` mirrors → direct GitHub, with graceful
//!   fallback when offline), pops the desktop QR card and returns the webhook URL.
//! - `GET /otp-setup?token=...`: token-gated mobile wizard page (Android / iOS)
//!   with local APK download link, prefilled Webhook URL, copy & test-push buttons.
//! - `GET /otp-helper/apk?token=...`: token-gated streaming download of the
//!   locally cached APK from this PC over LAN.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use winova_island_ipc::{IslandEvent, send_event};

use crate::http::{HttpResponse, error_json};
use crate::web;
use crate::web::url_encode;

pub const APK_FILE_NAME: &str = "SmsForwarder.apk";
pub const OFFICIAL_RELEASE_URL: &str = "https://github.com/pppscn/SmsForwarder/releases/latest";
const GITHUB_API_LATEST: &str = "https://api.github.com/repos/pppscn/SmsForwarder/releases/latest";
pub const CHINA_MIRROR_PREFIXES: &[&str] = &["https://gh-proxy.com/", "https://ghfast.top/"];

/// Minimum size of a plausible cached APK (guards against empty/error files).
const MIN_VALID_APK_BYTES: u64 = 1024;
/// Total time budget for the whole download attempt — the settings frontend
/// (`trigger_otp_helper`) times out after 35 s.
const DOWNLOAD_BUDGET: Duration = Duration::from_secs(24);

static LAST_ASSET_URL: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static DOWNLOAD_LOCK: Mutex<()> = Mutex::new(());

fn last_asset_slot() -> &'static Mutex<Option<String>> {
    LAST_ASSET_URL.get_or_init(|| Mutex::new(None))
}

fn remember_asset_url(url: &str) {
    if let Ok(mut slot) = last_asset_slot().lock() {
        *slot = Some(url.to_owned());
    }
}

fn current_source_url() -> String {
    last_asset_slot()
        .lock()
        .ok()
        .and_then(|s| s.clone())
        .unwrap_or_else(|| OFFICIAL_RELEASE_URL.to_owned())
}

pub fn otp_cache_dir() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join("Winova")
        .join("otp-helper")
}

pub fn cached_apk_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join(APK_FILE_NAME)
}

pub fn is_valid_apk_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < MIN_VALID_APK_BYTES {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"PK\x03\x04"
}

pub fn is_cached(cache_dir: &Path) -> bool {
    is_valid_apk_file(&cached_apk_path(cache_dir))
}

/// GitHub direct URL candidates: China mirror prefixes first, then direct GitHub.
pub fn mirror_download_urls(direct_url: &str) -> Vec<String> {
    let mut out: Vec<String> = CHINA_MIRROR_PREFIXES
        .iter()
        .map(|prefix| format!("{prefix}{direct_url}"))
        .collect();
    out.push(direct_url.to_owned());
    out
}

/// Picks the best SmsForwarder APK asset URL out of GitHub's `releases/latest`
/// JSON: prefer `arm64` universal/arm64 APK, then `universal`, then any `.apk`.
pub fn pick_apk_asset_from_release_json(raw: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    let assets = v.get("assets")?.as_array()?;
    let mut best: Option<&str> = None;
    let mut score_best = i32::MIN;
    for asset in assets {
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        let url = asset.get("browser_download_url").and_then(Value::as_str);
        let (Some(url), true) = (url, name.to_ascii_lowercase().ends_with(".apk")) else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        let score = if low.contains("arm64") {
            3
        } else if low.contains("universal") {
            2
        } else {
            1
        };
        if score > score_best {
            score_best = score;
            best = Some(url);
        }
    }
    best.map(str::to_owned)
}

fn curl_program() -> String {
    if let Some(root) = env::var_os("SystemRoot") {
        let p = PathBuf::from(root).join("System32").join("curl.exe");
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    "curl.exe".to_owned()
}

fn curl_command() -> Command {
    let mut cmd = Command::new(curl_program());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn fetch_text_with_curl(url: &str, timeout_secs: u64) -> Option<Vec<u8>> {
    let out = curl_command()
        .arg("-fSL")
        .arg("--connect-timeout")
        .arg("4")
        .arg("--max-time")
        .arg(timeout_secs.to_string())
        .arg("-H")
        .arg("User-Agent: Winova-Drop")
        .arg("-H")
        .arg("Accept: application/vnd.github+json")
        .arg(url)
        .output()
        .ok()?;
    if out.status.success() && !out.stdout.is_empty() {
        Some(out.stdout)
    } else {
        None
    }
}

fn resolve_asset_url() -> Option<String> {
    // Try GitHub API directly once; never spend more than ~8s on metadata.
    if let Some(body) = fetch_text_with_curl(GITHUB_API_LATEST, 6)
        && let Some(url) = pick_apk_asset_from_release_json(&body)
    {
        remember_asset_url(&url);
        return Some(url);
    }
    None
}

fn try_download_apk(cache_dir: &Path) -> bool {
    let _guard = DOWNLOAD_LOCK.lock().ok();
    // Another thread may have finished downloading while we waited.
    if is_cached(cache_dir) {
        return true;
    }
    let started = Instant::now();
    let Some(direct_url) = resolve_asset_url() else {
        return false;
    };
    if fs::create_dir_all(cache_dir).is_err() {
        return false;
    }
    let tmp = cache_dir.join(format!(".apk-download-{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    for candidate in mirror_download_urls(&direct_url) {
        let remaining = DOWNLOAD_BUDGET.saturating_sub(started.elapsed());
        if remaining < Duration::from_secs(3) {
            break;
        }
        let per_try = remaining.min(Duration::from_secs(9)).as_secs().max(3);
        let ok = curl_command()
            .arg("-fSL")
            .arg("--connect-timeout")
            .arg("4")
            .arg("--max-time")
            .arg(per_try.to_string())
            .arg("-o")
            .arg(&tmp)
            .arg(&candidate)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok && is_valid_apk_file(&tmp) {
            let dest = cached_apk_path(cache_dir);
            let _ = fs::remove_file(&dest);
            if fs::rename(&tmp, &dest).is_ok() {
                remember_asset_url(&direct_url);
                return true;
            }
        }
        let _ = fs::remove_file(&tmp);
    }
    let _ = fs::remove_file(&tmp);
    false
}

fn urls_for(lan_ip: &str, port: u16, token: &str) -> (String, String) {
    let enc_token = url_encode(token);
    (
        format!("http://{lan_ip}:{port}/otp-setup?token={enc_token}"),
        format!("http://{lan_ip}:{port}/api/sms?token={enc_token}"),
    )
}

pub fn build_response_json(
    lan_ip: &str,
    port: u16,
    token: &str,
    apk_cached: bool,
) -> (String, Value) {
    let (url, sms_webhook_url) = urls_for(lan_ip, port, token);
    let body = json!({
        "ok": true,
        "url": url,
        "apkCached": apk_cached,
        "apkFileName": APK_FILE_NAME,
        "smsWebhookUrl": sms_webhook_url,
    });
    (url, body)
}

pub fn handle_local_otp_helper<R: std::io::Read>(
    lan_ip: &str,
    port: u16,
    token: &str,
    req: &mut crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.is_loopback() {
        return error_json(403, "otp-helper is loopback-only");
    }
    handle_local_otp_helper_with_cache(lan_ip, port, token, &otp_cache_dir(), true)
}

/// Core logic with injectable cache dir / network flag so unit tests never hit
/// the network or touch the real `%LOCALAPPDATA%`.
pub fn handle_local_otp_helper_with_cache(
    lan_ip: &str,
    port: u16,
    token: &str,
    cache_dir: &Path,
    allow_download: bool,
) -> HttpResponse {
    let mut cached = is_cached(cache_dir);
    if !cached && allow_download {
        cached = try_download_apk(cache_dir);
    }
    let (url, body) = build_response_json(lan_ip, port, token, cached);
    let qr_svg = web::qr_svg(&url).unwrap_or_default();
    let _ = send_event(&IslandEvent::QrShare {
        title: "手机端验证码工具".into(),
        subtitle: "手机扫码一键下载并导入配置".into(),
        url,
        qr_svg,
    });
    HttpResponse::ok_json(&body)
}

pub fn handle_otp_setup<R: std::io::Read>(
    lan_ip: &str,
    port: u16,
    token: &str,
    cache_dir: &Path,
    req: &mut crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.token_valid(token) {
        return error_json(401, "unauthorized: invalid token");
    }
    let ua = req.header("User-Agent").unwrap_or("").to_owned();
    let os = match req.query_param("os") {
        Some("ios") => "ios".to_owned(),
        Some("android") => "android".to_owned(),
        _ => detect_os(&ua).to_owned(),
    };
    let cached = is_cached(cache_dir);
    let source_url = current_source_url();
    let html = render_setup_html(lan_ip, port, token, &os, cached, &source_url);
    let mut resp = HttpResponse::html(200, html);
    resp.extra_headers.push(("Cache-Control".into(), "no-store".into()));
    resp
}

fn detect_os(ua: &str) -> &'static str {
    let low = ua.to_ascii_lowercase();
    if low.contains("iphone") || low.contains("ipad") || low.contains("ipod") {
        "ios"
    } else {
        "android"
    }
}

/// Streams the cached APK, or 302-redirects to a mirror of the GitHub source
/// when nothing is cached locally yet.
pub fn serve_cached_apk(cache_dir: &Path, source_url: &str) -> HttpResponse {
    let path = cached_apk_path(cache_dir);
    if is_valid_apk_file(&path) {
        if let Ok(mut resp) = HttpResponse::file(&path, "application/vnd.android.package-archive") {
            resp.extra_headers = vec![
                (
                    "Content-Disposition".to_owned(),
                    format!("attachment; filename=\"{APK_FILE_NAME}\""),
                ),
                ("Accept-Ranges".to_owned(), "bytes".to_owned()),
            ];
            return resp;
        }
    }
    let target = if source_url.starts_with("https://github.com/") {
        format!("{}{}", CHINA_MIRROR_PREFIXES[0], source_url)
    } else {
        OFFICIAL_RELEASE_URL.to_owned()
    };
    let safe_target = html_escape(&target);
    let body = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><body style=\"font-family:sans-serif;padding:24px\">本地暂无缓存安装包，正在跳转到下载镜像…<br><br><a href=\"{safe_target}\">点此直接下载</a></body></html>"
    );
    let mut resp = HttpResponse::new(302, "text/html; charset=utf-8", body.into_bytes());
    resp.extra_headers = vec![("Location".to_owned(), target)];
    resp
}

pub fn handle_apk_download<R: std::io::Read>(
    token: &str,
    cache_dir: &Path,
    req: &mut crate::http::Request<'_, R>,
) -> HttpResponse {
    if !req.token_valid(token) {
        return error_json(401, "unauthorized: invalid token");
    }
    serve_cached_apk(cache_dir, &current_source_url())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render_setup_html(
    lan_ip: &str,
    port: u16,
    token: &str,
    os: &str,
    apk_cached: bool,
    source_url: &str,
) -> String {
    let enc_token = url_encode(token);
    let webhook_url = format!("http://{lan_ip}:{port}/api/sms?token={enc_token}");
    let local_apk_url = format!("http://{lan_ip}:{port}/otp-helper/apk?token={enc_token}");
    let other_os = if os == "ios" { "android" } else { "ios" };
    let other_label = if os == "ios" { "我是 Android 手机" } else { "我是 iPhone（iOS）" };
    let other_link = format!(
        "/otp-setup?token={enc_token}&os={other_os}"
    );

    let js_webhook = serde_json::to_string(&webhook_url).unwrap_or_else(|_| "\"\"".into());
    let safe_webhook = html_escape(&webhook_url);
    let safe_source = html_escape(source_url);
    let mirror_ghproxy = html_escape(&format!("{}{}", CHINA_MIRROR_PREFIXES[0], source_url));
    let mirror_ghfast = html_escape(&format!("{}{}", CHINA_MIRROR_PREFIXES[1], source_url));

    let android_download_block = if apk_cached {
        format!(
            r#"<a class="btn primary" href="{local_apk}" download="SmsForwarder.apk">下载短信转发器 APK（电脑局域网高速直发）</a>
<p class="hint">安装包已缓存在这台电脑上，走 Wi-Fi 局域网直下，无需访问外网。</p>"#,
            local_apk = html_escape(&local_apk_url)
        )
    } else {
        format!(
            r#"<p class="warn">电脑暂未缓存 APK（外网下载未完成），可直接用下面的官方/镜像链接下载：</p>
<a class="btn primary" href="{ghproxy}">下载 APK（国内镜像 gh-proxy）</a>
<a class="btn secondary" href="{ghfast}">备用镜像 ghfast</a>
<a class="btn ghost" href="{src}">GitHub 官方 Releases 页面</a>"#,
            ghproxy = mirror_ghproxy,
            ghfast = mirror_ghfast,
            src = safe_source
        )
    };

    let main_content = if os == "ios" {
        r#"<section class="card">
<h2>iPhone 快捷指令 · 2 步搞定</h2>
<div class="step"><b>第 1 步：复制推送地址</b><p>点下方按钮复制已填好本机地址与密钥的 Webhook 地址。</p></div>
<button class="btn primary" onclick="copyWebhook()">一键复制推送地址</button>
<div class="step"><b>第 2 步：新建「信息」自动化</b>
<ol>
<li>打开 iPhone「快捷指令」App → 底部「自动化」→ 右上角「+」。</li>
<li>选「信息」→「信息」条件选「包含」→ 输入 <b>验证码</b> → 勾选「立即运行」。</li>
<li>动作选「获取 URL 内容」：URL 粘贴刚复制的地址，方法选 <b>POST</b>，请求体选 <b>JSON</b>，添加字段 <b>text</b> = 变量「信息内容」。</li>
<li>点完成。收到含「验证码」的短信时，电脑灵动岛会立即弹出验证码。</li>
</ol>
</div>
</section>"#
        .to_string()
    } else {
        format!(
            r#"<section class="card">
<h2>第 1 步 · 安装开源短信转发器</h2>
{android_download_block}
</section>
<section class="card">
<h2>第 2 步 · 配置 Webhook 推送（3 步）</h2>
<p class="label">Webhook 推送地址（已自动填好本机 IP、端口与 Token）：</p>
<div class="urlbox" id="webhookText">{safe_webhook}</div>
<button class="btn primary" onclick="copyWebhook()">一键复制地址</button>
<div class="step">
<ol>
<li>打开「SmsForwarder / 短信转发器」→ 底部「发送通道」→ 右上角「+」→ 选 <b>Webhook</b>。</li>
<li>请求方式选 <b>POST</b>，WebServer 地址<b>粘贴上方地址</b>（消息模板默认即可，支持 JSON/form）。</li>
<li>回到「转发规则」→「+」→ 开启「短信」转发，匹配字段填 <b>验证码</b>，选择刚建的 Webhook 通道保存。</li>
</ol>
</div>
</section>"#,
            android_download_block = android_download_block,
            safe_webhook = safe_webhook
        )
    };

    r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>手机验证码同步 · Winova</title>
<style>
:root { color-scheme: light; }
* { box-sizing: border-box; }
body { margin: 0; background: #f4f6fa; color: #1d2129; font-family: -apple-system, "PingFang SC", "Microsoft YaHei", system-ui, sans-serif; padding: 20px 14px 36px; }
.wrap { max-width: 520px; margin: 0 auto; }
header { text-align: center; padding: 8px 0 18px; }
h1 { font-size: 22px; margin: 0 0 6px; }
.sub { color: #667085; font-size: 13px; margin: 0; }
.card { background: #fff; border-radius: 16px; padding: 18px 16px; margin-bottom: 14px; box-shadow: 0 2px 10px rgba(16,24,40,.05); }
h2 { font-size: 16px; margin: 0 0 12px; }
.label { font-size: 13px; color: #475467; margin: 0 0 8px; }
.urlbox { background: #f2f4f7; border: 1px solid #e4e7ec; border-radius: 10px; padding: 11px 12px; font-family: ui-monospace, Consolas, monospace; font-size: 12px; word-break: break-all; margin-bottom: 12px; user-select: all; }
.btn { display: block; width: 100%; text-align: center; text-decoration: none; border: 0; border-radius: 12px; padding: 14px 12px; font-size: 16px; font-weight: 600; cursor: pointer; margin-bottom: 10px; }
.primary { background: #2f6bff; color: #fff; }
.secondary { background: #eaf0ff; color: #2454cc; }
.ghost { background: #f2f4f7; color: #344054; font-size: 14px; padding: 11px 12px; }
.test { background: #0ea56c; color: #fff; }
.step { font-size: 14px; line-height: 1.6; margin-top: 10px; }
.step ol { margin: 8px 0 0; padding-left: 20px; }
.step li { margin-bottom: 6px; }
.hint { font-size: 12px; color: #12a150; margin: 4px 0 0; }
.warn { font-size: 13px; color: #b54708; background: #fffaeb; border-radius: 8px; padding: 10px; margin: 0 0 12px; }
.status { text-align: center; font-size: 14px; min-height: 20px; margin-top: 4px; color: #12a150; font-weight: 600; }
.foot { text-align: center; margin-top: 16px; }
.foot a { color: #667085; font-size: 13px; text-decoration: none; }
</style>
</head>
<body>
<div class="wrap">
<header>
<h1>手机验证码同步</h1>
<p class="sub">验证码直达电脑灵动岛 · 局域网直连，不经过云端</p>
</header>
__MAIN_CONTENT__
<section class="card">
<h2>立即验证连通性</h2>
<p class="label">不用等真实短信：点一下让手机发一条模拟验证码到电脑。</p>
<button class="btn test" id="testBtn" onclick="sendTest()">测试推送一条模拟验证码</button>
<div class="status" id="status"></div>
</section>
<div class="foot"><a href="__OTHER_LINK__">__OTHER_LABEL__ →</a></div>
</div>
<script>
const WEBHOOK_URL = __JS_WEBHOOK__;
function showStatus(text, ok) {
  const el = document.getElementById('status');
  el.textContent = text;
  el.style.color = ok ? '#12a150' : '#d92d20';
}
async function copyWebhook() {
  try {
    await navigator.clipboard.writeText(WEBHOOK_URL);
    showStatus('推送地址已复制，去粘贴即可', true);
  } catch (e) {
    const ta = document.createElement('textarea');
    ta.value = WEBHOOK_URL;
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    document.body.appendChild(ta);
    ta.select();
    try { document.execCommand('copy'); showStatus('推送地址已复制', true); }
    catch (_) { showStatus('请长按上方地址框手动复制', false); }
    document.body.removeChild(ta);
  }
}
async function sendTest() {
  const btn = document.getElementById('testBtn');
  btn.disabled = true;
  const code = String(Math.floor(100000 + Math.random() * 900000));
  showStatus('正在发送测试验证码 ' + code + ' …', true);
  try {
    const resp = await fetch('/api/sms?token=' + encodeURIComponent(__RAW_TOKEN_JSON__), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ text: '【Winova】您的验证码是' + code + '，5分钟内有效。', sender: 'Winova' })
    });
    const data = await resp.json();
    if (resp.ok && data.ok) {
      showStatus('推送成功！请看电脑灵动岛显示的验证码：' + (data.code || code), true);
    } else {
      showStatus('已送达电脑，但未识别出验证码（HTTP ' + resp.status + '）', false);
    }
  } catch (e) {
    showStatus('连不上电脑：请确认手机与电脑在同一个 Wi-Fi 下', false);
  } finally {
    btn.disabled = false;
  }
}
</script>
</body>
</html>"#
    .replace("__MAIN_CONTENT__", &main_content)
    .replace("__OTHER_LINK__", &html_escape(&other_link))
    .replace("__OTHER_LABEL__", other_label)
    .replace("__JS_WEBHOOK__", &js_webhook)
    .replace("__RAW_TOKEN_JSON__", &serde_json::to_string(token).unwrap_or_else(|_| "\"\"".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_urls_put_china_mirrors_before_direct_github() {
        let urls = mirror_download_urls("https://github.com/pppscn/SmsForwarder/releases/download/v1/a.apk");
        assert_eq!(urls.len(), 3);
        assert!(urls[0].starts_with("https://gh-proxy.com/https://github.com/"));
        assert!(urls[1].starts_with("https://ghfast.top/https://github.com/"));
        assert_eq!(urls[2], "https://github.com/pppscn/SmsForwarder/releases/download/v1/a.apk");
    }

    #[test]
    fn release_json_asset_picker_prefers_arm64_apk() {
        let json = br#"{
            "assets": [
                {"name": "SmsForwarder_x86.apk", "browser_download_url": "https://example/x86.apk"},
                {"name": "SmsForwarder_universal.apk", "browser_download_url": "https://example/universal.apk"},
                {"name": "SmsForwarder_arm64-v8a.apk", "browser_download_url": "https://example/arm64.apk"},
                {"name": "mapping.txt", "browser_download_url": "https://example/mapping.txt"}
            ]
        }"#;
        assert_eq!(
            pick_apk_asset_from_release_json(json).as_deref(),
            Some("https://example/arm64.apk")
        );
        assert_eq!(pick_apk_asset_from_release_json(b"not json"), None);
        assert_eq!(pick_apk_asset_from_release_json(br#"{"assets":[]}"#), None);
    }

    #[test]
    fn response_json_matches_frontend_camel_case_contract() {
        let (_, v) = build_response_json("192.168.1.20", 27480, "TOK EN/1", true);
        assert_eq!(v["ok"], true);
        assert_eq!(v["apkCached"], true);
        assert_eq!(v["apkFileName"], "SmsForwarder.apk");
        assert_eq!(v["url"], "http://192.168.1.20:27480/otp-setup?token=TOK%20EN%2F1");
        assert_eq!(
            v["smsWebhookUrl"],
            "http://192.168.1.20:27480/api/sms?token=TOK%20EN%2F1"
        );
    }

    #[test]
    fn setup_html_renders_android_and_ios_variants() {
        let a = render_setup_html("192.168.1.20", 27480, "TOK1", "android", true, OFFICIAL_RELEASE_URL);
        assert!(a.contains("/otp-helper/apk?token=TOK1"));
        assert!(a.contains("下载短信转发器 APK"));
        assert!(a.contains("http://192.168.1.20:27480/api/sms?token=TOK1"));
        assert!(a.contains("sendTest") && a.contains("copyWebhook"));

        let uncached = render_setup_html("192.168.1.20", 27480, "TOK1", "android", false, OFFICIAL_RELEASE_URL);
        assert!(uncached.contains("gh-proxy.com") && uncached.contains("ghfast.top"));
        assert!(!uncached.contains("/otp-helper/apk?token=TOK1"));

        let ios = render_setup_html("192.168.1.20", 27480, "TOK1", "ios", false, OFFICIAL_RELEASE_URL);
        assert!(ios.contains("快捷指令") && ios.contains("信息") && ios.contains("sendTest"));
    }

    #[test]
    fn serve_cached_apk_streams_file_or_redirects_gracefully() {
        let dir = env::temp_dir().join(format!("winova-otp-apk-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Missing APK -> 302 redirect, never an error page.
        let miss = serve_cached_apk(&dir, OFFICIAL_RELEASE_URL);
        assert_eq!(miss.status, 302);
        assert!(miss.extra_headers.iter().any(|(k, _)| k == "Location"));

        // HTML error page returned by a broken mirror must be rejected even if > 1KB.
        let mut fake_html = b"<!DOCTYPE html><html><body>502 Bad Gateway</body></html>".to_vec();
        fake_html.resize(4096, b' ');
        fs::write(cached_apk_path(&dir), &fake_html).unwrap();
        assert!(!is_valid_apk_file(&cached_apk_path(&dir)));

        // Valid cached APK (ZIP PK\x03\x04 header) -> streams with exact content type & disposition.
        let mut valid_apk = b"PK\x03\x04".to_vec();
        valid_apk.resize(4096, 0u8);
        fs::write(cached_apk_path(&dir), &valid_apk).unwrap();
        let hit = serve_cached_apk(&dir, OFFICIAL_RELEASE_URL);
        assert_eq!(hit.status, 200);
        assert_eq!(hit.content_type, "application/vnd.android.package-archive");
        assert!(hit.extra_headers.iter().any(|(k, v)| {
            k == "Content-Disposition" && v == "attachment; filename=\"SmsForwarder.apk\""
        }));
        assert_eq!(hit.content_len(), 4096);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn os_detection_handles_android_ios_and_desktop() {
        assert_eq!(detect_os("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)"), "ios");
        assert_eq!(detect_os("Mozilla/5.0 (Linux; Android 14)"), "android");
        assert_eq!(detect_os("Mozilla/5.0 (Windows NT 10.0)"), "android");
    }
}
