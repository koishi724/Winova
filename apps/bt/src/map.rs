//! MAP MAS (`0x1132`) + MNS (`0x1133`) real-time SMS notification & OTP extractor.
//!
//! Advertises an MNS (`0x1133`) SDP record via WinRT `RfcommServiceProvider` so
//! the paired Android phone connects back and pushes `MAP-Event-Report` XML
//! over OBEX `PUT`. When `NewMessage` arrives, the MAS loop fetches the
//! `bMessage` over the already-open Winsock `AF_BTH` MAS connection, resolves
//! the sender via [`ContactBook`], and extracts any OTP using `winova-sms-otp`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Context, bail};
use windows::Devices::Bluetooth::Rfcomm::{
    RfcommServiceId, RfcommServiceProvider,
};
use windows::Foundation::TypedEventHandler;
use windows::Networking::Sockets::{
    SocketProtectionLevel, StreamSocket, StreamSocketListener,
    StreamSocketListenerConnectionReceivedEventArgs,
};
use windows::Storage::Streams::{DataReader, DataWriter, InputStreamOptions};
use windows::core::Ref;
use winova_island_ipc::{IslandEvent, ToastKind};

use crate::obex::{
    OP_CONNECT, OP_DISCONNECT, OP_PUT_FINAL, ObexClient, ObexHeader, RSP_OK, build_app_params,
    build_connect_response, build_simple_response, parse_response_packet,
};
use crate::pbap::ContactBook;
use crate::rfcomm::{RfcommStream, UUID_MAP_MAS, UUID_MAP_MNS};

/// Standard MAP MAS (`0x1132`) OBEX target UUID.
pub const MAP_MAS_TARGET: [u8; 16] = [
    0xBB, 0x58, 0x2B, 0x40, 0x42, 0x0C, 0x11, 0xDB, 0xB0, 0xDE, 0x08, 0x00, 0x20, 0x0C, 0x9A, 0x66,
];

/// Standard MAP MNS (`0x1133`) OBEX target UUID.
pub const MAP_MNS_TARGET: [u8; 16] = [
    0xBB, 0x58, 0x2B, 0x41, 0x42, 0x0C, 0x11, 0xDB, 0xB0, 0xDE, 0x08, 0x00, 0x20, 0x0C, 0x9A, 0x66,
];

/// Single `<event .../>` entry from a `MAP-Event-Report` XML document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapEvent {
    pub event_type: String,
    pub handle: String,
    pub folder: String,
}

/// Parsed subset of a MAP `bMessage` (`BEGIN:BMSG`..`END:BMSG`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BMessage {
    pub sender_name: String,
    pub sender_tel: String,
    pub body: String,
}

/// Extracts `<event .../>` entries (`type`, `handle`, `folder`) from MAP event XML.
pub fn parse_map_event_report(xml: &str) -> Vec<MapEvent> {
    let mut events = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<event") {
        let after = &rest[start + 6..];
        let Some(end) = after.find('>') else {
            break;
        };
        let attrs = &after[..end];
        let event_type = extract_xml_attr(attrs, "type").unwrap_or_default();
        let handle = extract_xml_attr(attrs, "handle").unwrap_or_default();
        let folder = extract_xml_attr(attrs, "folder").unwrap_or_default();
        if !event_type.is_empty() || !handle.is_empty() {
            events.push(MapEvent {
                event_type,
                handle,
                folder,
            });
        }
        rest = &after[end + 1..];
    }
    events
}

fn extract_xml_attr(attrs: &str, name: &str) -> Option<String> {
    let needle_dq = format!("{name}=\"");
    if let Some(pos) = attrs.find(&needle_dq) {
        let start = pos + needle_dq.len();
        let rest = &attrs[start..];
        let end = rest.find('"')?;
        return Some(rest[..end].to_owned());
    }
    let needle_sq = format!("{name}='");
    if let Some(pos) = attrs.find(&needle_sq) {
        let start = pos + needle_sq.len();
        let rest = &attrs[start..];
        let end = rest.find('\'')?;
        return Some(rest[..end].to_owned());
    }
    None
}

/// Parses a MAP `bMessage` (`BEGIN:BMSG`..`BEGIN:VCARD`..`BEGIN:MSG`..`END:MSG`).
pub fn parse_bmessage(raw: &str) -> Option<BMessage> {
    let mut sender_name = String::new();
    let mut sender_tel = String::new();
    let mut body_lines: Vec<&str> = Vec::new();

    let mut in_vcard = false;
    let mut in_msg = false;
    let mut saw_msg = false;

    for raw_line in raw.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if in_msg {
            if line.eq_ignore_ascii_case("END:MSG") {
                in_msg = false;
            } else {
                body_lines.push(line);
            }
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            in_vcard = true;
            continue;
        }
        if line.eq_ignore_ascii_case("END:VCARD") {
            in_vcard = false;
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:MSG") {
            in_msg = true;
            saw_msg = true;
            continue;
        }
        if in_vcard && let Some((k, v)) = line.split_once(':') {
            let prop = k.split(';').next().unwrap_or(k).to_ascii_uppercase();
            match prop.as_str() {
                "FN" if sender_name.is_empty() => sender_name = v.trim().to_owned(),
                "TEL" if sender_tel.is_empty() => sender_tel = v.trim().to_owned(),
                _ => {}
            }
        }
    }

    if !saw_msg {
        return None;
    }

    Some(BMessage {
        sender_name,
        sender_tel,
        body: body_lines.join("\n").trim().to_owned(),
    })
}

/// Runs a live MAP MAS + MNS session until `stop` becomes `true` or the MAS
/// connection drops.
pub fn run_map_session(
    bt_addr: u64,
    contacts: Arc<RwLock<ContactBook>>,
    sms_auto_copy: bool,
    stop: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(IslandEvent) + Send + Sync>,
) -> anyhow::Result<()> {
    let (handle_tx, handle_rx) = mpsc::channel::<String>();

    // Start MNS (0x1133) WinRT RFCOMM server so the phone can push events back.
    let _mns_guard = start_mns_listener(handle_tx, Arc::clone(&stop))
        .context("failed to start MAP MNS listener")?;

    // Connect MAS (0x1132) via Winsock AF_BTH and enable notification push.
    let stream = RfcommStream::connect(bt_addr, UUID_MAP_MAS, 15_000)
        .context("failed to connect to MAP MAS")?;
    let obex = ObexClient::connect(&stream, MAP_MAS_TARGET)
        .context("MAP MAS OBEX CONNECT failed")?;

    // SetNotificationRegistration(ON): AppParam 0x0E = [0x01], body = [0x30]
    let reg_params = build_app_params(&[(0x0E, &[0x01])]);
    obex.put_bytes(
        None,
        "x-bt/MAP-NotificationRegistration",
        Some(&reg_params),
        &[0x30],
    )
    .context("MAP SetNotificationRegistration(ON) failed")?;

    while !stop.load(Ordering::Acquire) {
        match handle_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(handle) => {
                // Charset = UTF-8 (0x14 = 0x01), Attachment = off (0x0A = 0x00)
                let msg_params = build_app_params(&[(0x0A, &[0x00]), (0x14, &[0x01])]);
                let raw = match obex.get_bytes(Some(&handle), "x-bt/message", Some(&msg_params)) {
                    Ok(bytes) => bytes,
                    Err(_) => continue,
                };
                let text = String::from_utf8_lossy(&raw);
                let Some(msg) = parse_bmessage(&text) else {
                    continue;
                };
                dispatch_bmessage(&msg, &contacts, sms_auto_copy, &on_event);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Best-effort turn notifications off before disconnecting.
    let off_params = build_app_params(&[(0x0E, &[0x00])]);
    let _ = obex.put_bytes(
        None,
        "x-bt/MAP-NotificationRegistration",
        Some(&off_params),
        &[0x30],
    );
    obex.disconnect();
    Ok(())
}

fn dispatch_bmessage(
    msg: &BMessage,
    contacts: &Arc<RwLock<ContactBook>>,
    sms_auto_copy: bool,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync>,
) {
    let contact_name = if !msg.sender_tel.is_empty() {
        contacts
            .read()
            .ok()
            .and_then(|book| book.lookup(&msg.sender_tel))
    } else {
        None
    };

    let sender_display = contact_name
        .or_else(|| {
            if !msg.sender_name.is_empty() {
                Some(msg.sender_name.clone())
            } else if !msg.sender_tel.is_empty() {
                Some(msg.sender_tel.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "短信".to_owned());

    if let Some(otp) = winova_sms_otp::extract_otp(&msg.body, Some(&sender_display)) {
        let auto_copied = if sms_auto_copy {
            winova_island_ipc::copy_text_to_clipboard(&otp.code, true).is_ok()
        } else {
            false
        };
        on_event(IslandEvent::SmsOtp {
            sender: otp.sender,
            code: otp.code,
            preview: otp.preview,
            auto_copied,
        });
    } else {
        let preview: String = msg.body.split_whitespace().collect::<Vec<_>>().join(" ");
        let subtitle = if preview.chars().count() > 90 {
            format!("{}…", preview.chars().take(89).collect::<String>())
        } else {
            preview
        };
        on_event(IslandEvent::Toast {
            kind: ToastKind::Sms,
            title: sender_display,
            subtitle,
            duration_ms: 6000,
        });
    }
}

struct MnsGuard {
    provider: RfcommServiceProvider,
    listener: StreamSocketListener,
    token: i64,
}

impl Drop for MnsGuard {
    fn drop(&mut self) {
        let _ = self.provider.StopAdvertising();
        let _ = self.listener.RemoveConnectionReceived(self.token);
        let _ = self.listener.Close();
    }
}

fn start_mns_listener(
    handle_tx: mpsc::Sender<String>,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<MnsGuard> {
    let svc_id = RfcommServiceId::FromUuid(UUID_MAP_MNS)?;
    let provider = RfcommServiceProvider::CreateAsync(&svc_id)?.join()?;
    let listener = StreamSocketListener::new()?;

    let token = listener.ConnectionReceived(&TypedEventHandler::<
        StreamSocketListener,
        StreamSocketListenerConnectionReceivedEventArgs,
    >::new(move |_sender, args: Ref<'_, StreamSocketListenerConnectionReceivedEventArgs>| {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if let Some(args) = args.as_ref()
            && let Ok(sock) = args.Socket()
        {
            let tx = handle_tx.clone();
            let stop_flag = Arc::clone(&stop);
            let _ = thread::Builder::new()
                .name("winova-bt-mns".into())
                .spawn(move || {
                    let _ = handle_mns_connection(sock, tx, stop_flag);
                });
        }
        Ok(())
    }))?;

    let svc_name = provider.ServiceId()?.AsString()?;
    listener
        .BindServiceNameWithProtectionLevelAsync(
            &svc_name,
            SocketProtectionLevel::BluetoothEncryptionAllowNullAuthentication,
        )?
        .join()?;
    provider.StartAdvertising(&listener)?;

    Ok(MnsGuard {
        provider,
        listener,
        token,
    })
}

fn handle_mns_connection(
    sock: StreamSocket,
    handle_tx: mpsc::Sender<String>,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let reader = DataReader::CreateDataReader(&sock.InputStream()?)?;
    reader.SetInputStreamOptions(InputStreamOptions::Partial)?;
    let writer = DataWriter::CreateDataWriter(&sock.OutputStream()?)?;

    let mut body_acc = Vec::<u8>::new();
    let mut is_event_report = false;

    while !stop.load(Ordering::Acquire) {
        let pkt = match read_winrt_obex_packet(&reader) {
            Ok(p) => p,
            Err(_) => break,
        };
        let opcode = pkt[0];

        match opcode {
            OP_CONNECT => {
                let rsp = build_connect_response(true, Some(&MAP_MNS_TARGET), 1);
                write_winrt_bytes(&writer, &rsp)?;
            }
            OP_DISCONNECT => {
                write_winrt_bytes(&writer, &build_simple_response(RSP_OK))?;
                break;
            }
            op if (op & 0x7F) == 0x02 => {
                // PUT (0x02) or PUT_FINAL (0x82)
                if let Ok((_, headers)) = parse_response_packet(&pkt) {
                    for h in headers {
                        match h {
                            ObexHeader::Type(t) => {
                                if t.eq_ignore_ascii_case("x-bt/MAP-event-report") {
                                    is_event_report = true;
                                }
                            }
                            ObexHeader::Body(chunk) | ObexHeader::EndOfBody(chunk) => {
                                if body_acc.len().saturating_add(chunk.len()) <= 64 * 1024 {
                                    body_acc.extend_from_slice(&chunk);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if op == OP_PUT_FINAL {
                    if is_event_report && !body_acc.is_empty() {
                        let xml = String::from_utf8_lossy(&body_acc);
                        for ev in parse_map_event_report(&xml) {
                            if ev.event_type == "NewMessage" && !ev.handle.is_empty() {
                                let _ = handle_tx.send(ev.handle);
                            }
                        }
                    }
                    body_acc.clear();
                    is_event_report = false;
                }
                write_winrt_bytes(&writer, &build_simple_response(RSP_OK))?;
            }
            _ => {
                write_winrt_bytes(&writer, &build_simple_response(RSP_OK))?;
            }
        }
    }

    let _ = reader.Close();
    let _ = writer.Close();
    let _ = sock.Close();
    Ok(())
}

fn read_winrt_obex_packet(reader: &DataReader) -> anyhow::Result<Vec<u8>> {
    let hdr = read_winrt_exact(reader, 3)?;
    let total_len = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
    if total_len < 3 {
        bail!("invalid MNS OBEX packet length {total_len}");
    }
    let mut pkt = vec![0u8; total_len];
    pkt[..3].copy_from_slice(&hdr);
    if total_len > 3 {
        let rest = read_winrt_exact(reader, total_len - 3)?;
        pkt[3..].copy_from_slice(&rest);
    }
    Ok(pkt)
}

fn read_winrt_exact(reader: &DataReader, len: usize) -> anyhow::Result<Vec<u8>> {
    let mut out = vec![0u8; len];
    let mut offset = 0usize;
    while offset < len {
        let need = (len - offset) as u32;
        let loaded = reader.LoadAsync(need)?.join()? as usize;
        if loaded == 0 {
            bail!("MNS stream closed");
        }
        reader.ReadBytes(&mut out[offset..offset + loaded])?;
        offset += loaded;
    }
    Ok(out)
}

fn write_winrt_bytes(writer: &DataWriter, bytes: &[u8]) -> anyhow::Result<()> {
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_map_event_report_xml() {
        let xml = r#"<?xml version="1.0"?>
<MAP-event-report version="1.0">
  <event type="NewMessage" handle="1234567890ABCDEF" folder="telecom/msg/inbox" msg_type="SMS_GSM"/>
  <event type="DeliverySuccess" handle="001122" folder="telecom/msg/sent"/>
</MAP-event-report>"#;
        let events = parse_map_event_report(xml);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, "NewMessage");
        assert_eq!(events[0].handle, "1234567890ABCDEF");
        assert_eq!(events[0].folder, "telecom/msg/inbox");
        assert_eq!(events[1].event_type, "DeliverySuccess");
    }

    #[test]
    fn parses_bmessage_with_chinese_body_and_vcard() {
        let raw = "\
BEGIN:BMSG\r\n\
VERSION:1.0\r\n\
STATUS:UNREAD\r\n\
TYPE:SMS_GSM\r\n\
BEGIN:VCARD\r\n\
VERSION:2.1\r\n\
FN:招商银行\r\n\
TEL:95555\r\n\
END:VCARD\r\n\
BEGIN:BENV\r\n\
BEGIN:BBODY\r\n\
LENGTH:50\r\n\
BEGIN:MSG\r\n\
【招商银行】您的验证码是842619，请勿泄露。\r\n\
END:MSG\r\n\
END:BBODY\r\n\
END:BENV\r\n\
END:BMSG\r\n";
        let msg = parse_bmessage(raw).unwrap();
        assert_eq!(msg.sender_name, "招商银行");
        assert_eq!(msg.sender_tel, "95555");
        assert_eq!(msg.body, "【招商银行】您的验证码是842619，请勿泄露。");
    }

    #[test]
    fn bmessage_extracts_otp_via_shared_crate() {
        let raw = "\
BEGIN:BMSG\r\n\
BEGIN:VCARD\r\n\
FN:阿里云\r\n\
TEL:10690001\r\n\
END:VCARD\r\n\
BEGIN:MSG\r\n\
【阿里云】您的验证码是593028，5分钟内有效。\r\n\
END:MSG\r\n\
END:BMSG\r\n";
        let msg = parse_bmessage(raw).unwrap();
        let otp = winova_sms_otp::extract_otp(&msg.body, Some(&msg.sender_name)).unwrap();
        assert_eq!(otp.code, "593028");
        assert_eq!(otp.sender, "阿里云");
    }
}
