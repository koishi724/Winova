//! Pure-AT Hands-Free Profile (`0x111F`) incoming call monitor and
//! Answer/Reject controller. Zero SCO audio channel is opened.

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::Context;
use winova_island_ipc::{CallState, IslandEvent};

use crate::pbap::ContactBook;
use crate::rfcomm::{RfcommStream, UUID_HFP_AG};

/// Lightweight diagnostic log (`%LOCALAPPDATA%\Winova\bt.log`, capped at 64 KB).
pub fn bt_log(msg: &str) {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return;
    };
    let dir = local.join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bt.log");
    let truncate = std::fs::metadata(&path)
        .map(|m| m.len() > 64 * 1024)
        .unwrap_or(false);
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .open(&path)
    {
        let _ = writeln!(f, "{msg}");
    }
}

/// Parsed state update emitted by [`HfpParser`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HfpUpdate {
    CallState { state: CallState, number: String },
}

/// Incremental, stateful AT line parser for HFP AG responses (`+CIND`, `+CIEV`,
/// `RING`, `+CLIP`).
#[derive(Default, Debug)]
pub struct HfpParser {
    call_idx: Option<u8>,
    callsetup_idx: Option<u8>,
    current_call: u8,
    current_setup: u8,
    last_number: String,
    in_ringing: bool,
    line_buf: String,
}

impl HfpParser {
    /// Creates a fresh parser with no cached indicator indices.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds an arbitrary chunk of bytes from the RFCOMM stream and returns any
    /// resulting call-state updates.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Vec<HfpUpdate> {
        let mut updates = Vec::new();
        for &b in bytes {
            if b == b'\r' || b == b'\n' {
                if !self.line_buf.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    self.handle_line(line.trim(), &mut updates);
                }
            } else if self.line_buf.len() < 1024 {
                self.line_buf.push(b as char);
            }
        }
        updates
    }

    fn handle_line(&mut self, line: &str, out: &mut Vec<HfpUpdate>) {
        if line.is_empty() {
            return;
        }
        if let Some(rest) = line.strip_prefix("+CIND:") {
            let trimmed = rest.trim();
            if trimmed.starts_with('(') {
                self.parse_cind_test(trimmed);
            } else {
                self.parse_cind_status(trimmed, out);
            }
        } else if let Some(rest) = line.strip_prefix("+CIEV:") {
            self.parse_ciev(rest.trim(), out);
        } else if line.eq_ignore_ascii_case("RING") {
            if !self.in_ringing {
                self.in_ringing = true;
                out.push(HfpUpdate::CallState {
                    state: CallState::Ringing,
                    number: self.last_number.clone(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("+CLIP:") {
            self.parse_clip(rest.trim(), out);
        }
    }

    fn parse_cind_test(&mut self, spec: &str) {
        // Format: ("service",(0,1)),("call",(0,1)),("callsetup",(0-3)),...
        let mut idx: u8 = 0;
        let mut rest = spec;
        while let Some(open) = rest.find("(\"") {
            idx = idx.saturating_add(1);
            let after_q = &rest[open + 2..];
            let Some(close_q) = after_q.find('"') else {
                break;
            };
            let name = &after_q[..close_q];
            if name.eq_ignore_ascii_case("call") {
                self.call_idx = Some(idx);
            } else if name.eq_ignore_ascii_case("callsetup") {
                self.callsetup_idx = Some(idx);
            }
            rest = &after_q[close_q + 1..];
        }
    }

    fn parse_cind_status(&mut self, values: &str, out: &mut Vec<HfpUpdate>) {
        let prev_call = self.current_call;
        let prev_setup = self.current_setup;
        for (i, part) in values.split(',').enumerate() {
            let idx = (i + 1) as u8;
            let Ok(val) = part.trim().parse::<u8>() else {
                continue;
            };
            if Some(idx) == self.call_idx {
                self.current_call = val;
            } else if Some(idx) == self.callsetup_idx {
                self.current_setup = val;
            }
        }
        // Only emit if status changed from idle to active/ringing on connect.
        if self.current_setup != prev_setup || self.current_call != prev_call {
            if self.current_setup == 1 && !self.in_ringing {
                self.in_ringing = true;
                out.push(HfpUpdate::CallState {
                    state: CallState::Ringing,
                    number: self.last_number.clone(),
                });
            } else if self.current_call == 1 {
                self.in_ringing = false;
                out.push(HfpUpdate::CallState {
                    state: CallState::Answered,
                    number: self.last_number.clone(),
                });
            }
        }
    }

    fn parse_ciev(&mut self, args: &str, out: &mut Vec<HfpUpdate>) {
        let Some((idx_s, val_s)) = args.split_once(',') else {
            return;
        };
        let (Ok(idx), Ok(val)) = (idx_s.trim().parse::<u8>(), val_s.trim().parse::<u8>()) else {
            return;
        };
        let prev_call = self.current_call;
        let prev_setup = self.current_setup;
        if Some(idx) == self.call_idx {
            self.current_call = val;
        } else if Some(idx) == self.callsetup_idx {
            self.current_setup = val;
        } else {
            return;
        }

        if self.current_call == 1 {
            self.in_ringing = false;
            self.current_setup = 0;
            if prev_call == 0 {
                out.push(HfpUpdate::CallState {
                    state: CallState::Answered,
                    number: self.last_number.clone(),
                });
            }
        } else if self.current_setup == 1 {
            if !self.in_ringing {
                self.in_ringing = true;
                out.push(HfpUpdate::CallState {
                    state: CallState::Ringing,
                    number: self.last_number.clone(),
                });
            }
        } else if self.current_call == 0
            && self.current_setup == 0
            && (prev_call != 0 || prev_setup != 0 || self.in_ringing)
        {
            let num = std::mem::take(&mut self.last_number);
            self.in_ringing = false;
            out.push(HfpUpdate::CallState {
                state: CallState::Ended,
                number: num,
            });
        }
    }

    fn parse_clip(&mut self, args: &str, out: &mut Vec<HfpUpdate>) {
        // Format: "13800138000",129
        let Some(first_q) = args.find('"') else {
            return;
        };
        let rest = &args[first_q + 1..];
        let Some(second_q) = rest.find('"') else {
            return;
        };
        let num = rest[..second_q].trim();
        if !num.is_empty() {
            self.last_number = num.to_owned();
            if self.in_ringing {
                out.push(HfpUpdate::CallState {
                    state: CallState::Ringing,
                    number: self.last_number.clone(),
                });
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HfpCmd {
    Answer,
    Reject,
}

/// Thread-safe control handle allowing the IPC listener thread to queue `ATA`
/// or `AT+CHUP` onto the active HFP session thread (avoids concurrent Winsock
/// `AF_BTH` `send` + `recv` races on Bluetooth RFCOMM drivers).
#[derive(Clone, Default)]
pub struct HfpController {
    tx: Arc<Mutex<Option<mpsc::Sender<HfpCmd>>>>,
}

impl HfpController {
    /// Creates an unbound controller.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues `ATA\r` to answer the active incoming call.
    pub fn answer(&self) -> bool {
        let ok = self
            .tx
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|tx| tx.send(HfpCmd::Answer).is_ok());
        bt_log(&format!("hfp: controller.answer() queued={ok}"));
        ok
    }

    /// Queues `AT+CHUP\r` (with `AT+CHLD=0\r` fallback) to reject/hang up.
    pub fn reject(&self) -> bool {
        let ok = self
            .tx
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|tx| tx.send(HfpCmd::Reject).is_ok());
        bt_log(&format!("hfp: controller.reject() queued={ok}"));
        ok
    }

    fn set_sender(&self, sender: Option<mpsc::Sender<HfpCmd>>) {
        if let Ok(mut guard) = self.tx.lock() {
            *guard = sender;
        }
    }
}

/// Sends one AT command and reads until `OK` or `ERROR` (or timeout), feeding
/// any unsolicited/indicator lines into `parser`.
fn send_at_wait_ok(
    stream: &RfcommStream,
    cmd: &[u8],
    parser: &mut HfpParser,
    contacts: &Arc<RwLock<ContactBook>>,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync>,
    stop: &AtomicBool,
    timeout: Duration,
) -> std::io::Result<bool> {
    let cmd_str = String::from_utf8_lossy(cmd).trim().to_owned();
    stream.write_all(cmd)?;
    let deadline = Instant::now() + timeout;
    let mut acc = String::new();
    let mut buf = [0u8; 512];

    while Instant::now() < deadline && !stop.load(Ordering::Acquire) {
        match stream.read_chunk(&mut buf) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "HFP RFCOMM closed during AT response",
                ));
            }
            Ok(n) => {
                let text = String::from_utf8_lossy(&buf[..n]);
                acc.push_str(&text);
                let updates = parser.feed_bytes(&buf[..n]);
                emit_updates(updates, contacts, on_event);
                if acc.lines().any(|l| l.trim() == "OK") {
                    bt_log(&format!("hfp: {cmd_str} -> OK ({})", acc.replace('\r', " ").replace('\n', " ").trim()));
                    return Ok(true);
                }
                if acc.lines().any(|l| l.trim() == "ERROR" || l.trim().starts_with("+CME ERROR")) {
                    bt_log(&format!("hfp: {cmd_str} -> ERROR ({})", acc.replace('\r', " ").replace('\n', " ").trim()));
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
    }
    bt_log(&format!("hfp: {cmd_str} -> TIMEOUT (partial={})", acc.replace('\r', " ").replace('\n', " ").trim()));
    Ok(false)
}

/// Connects to HFP-AG (`0x111F`), performs the full HFP 1.7 AT SLC handshake
/// (`AT+BRSF`, `AT+CIND=?`, `AT+CIND?`, `AT+CMER`, `AT+CHLD=?`, `AT+CLIP=1`),
/// and emits [`IslandEvent::IncomingCall`] updates while servicing queued
/// Answer/Reject commands on the same thread. Zero SCO audio channel is opened.
pub fn run_hfp_session(
    bt_addr: u64,
    contacts: Arc<RwLock<ContactBook>>,
    controller: HfpController,
    stop: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(IslandEvent) + Send + Sync>,
) -> anyhow::Result<()> {
    // 180ms read timeout keeps Answer/Reject dispatch crisp (<=180ms) while
    // running single-threaded over the RFCOMM socket (zero Winsock concurrency issues).
    let stream = RfcommStream::connect(bt_addr, UUID_HFP_AG, 180)
        .context("failed to connect to HFP AG")?;
    bt_log(&format!("hfp: connected RFCOMM 0x111F to {bt_addr:012X}"));

    let (cmd_tx, cmd_rx) = mpsc::channel::<HfpCmd>();
    controller.set_sender(Some(cmd_tx));

    let mut parser = HfpParser::new();

    // Spec-compliant HFP 1.7 Service Level Connection (SLC) handshake:
    // BRSF=102 (bit1 3-way CHLD | bit2 CLI | bit5 Enhanced Call Status | bit6 Enhanced Call Control).
    // Sending `AT+CHLD=?` after `AT+CMER` is required by Android/EMUI AGs before
    // they transition the link into SLC_CONNECTED and accept `AT+CHUP` / `ATA`!
    let init_cmds: &[&[u8]] = &[
        b"AT+BRSF=102\r",
        b"AT+CIND=?\r",
        b"AT+CIND?\r",
        b"AT+CMER=3,0,0,1\r",
        b"AT+CHLD=?\r",
        b"AT+CLIP=1\r",
    ];
    for cmd in init_cmds {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Err(err) = send_at_wait_ok(
            &stream,
            cmd,
            &mut parser,
            &contacts,
            &on_event,
            &stop,
            Duration::from_millis(1500),
        ) {
            bt_log(&format!("hfp: handshake aborted: {err}"));
            controller.set_sender(None);
            return Ok(());
        }
    }
    bt_log(&format!(
        "hfp: SLC ready (call_idx={:?}, callsetup_idx={:?})",
        parser.call_idx, parser.callsetup_idx
    ));

    let mut buf = [0u8; 512];
    while !stop.load(Ordering::Acquire) {
        // 1. Drain any pending Answer / Reject commands from Dynamic Island first.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HfpCmd::Answer => {
                    let _ = send_at_wait_ok(
                        &stream,
                        b"ATA\r",
                        &mut parser,
                        &contacts,
                        &on_event,
                        &stop,
                        Duration::from_millis(1500),
                    );
                }
                HfpCmd::Reject => {
                    let ok = send_at_wait_ok(
                        &stream,
                        b"AT+CHUP\r",
                        &mut parser,
                        &contacts,
                        &on_event,
                        &stop,
                        Duration::from_millis(1500),
                    )
                    .unwrap_or(false);
                    if !ok {
                        // Some Android/EMUI AGs require `AT+CHLD=0` for incoming/waiting reject.
                        let _ = send_at_wait_ok(
                            &stream,
                            b"AT+CHLD=0\r",
                            &mut parser,
                            &contacts,
                            &on_event,
                            &stop,
                            Duration::from_millis(1500),
                        );
                    }
                }
            }
        }

        // 2. Read incoming unsolicited AG indications (+CIEV, RING, +CLIP).
        match stream.read_chunk(&mut buf) {
            Ok(0) => {
                bt_log("hfp: peer closed RFCOMM stream");
                break;
            }
            Ok(n) => {
                let raw = String::from_utf8_lossy(&buf[..n]);
                bt_log(&format!("hfp: rx {}", raw.replace('\r', " ").replace('\n', " ").trim()));
                let updates = parser.feed_bytes(&buf[..n]);
                emit_updates(updates, &contacts, &on_event);
            }
            Err(e) if e.kind() == ErrorKind::TimedOut => {}
            Err(e) => {
                bt_log(&format!("hfp: read error: {e}"));
                break;
            }
        }
    }

    controller.set_sender(None);
    stream.close();
    Ok(())
}

fn emit_updates(
    updates: Vec<HfpUpdate>,
    contacts: &Arc<RwLock<ContactBook>>,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync>,
) {
    for update in updates {
        let HfpUpdate::CallState { state, number } = update;
        let caller = if number.is_empty() {
            "来电提醒".to_owned()
        } else {
            contacts
                .read()
                .ok()
                .and_then(|book| book.lookup(&number))
                .unwrap_or_else(|| number.clone())
        };
        on_event(IslandEvent::IncomingCall {
            caller,
            number,
            state,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dynamic_cind_indices_and_ringing_clip_answer_end() {
        let mut p = HfpParser::new();
        let u0 = p.feed_bytes(
            b"\r\n+CIND: (\"service\",(0,1)),(\"battchg\",(0-5)),(\"call\",(0,1)),(\"callsetup\",(0-3))\r\n",
        );
        assert!(u0.is_empty());
        assert_eq!(p.call_idx, Some(3));
        assert_eq!(p.callsetup_idx, Some(4));

        // Initial idle status
        let u_init = p.feed_bytes(b"\r\n+CIND: 1,4,0,0\r\n");
        assert!(u_init.is_empty());

        // Incoming call setup
        let u1 = p.feed_bytes(b"\r\n+CIEV: 4,1\r\n");
        assert_eq!(
            u1,
            vec![HfpUpdate::CallState {
                state: CallState::Ringing,
                number: String::new(),
            }]
        );

        // Caller ID arrives
        let u2 = p.feed_bytes(b"\r\n+CLIP: \"13800138000\",129\r\n");
        assert_eq!(
            u2,
            vec![HfpUpdate::CallState {
                state: CallState::Ringing,
                number: "13800138000".to_owned(),
            }]
        );

        // Call answered
        let u3 = p.feed_bytes(b"\r\n+CIEV: 3,1\r\n");
        assert_eq!(
            u3,
            vec![HfpUpdate::CallState {
                state: CallState::Answered,
                number: "13800138000".to_owned(),
            }]
        );

        // Call ended
        let u4 = p.feed_bytes(b"\r\n+CIEV: 3,0\r\n+CIEV: 4,0\r\n");
        assert_eq!(
            u4,
            vec![HfpUpdate::CallState {
                state: CallState::Ended,
                number: "13800138000".to_owned(),
            }]
        );
    }

    #[test]
    fn handles_fragmented_at_lines() {
        let mut p = HfpParser::new();
        assert!(p.feed_bytes(b"+CIND: (\"call\",(0,1)),").is_empty());
        assert!(p.feed_bytes(b"(\"callsetup\",(0-3))\r\n").is_empty());
        assert!(p.feed_bytes(b"+CI").is_empty());
        let out = p.feed_bytes(b"EV: 2,1\r\n");
        assert_eq!(
            out,
            vec![HfpUpdate::CallState {
                state: CallState::Ringing,
                number: String::new(),
            }]
        );
    }

    #[test]
    fn clip_updates_caller_number_while_ringing() {
        let mut p = HfpParser::new();
        let _ = p.feed_bytes(b"RING\r\n");
        let updates = p.feed_bytes(b"+CLIP: \"+8613900001111\",145\r\n");
        assert_eq!(
            updates,
            vec![HfpUpdate::CallState {
                state: CallState::Ringing,
                number: "+8613900001111".to_owned(),
            }]
        );
    }

    #[test]
    fn ring_alone_triggers_ringing_without_ciev() {
        let mut p = HfpParser::new();
        let first = p.feed_bytes(b"\r\nRING\r\n");
        assert_eq!(
            first,
            vec![HfpUpdate::CallState {
                state: CallState::Ringing,
                number: String::new(),
            }]
        );
        // Duplicate RING is deduped while already ringing.
        let second = p.feed_bytes(b"\r\nRING\r\n");
        assert!(second.is_empty());
    }
}
