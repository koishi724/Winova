//! Tool 7 `winova_share_artifacts`: bridges to `winova-drop`'s loopback-only
//! `/api/local/share-batch` over a plain `std::net::TcpStream` (zero HTTP deps).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{Value, json};

pub const DISABLED_GUIDANCE: &str =
    "Phone sync (winova-drop) is disabled. Please enable 手机互联 -> 局域网闪传 in Winova Settings.";

/// Entry point called by the MCP dispatcher. Reads phone_sync settings.
#[must_use]
pub fn share_artifacts(title: Option<&str>, files: &[String]) -> (Value, bool) {
    let ps = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .map(|c| c.phone_sync)
        .unwrap_or_default();
    share_with(ps.enabled, ps.port, title, files)
}

pub fn share_with(enabled: bool, port: u16, title: Option<&str>, files: &[String]) -> (Value, bool) {
    if !enabled {
        return (json!({ "ok": false, "message": DISABLED_GUIDANCE }), true);
    }
    let title_str = title.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("AI 产物清单");
    let body = json!({ "title": title_str, "files": files });
    match post_share_batch(port, &body.to_string()) {
        Ok(resp) => {
            if resp.get("ok").and_then(Value::as_bool) != Some(true) {
                return (resp, true);
            }
            let out = json!({
                "ok": true,
                "url": resp.get("url").cloned().unwrap_or(Value::Null),
                "batchId": resp.get("batchId").cloned().unwrap_or(Value::Null),
                "count": resp.get("count").cloned().unwrap_or(json!(0)),
                "files": resp.get("files").cloned().unwrap_or(json!([])),
            });
            (out, false)
        }
        Err(e) => (
            json!({
                "ok": false,
                "error": format!("could not reach winova-drop on 127.0.0.1:{port}: {e}. Is 局域网闪传 running?"),
            }),
            true,
        ),
    }
}

/// Sends an HTTP/1.1 JSON POST to `127.0.0.1:<port>` with a 3-second budget and
/// returns the parsed JSON response body on HTTP 200.
pub fn post_share_batch(port: u16, json_body: &str) -> Result<Value, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let body_bytes = json_body.as_bytes();
    let head = format!(
        "POST /api/local/share-batch HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body_bytes))
        .map_err(|e| format!("write request failed: {e}"))?;
    stream.flush().ok();

    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 8 * 1024 * 1024 {
                    return Err("response too large".to_owned());
                }
                // Stop early once full Content-Length body is present.
                if let Some(header_end) = find_subslice(&raw, b"\r\n\r\n") {
                    if let Some(cl) = content_length_of(&raw[..header_end]) {
                        if raw.len() >= header_end + 4 + cl {
                            break;
                        }
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                break;
            }
            Err(e) => return Err(format!("read response failed: {e}")),
        }
    }

    let Some(header_end) = find_subslice(&raw, b"\r\n\r\n") else {
        return Err("malformed HTTP response (missing header terminator)".to_owned());
    };
    let headers = String::from_utf8_lossy(&raw[..header_end]);
    let status: u16 = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_slice = &raw[header_end + 4..];
    if status != 200 {
        let preview: String = String::from_utf8_lossy(body_slice).chars().take(200).collect();
        return Err(format!("winova-drop returned HTTP {status}: {preview}"));
    }
    serde_json::from_slice::<Value>(body_slice)
        .map_err(|e| format!("invalid JSON from winova-drop: {e}"))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn content_length_of(headers: &[u8]) -> Option<usize> {
    let s = std::str::from_utf8(headers).ok()?;
    for line in s.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            return v.trim().parse::<usize>().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn disabled_phone_sync_returns_clear_guidance() {
        let (v, is_err) = share_with(false, 53317, Some("t"), &["C:\\a.pdf".to_owned()]);
        assert!(is_err);
        assert_eq!(v["ok"], false);
        assert_eq!(v["message"], DISABLED_GUIDANCE);
        assert!(v["message"].as_str().unwrap().contains("局域网闪传"));
    }

    #[test]
    fn real_loopback_http_post_wire_and_json_parse() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = conn.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                if let Some(h) = find_subslice(&req, b"\r\n\r\n") {
                    if let Some(cl) = content_length_of(&req[..h]) {
                        if req.len() >= h + 4 + cl {
                            break;
                        }
                    }
                }
            }
            let text = String::from_utf8_lossy(&req);
            assert!(text.starts_with("POST /api/local/share-batch HTTP/1.1\r\n"), "got: {text}");
            assert!(text.contains("\"title\":\"清单\""));
            let reply_body = r#"{"ok":true,"batchId":"0123456789ab","url":"http://192.168.1.2:53317/drop-batch?id=x&token=y","count":1,"files":[{"index":0,"name":"a.pdf","size":10}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply_body.len(),
                reply_body
            );
            conn.write_all(resp.as_bytes()).unwrap();
        });

        let (v, is_err) = share_with(true, port, Some("清单"), &["C:\\tmp\\a.pdf".to_owned()]);
        handle.join().expect("server thread");
        assert!(!is_err, "expected success, got {v}");
        assert_eq!(v["ok"], true);
        assert_eq!(v["count"], 1);
        assert_eq!(v["batchId"], "0123456789ab");
        assert_eq!(v["files"][0]["name"], "a.pdf");
    }

    #[test]
    fn unreachable_drop_port_returns_clean_error() {
        // Bind and immediately drop a port to get an unused ephemeral port.
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let (v, is_err) = share_with(true, port, None, &["C:\\x.pdf".to_owned()]);
        assert!(is_err);
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().contains("winova-drop"));
    }
}
