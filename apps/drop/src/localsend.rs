//! LocalSend Protocol v2 (HTTP mode) + multicast discovery + loopback
//! `POST /api/local/share` endpoint.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use winova_island_ipc::{IslandEvent, ToastKind, send_event};

use crate::http::{
    HttpResponse, STREAM_BUF_SIZE, constant_time_eq, error_json, non_colliding_path, parse_json_bytes,
    random_hex, safe_file_name,
};
use crate::http::Request;

#[derive(Clone, Debug)]
pub struct Peer {
    pub fingerprint: String,
    pub alias: String,
    pub ip: String,
    pub port: u16,
    pub last_seen: Instant,
}

#[derive(Clone, Debug)]
pub struct SessionFile {
    pub token: String,
    pub file_name: String,
    pub size: u64,
}

#[derive(Debug)]
pub struct UploadSession {
    pub files: HashMap<String, SessionFile>,
    pub created: Instant,
}

/// In-memory registries owned by `winova-drop`.
pub struct DropRegistries {
    pub peers: Mutex<HashMap<String, Peer>>,
    pub sessions: Mutex<HashMap<String, UploadSession>>,
    pub reserved: Mutex<HashSet<PathBuf>>,
}

impl DropRegistries {
    pub fn new() -> Self {
        Self {
            peers: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            reserved: Mutex::new(HashSet::new()),
        }
    }
}

pub struct DeviceMeta {
    pub fingerprint: String,
    pub alias: String,
    pub port: u16,
}

pub fn device_info_json(meta: &DeviceMeta) -> Value {
    json!({
        "alias": meta.alias,
        "version": "2.0",
        "deviceModel": "Windows",
        "deviceType": "desktop",
        "fingerprint": meta.fingerprint,
        "download": true,
        "port": meta.port,
    })
}

pub fn record_peer_in(
    registries: &DropRegistries,
    meta: &DeviceMeta,
    info: &Value,
    ip: String,
    fallback_port: u16,
) {
    let obj = info.get("info").unwrap_or(info);
    let fp = obj
        .get("fingerprint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if !fp.is_empty() && fp == meta.fingerprint {
        return;
    }
    let key = if fp.is_empty() { format!("{ip}:{fallback_port}") } else { fp.clone() };
    let alias = obj.get("alias").and_then(Value::as_str).unwrap_or("Phone").to_owned();
    let port = obj
        .get("port")
        .and_then(Value::as_u64)
        .map(|p| p as u16)
        .filter(|p| *p >= 1024)
        .unwrap_or(if fallback_port >= 1024 { fallback_port } else { 53317 });
    if let Ok(mut peers) = registries.peers.lock() {
        if peers.len() > 256 {
            peers.retain(|_, p| p.last_seen.elapsed() < Duration::from_secs(1800));
        }
        peers.insert(
            key,
            Peer {
                fingerprint: fp,
                alias,
                ip,
                port,
                last_seen: Instant::now(),
            },
        );
    }
}

/// Parses LocalSend `files` field (official map `{"id": {..}}` or array form).
pub fn parse_upload_files(v: &Value) -> Vec<(String, String, u64)> {
    let mut out = Vec::new();
    let Some(files) = v.get("files") else {
        return out;
    };
    if let Some(map) = files.as_object() {
        for (key, f) in map {
            let id = f
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(key.as_str())
                .to_owned();
            let name = f
                .get("fileName")
                .or_else(|| f.get("file_name"))
                .or_else(|| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("file")
                .to_owned();
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            out.push((id, name, size));
        }
    } else if let Some(arr) = files.as_array() {
        for (i, f) in arr.iter().enumerate() {
            let id = f
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("file-{i}"));
            let name = f
                .get("fileName")
                .or_else(|| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("file")
                .to_owned();
            let size = f.get("size").and_then(Value::as_u64).unwrap_or(0);
            out.push((id, name, size));
        }
    }
    out
}

pub fn handle_localsend<R: Read>(
    meta: &DeviceMeta,
    reg: &DropRegistries,
    download_dir: &std::path::Path,
    req: &mut Request<'_, R>,
) -> Option<HttpResponse> {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/localsend/v2/info") => {
            return Some(HttpResponse::ok_json(&device_info_json(meta)));
        }
        ("POST", "/api/localsend/v2/register") => {
            let body = match req.body_bytes(256 * 1024) {
                Ok(Some(b)) => b,
                _ => return Some(error_json(400, "invalid body")),
            };
            let v: Value = parse_json_bytes(&body).unwrap_or_else(|| json!({}));
            record_peer_in(reg, meta, &v, req.remote.ip().to_string(), 53317);
            return Some(HttpResponse::ok_json(&device_info_json(meta)));
        }
        ("POST", "/api/localsend/v2/prepare-upload") => {
            let body = match req.body_bytes(4 * 1024 * 1024) {
                Ok(Some(b)) => b,
                _ => return Some(error_json(413, "body too large")),
            };
            let v: Value = parse_json_bytes(&body).unwrap_or_else(|| json!({}));
            record_peer_in(reg, meta, &v, req.remote.ip().to_string(), 53317);
            let files = parse_upload_files(&v);
            if files.is_empty() {
                return Some(error_json(400, "no files to upload"));
            }
            let session_id = random_hex(12);
            let mut file_tokens = serde_json::Map::new();
            let mut entries = HashMap::new();
            for (id, name, size) in files {
                let token = random_hex(16);
                file_tokens.insert(id.clone(), Value::String(token.clone()));
                entries.insert(
                    id,
                    SessionFile {
                        token,
                        file_name: safe_file_name(&name),
                        size,
                    },
                );
            }
            if let Ok(mut sessions) = reg.sessions.lock() {
                sessions.retain(|_, s| s.created.elapsed() < Duration::from_secs(3600));
                sessions.insert(
                    session_id.clone(),
                    UploadSession {
                        files: entries,
                        created: Instant::now(),
                    },
                );
            }
            return Some(HttpResponse::ok_json(&json!({
                "sessionId": session_id,
                "files": Value::Object(file_tokens),
            })));
        }
        ("POST", "/api/localsend/v2/upload") => {
            let session_id = req.query_param("sessionId").unwrap_or("").to_owned();
            let file_id = req.query_param("fileId").unwrap_or("").to_owned();
            let token = req.query_param("token").unwrap_or("").to_owned();
            let entry = lookup_session_file(reg, &session_id, &file_id, &token);
            let Some(entry) = entry else {
                return Some(error_json(401, "invalid session, fileId or token"));
            };
            return Some(run_streamed_upload(
                reg,
                download_dir,
                &session_id,
                &file_id,
                &entry,
                &mut req.body,
            ));
        }
        ("POST", "/api/localsend/v2/cancel") => {
            let session_id = req.query_param("sessionId").unwrap_or("");
            let file_id = req.query_param("fileId");
            cancel_session(reg, session_id, file_id);
            return Some(HttpResponse::ok_json(&json!({ "ok": true })));
        }
        _ => {}
    }
    None
}

fn lookup_session_file(
    reg: &DropRegistries,
    session_id: &str,
    file_id: &str,
    token: &str,
) -> Option<SessionFile> {
    if session_id.is_empty() || file_id.is_empty() || token.is_empty() {
        return None;
    }
    let sessions = reg.sessions.lock().ok()?;
    let session = sessions.get(session_id)?;
    let f = session.files.get(file_id)?;
    if !constant_time_eq(f.token.as_bytes(), token.as_bytes()) {
        return None;
    }
    Some(f.clone())
}

/// Streams request body to `<download_dir>/<safe_name>.part` in 32 KB chunks and
/// atomically renames on completion, pushing >=10% progress milestones.
pub fn run_streamed_upload<R: Read>(
    reg: &DropRegistries,
    download_dir: &std::path::Path,
    session_id: &str,
    file_id: &str,
    entry: &SessionFile,
    body: &mut crate::http::BodyReader<'_, R>,
) -> HttpResponse {
    if let Err(e) = fs::create_dir_all(download_dir) {
        return error_json(500, &format!("cannot create download dir: {e}"));
    }

    let (final_path, part_path) = loop {
        let candidate = non_colliding_path(download_dir, &entry.file_name);
        let part = candidate.with_file_name(format!(
            "{}.part",
            candidate
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "upload".to_owned())
        ));
        let reserved_ok = reg
            .reserved
            .lock()
            .map(|mut r| {
                if r.contains(&candidate) || r.contains(&part) {
                    false
                } else {
                    r.insert(candidate.clone());
                    r.insert(part.clone());
                    true
                }
            })
            .unwrap_or(false);
        if !reserved_ok {
            continue;
        }
        match OpenOptionsNew::open_part(&part) {
            Ok(file) => break (candidate, (part, file)),
            Err(_) => {
                if let Ok(mut r) = reg.reserved.lock() {
                    r.remove(&candidate);
                    r.remove(&part);
                }
                continue;
            }
        }
    };

    let (part_path, file) = (part_path.0, part_path.1);
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut written: u64 = 0;
    let mut next_pct: u32 = 10;
    let progress_id = format!("drop-{}-{}", &session_id[..session_id.len().min(8)], file_id);
    let total = entry.size;

    let stream_result = (|| -> io::Result<()> {
        loop {
            let n = body.read_chunk(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            written += n as u64;
            if total > 0 {
                let pct = ((written.saturating_mul(100) / total).min(99)) as u32;
                if pct >= next_pct {
                    next_pct = (pct / 10 + 1) * 10;
                    let _ = send_event(&IslandEvent::Progress {
                        id: progress_id.clone(),
                        kind: ToastKind::Drop,
                        title: "正在接收文件".to_owned(),
                        subtitle: entry.file_name.clone(),
                        fraction: (pct as f32 / 100.0).min(0.99),
                        done: false,
                        artifact_path: None,
                    });
                }
            }
        }
        writer.flush()
    })();

    if let Err(e) = stream_result {
        drop(writer);
        let _ = fs::remove_file(&part_path);
        release_reservation(reg, &final_path, &part_path);
        return error_json(400, &format!("upload interrupted: {e}"));
    }
    if total > 0 && written < total {
        drop(writer);
        let _ = fs::remove_file(&part_path);
        release_reservation(reg, &final_path, &part_path);
        return error_json(400, &format!("incomplete body: got {written} of {total} bytes"));
    }

    drop(writer);
    let mut dest = final_path.clone();
    if let Err(e) = fs::rename(&part_path, &dest) {
        // Final path raced with another writer: pick another unique destination.
        let fallback = non_colliding_path(download_dir, &entry.file_name);
        if fs::rename(&part_path, &fallback).is_err() {
            let _ = fs::remove_file(&part_path);
            release_reservation(reg, &final_path, &part_path);
            return error_json(500, &format!("cannot finalize file: {e}"));
        }
        dest = fallback;
    }
    release_reservation(reg, &final_path, &part_path);
    consume_session_file(reg, session_id, file_id);

    let saved_name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.file_name.clone());
    let _ = send_event(&IslandEvent::Progress {
        id: progress_id,
        kind: ToastKind::Drop,
        title: "正在接收文件".to_owned(),
        subtitle: saved_name.clone(),
        fraction: 1.0,
        done: true,
        artifact_path: Some(dest.to_string_lossy().into_owned()),
    });
    let _ = send_event(&IslandEvent::Toast {
        kind: ToastKind::Drop,
        title: "已收到文件".to_owned(),
        subtitle: saved_name,
        duration_ms: 3000,
    });

    HttpResponse::ok_json(&json!({
        "ok": true,
        "fileName": dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
    }))
}

struct OpenOptionsNew;
impl OpenOptionsNew {
    fn open_part(path: &std::path::Path) -> io::Result<File> {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    }
}

fn release_reservation(reg: &DropRegistries, final_path: &std::path::Path, part_path: &std::path::Path) {
    if let Ok(mut r) = reg.reserved.lock() {
        r.remove(final_path);
        r.remove(part_path);
    }
}

fn consume_session_file(reg: &DropRegistries, session_id: &str, file_id: &str) {
    if let Ok(mut sessions) = reg.sessions.lock()
        && let Some(s) = sessions.get_mut(session_id)
    {
        s.files.remove(file_id);
        if s.files.is_empty() {
            sessions.remove(session_id);
        }
    }
}

pub fn cancel_session(reg: &DropRegistries, session_id: &str, file_id: Option<&str>) {
    if session_id.is_empty() {
        return;
    }
    if let Ok(mut sessions) = reg.sessions.lock()
        && let Some(s) = sessions.get_mut(session_id)
    {
        match file_id {
            Some(fid) if s.files.len() > 1 => {
                s.files.remove(fid);
            }
            _ => {
                sessions.remove(session_id);
            }
        }
    }
    // Clean stale `.part` files matching this session prefix is handled by file
    // upload abort path; session removal prevents further writes with its tokens.
}

fn url_encode_component(s: &str) -> String {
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

/// `POST /api/local/share` — loopback-only endpoint invoked by Fileman.
pub fn handle_local_share<R: Read>(
    meta: &DeviceMeta,
    shared: &Mutex<HashMap<String, crate::web::SharedFile>>,
    token: &str,
    lan_ip: &str,
    req: &mut Request<'_, R>,
) -> HttpResponse {
    if !req.is_loopback() {
        return error_json(403, "local share is loopback-only");
    }
    let body = match req.body_bytes(64 * 1024) {
        Ok(Some(b)) => b,
        _ => return error_json(400, "body required"),
    };
    let Some(v) = parse_json_bytes(&body) else {
        return error_json(400, "invalid JSON");
    };
    let Some(path_str) = v.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
        return error_json(400, "missing path");
    };
    let path = PathBuf::from(path_str);
    let Ok(meta_fs) = fs::metadata(&path) else {
        return error_json(404, "file does not exist");
    };
    if !meta_fs.is_file() {
        return error_json(400, "path must be a file");
    }
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let id = random_hex(6);
    if let Ok(mut map) = shared.lock() {
        if map.len() >= 200
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, f)| f.added)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(
            id.clone(),
            crate::web::SharedFile {
                path: path.clone(),
                name: name.clone(),
                size: meta_fs.len(),
                added: Instant::now(),
            },
        );
    }

    let enc_token = url_encode_component(token);
    let url = format!(
        "http://{lan_ip}:{}/drop?token={enc_token}&file={id}",
        meta.port
    );
    let local_url = format!("http://127.0.0.1:{}/drop?file={id}", meta.port);
    let qr_url = format!(
        "http://{lan_ip}:{}/qr?token={enc_token}&file={id}",
        meta.port
    );
    let direct_url = format!(
        "http://{lan_ip}:{}/api/web/download/{id}?token={enc_token}",
        meta.port
    );

    let qr_svg = crate::web::qr_svg(&url).unwrap_or_default();

    let _ = send_event(&IslandEvent::QrShare {
        title: name.clone(),
        subtitle: "手机扫码立即下载原文件".to_owned(),
        url: url.clone(),
        qr_svg: qr_svg.clone(),
    });

    HttpResponse::ok_json(&json!({
        "ok": true,
        "id": id,
        "fileName": name,
        "url": url,
        "localUrl": local_url,
        "qrUrl": qr_url,
        "directUrl": direct_url,
        "qrSvg": qr_svg,
    }))
}

/// Starts LocalSend v2 multicast discovery on `224.0.0.167:<port>` and periodic
/// 30s announcements. Never panics if multicast is unavailable.
pub fn start_discovery(meta: Arc<DeviceMeta>, reg: Arc<DropRegistries>, lan_ip: Ipv4Addr) {
    thread::Builder::new()
        .name("winova-drop-mdns-udp".into())
        .spawn(move || {
            let multicast_ip = Ipv4Addr::new(224, 0, 0, 167);
            let bind_addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, meta.port));
            let Ok(sock) = UdpSocket::bind(bind_addr) else {
                eprintln!("winova-drop: UDP multicast bind failed on {}", meta.port);
                return;
            };
            let _ = sock.join_multicast_v4(&multicast_ip, &lan_ip);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = sock.set_multicast_loop_v4(true);

            let sender = UdpSocket::bind(SocketAddr::from((lan_ip, 0)))
                .or_else(|_| UdpSocket::bind("0.0.0.0:0"))
                .ok();
            if let Some(s) = &sender {
                let _ = s.set_multicast_ttl_v4(2);
            }

            let announce_packet = |announce: bool| {
                let mut v = device_info_json(&meta);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("protocol".into(), Value::String("http".into()));
                    obj.insert("announce".into(), Value::Bool(announce));
                }
                serde_json::to_vec(&v).unwrap_or_default()
            };

            if let Some(s) = &sender {
                let pkt = announce_packet(true);
                let _ = s.send_to(&pkt, SocketAddr::from((multicast_ip, meta.port)));
            }

            let mut last_announce = Instant::now();
            let mut buf = [0u8; 8192];
            loop {
                if last_announce.elapsed() >= Duration::from_secs(30)
                    && let Some(s) = &sender
                {
                    let pkt = announce_packet(true);
                    let _ = s.send_to(&pkt, SocketAddr::from((multicast_ip, meta.port)));
                    last_announce = Instant::now();
                }
                match sock.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        let Ok(v) = serde_json::from_slice::<Value>(&buf[..n]) else {
                            continue;
                        };
                        let fp = v.get("fingerprint").and_then(Value::as_str).unwrap_or("");
                        if !fp.is_empty() && fp == meta.fingerprint {
                            continue;
                        }
                        if v.get("alias").is_none() && fp.is_empty() {
                            continue;
                        }
                        record_peer_in(&reg, &meta, &v, src.ip().to_string(), 53317);
                        let wants_reply = v.get("announce").and_then(Value::as_bool).unwrap_or(false);
                        if wants_reply
                            && let Some(s) = &sender
                        {
                            let reply = announce_packet(false);
                            let dest = SocketAddr::from((src.ip(), meta.port));
                            let _ = s.send_to(&reply, dest);
                        }
                    }
                    Err(ref e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut => {}
                    Err(_) => thread::sleep(Duration::from_millis(500)),
                }
            }
        })
        .ok();
}
