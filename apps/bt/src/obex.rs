//! Pure-Rust OBEX 1.2 binary framing and client helpers for PBAP and MAP.
//!
//! Protocol layout follows the IrDA OBEX 1.2 specification (inspired by the
//! MIT-licensed `BestOwl/MyPhone` reference).

use anyhow::{Context, bail};

use crate::rfcomm::RfcommStream;

// Opcodes & response codes
pub const OP_CONNECT: u8 = 0x80;
pub const OP_DISCONNECT: u8 = 0x81;
pub const OP_PUT_FINAL: u8 = 0x82;
pub const OP_GET: u8 = 0x03;
pub const OP_GET_FINAL: u8 = 0x83;
pub const OP_SET_PATH: u8 = 0x85;

pub const RSP_CONTINUE: u8 = 0x90;
pub const RSP_OK: u8 = 0xA0;

// Header IDs
pub const HDR_NAME: u8 = 0x01;
pub const HDR_TYPE: u8 = 0x42;
pub const HDR_TARGET: u8 = 0x46;
pub const HDR_BODY: u8 = 0x48;
pub const HDR_END_OF_BODY: u8 = 0x49;
pub const HDR_WHO: u8 = 0x4A;
pub const HDR_APP_PARAMS: u8 = 0x4C;
pub const HDR_CONNECTION_ID: u8 = 0xCB;

const OBEX_VERSION_1_0: u8 = 0x10;
const DEFAULT_MAX_PACKET_LEN: u16 = 8192;
const MAX_OBJECT_BYTES: usize = 2 * 1024 * 1024;

/// Decoded or outgoing OBEX header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObexHeader {
    Name(String),
    Type(String),
    Target([u8; 16]),
    Who(Vec<u8>),
    ConnectionId(u32),
    AppParams(Vec<u8>),
    Body(Vec<u8>),
    EndOfBody(Vec<u8>),
    Raw(u8, Vec<u8>),
}

/// Encodes a single OBEX header into `out`.
pub fn encode_header(h: &ObexHeader, out: &mut Vec<u8>) {
    match h {
        ObexHeader::Name(s) => {
            out.push(HDR_NAME);
            if s.is_empty() {
                out.extend_from_slice(&3u16.to_be_bytes());
                return;
            }
            let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let total_len = (3 + units.len() * 2).min(u16::MAX as usize) as u16;
            out.extend_from_slice(&total_len.to_be_bytes());
            let max_units = (total_len as usize - 3) / 2;
            for u in units.into_iter().take(max_units) {
                out.extend_from_slice(&u.to_be_bytes());
            }
        }
        ObexHeader::Type(s) => {
            let mut bytes = s.as_bytes().to_vec();
            if bytes.last() != Some(&0) {
                bytes.push(0);
            }
            encode_byte_seq(HDR_TYPE, &bytes, out);
        }
        ObexHeader::Target(uuid) => encode_byte_seq(HDR_TARGET, uuid, out),
        ObexHeader::Who(bytes) => encode_byte_seq(HDR_WHO, bytes, out),
        ObexHeader::ConnectionId(id) => {
            out.push(HDR_CONNECTION_ID);
            out.extend_from_slice(&id.to_be_bytes());
        }
        ObexHeader::AppParams(bytes) => encode_byte_seq(HDR_APP_PARAMS, bytes, out),
        ObexHeader::Body(bytes) => encode_byte_seq(HDR_BODY, bytes, out),
        ObexHeader::EndOfBody(bytes) => encode_byte_seq(HDR_END_OF_BODY, bytes, out),
        ObexHeader::Raw(id, bytes) => match id & 0xC0 {
            0x00 | 0x40 => encode_byte_seq(*id, bytes, out),
            0x80 => {
                out.push(*id);
                out.push(bytes.first().copied().unwrap_or(0));
            }
            _ => {
                out.push(*id);
                let mut val = [0u8; 4];
                let n = bytes.len().min(4);
                val[..n].copy_from_slice(&bytes[..n]);
                out.extend_from_slice(&val);
            }
        },
    }
}

fn encode_byte_seq(id: u8, payload: &[u8], out: &mut Vec<u8>) {
    let clamped = payload.len().min(u16::MAX as usize - 3);
    let total_len = (3 + clamped) as u16;
    out.push(id);
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(&payload[..clamped]);
}

/// Decodes a sequence of OBEX headers according to the high 2-bit encoding tag.
pub fn decode_headers(mut bytes: &[u8]) -> anyhow::Result<Vec<ObexHeader>> {
    let mut headers = Vec::new();
    while !bytes.is_empty() {
        let id = bytes[0];
        match id & 0xC0 {
            0x00 => {
                if bytes.len() < 3 {
                    bail!("truncated UTF-16BE OBEX header 0x{id:02X}");
                }
                let total_len = u16::from_be_bytes([bytes[1], bytes[2]]) as usize;
                if total_len < 3 || total_len > bytes.len() {
                    bail!("invalid UTF-16BE OBEX header length {total_len}");
                }
                let payload = &bytes[3..total_len];
                if id == HDR_NAME {
                    let mut units = Vec::with_capacity(payload.len() / 2);
                    for chunk in payload.chunks_exact(2) {
                        units.push(u16::from_be_bytes([chunk[0], chunk[1]]));
                    }
                    if units.last() == Some(&0) {
                        units.pop();
                    }
                    headers.push(ObexHeader::Name(String::from_utf16_lossy(&units)));
                } else {
                    headers.push(ObexHeader::Raw(id, payload.to_vec()));
                }
                bytes = &bytes[total_len..];
            }
            0x40 => {
                if bytes.len() < 3 {
                    bail!("truncated byte-seq OBEX header 0x{id:02X}");
                }
                let total_len = u16::from_be_bytes([bytes[1], bytes[2]]) as usize;
                if total_len < 3 || total_len > bytes.len() {
                    bail!("invalid byte-seq OBEX header length {total_len}");
                }
                let payload = &bytes[3..total_len];
                let hdr = match id {
                    HDR_TYPE => {
                        let trimmed = payload
                            .strip_suffix(&[0])
                            .unwrap_or(payload);
                        ObexHeader::Type(String::from_utf8_lossy(trimmed).into_owned())
                    }
                    HDR_TARGET => {
                        if let Ok(uuid) = <[u8; 16]>::try_from(payload) {
                            ObexHeader::Target(uuid)
                        } else {
                            ObexHeader::Raw(id, payload.to_vec())
                        }
                    }
                    HDR_WHO => ObexHeader::Who(payload.to_vec()),
                    HDR_APP_PARAMS => ObexHeader::AppParams(payload.to_vec()),
                    HDR_BODY => ObexHeader::Body(payload.to_vec()),
                    HDR_END_OF_BODY => ObexHeader::EndOfBody(payload.to_vec()),
                    _ => ObexHeader::Raw(id, payload.to_vec()),
                };
                headers.push(hdr);
                bytes = &bytes[total_len..];
            }
            0x80 => {
                if bytes.len() < 2 {
                    bail!("truncated 1-byte OBEX header 0x{id:02X}");
                }
                headers.push(ObexHeader::Raw(id, vec![bytes[1]]));
                bytes = &bytes[2..];
            }
            _ => {
                if bytes.len() < 5 {
                    bail!("truncated 4-byte OBEX header 0x{id:02X}");
                }
                let val = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
                if id == HDR_CONNECTION_ID {
                    headers.push(ObexHeader::ConnectionId(val));
                } else {
                    headers.push(ObexHeader::Raw(id, bytes[1..5].to_vec()));
                }
                bytes = &bytes[5..];
            }
        }
    }
    Ok(headers)
}

/// Builds an OBEX `CONNECT` (`0x80`) request packet targeting `target_uuid`.
pub fn build_connect_packet(target_uuid: [u8; 16], max_packet_len: u16) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(26);
    pkt.push(OP_CONNECT);
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.push(OBEX_VERSION_1_0);
    pkt.push(0x00); // flags
    pkt.extend_from_slice(&max_packet_len.to_be_bytes());
    encode_header(&ObexHeader::Target(target_uuid), &mut pkt);
    let total_len = pkt.len() as u16;
    pkt[1..3].copy_from_slice(&total_len.to_be_bytes());
    pkt
}

/// Parses an OBEX `CONNECT` response packet into `(status_code, peer_max_len, connection_id)`.
pub fn parse_connect_response(pkt: &[u8]) -> anyhow::Result<(u8, u16, Option<u32>)> {
    if pkt.len() < 7 {
        bail!("OBEX CONNECT response too short ({} bytes)", pkt.len());
    }
    let total_len = u16::from_be_bytes([pkt[1], pkt[2]]) as usize;
    if total_len < 7 || total_len > pkt.len() {
        bail!("invalid OBEX CONNECT response length {total_len}");
    }
    let status = pkt[0];
    let peer_max_len = u16::from_be_bytes([pkt[5], pkt[6]]);
    let headers = decode_headers(&pkt[7..total_len])?;
    let conn_id = headers.into_iter().find_map(|h| match h {
        ObexHeader::ConnectionId(id) => Some(id),
        _ => None,
    });
    Ok((status, peer_max_len, conn_id))
}

/// Builds a generic OBEX request packet with the given opcode and headers.
pub fn build_request_packet(opcode: u8, headers: &[ObexHeader]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(32);
    pkt.push(opcode);
    pkt.extend_from_slice(&0u16.to_be_bytes());
    for h in headers {
        encode_header(h, &mut pkt);
    }
    let total_len = pkt.len().min(u16::MAX as usize) as u16;
    pkt[1..3].copy_from_slice(&total_len.to_be_bytes());
    pkt
}

/// Parses a generic OBEX response packet into `(status_code, headers)`.
pub fn parse_response_packet(pkt: &[u8]) -> anyhow::Result<(u8, Vec<ObexHeader>)> {
    if pkt.len() < 3 {
        bail!("OBEX response too short ({} bytes)", pkt.len());
    }
    let total_len = u16::from_be_bytes([pkt[1], pkt[2]]) as usize;
    if total_len < 3 || total_len > pkt.len() {
        bail!("invalid OBEX response length {total_len}");
    }
    let headers = decode_headers(&pkt[3..total_len])?;
    Ok((pkt[0], headers))
}

/// Encodes OBEX Application Parameters TLV entries `[tag: u8, len: u8, val...]`.
pub fn build_app_params(tlvs: &[(u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(tag, val) in tlvs {
        let n = val.len().min(u8::MAX as usize);
        out.push(tag);
        out.push(n as u8);
        out.extend_from_slice(&val[..n]);
    }
    out
}

/// Builds an OBEX `CONNECT` server response (used by the MAP MNS listener).
pub fn build_connect_response(ok: bool, who: Option<&[u8]>, conn_id: u32) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(32);
    pkt.push(if ok { RSP_OK } else { 0xC0 });
    pkt.extend_from_slice(&0u16.to_be_bytes());
    pkt.push(OBEX_VERSION_1_0);
    pkt.push(0x00);
    pkt.extend_from_slice(&DEFAULT_MAX_PACKET_LEN.to_be_bytes());
    if ok {
        encode_header(&ObexHeader::ConnectionId(conn_id), &mut pkt);
        if let Some(w) = who {
            encode_header(&ObexHeader::Who(w.to_vec()), &mut pkt);
        }
    }
    let total_len = pkt.len() as u16;
    pkt[1..3].copy_from_slice(&total_len.to_be_bytes());
    pkt
}

/// Builds a headerless 3-byte OBEX server response (e.g. `RSP_OK` or `RSP_CONTINUE`).
pub fn build_simple_response(code: u8) -> Vec<u8> {
    vec![code, 0x00, 0x03]
}

/// Reads a complete framed OBEX packet from an [`RfcommStream`].
pub fn read_obex_packet(stream: &RfcommStream) -> anyhow::Result<Vec<u8>> {
    let mut hdr = [0u8; 3];
    stream
        .read_exact(&mut hdr)
        .context("failed to read OBEX packet header")?;
    let total_len = u16::from_be_bytes([hdr[1], hdr[2]]) as usize;
    if total_len < 3 {
        bail!("invalid OBEX packet length {total_len}");
    }
    let mut pkt = vec![0u8; total_len];
    pkt[..3].copy_from_slice(&hdr);
    if total_len > 3 {
        stream
            .read_exact(&mut pkt[3..])
            .context("failed to read OBEX packet body")?;
    }
    Ok(pkt)
}

/// Lightweight OBEX 1.2 client layered over an existing [`RfcommStream`].
pub struct ObexClient<'a> {
    stream: &'a RfcommStream,
    conn_id: Option<u32>,
    max_pkt: u16,
}

impl<'a> ObexClient<'a> {
    /// Performs an OBEX `CONNECT` handshake with the given target UUID.
    pub fn connect(stream: &'a RfcommStream, target_uuid: [u8; 16]) -> anyhow::Result<Self> {
        let req = build_connect_packet(target_uuid, DEFAULT_MAX_PACKET_LEN);
        stream
            .write_all(&req)
            .context("failed to send OBEX CONNECT")?;
        let rsp_pkt = read_obex_packet(stream)?;
        let (status, peer_max, conn_id) = parse_connect_response(&rsp_pkt)?;
        if status != RSP_OK {
            bail!("OBEX CONNECT rejected with status 0x{status:02X}");
        }
        Ok(Self {
            stream,
            conn_id,
            max_pkt: peer_max.clamp(255, u16::MAX),
        })
    }

    /// Maximum OBEX packet length negotiated with the peer.
    #[allow(dead_code)]
    pub fn max_packet_len(&self) -> u16 {
        self.max_pkt
    }

    /// Performs an OBEX `GET`, looping across `RSP_CONTINUE` packets up to 2 MB.
    pub fn get_bytes(
        &self,
        name: Option<&str>,
        mime_type: &str,
        app_params: Option<&[u8]>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut headers = Vec::with_capacity(4);
        if let Some(id) = self.conn_id {
            headers.push(ObexHeader::ConnectionId(id));
        }
        if let Some(n) = name {
            headers.push(ObexHeader::Name(n.to_owned()));
        }
        headers.push(ObexHeader::Type(mime_type.to_owned()));
        if let Some(params) = app_params {
            headers.push(ObexHeader::AppParams(params.to_vec()));
        }

        let initial_req = build_request_packet(OP_GET_FINAL, &headers);
        self.stream
            .write_all(&initial_req)
            .context("failed to send OBEX GET")?;

        let mut collected = Vec::new();
        loop {
            let rsp_pkt = read_obex_packet(self.stream)?;
            let (status, rsp_headers) = parse_response_packet(&rsp_pkt)?;
            for h in rsp_headers {
                match h {
                    ObexHeader::Body(chunk) | ObexHeader::EndOfBody(chunk) => {
                        if collected.len().saturating_add(chunk.len()) > MAX_OBJECT_BYTES {
                            bail!("OBEX GET object exceeded {MAX_OBJECT_BYTES} bytes limit");
                        }
                        collected.extend_from_slice(&chunk);
                    }
                    _ => {}
                }
            }

            if status == RSP_CONTINUE {
                let mut follow_headers = Vec::with_capacity(1);
                if let Some(id) = self.conn_id {
                    follow_headers.push(ObexHeader::ConnectionId(id));
                }
                let follow = build_request_packet(OP_GET_FINAL, &follow_headers);
                self.stream
                    .write_all(&follow)
                    .context("failed to send OBEX GET continuation")?;
            } else if status == RSP_OK {
                return Ok(collected);
            } else {
                bail!("OBEX GET failed with status 0x{status:02X}");
            }
        }
    }

    /// Performs a single-packet OBEX `PUT` (Final).
    pub fn put_bytes(
        &self,
        name: Option<&str>,
        mime_type: &str,
        app_params: Option<&[u8]>,
        body: &[u8],
    ) -> anyhow::Result<()> {
        let mut headers = Vec::with_capacity(5);
        if let Some(id) = self.conn_id {
            headers.push(ObexHeader::ConnectionId(id));
        }
        if let Some(n) = name {
            headers.push(ObexHeader::Name(n.to_owned()));
        }
        headers.push(ObexHeader::Type(mime_type.to_owned()));
        if let Some(params) = app_params {
            headers.push(ObexHeader::AppParams(params.to_vec()));
        }
        headers.push(ObexHeader::EndOfBody(body.to_vec()));

        let req = build_request_packet(OP_PUT_FINAL, &headers);
        self.stream
            .write_all(&req)
            .context("failed to send OBEX PUT")?;
        let rsp_pkt = read_obex_packet(self.stream)?;
        let (status, _) = parse_response_packet(&rsp_pkt)?;
        if status != RSP_OK {
            bail!("OBEX PUT failed with status 0x{status:02X}");
        }
        Ok(())
    }

    /// Best-effort OBEX `DISCONNECT`.
    pub fn disconnect(&self) {
        let headers = self
            .conn_id
            .map(ObexHeader::ConnectionId)
            .into_iter()
            .collect::<Vec<_>>();
        let req = build_request_packet(OP_DISCONNECT, &headers);
        let _ = self.stream.write_all(&req);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_packet_roundtrip() {
        let uuid = [
            0xBB, 0x58, 0x2B, 0x40, 0x42, 0x0C, 0x11, 0xDB, 0xB0, 0xDE, 0x08, 0x00, 0x20, 0x0C,
            0x9A, 0x66,
        ];
        let pkt = build_connect_packet(uuid, 4096);
        assert_eq!(pkt[0], OP_CONNECT);
        assert_eq!(u16::from_be_bytes([pkt[1], pkt[2]]) as usize, pkt.len());
        assert_eq!(pkt[3], 0x10);
        assert_eq!(u16::from_be_bytes([pkt[5], pkt[6]]), 4096);

        let headers = decode_headers(&pkt[7..]).unwrap();
        assert_eq!(headers, vec![ObexHeader::Target(uuid)]);

        let rsp = build_connect_response(true, Some(&uuid), 0x1234_5678);
        let (status, max_len, conn_id) = parse_connect_response(&rsp).unwrap();
        assert_eq!(status, RSP_OK);
        assert_eq!(max_len, DEFAULT_MAX_PACKET_LEN);
        assert_eq!(conn_id, Some(0x1234_5678));
    }

    #[test]
    fn utf16be_name_and_type_headers_roundtrip() {
        let original = vec![
            ObexHeader::ConnectionId(42),
            ObexHeader::Name("telecom/pb.vcf".to_owned()),
            ObexHeader::Type("x-bt/phonebook".to_owned()),
        ];
        let pkt = build_request_packet(OP_GET_FINAL, &original);
        let (op, decoded) = parse_response_packet(&pkt).unwrap();
        assert_eq!(op, OP_GET_FINAL);
        assert_eq!(decoded, original);
    }

    #[test]
    fn app_params_tlv_encoding() {
        let encoded = build_app_params(&[(0x07, &[0x01]), (0x04, &[0x03, 0xE8])]);
        assert_eq!(encoded, vec![0x07, 0x01, 0x01, 0x04, 0x02, 0x03, 0xE8]);
    }

    #[test]
    fn parse_response_collects_body_and_end_of_body() {
        let pkt = build_request_packet(
            RSP_CONTINUE,
            &[
                ObexHeader::Body(b"hello ".to_vec()),
                ObexHeader::EndOfBody(b"world".to_vec()),
            ],
        );
        let (status, headers) = parse_response_packet(&pkt).unwrap();
        assert_eq!(status, RSP_CONTINUE);
        let mut combined = Vec::new();
        for h in headers {
            if let ObexHeader::Body(b) | ObexHeader::EndOfBody(b) = h {
                combined.extend_from_slice(&b);
            }
        }
        assert_eq!(combined, b"hello world");
    }
}
