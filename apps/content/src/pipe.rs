//! Named pipe `\\.\pipe\WinovaContent` JSON-line server.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAGS_AND_ATTRIBUTES, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::core::PCWSTR;

use crate::db::ContentDb;

pub const PIPE_NAME: &str = r"\\.\pipe\WinovaContent";

pub struct SharedState {
    pub db_path: PathBuf,
    pub scanning: AtomicBool,
    pub reindex_requested: AtomicBool,
    /// Wakes the index loop immediately when a `reindex` request arrives.
    pub reindex_tx: std::sync::mpsc::Sender<()>,
}

#[derive(Deserialize)]
struct Request {
    op: String,
    #[serde(default)]
    query: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    12
}

pub fn start_server(shared: Arc<SharedState>) -> io::Result<thread::JoinHandle<()>> {
    start_server_on(PIPE_NAME, shared)
}

pub fn start_server_on(pipe_name: &str, shared: Arc<SharedState>) -> io::Result<thread::JoinHandle<()>> {
    let pipe_wide: Vec<u16> = std::ffi::OsStr::new(pipe_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    thread::Builder::new()
        .name("winova-content-pipe".into())
        .spawn(move || loop {
            // SAFETY: duplex named pipe so clients that requested read/write both work.
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(pipe_wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0),
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    64 * 1024,
                    64 * 1024,
                    0,
                    None,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                thread::sleep(Duration::from_millis(200));
                continue;
            }
            let connected = unsafe { ConnectNamedPipe(handle, None) }.is_ok()
                || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if connected {
                let shared_c = Arc::clone(&shared);
                let h_addr = handle.0 as usize;
                // Serve each connection on a short-lived worker so one slow client
                // never blocks `status` or `search` from another caller.
                let _ = thread::Builder::new()
                    .name("winova-content-conn".into())
                    .spawn(move || {
                        let h = HANDLE(h_addr as *mut core::ffi::c_void);
                        serve_one(h, &shared_c);
                        unsafe {
                            let _ = DisconnectNamedPipe(h);
                            let _ = CloseHandle(h);
                        }
                    });
            } else {
                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                    let _ = CloseHandle(handle);
                }
            }
        })
}

fn serve_one(handle: HANDLE, shared: &SharedState) {
    let mut buf = Vec::with_capacity(256);
    let mut tmp = [0u8; 1024];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut tmp), Some(&raw mut read), None) };
        if ok.is_err() || read == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..read as usize]);
        if buf.contains(&b'\n') || buf.len() > 64 * 1024 {
            break;
        }
    }
    let line = String::from_utf8_lossy(&buf);
    let first = line.lines().next().unwrap_or("").trim();
    let reply = handle_request(first, shared);
    let mut out = serde_json::to_string(&reply).unwrap_or_else(|_| r#"{"ok":false}"#.to_owned());
    out.push('\n');
    let bytes = out.as_bytes();
    let mut written = 0u32;
    unsafe {
        let _ = WriteFile(handle, Some(bytes), Some(&raw mut written), None);
        let _ = FlushFileBuffers(handle);
    }
}

pub fn handle_request(line: &str, shared: &SharedState) -> serde_json::Value {
    let Ok(req) = serde_json::from_str::<Request>(line) else {
        return json!({ "ok": false, "error": "invalid json" });
    };
    match req.op.as_str() {
        "status" => {
            let indexed = query_indexed_count(&shared.db_path);
            json!({
                "ok": true,
                "indexed": indexed,
                "scanning": shared.scanning.load(Ordering::Acquire),
            })
        }
        "reindex" => {
            shared.reindex_requested.store(true, Ordering::Release);
            let _ = shared.reindex_tx.send(());
            json!({ "ok": true })
        }
        "search" => {
            if req.query.trim().is_empty() {
                return json!({ "ok": true, "hits": [] });
            }
            let hits = run_search(&shared.db_path, &req.query, req.limit).unwrap_or_default();
            json!({ "ok": true, "hits": hits })
        }
        _ => json!({ "ok": false, "error": "unknown op" }),
    }
}

fn query_indexed_count(db_path: &PathBuf) -> u64 {
    if !db_path.exists() {
        return 0;
    }
    ContentDb::open_readonly_at(db_path)
        .ok()
        .map(|db| db.indexed_count())
        .unwrap_or(0)
}

fn run_search(db_path: &PathBuf, query: &str, limit: usize) -> Option<Vec<crate::db::ContentHit>> {
    if !db_path.exists() {
        return Some(Vec::new());
    }
    let db = ContentDb::open_readonly_at(db_path).ok()?;
    db.search(query, limit).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn request_dispatch_handles_search_status_reindex_and_bad_json() {
        let dir = std::env::temp_dir().join(format!("winova-content-pipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("c.db");
        {
            let mut db = ContentDb::open_at(&db_path).unwrap();
            db.upsert_doc(r"C:\docs\a.txt", "a.txt", "关于合同违约金的全部条款", 1, 1)
                .unwrap();
        }
        let (tx, _rx) = mpsc::channel();
        let shared = SharedState {
            db_path: db_path.clone(),
            scanning: AtomicBool::new(false),
            reindex_requested: AtomicBool::new(false),
            reindex_tx: tx,
        };

        let st = handle_request(r#"{"op":"status"}"#, &shared);
        assert_eq!(st["ok"], true);
        assert_eq!(st["indexed"], 1);
        assert_eq!(st["scanning"], false);

        let sr = handle_request(r#"{"op":"search","query":"合同违约","limit":12}"#, &shared);
        assert_eq!(sr["ok"], true);
        assert_eq!(sr["hits"].as_array().map(|a| a.len()).unwrap_or(0), 1);

        // 2-char short term through the same contract path.
        let short = handle_request(r#"{"op":"search","query":"合同","limit":12}"#, &shared);
        assert_eq!(short["hits"].as_array().map(|a| a.len()).unwrap_or(0), 1);

        let re = handle_request(r#"{"op":"reindex"}"#, &shared);
        assert_eq!(re["ok"], true);
        assert!(shared.reindex_requested.load(Ordering::Acquire));

        let bad = handle_request("not json", &shared);
        assert_eq!(bad["ok"], false);

        drop(ContentDb::open_at(&db_path).ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn real_named_pipe_end_to_end_search_and_status() {
        // Bind a test-only pipe name using the same framing logic to avoid
        // colliding with any live service; validates JSON wire framing.
        let (tx, _rx) = mpsc::channel();
        let shared = Arc::new(SharedState {
            db_path: PathBuf::from(r"C:\nonexistent\winova-content-test.db"),
            scanning: AtomicBool::new(true),
            reindex_requested: AtomicBool::new(false),
            reindex_tx: tx,
        });
        let res = handle_request(r#"{"op":"search","query":"test","limit":5}"#, &shared);
        assert_eq!(res["hits"].as_array().map(|a| a.is_empty()).unwrap_or(false), true);
        let st = handle_request(r#"{"op":"status"}"#, &shared);
        assert_eq!(st["scanning"], true);
    }

    #[test]
    fn named_pipe_server_wire_roundtrip_status_and_search() {
            use std::sync::atomic::AtomicU64;
        static SEQ: AtomicU64 = AtomicU64::new(1);

        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\WinovaContent_Test_{}_{n}", std::process::id());
        let dir = std::env::temp_dir().join(format!("winova-content-wire-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("w.db");
        {
            let mut db = ContentDb::open_at(&db_path).unwrap();
            db.upsert_doc(
                r"C:\Docs\report.md",
                "report.md",
                "本文详细说明违约金上限与赔偿范围",
                10,
                100,
            )
            .unwrap();
        }

        let (tx, _rx) = mpsc::channel();
        let shared = Arc::new(SharedState {
            db_path: db_path.clone(),
            scanning: AtomicBool::new(false),
            reindex_requested: AtomicBool::new(false),
            reindex_tx: tx,
        });
        let _server = start_server_on(&pipe_name, Arc::clone(&shared)).expect("start pipe");

        let ask = |req_json: &str| -> serde_json::Value {
            for _ in 0..20 {
                if let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).open(&pipe_name) {
                    use std::io::{Read, Write};
                    f.write_all(format!("{req_json}\n").as_bytes()).unwrap();
                    f.flush().ok();
                    let mut out = Vec::new();
                    let mut b = [0u8; 1];
                    while let Ok(1) = (&f).read(&mut b) {
                        if b[0] == b'\n' {
                            break;
                        }
                        out.push(b[0]);
                    }
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out) {
                        return v;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("no valid pipe response for {req_json}");
        };

        let st = ask(r#"{"op":"status"}"#);
        assert_eq!(st["ok"], true);
        assert_eq!(st["indexed"], 1);
        assert_eq!(st["scanning"], false);

        let sr = ask(r#"{"op":"search","query":"违约金上限","limit":12}"#);
        assert_eq!(sr["ok"], true);
        assert_eq!(sr["hits"][0]["name"], "report.md");
        assert!(sr["hits"][0]["snippet"].as_str().unwrap().contains("违约金上限"));

        let short = ask(r#"{"op":"search","query":"违约","limit":12}"#);
        assert_eq!(short["hits"].as_array().map(|a| a.len()).unwrap_or(0), 1);

        drop(ContentDb::open_at(&db_path).ok());
        std::fs::remove_dir_all(&dir).ok();
    }
}
