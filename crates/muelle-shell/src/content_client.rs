//! Client for `winova-content.exe` (`\\.\pipe\WinovaContent`) — local full-text
//! document content search. Best-effort: when content search is disabled (the
//! default) the pipe does not exist and every call returns immediately with
//! empty results.

use std::io::{self};
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::core::PCWSTR;

pub const PIPE_NAME: &str = r"\\.\pipe\WinovaContent";
const PIPE_TIMEOUT_MS: u32 = 120;

/// One content hit returned by `winova-content.exe`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContentHit {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub score: f64,
}

/// Snapshot of `winova-content.exe` state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentStatus {
    pub running: bool,
    pub indexed: u64,
    pub scanning: bool,
}

impl Default for ContentStatus {
    fn default() -> Self {
        Self {
            running: false,
            indexed: 0,
            scanning: false,
        }
    }
}

#[derive(Deserialize)]
struct SearchReply {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    hits: Vec<ContentHit>,
}

#[derive(Deserialize)]
struct StatusReply {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    indexed: u64,
    #[serde(default)]
    scanning: bool,
}

/// Searches indexed document bodies for `query`, at most `limit` hits.
#[must_use]
pub fn search(query: &str, limit: usize) -> Vec<ContentHit> {
    search_on(PIPE_NAME, query, limit).unwrap_or_default()
}

/// Queries `winova-content` status; `running: false` when the pipe is absent.
#[must_use]
pub fn status() -> ContentStatus {
    status_on(PIPE_NAME)
}

fn search_on(pipe_name: &str, query: &str, limit: usize) -> Option<Vec<ContentHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Some(Vec::new());
    }
    let req = serde_json::json!({ "op": "search", "query": query, "limit": limit }).to_string();
    let line = roundtrip(pipe_name, &req)?;
    let reply: SearchReply = serde_json::from_str(&line).ok()?;
    reply.ok.then_some(reply.hits)
}

fn status_on(pipe_name: &str) -> ContentStatus {
    let Some(line) = roundtrip(pipe_name, r#"{"op":"status"}"#) else {
        return ContentStatus::default();
    };
    let Ok(reply) = serde_json::from_str::<StatusReply>(&line) else {
        return ContentStatus::default();
    };
    if !reply.ok {
        return ContentStatus::default();
    }
    ContentStatus {
        running: true,
        indexed: reply.indexed,
        scanning: reply.scanning,
    }
}

fn roundtrip(pipe_name: &str, request_json: &str) -> Option<String> {
    let mut req = request_json.to_owned();
    while req.ends_with(['\n', '\r']) {
        req.pop();
    }
    req.push('\n');
    let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // Brief bounded wait so an idle/disabled content service costs < 120 ms.
        let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), PIPE_TIMEOUT_MS);
    }
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .ok()?;
    if raw.is_invalid() {
        return None;
    }
    // SAFETY: owned handle from CreateFileW, closed once on drop.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let h = HANDLE(handle.as_raw_handle());
    write_all(h, req.as_bytes()).ok()?;
    let bytes = read_line_bytes(h, 4 * 1024 * 1024)?;
    if bytes.is_empty() {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn write_all(h: HANDLE, mut bytes: &[u8]) -> io::Result<()> {
    use windows::Win32::Storage::FileSystem::{FlushFileBuffers, WriteFile};
    while !bytes.is_empty() {
        let mut written = 0u32;
        unsafe {
            WriteFile(h, Some(bytes), Some(&raw mut written), None)
                .map_err(|e| io::Error::other(e.to_string()))?;
        }
        if written == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe write returned 0"));
        }
        bytes = &bytes[written as usize..];
    }
    unsafe {
        let _ = FlushFileBuffers(h);
    }
    Ok(())
}

fn read_line_bytes(h: HANDLE, max: usize) -> Option<Vec<u8>> {
    use windows::Win32::Storage::FileSystem::ReadFile;
    let mut out = Vec::with_capacity(1024);
    let mut buf = [0u8; 2048];
    loop {
        let mut read = 0u32;
        unsafe {
            if ReadFile(h, Some(&mut buf), Some(&raw mut read), None).is_err() || read == 0 {
                break;
            }
        }
        out.extend_from_slice(&buf[..read as usize]);
        if out.contains(&b'\n') || out.len() > max {
            break;
        }
    }
    Some(out)
}

use std::os::windows::io::AsRawHandle;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_pipe_returns_empty_and_not_running() {
        let dead = r"\\.\pipe\WinovaContent_Test_DoesNotExist_9F2C7B";
        assert!(search_on(dead, "违约金", 12).is_none());
        assert_eq!(
            status_on(dead),
            ContentStatus {
                running: false,
                indexed: 0,
                scanning: false,
            }
        );
        assert!(search_on(dead, "   ", 5).is_some_and(|v| v.is_empty()));
    }

    #[test]
    fn reply_json_matches_contract() {
        let json = r#"{"ok":true,"hits":[{"path":"C:\\Users\\a\\a.docx","name":"a.docx","snippet":"…关于【合同违约金】的约定…","score":12.5}]}"#;
        let r: SearchReply = serde_json::from_str(json).expect("parse hits");
        assert!(r.ok);
        assert_eq!(r.hits.len(), 1);
        assert_eq!(r.hits[0].name, "a.docx");
        assert_eq!(r.hits[0].score, 12.5);

        let s: StatusReply = serde_json::from_str(r#"{"ok":true,"indexed":1420,"scanning":false}"#).expect("status");
        assert_eq!(s.indexed, 1420);
        assert!(!s.scanning);
    }
}
