//! Framed UTF-8 JSON IPC protocol over Named Pipe (`docs/extensions.md` §6).
//!
//! Wire format: `u32` little-endian byte length followed by UTF-8 JSON bytes.
//! Maximum frame size: 1 MiB.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::manifest::Manifest;

pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScreenSize {
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceInitInfo {
    pub id: String,
    pub shm_name: String,
    pub w: u32,
    pub h: u32,
    pub pixel_w: u32,
    pub pixel_h: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum HostMessage {
    Init {
        abi: u32,
        manifest: Manifest,
        data_dir: String,
        screen: ScreenSize,
        dpi: f32,
        theme: String,
        accent: String,
        surfaces: Vec<SurfaceInitInfo>,
    },
    Resize {
        surface: String,
        w: u32,
        h: u32,
        pixel_w: u32,
        pixel_h: u32,
        dpi: f32,
    },
    Tick {
        now_ms: u64,
    },
    Input {
        surface: String,
        x: f32,
        y: f32,
        button: String,
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        delta_y: Option<f32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        files: Option<Vec<String>>,
    },
    Command {
        name: String,
        args: String,
    },
    Hotkey {
        id: String,
    },
    Event {
        topic: String,
        data: Value,
    },
    Suspend {},
    Resume {},
    Shutdown {},
    Response {
        id: u64,
        ok: bool,
        result: Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadySurface {
    pub id: String,
    pub w: u32,
    pub h: u32,
    #[serde(default)]
    pub interval_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum ExtMessage {
    Ready {
        #[serde(default)]
        surfaces: Vec<ReadySurface>,
    },
    Frame {
        surface: String,
        seq: u64,
    },
    Pong {
        #[serde(default)]
        now_ms: u64,
    },
    Log {
        #[serde(default = "default_level")]
        level: String,
        msg: String,
    },
    Error {
        #[serde(default)]
        code: String,
        msg: String,
    },
    Request {
        id: u64,
        #[serde(rename = "req", alias = "action", alias = "target", alias = "rpc")]
        req_method: String,
        #[serde(default)]
        params: Value,
    },
    CommandResult {
        ok: bool,
        #[serde(default)]
        message: String,
    },
}

fn default_level() -> String {
    "info".to_owned()
}

pub fn write_frame<W: Write>(writer: &mut W, msg: &impl Serialize) -> io::Result<()> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame exceeds 1 MiB limit ({} bytes)", payload.len()),
        ));
    }
    let len = (payload.len() as u32).to_le_bytes();
    writer.write_all(&len)?;
    writer.write_all(&payload)?;
    writer.flush()
}

pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<ExtMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length {len}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{ExtMessage, HostMessage, read_frame, write_frame};

    #[test]
    fn roundtrips_length_prefixed_frames_and_broker_requests() {
        let mut buf = Vec::new();
        let msg = ExtMessage::Request {
            id: 7,
            req_method: "island.push".to_owned(),
            params: serde_json::json!({"title": "Hello"}),
        };
        write_frame(&mut buf, &msg).expect("write");
        let parsed = read_frame(&mut Cursor::new(&buf)).expect("read");
        match parsed {
            ExtMessage::Request { id, req_method, .. } => {
                assert_eq!(id, 7);
                assert_eq!(req_method, "island.push");
            }
            other => panic!("unexpected: {other:?}"),
        }

        let mut host_buf = Vec::new();
        write_frame(
            &mut host_buf,
            &HostMessage::Event {
                topic: "clipboard.changed".to_owned(),
                data: serde_json::json!({"text": "abc"}),
            },
        )
        .expect("host write");
        assert!(host_buf.len() > 4);
    }
}
