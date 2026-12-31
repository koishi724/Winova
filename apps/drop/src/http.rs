//! Minimal synchronous HTTP/1.1 server primitives over `std::net` — zero async
//! runtime, zero full-body buffering for file transfers.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Maximum size of request header block (`\r\n\r\n` inclusive).
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
/// Streaming buffer size used for file uploads and downloads (32 KB).
pub const STREAM_BUF_SIZE: usize = 32 * 1024;

#[derive(Debug)]
pub enum ResponseBody {
    Bytes(Vec<u8>),
    /// Path to stream from disk and exact byte length.
    File(PathBuf, u64),
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub extra_headers: Vec<(String, String)>,
    pub body: ResponseBody,
}

impl HttpResponse {
    pub fn new(status: u16, content_type: &str, bytes: Vec<u8>) -> Self {
        Self {
            status,
            content_type: content_type.to_owned(),
            extra_headers: Vec::new(),
            body: ResponseBody::Bytes(bytes),
        }
    }

    pub fn json(status: u16, value: &Value) -> Self {
        Self::json_bytes(status, serde_json::to_vec(value).unwrap_or_default())
    }

    fn json_bytes(status: u16, bytes: Vec<u8>) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8".to_owned(),
            extra_headers: Vec::new(),
            body: ResponseBody::Bytes(bytes),
        }
    }

    pub fn ok_json(value: &Value) -> Self {
        Self::json(200, value)
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self::new(status, "text/plain; charset=utf-8", body.as_bytes().to_vec())
    }

    pub fn html(status: u16, body: String) -> Self {
        Self::new(status, "text/html; charset=utf-8", body.into_bytes())
    }

    pub fn svg(svg: String) -> Self {
        Self::new(200, "image/svg+xml; charset=utf-8", svg.into_bytes())
    }

    pub fn file(path: &Path, content_type: &str) -> io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "not a regular file"));
        }
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".to_owned());
        let disposition = content_disposition(&name);
        Ok(Self {
            status: 200,
            content_type: content_type.to_owned(),
            extra_headers: vec![
                ("Content-Disposition".to_owned(), disposition),
                ("Accept-Ranges".to_owned(), "bytes".to_owned()),
            ],
            body: ResponseBody::File(path.to_owned(), meta.len()),
        })
    }

    pub fn status_text(&self) -> &'static str {
        status_reason(self.status)
    }

    pub fn content_len(&self) -> u64 {
        match &self.body {
            ResponseBody::Bytes(b) => b.len() as u64,
            ResponseBody::File(_, len) => *len,
        }
    }
}

pub fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

/// RFC 5987 / RFC 6266 attachment disposition with ASCII fallback + UTF-8 name.
pub fn content_disposition(file_name: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .replace('"', "_");
    let mut encoded = String::new();
    for b in file_name.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-' | b'~') {
            encoded.push(*b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

pub fn write_response<W: Write>(out: &mut W, resp: HttpResponse) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n",
        resp.status,
        resp.status_text(),
        resp.content_type,
        resp.content_len()
    );
    for (k, v) in &resp.extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    out.write_all(head.as_bytes())?;
    match resp.body {
        ResponseBody::Bytes(bytes) => out.write_all(&bytes)?,
        ResponseBody::File(path, _len) => {
            let mut file = File::open(&path)?;
            let mut buf = [0u8; STREAM_BUF_SIZE];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
            }
        }
    }
    out.flush()
}

/// Streaming request-body reader: fixed memory regardless of upload size.
pub struct BodyReader<'a, R: Read> {
    inner: &'a mut R,
    mode: BodyMode,
}

enum BodyMode {
    Length(u64),
    Chunked { remaining: u64, done: bool },
    Empty,
}

impl<'a, R: Read> BodyReader<'a, R> {
    fn new(inner: &'a mut R, content_length: Option<u64>, chunked: bool) -> Self {
        let mode = if chunked {
            BodyMode::Chunked {
                remaining: 0,
                done: false,
            }
        } else if let Some(len) = content_length {
            if len == 0 {
                BodyMode::Empty
            } else {
                BodyMode::Length(len)
            }
        } else {
            BodyMode::Empty
        };
        Self { inner, mode }
    }

    pub fn expected_length(&self) -> Option<u64> {
        match self.mode {
            BodyMode::Length(rem) => Some(rem),
            _ => None,
        }
    }

    /// Reads up to `buf.len()` body bytes; `Ok(0)` means end of body.
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        match &mut self.mode {
            BodyMode::Empty => Ok(0),
            BodyMode::Length(rem) => {
                if *rem == 0 {
                    return Ok(0);
                }
                let want = (*rem).min(buf.len() as u64) as usize;
                let n = self.inner.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "body ended before Content-Length",
                    ));
                }
                *rem -= n as u64;
                Ok(n)
            }
            BodyMode::Chunked { remaining, done } => {
                if *done {
                    return Ok(0);
                }
                if *remaining == 0 {
                    let mut raw = Vec::with_capacity(32);
                    let line = loop {
                        raw.clear();
                        read_crlf_raw(&mut self.inner, &mut raw)?;
                        if raw.is_empty() {
                            *done = true;
                            return Ok(0);
                        }
                        let text = String::from_utf8_lossy(&raw).trim().to_owned();
                        if !text.is_empty() {
                            break text;
                        }
                    };
                    let hex = line.split(';').next().unwrap_or("").trim();
                    let size = u64::from_str_radix(hex, 16)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
                    if size == 0 {
                        for _ in 0..32 {
                            raw.clear();
                            read_crlf_raw(&mut self.inner, &mut raw)?;
                            let s = String::from_utf8_lossy(&raw);
                            if s.trim().is_empty() || raw.is_empty() {
                                break;
                            }
                        }
                        *done = true;
                        return Ok(0);
                    }
                    *remaining = size;
                }
                let want = (*remaining).min(buf.len() as u64) as usize;
                let n = self.inner.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof in chunk"));
                }
                *remaining -= n as u64;
                if *remaining == 0 {
                    let mut crlf = [0u8; 2];
                    self.inner.read_exact(&mut crlf)?;
                }
                Ok(n)
            }
        }
    }

    /// Reads an in-memory body up to `max` bytes. Returns `Ok(None)` when the
    /// limit is exceeded (caller should respond `413`).
    pub fn read_all(&mut self, max: usize) -> io::Result<Option<Vec<u8>>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = self.read_chunk(&mut buf)?;
            if n == 0 {
                return Ok(Some(out));
            }
            if out.len().saturating_add(n) > max {
                return Ok(None);
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
}

pub struct Request<'a, R: Read> {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub content_type: String,
    pub remote: SocketAddr,
    pub body: BodyReader<'a, R>,
}

impl<R: Read> Request<'_, R> {
    pub fn query_param(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn is_loopback(&self) -> bool {
        self.remote.ip().is_loopback()
    }

    /// Validates `?token=` / `X-Winova-Token` / `Authorization: Bearer` against
    /// a non-empty expected secret using constant-time byte comparison.
    pub fn token_valid(&self, expected: &str) -> bool {
        if expected.is_empty() {
            return false;
        }
        let candidates: Vec<&str> = [
            self.query_param("token"),
            self.header("x-winova-token"),
            self.header("authorization").and_then(|v| {
                let trimmed = v.trim();
                if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
                    Some(trimmed[7..].trim())
                } else {
                    None
                }
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        candidates
            .iter()
            .any(|c| constant_time_eq(c.as_bytes(), expected.as_bytes()))
    }

    pub fn body_bytes(&mut self, max: usize) -> io::Result<Option<Vec<u8>>> {
        self.body.read_all(max)
    }

}

/// Closure helper so unit tests can run `Request` over an in-memory slice with
/// a stack-allocated reader (no self-referential struct needed).
#[cfg(test)]
pub fn with_test_request<T>(
    method: &str,
    target: &str,
    headers: Vec<(String, String)>,
    remote: SocketAddr,
    bytes: &[u8],
    f: impl FnOnce(&mut Request<'_, std::io::Cursor<&[u8]>>) -> T,
) -> T {
    let (path, query) = split_target(target);
    let content_type = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<u64>().ok())
        .or(Some(bytes.len() as u64));
    let mut cursor = std::io::Cursor::new(bytes);
    let body = BodyReader::new(&mut cursor, content_length, false);
    let mut req = Request {
        method: method.to_uppercase(),
        path,
        query,
        headers,
        content_type,
        remote,
        body,
    };
    f(&mut req)
}

fn read_crlf_raw<R: Read>(inner: &mut R, out: &mut Vec<u8>) -> io::Result<()> {
    let mut b = [0u8; 1];
    for _ in 0..128 {
        match inner.read(&mut b) {
            Ok(0) => break,
            Ok(_) => {
                out.push(b[0]);
                if b[0] == b'\n' {
                    break;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max = a.len().max(b.len());
    let mut diff: u8 = (a.len() ^ b.len()) as u8;
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// A parsed HTTP request header block with its stream buffered and ready for
/// body streaming. Response bytes are written via `respond()`.
pub struct Incoming {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub content_type: String,
    pub remote: SocketAddr,
    pub content_length: Option<u64>,
    pub chunked: bool,
    pub expect_continue: bool,
    pub reader: BufReader<TcpStream>,
}

impl Incoming {
    pub fn respond(&mut self, resp: HttpResponse) -> io::Result<()> {
        write_response(self.reader.get_mut(), resp)
    }

    /// Borrows the connection stream for the duration of one handler call.
    pub fn with_request<T>(
        &mut self,
        f: impl FnOnce(&mut Request<'_, BufReader<TcpStream>>) -> T,
    ) -> T {
        let mut req = Request {
            method: self.method.clone(),
            path: self.path.clone(),
            query: self.query.clone(),
            headers: self.headers.clone(),
            content_type: self.content_type.clone(),
            remote: self.remote,
            body: BodyReader::new(&mut self.reader, self.content_length, self.chunked),
        };
        f(&mut req)
    }
}

pub fn read_tcp_request(stream: TcpStream, remote: SocketAddr) -> io::Result<Option<Incoming>> {
    let mut reader = BufReader::with_capacity(16 * 1024, stream);
    let mut request_line = String::new();
    let bytes = read_line_limited(&mut reader, &mut request_line, 16 * 1024)?;
    if bytes == 0 || request_line.trim().is_empty() {
        return Ok(None);
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_uppercase();
    let target = parts.next().unwrap_or("").to_owned();
    if method.is_empty() || target.is_empty() {
        return Ok(None);
    }

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut total = request_line.len();
    loop {
        let mut line = String::new();
        let n = read_line_limited(&mut reader, &mut line, MAX_HEADER_BYTES)?;
        if n == 0 {
            break;
        }
        total += n;
        if total > MAX_HEADER_BYTES {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
    }

    let content_length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<u64>().ok());
    let chunked = headers
        .iter()
        .find(|(k, _)| k == "transfer-encoding")
        .is_some_and(|(_, v)| v.to_ascii_lowercase().contains("chunked"));
    let expect_continue = headers
        .iter()
        .find(|(k, _)| k == "expect")
        .is_some_and(|(_, v)| v.eq_ignore_ascii_case("100-continue"));

    let (path, query) = split_target(&target);
    let content_type = headers
        .iter()
        .find(|(k, _)| k == "content-type")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();

    Ok(Some(Incoming {
        method,
        path,
        query,
        headers,
        content_type,
        remote,
        content_length,
        chunked,
        expect_continue,
        reader,
    }))
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    out: &mut String,
    max: usize,
) -> io::Result<usize> {
    let mut byte = [0u8; 1];
    let mut raw = Vec::with_capacity(64);
    out.clear();
    loop {
        let n = reader.read(&mut byte)?;
        if n == 0 {
            break;
        }
        raw.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
        if raw.len() > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
    }
    out.push_str(&String::from_utf8_lossy(&raw));
    Ok(raw.len())
}

pub fn split_target(target: &str) -> (String, Vec<(String, String)>) {
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let path = percent_decode(raw_path);
    let mut query = Vec::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.push((form_decode(k), form_decode(v)));
    }
    (path, query)
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn form_decode(input: &str) -> String {
    percent_decode(&input.replace('+', " "))
}

pub fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Strips path separators, `..` traversal, Windows-forbidden characters and
/// control characters from an untrusted upload filename.
#[must_use]
pub fn safe_file_name(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let last = normalized.rsplit('/').next().unwrap_or("");
    let mut cleaned = String::with_capacity(last.len());
    for c in last.chars() {
        if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            cleaned.push('_');
        } else {
            cleaned.push(c);
        }
    }
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).trim().to_owned();
    let safe = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file".to_owned()
    } else {
        trimmed
    };
    let stem_upper = safe.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(
        stem_upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4"
            | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3"
            | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    let safe = if reserved { format!("_{safe}") } else { safe };
    if safe.chars().count() <= 180 {
        return safe;
    }
    let ext = safe
        .rsplit_once('.')
        .map(|(_, e)| format!(".{e}"))
        .filter(|e| e.chars().count() <= 16)
        .unwrap_or_default();
    let stem_keep = 180usize.saturating_sub(ext.chars().count()).max(1);
    let stem: String = safe.chars().take(stem_keep).collect();
    format!("{stem}{ext}")
}

/// Returns `dir/name` or `dir/name (1)` etc. that currently does not exist on disk.
pub fn non_colliding_path(dir: &Path, file_name: &str) -> PathBuf {
    let safe = safe_file_name(file_name);
    let candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match safe.rfind('.') {
        Some(idx) if idx > 0 => (&safe[..idx], &safe[idx..]),
        _ => (safe.as_str(), ""),
    };
    for n in 1..=9999u32 {
        let p = dir.join(format!("{stem} ({n}){ext}"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{stem}_{}_{ext}", random_hex(4)))
}

/// Cryptographically-random hex string using the Windows CNG RNG via `BCryptGenRandom`
/// with a time/ASLR PRNG fallback.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if fill_random(&mut buf).is_err() {
        fill_fallback_random(&mut buf);
    }
    let mut s = String::with_capacity(bytes * 2);
    for b in buf {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn fill_random(buf: &mut [u8]) -> io::Result<()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_alg: *mut core::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let mut offset = 0usize;
    while offset < buf.len() {
        let chunk = (buf.len() - offset).min(u32::MAX as usize) as u32;
        // SAFETY: `buf[offset..]` is valid writable storage of `chunk` bytes and
        // flags=2 uses system-preferred RNG without an algorithm handle.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr().add(offset),
                chunk,
                0x0000_0002,
            )
        };
        if status != 0 {
            return Err(io::Error::other(format!("BCryptGenRandom status {status}")));
        }
        offset += chunk as usize;
    }
    Ok(())
}

fn fill_fallback_random(buf: &mut [u8]) {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut state = nanos
        ^ (u64::from(std::process::id()) << 32)
        ^ (COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9E37_79B9))
        ^ (buf.as_ptr() as usize as u64).rotate_left(17);
    for byte in buf.iter_mut() {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        *byte = (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
    }
}

pub fn parse_json_bytes(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice(bytes).ok()
}

pub fn error_json(status: u16, message: &str) -> HttpResponse {
    HttpResponse::json(status, &json!({ "ok": false, "error": message }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn safe_file_name_strips_traversal_and_separators() {
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_file_name("..\\..\\secret.txt"), "secret.txt");
        assert_eq!(safe_file_name("C:\\Users\\x\\合同.pdf"), "合同.pdf");
        assert_eq!(safe_file_name(".."), "file");
        assert_eq!(safe_file_name("."), "file");
        assert_eq!(safe_file_name(""), "file");
        assert_eq!(safe_file_name("a/b/c.png"), "c.png");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("bad<>name?.txt"), "bad__name_.txt");
    }

    #[test]
    fn non_colliding_path_appends_counter() {
        let dir = std::env::temp_dir().join(format!("winova-drop-nc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let first = dir.join("a.txt");
        std::fs::write(&first, b"x").unwrap();
        let second = non_colliding_path(&dir, "a.txt");
        assert_ne!(first, second);
        assert_eq!(second.file_name().unwrap().to_str().unwrap(), "a (1).txt");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn body_reader_streams_content_length_and_chunked() {
        let mut cursor = Cursor::new(b"hello world".to_vec());
        let mut br = BodyReader::new(&mut cursor, Some(11), false);
        let all = br.read_all(100).unwrap().unwrap();
        assert_eq!(all, b"hello world");

        let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_vec();
        let mut c2 = Cursor::new(chunked);
        let mut br2 = BodyReader::new(&mut c2, None, true);
        let mut out = Vec::new();
        let mut buf = [0u8; 4];
        loop {
            let n = br2.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        assert_eq!(out, b"hello world");
        let mut c3 = Cursor::new(b"1234567890".to_vec());
        let mut br3 = BodyReader::new(&mut c3, Some(10), false);
        assert!(br3.read_all(4).unwrap().is_none());
    }

    #[test]
    fn query_and_form_decoding_handles_utf8_and_plus() {
        let (path, q) = split_target("/drop?token=TEST1234&name=%E5%8F%91%E7%A5%A8+1.pdf");
        assert_eq!(path, "/drop");
        assert_eq!(q[1].1, "发票 1.pdf");
    }

    #[test]
    fn bcrypt_random_generates_unique_tokens() {
        let a = random_hex(16);
        let b = random_hex(16);
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
    }
}
