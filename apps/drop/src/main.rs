//! `winova-drop.exe` — on-demand Phone Light-Sync backend process.
//! Spawned by `winova.exe` (`sidecars.rs`) only while `phone_sync.enabled` is
//! true; 0 processes / 0 MB when the switch is off. Single-threaded accept loop
//! with bounded worker threads per connection, synchronous std HTTP/1.1.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch_share;
mod http;
mod localsend;
mod otp_helper;
mod sms;
mod web;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use winova_island_ipc::{
    CallState, IslandEvent, ToastKind, copy_text_to_clipboard, read_clipboard_text, send_event,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

use http::{HttpResponse, error_json, form_decode, random_hex, read_tcp_request};

const MAX_SMS_BODY: usize = 2 * 1024 * 1024;
const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;
const MAX_CALL_BODY: usize = 64 * 1024;
const CALL_ACTION_TTL: Duration = Duration::from_secs(30);
const MAX_ACTIVE_CONN: usize = 64;

pub struct ServerCtx {
    pub meta: Arc<localsend::DeviceMeta>,
    pub token: String,
    pub lan_ip: String,
    pub download_dir: PathBuf,
    pub sms_auto_copy: bool,
    pub clipboard_sync: bool,
    pub shared: Arc<Mutex<HashMap<String, web::SharedFile>>>,
    pub reg: Arc<localsend::DropRegistries>,
    pub pending_call_action: Arc<Mutex<Option<(String, Instant)>>>,
}

fn route<R: Read>(ctx: &ServerCtx, req: &mut http::Request<'_, R>) -> HttpResponse {
    // SMS OTP endpoint.
    if req.path == "/api/sms" && (req.method == "POST" || req.method == "GET") {
        if !req.token_valid(&ctx.token) {
            return error_json(401, "unauthorized: invalid token");
        }
        let body = match req.body_bytes(MAX_SMS_BODY) {
            Ok(Some(b)) => b,
            Ok(None) => return error_json(413, "SMS payload too large"),
            Err(_) => return error_json(400, "failed to read body"),
        };
        return match sms::handle_sms_body(req, &body) {
            Some(otp) => {
                let mut auto_copied = false;
                if ctx.sms_auto_copy {
                    auto_copied = copy_text_to_clipboard(&otp.code, true).is_ok();
                }
                let _ = send_event(&IslandEvent::SmsOtp {
                    sender: otp.sender.clone(),
                    code: otp.code.clone(),
                    preview: otp.preview.clone(),
                    auto_copied,
                });
                HttpResponse::ok_json(&json!({
                    "ok": true,
                    "sender": otp.sender,
                    "code": otp.code,
                    "autoCopied": auto_copied,
                }))
            }
            None => HttpResponse::ok_json(&json!({
                "ok": false,
                "reason": "no_otp",
            })),
        };
    }

    // LAN clipboard sync.
    if req.path == "/api/clipboard" && (req.method == "POST" || req.method == "GET") {
        if !req.token_valid(&ctx.token) {
            return error_json(401, "unauthorized: invalid token");
        }
        if !ctx.clipboard_sync {
            return error_json(403, "clipboard sync is disabled in settings");
        }
        if req.method == "POST" {
            let raw = match req.body_bytes(MAX_CLIPBOARD_BYTES) {
                Ok(Some(b)) => b,
                Ok(None) => return error_json(413, "clipboard payload exceeds 1 MB"),
                Err(_) => return error_json(400, "failed to read body"),
            };
            let text = extract_clipboard_text(&raw, &req.content_type);
            if text.trim().is_empty() {
                return error_json(400, "empty text");
            }
            if text.len() > MAX_CLIPBOARD_BYTES {
                return error_json(413, "clipboard payload exceeds 1 MB");
            }
            match copy_text_to_clipboard(&text, false) {
                Ok(()) => {
                    let preview: String = text
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(20)
                        .collect();
                    let _ = send_event(&IslandEvent::Toast {
                        kind: ToastKind::Clipboard,
                        title: "已收到手机剪贴板".to_owned(),
                        subtitle: preview,
                        duration_ms: 2000,
                    });
                    return HttpResponse::ok_json(&json!({ "ok": true }));
                }
                Err(e) => return error_json(500, &format!("clipboard write failed: {e}")),
            }
        } else {
            let text = read_clipboard_text().unwrap_or_default();
            return HttpResponse::ok_json(&json!({ "text": text }));
        }
    }

    // Incoming phone call reminder endpoint.
    if req.path == "/api/call" && req.method == "POST" {
        if !req.token_valid(&ctx.token) {
            return error_json(401, "unauthorized: invalid token");
        }
        let body = match req.body_bytes(MAX_CALL_BODY) {
            Ok(Some(b)) => b,
            Ok(None) => return error_json(413, "call payload too large"),
            Err(_) => return error_json(400, "failed to read body"),
        };
        let (state, state_str, caller, number) = parse_call_payload(req, &body);
        if state == CallState::Ended
            && let Ok(mut pending) = ctx.pending_call_action.lock()
        {
            *pending = None;
        }
        let _ = send_event(&IslandEvent::IncomingCall {
            caller: caller.clone(),
            number: number.clone(),
            state,
        });
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "state": state_str,
            "caller": caller,
            "number": number,
        }));
    }

    // Loopback-only computer -> phone call action (answer / reject / mute).
    if req.path == "/api/local/call-action" && req.method == "POST" {
        if !req.is_loopback() {
            return error_json(403, "call action is loopback-only");
        }
        let body = match req.body_bytes(MAX_CALL_BODY) {
            Ok(Some(b)) => b,
            _ => return error_json(400, "failed to read body"),
        };
        let action = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("action").and_then(|x| x.as_str()).map(|s| s.trim().to_ascii_lowercase()))
            .unwrap_or_default();
        if !matches!(action.as_str(), "answer" | "reject" | "mute") {
            return error_json(400, "invalid action: expected answer, reject, or mute");
        }
        if matches!(action.as_str(), "answer" | "reject")
            && let Ok(mut pending) = ctx.pending_call_action.lock()
        {
            *pending = Some((action.clone(), Instant::now()));
        }
        let next_state = if action == "answer" {
            CallState::Answered
        } else {
            CallState::Ended
        };
        let _ = send_event(&IslandEvent::IncomingCall {
            caller: String::new(),
            number: String::new(),
            state: next_state,
        });
        return HttpResponse::ok_json(&json!({
            "ok": true,
            "action": action,
        }));
    }

    // Phone automation polls & consumes pending answer/reject action.
    if req.path == "/api/call/pending-action" && req.method == "GET" {
        if !req.token_valid(&ctx.token) {
            return error_json(401, "unauthorized: invalid token");
        }
        let action = ctx
            .pending_call_action
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .and_then(|(act, at)| (at.elapsed() <= CALL_ACTION_TTL).then_some(act));
        return HttpResponse::ok_json(&json!({
            "action": action,
        }));
    }

    // Loopback-only direct QR & webhook metadata endpoint for native UI popups.
    if req.path == "/api/local/qr-info" && req.method == "GET" {
        if !req.is_loopback() {
            return error_json(403, "qr info is loopback-only");
        }
        let enc_token = web::url_encode(&ctx.token);
        let drop_url = web::drop_url(&ctx.lan_ip, ctx.meta.port, &ctx.token, None);
        let qr_svg = web::qr_svg(&drop_url).unwrap_or_default();
        let sms_webhook_url = format!(
            "http://{}:{}/api/sms?token={enc_token}",
            ctx.lan_ip, ctx.meta.port
        );
        let call_webhook_url = format!(
            "http://{}:{}/api/call?token={enc_token}",
            ctx.lan_ip, ctx.meta.port
        );
        return HttpResponse::ok_json(&json!({
            "lanIp": ctx.lan_ip,
            "port": ctx.meta.port,
            "token": ctx.token,
            "dropUrl": drop_url,
            "qrSvg": qr_svg,
            "smsWebhookUrl": sms_webhook_url,
            "callWebhookUrl": call_webhook_url,
        }));
    }

    // Loopback-only phone verification-code helper provisioning + QR card.
    if req.path == "/api/local/otp-helper" && req.method == "POST" {
        return otp_helper::handle_local_otp_helper(
            &ctx.lan_ip,
            ctx.meta.port,
            &ctx.token,
            req,
        );
    }

    // Token-gated mobile setup wizard page (Android / iOS) and LAN APK download.
    if req.path == "/otp-setup" && req.method == "GET" {
        return otp_helper::handle_otp_setup(
            &ctx.lan_ip,
            ctx.meta.port,
            &ctx.token,
            &otp_helper::otp_cache_dir(),
            req,
        );
    }
    if req.path == "/otp-helper/apk" && req.method == "GET" {
        return otp_helper::handle_apk_download(
            &ctx.token,
            &otp_helper::otp_cache_dir(),
            req,
        );
    }

    // Loopback-only computer -> phone share link registration.
    if req.path == "/api/local/share" && req.method == "POST" {
        return localsend::handle_local_share(
            &ctx.meta,
            &ctx.shared,
            &ctx.token,
            &ctx.lan_ip,
            req,
        );
    }

    if let Some(resp) = batch_share::route_batch(&ctx.lan_ip, ctx.meta.port, &ctx.token, req) {
        return resp;
    }

    if let Some(resp) = localsend::handle_localsend(
        &ctx.meta,
        &ctx.reg,
        &ctx.download_dir,
        req,
    ) {
        return resp;
    }

    if let Some(resp) = web::handle_web(
        &ctx.token,
        &ctx.lan_ip,
        ctx.meta.port,
        &ctx.download_dir,
        &ctx.shared,
        &ctx.reg,
        req,
    ) {
        return resp;
    }

    error_json(404, "not found")
}

fn parse_call_payload<R: Read>(
    req: &http::Request<'_, R>,
    body: &[u8],
) -> (CallState, &'static str, String, String) {
    let mut fields: Vec<(String, String)> = Vec::new();
    let ct = req.content_type.to_ascii_lowercase();
    let trimmed = String::from_utf8_lossy(body);
    let trimmed_s = trimmed.trim();

    if !trimmed_s.is_empty() {
        if ct.contains("application/json") || trimmed_s.starts_with('{') {
            if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice::<serde_json::Value>(body) {
                for (k, v) in map {
                    if let Some(s) = v.as_str() {
                        fields.push((k.to_ascii_lowercase(), s.to_owned()));
                    } else if v.is_number() {
                        fields.push((k.to_ascii_lowercase(), v.to_string()));
                    }
                }
            }
        } else if ct.contains("application/x-www-form-urlencoded") || trimmed_s.contains('=') {
            for pair in trimmed_s.split('&') {
                if pair.is_empty() {
                    continue;
                }
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                fields.push((form_decode(k).to_ascii_lowercase(), form_decode(v)));
            }
        }
    }

    let lookup = |key: &str| -> Option<String> {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .or_else(|| {
                req.query_param(key)
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
    };

    let raw_state = lookup("state").unwrap_or_else(|| "ringing".to_owned());
    let (state, state_str) = match raw_state.to_ascii_lowercase().as_str() {
        "answered" | "answer" | "active" => (CallState::Answered, "answered"),
        "ended" | "end" | "hangup" | "rejected" | "reject" | "missed" | "idle" => {
            (CallState::Ended, "ended")
        }
        _ => (CallState::Ringing, "ringing"),
    };
    let caller = lookup("caller")
        .or_else(|| lookup("name"))
        .unwrap_or_else(|| "来电".to_owned());
    let number = lookup("number").or_else(|| lookup("phone")).unwrap_or_default();
    (state, state_str, caller, number)
}

fn extract_clipboard_text(raw: &[u8], content_type: &str) -> String {
    let trimmed = String::from_utf8_lossy(raw);
    let t = trimmed.trim();
    if content_type.to_ascii_lowercase().contains("application/json") || t.starts_with('{') {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(raw)
            && let Some(s) = v.get("text").and_then(|x| x.as_str())
        {
            return s.to_owned();
        }
    }
    trimmed.into_owned()
}

fn detect_lan_ipv4() -> Ipv4Addr {
    let mut candidates: Vec<Ipv4Addr> = Vec::new();
    // Host name resolution often yields physical NIC IPv4 addresses even when
    // a TUN/VPN virtual adapter owns the default route to 8.8.8.8.
    if let Ok(name) = std::env::var("COMPUTERNAME")
        && let Ok(addrs) = (name.as_str(), 0u16).to_socket_addrs()
    {
        for sa in addrs {
            if let std::net::IpAddr::V4(v4) = sa.ip()
                && !v4.is_loopback()
            {
                candidates.push(v4);
            }
        }
    }
    let route_ip = if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(local) = sock.local_addr()
        && let std::net::IpAddr::V4(v4) = local.ip()
    {
        Some(v4)
    } else {
        None
    };
    if let Some(r) = route_ip {
        candidates.push(r);
    }
    candidates.into_iter().max_by_key(|ip| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            5
        } else if o[0] == 10 {
            4
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            4
        } else if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
            // Benchmark/TUN virtual ranges: never prefer over physical LAN.
            1
        } else if o[0] == 169 && o[1] == 254 {
            0
        } else {
            2
        }
    }).unwrap_or(Ipv4Addr::LOCALHOST)
}

struct SingleInstanceGuard(Option<HANDLE>);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            // SAFETY: closing our own mutex handle on process teardown.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    for name in ["Local\\WinovaDropMutex", "Global\\WinovaDropMutex"] {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: valid NUL-terminated UTF-16 string, no security attrs needed.
        let res = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) };
        if let Ok(h) = res
            && !h.is_invalid()
        {
            // SAFETY: handle was just created.
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(h);
                }
                continue;
            }
            return Some(SingleInstanceGuard(Some(h)));
        }
    }
    None
}

struct CliOpts {
    force: bool,
    port: Option<u16>,
    token: Option<String>,
}

fn parse_cli() -> CliOpts {
    let mut opts = CliOpts {
        force: false,
        port: None,
        token: None,
    };
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--force" => opts.force = true,
            "--port" => {
                if let Some(v) = it.next() {
                    opts.port = v.parse::<u16>().ok().filter(|p| *p >= 1024);
                }
            }
            "--token" => {
                if let Some(v) = it.next() {
                    opts.token = Some(v);
                }
            }
            _ => {}
        }
    }
    opts
}

fn main() -> ExitCode {
    let opts = parse_cli();

    // Config is checked before mutex so disabled processes exit quietly with 0.
    let cfg_path = muelle_config::default_path();
    let mut full_cfg = muelle_config::load(&cfg_path)
        .ok()
        .flatten()
        .unwrap_or_default();
    let phone = full_cfg.phone_sync.clone();
    if !phone.enabled && !opts.force {
        return ExitCode::SUCCESS;
    }

    let Some(_mutex) = acquire_single_instance() else {
        return ExitCode::SUCCESS;
    };

    let port = opts.port.unwrap_or(phone.port);
    let mut explicit_token = false;
    let token = match opts.token {
        Some(t) if !t.trim().is_empty() => {
            explicit_token = true;
            t.trim().to_owned()
        }
        _ if !phone.token.trim().is_empty() => {
            explicit_token = true;
            phone.token.trim().to_owned()
        }
        _ => random_hex(16),
    };

    if !explicit_token && phone.token.trim().is_empty() && phone.enabled {
        // Persist auto-generated token once so phone pairing survives restarts.
        full_cfg.phone_sync.token = token.clone();
        let _ = muelle_config::save(&cfg_path, &full_cfg);
    }

    let download_dir = if phone.download_dir.trim().is_empty() {
        let profile = env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
        profile.join("Downloads").join("WinovaDrop")
    } else {
        PathBuf::from(phone.download_dir.trim())
    };
    let _ = fs::create_dir_all(&download_dir);

    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("winova-drop: cannot bind TCP 0.0.0.0:{port}: {e}");
            return ExitCode::from(2);
        }
    };

    let lan_ip = detect_lan_ipv4();
    let fingerprint = compute_fingerprint();
    let meta = Arc::new(localsend::DeviceMeta {
        fingerprint,
        alias: "Winova PC".to_owned(),
        port,
    });
    let reg = Arc::new(localsend::DropRegistries::new());

    let ctx = Arc::new(ServerCtx {
        meta: meta.clone(),
        token: token.clone(),
        lan_ip: lan_ip.to_string(),
        download_dir: download_dir.clone(),
        sms_auto_copy: phone.sms_auto_copy,
        clipboard_sync: phone.clipboard_sync,
        shared: Arc::new(Mutex::new(HashMap::new())),
        reg: reg.clone(),
        pending_call_action: Arc::new(Mutex::new(None)),
    });

    localsend::start_discovery(meta, reg, lan_ip);

    let active = Arc::new(AtomicUsize::new(0));
    for incoming in listener.incoming() {
        let Ok(stream) = incoming else { continue };
        if active.load(Ordering::Relaxed) >= MAX_ACTIVE_CONN {
            drop(stream);
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        let active_ref = active.clone();
        let ctx_ref = ctx.clone();
        let spawned = thread::Builder::new()
            .name("winova-drop-http".into())
            .spawn(move || {
                serve_connection(stream, &ctx_ref);
                active_ref.fetch_sub(1, Ordering::Relaxed);
            });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::Relaxed);
        }
    }
    ExitCode::SUCCESS
}

fn compute_fingerprint() -> String {
    let machine = env::var("COMPUTERNAME").unwrap_or_else(|_| "winova".to_owned());
    let seed = format!("{machine}:{}:{}", std::process::id(), random_hex(8));
    // Simple FNV-1a 64-bit hex fingerprint (not a security token).
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn serve_connection(stream: TcpStream, ctx: &ServerCtx) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let remote: SocketAddr = stream.peer_addr().unwrap_or_else(|_| SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));

    let mut inc = match read_tcp_request(stream, remote) {
        Ok(Some(i)) => i,
        _ => return,
    };
    if inc.expect_continue {
        if inc.reader.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err() {
            return;
        }
        let _ = inc.reader.get_mut().flush();
    }
    let response = inc.with_request(|req| route(ctx, req));
    let _ = inc.respond(response);
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{ResponseBody, with_test_request};
    use std::net::SocketAddr;

    fn test_ctx() -> (ServerCtx, PathBuf) {
        let dir = env::temp_dir().join(format!("winova-drop-test-{}-{}", std::process::id(), random_hex(4)));
        let _ = fs::create_dir_all(&dir);
        let meta = Arc::new(localsend::DeviceMeta {
            fingerprint: "testfp1234".into(),
            alias: "Winova PC".into(),
            port: 53317,
        });
        (
            ServerCtx {
                meta,
                token: "SECRET42".into(),
                lan_ip: "192.168.1.20".into(),
                download_dir: dir.clone(),
                sms_auto_copy: false, // unit tests never touch the user's real clipboard
                clipboard_sync: true,
                shared: Arc::new(Mutex::new(HashMap::new())),
                reg: Arc::new(localsend::DropRegistries::new()),
                pending_call_action: Arc::new(Mutex::new(None)),
            },
            dir,
        )
    }

    fn body_string(resp: &HttpResponse) -> String {
        match &resp.body {
            ResponseBody::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
            ResponseBody::File(..) => String::new(),
        }
    }

    #[test]
    fn http_auth_rejects_wrong_and_empty_and_missing_tokens_with_401() {
        let (ctx, dir) = test_ctx();
        let remote: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        for target in [
            "/api/sms",
            "/api/sms?token=",
            "/api/sms?token=wrong",
        ] {
            let body = br#"{"text":"verification code 123456"}"#;
            let code = with_test_request(
                "POST",
                target,
                vec![("Content-Type".into(), "application/json".into())],
                remote,
                body,
                |req| route(&ctx, req).status,
            );
            assert_eq!(code, 401, "target {target} must be 401");
        }
        // Bearer and X-Winova-Token accepted on clipboard too (before clipboard write for GET? GET reads clipboard -> avoid real clipboard by turning off clipboard_sync first).
        let mut ctx_off = test_ctx().0;
        ctx_off.clipboard_sync = false;
        let s = with_test_request(
            "POST",
            "/api/clipboard",
            vec![("Authorization".into(), "Bearer SECRET42".into())],
            remote,
            b"hello",
            |req| route(&ctx_off, req).status,
        );
        assert_eq!(s, 403); // token passed, feature disabled -> 403
        let s2 = with_test_request(
            "POST",
            "/api/clipboard",
            vec![("X-Winova-Token".into(), "wrong".into())],
            remote,
            b"hello",
            |req| route(&ctx, req).status,
        );
        assert_eq!(s2, 401);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sms_endpoint_parses_and_returns_sender_code_json() {
        let (ctx, dir) = test_ctx();
        let remote: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        let body = r#"{"text":"【阿里云】验证码：582013，5分钟内有效","sender":"1069001"}"#;
        let (status, out) = with_test_request(
            "POST",
            "/api/sms?token=SECRET42",
            vec![("Content-Type".into(), "application/json".into())],
            remote,
            body.as_bytes(),
            |req| {
                let r = route(&ctx, req);
                (r.status, body_string(&r))
            },
        );
        assert_eq!(status, 200);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["code"], "582013");
        assert_eq!(v["sender"], "阿里云");
        assert_eq!(v["autoCopied"], false);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn localsend_info_and_prepare_and_streaming_upload_and_traversal_guard() {
        let (ctx, dir) = test_ctx();
        let remote: SocketAddr = "192.168.1.50:40000".parse().unwrap();

        // info endpoint.
        with_test_request("GET", "/api/localsend/v2/info", vec![], remote, b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            let v: serde_json::Value = serde_json::from_str(&body_string(&r)).unwrap();
            assert_eq!(v["alias"], "Winova PC");
            assert_eq!(v["version"], "2.0");
            assert_eq!(v["deviceType"], "desktop");
            assert_eq!(v["download"], true);
        });

        // prepare-upload with malicious filename `../../evil.txt` and a real one.
        let prep = br#"{"info":{"alias":"iPhone","fingerprint":"ph1"},"files":{"f1":{"id":"f1","fileName":"../../evil.txt","size":11,"fileType":"text/plain"}}}"#;
        let session_json = with_test_request(
            "POST",
            "/api/localsend/v2/prepare-upload",
            vec![("Content-Type".into(), "application/json".into())],
            remote,
            prep,
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200);
                body_string(&r)
            },
        );
        let pv: serde_json::Value = serde_json::from_str(&session_json).unwrap();
        let sid = pv["sessionId"].as_str().unwrap().to_owned();
        let tok = pv["files"]["f1"].as_str().unwrap().to_owned();
        let target = format!("/api/localsend/v2/upload?sessionId={sid}&fileId=f1&token={tok}");

        with_test_request(
            "POST",
            &target,
            vec![("Content-Type".into(), "application/octet-stream".into())],
            remote,
            b"hello-world",
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200, "{}", body_string(&r));
            },
        );
        let saved = fs::read(dir.join("evil.txt")).unwrap();
        assert_eq!(saved, b"hello-world");
        assert!(!dir.join("..").join("evil.txt").exists());

        // Replay with the same one-time token is rejected (401).
        with_test_request("POST", &target, vec![], remote, b"again", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });

        // Existing file is never overwritten -> `evil (1).txt`.
        let prep2 = br#"{"files":{"f2":{"id":"f2","fileName":"evil.txt","size":3}}}"#;
        let s2 = with_test_request(
            "POST",
            "/api/localsend/v2/prepare-upload",
            vec![],
            remote,
            prep2,
            |req| body_string(&route(&ctx, req)),
        );
        let pv2: serde_json::Value = serde_json::from_str(&s2).unwrap();
        let t2 = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId=f2&token={}",
            pv2["sessionId"].as_str().unwrap(),
            pv2["files"]["f2"].as_str().unwrap()
        );
        with_test_request("POST", &t2, vec![], remote, b"new", |req| {
            assert_eq!(route(&ctx, req).status, 200);
        });
        assert_eq!(fs::read_to_string(dir.join("evil (1).txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dir.join("evil.txt")).unwrap(), "hello-world");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn local_share_loopback_only_and_web_files_download() {
        let (ctx, dir) = test_ctx();
        let sample = dir.join("报告.pdf");
        fs::write(&sample, b"%PDF-1.4 dummy").unwrap();
        let lan: SocketAddr = "192.168.1.99:12345".parse().unwrap();
        let body = format!(r#"{{"path":{}}}"#, serde_json::to_string(&sample.to_string_lossy()).unwrap());

        // LAN caller forbidden even with valid token.
        with_test_request("POST", &format!("/api/local/share?token={}", ctx.token), vec![], lan, body.as_bytes(), |req| {
            assert_eq!(route(&ctx, req).status, 403);
        });

        let local: SocketAddr = "127.0.0.1:55555".parse().unwrap();
        let out = with_test_request("POST", "/api/local/share", vec![], local, body.as_bytes(), |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            body_string(&r)
        });
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let url = v["url"].as_str().unwrap();
        assert!(url.contains("token=SECRET42"));
        assert!(url.contains("/drop?"));
        let local_url = v["localUrl"].as_str().unwrap();
        assert!(local_url.starts_with("http://127.0.0.1:"));
        assert!(local_url.contains("/drop?file="));
        let qr = v["qrUrl"].as_str().unwrap();
        assert!(qr.contains("/qr?"));

        // Web list and download via phone with token.
        with_test_request("GET", &format!("/api/web/files?token={}", ctx.token), vec![], lan, b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            let val: serde_json::Value = serde_json::from_str(&body_string(&r)).unwrap();
            assert_eq!(val["files"].as_array().unwrap().len(), 1);
        });
        let dl_path = format!("/api/web/download/{}?token={}", v["id"].as_str().unwrap(), ctx.token);
        with_test_request("GET", &dl_path, vec![], lan, b"", |req| match route(&ctx, req).body {
            ResponseBody::File(p, _) => assert_eq!(p, sample),
            _ => panic!("expected file body"),
        });
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn drop_and_qr_endpoints_serve_html_and_svg() {
        let (ctx, dir) = test_ctx();
        let lan: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        // LAN /drop without token -> 401.
        with_test_request("GET", "/drop", vec![], lan, b"", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });
        with_test_request("GET", &format!("/drop?token={}", ctx.token), vec![], lan, b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            assert_eq!(r.content_type, "text/html; charset=utf-8");
        });
        // Loopback /drop without token -> 200 and includes QR SVG inline.
        with_test_request("GET", "/drop", vec![], "127.0.0.1:1234".parse().unwrap(), b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            assert!(body_string(&r).contains("<svg"));
        });
        // LAN /qr without token must be rejected so the pairing token cannot be leaked.
        with_test_request("GET", "/qr", vec![], lan, b"", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });
        // Loopback /qr without token -> 200 SVG.
        with_test_request("GET", "/qr", vec![], "127.0.0.1:1234".parse().unwrap(), b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            assert_eq!(r.content_type, "image/svg+xml; charset=utf-8");
            assert!(body_string(&r).starts_with("<svg"));
        });
        // LAN /qr with valid token -> 200 SVG.
        with_test_request("GET", &format!("/qr?token={}", ctx.token), vec![], lan, b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            assert_eq!(r.content_type, "image/svg+xml; charset=utf-8");
            assert!(body_string(&r).starts_with("<svg"));
        });
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn call_endpoint_auth_and_parsing() {
        let (ctx, dir) = test_ctx();
        let lan: SocketAddr = "192.168.1.50:40000".parse().unwrap();

        // Missing or invalid token rejected.
        with_test_request("POST", "/api/call", vec![], lan, b"{}", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });
        with_test_request("POST", "/api/call?token=bad", vec![], lan, b"{}", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });

        // Default state=ringing and fallback caller="来电".
        let out = with_test_request(
            "POST",
            "/api/call?token=SECRET42",
            vec![("Content-Type".into(), "application/json".into())],
            lan,
            br#"{"number":"13800138000"}"#,
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200);
                body_string(&r)
            },
        );
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"], "ringing");
        assert_eq!(v["caller"], "来电");
        assert_eq!(v["number"], "13800138000");

        // Form-urlencoded payload parses caller and state=answered.
        let out2 = with_test_request(
            "POST",
            "/api/call?token=SECRET42",
            vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
            lan,
            b"state=answered&caller=Alice&number=555-0199",
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200);
                body_string(&r)
            },
        );
        let v2: serde_json::Value = serde_json::from_str(&out2).unwrap();
        assert_eq!(v2["state"], "answered");
        assert_eq!(v2["caller"], "Alice");
        assert_eq!(v2["number"], "555-0199");

        // state=ended clears any pending call action.
        *ctx.pending_call_action.lock().unwrap() = Some(("answer".into(), Instant::now()));
        with_test_request(
            "POST",
            "/api/call?token=SECRET42&state=ended",
            vec![],
            lan,
            b"",
            |req| {
                assert_eq!(route(&ctx, req).status, 200);
            },
        );
        assert!(ctx.pending_call_action.lock().unwrap().is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn call_action_and_pending_action_roundtrip() {
        let (ctx, dir) = test_ctx();
        let lan: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:50000".parse().unwrap();

        // /api/local/call-action is loopback-only.
        with_test_request(
            "POST",
            "/api/local/call-action?token=SECRET42",
            vec![("Content-Type".into(), "application/json".into())],
            lan,
            br#"{"action":"answer"}"#,
            |req| {
                assert_eq!(route(&ctx, req).status, 403);
            },
        );

        // /api/call/pending-action requires valid token.
        with_test_request("GET", "/api/call/pending-action", vec![], lan, b"", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });

        // Initially null.
        let empty = with_test_request(
            "GET",
            "/api/call/pending-action?token=SECRET42",
            vec![],
            lan,
            b"",
            |req| body_string(&route(&ctx, req)),
        );
        assert_eq!(serde_json::from_str::<serde_json::Value>(&empty).unwrap()["action"], serde_json::Value::Null);

        // Queue "answer" from loopback, consume once from LAN.
        with_test_request(
            "POST",
            "/api/local/call-action",
            vec![("Content-Type".into(), "application/json".into())],
            local,
            br#"{"action":"answer"}"#,
            |req| {
                assert_eq!(route(&ctx, req).status, 200);
            },
        );
        let got = with_test_request(
            "GET",
            "/api/call/pending-action?token=SECRET42",
            vec![],
            lan,
            b"",
            |req| body_string(&route(&ctx, req)),
        );
        assert_eq!(serde_json::from_str::<serde_json::Value>(&got).unwrap()["action"], "answer");
        // Second read is null (consumed).
        let got2 = with_test_request(
            "GET",
            "/api/call/pending-action?token=SECRET42",
            vec![],
            lan,
            b"",
            |req| body_string(&route(&ctx, req)),
        );
        assert_eq!(serde_json::from_str::<serde_json::Value>(&got2).unwrap()["action"], serde_json::Value::Null);

        // "mute" does not enqueue a pending action for phone.
        with_test_request(
            "POST",
            "/api/local/call-action",
            vec![("Content-Type".into(), "application/json".into())],
            local,
            br#"{"action":"mute"}"#,
            |req| {
                assert_eq!(route(&ctx, req).status, 200);
            },
        );
        let got3 = with_test_request(
            "GET",
            "/api/call/pending-action?token=SECRET42",
            vec![],
            lan,
            b"",
            |req| body_string(&route(&ctx, req)),
        );
        assert_eq!(serde_json::from_str::<serde_json::Value>(&got3).unwrap()["action"], serde_json::Value::Null);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn qr_info_endpoint_is_loopback_only_and_returns_urls_and_svg() {
        let (ctx, dir) = test_ctx();
        let lan: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:50000".parse().unwrap();

        with_test_request(
            "GET",
            "/api/local/qr-info?token=SECRET42",
            vec![],
            lan,
            b"",
            |req| {
                assert_eq!(route(&ctx, req).status, 403);
            },
        );

        let out = with_test_request("GET", "/api/local/qr-info", vec![], local, b"", |req| {
            let r = route(&ctx, req);
            assert_eq!(r.status, 200);
            body_string(&r)
        });
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["lanIp"], "192.168.1.20");
        assert_eq!(v["port"], 53317);
        assert_eq!(v["token"], "SECRET42");
        assert!(v["dropUrl"].as_str().unwrap().contains("/drop?token=SECRET42"));
        assert!(v["qrSvg"].as_str().unwrap().starts_with("<svg"));
        assert!(v["smsWebhookUrl"].as_str().unwrap().contains("/api/sms?token=SECRET42"));
        assert!(v["callWebhookUrl"].as_str().unwrap().contains("/api/call?token=SECRET42"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn otp_helper_local_endpoint_requires_loopback_and_returns_contract_json() {
        let (ctx, dir) = test_ctx();
        let lan: SocketAddr = "192.168.1.50:40000".parse().unwrap();

        // LAN callers must get 403 before any network/cache work happens.
        with_test_request("POST", "/api/local/otp-helper", vec![], lan, b"{}", |req| {
            assert_eq!(route(&ctx, req).status, 403);
        });

        // Full 200 response logic via injectable cache dir (no network, real tmp dir).
        let cache = dir.join("otp-cache");
        let body = {
            let resp = otp_helper::handle_local_otp_helper_with_cache(
                &ctx.lan_ip,
                ctx.meta.port,
                &ctx.token,
                &cache,
                false, // graceful offline fallback: uncached APK still yields 200
                );
            assert_eq!(resp.status, 200);
            body_string(&resp)
        };
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["apkCached"], false);
        assert_eq!(v["apkFileName"], "SmsForwarder.apk");
        assert_eq!(v["url"], "http://192.168.1.20:53317/otp-setup?token=SECRET42");
        assert_eq!(v["smsWebhookUrl"], "http://192.168.1.20:53317/api/sms?token=SECRET42");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn otp_setup_and_apk_routes_enforce_token_and_render_wizard() {
        let (ctx, dir) = test_ctx();
        let remote: SocketAddr = "192.168.1.50:40000".parse().unwrap();

        // Missing/wrong token rejected on both phone-facing routes.
        with_test_request("GET", "/otp-setup", vec![], remote, b"", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });
        with_test_request("GET", "/otp-helper/apk?token=WRONG", vec![], remote, b"", |req| {
            assert_eq!(route(&ctx, req).status, 401);
        });

        // Valid token renders Android page (User-Agent sniffing) and iOS page.
        let android_headers = vec![("User-Agent".into(), "Mozilla/5.0 (Linux; Android 14)".into())];
        with_test_request(
            "GET",
            "/otp-setup?token=SECRET42",
            android_headers,
            remote,
            b"",
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200);
                assert_eq!(r.content_type, "text/html; charset=utf-8");
                let html = body_string(&r);
                assert!(html.contains("第 1 步"), "Android wizard renders step 1");
                assert!(html.contains("/api/sms?token=SECRET42"));
                assert!(html.contains("测试推送一条模拟验证码"));
            },
        );

        let ios_headers = vec![("User-Agent".into(), "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)".into())];
        with_test_request(
            "GET",
            "/otp-setup?token=SECRET42",
            ios_headers,
            remote,
            b"",
            |req| {
                let r = route(&ctx, req);
                assert_eq!(r.status, 200);
                let html = body_string(&r);
                assert!(html.contains("iOS") || html.contains("快捷指令"));
            },
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn simulated_otp_push_from_landing_page_triggers_sms_pipeline() {
        // Same JSON payload the landing page's `sendTest()` posts to `/api/sms`:
        // proves the landing page's test button lights up the island (and code).
        let (ctx, dir) = test_ctx();
        let remote: SocketAddr = "192.168.1.50:40000".parse().unwrap();
        let payload = r#"{"text":"【Winova】您的验证码是482915，5分钟内有效。","sender":"Winova"}"#;
        let out = with_test_request(
            "POST",
            "/api/sms?token=SECRET42",
            vec![("Content-Type".into(), "application/json".into())],
            remote,
            payload.as_bytes(),
            |req| body_string(&route(&ctx, req)),
        );
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["code"], "482915");
        let _ = fs::remove_dir_all(dir);
    }
}
