//! Reserved architectural slot for a future optional Android BLE companion
//! carrying pure-text clipboard sync over a custom GATT characteristic.
//!
//! No standard Bluetooth SIG Clipboard Profile exists, so today this module
//! performs **zero** scanning, **zero** connections, and uses **zero** CPU.

use windows::core::GUID;

/// Custom Winova companion BLE GATT service UUID.
pub const UUID_WINOVA_COMPANION_SERVICE: GUID =
    GUID::from_u128(0x77696e6f_7661_4254_8000_00000000c11b);

/// Custom Winova companion BLE clipboard UTF-8 text characteristic UUID.
pub const UUID_CLIPBOARD_TEXT_CHAR: GUID =
    GUID::from_u128(0x77696e6f_7661_4254_8000_00000000c11c);

/// Maximum UTF-8 payload length allowed inside a companion clipboard packet.
pub const MAX_BLE_CLIPBOARD_BYTES: usize = 4096;

/// Framed pure-text clipboard sync packet (`[seq_le: 4, len_le: 2, utf8]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompanionClipboardPacket {
    pub seq: u32,
    pub text: String,
}

/// Encodes a [`CompanionClipboardPacket`] into `[seq_le: 4 bytes, utf8_len_le: 2 bytes, utf8_bytes]`,
/// truncating cleanly on a UTF-8 char boundary to [`MAX_BLE_CLIPBOARD_BYTES`].
#[must_use]
pub fn encode_clipboard_packet(pkt: &CompanionClipboardPacket) -> Vec<u8> {
    let truncated = truncate_utf8_on_char_boundary(&pkt.text, MAX_BLE_CLIPBOARD_BYTES);
    let len = truncated.len().min(u16::MAX as usize);
    let mut out = Vec::with_capacity(6 + len);
    out.extend_from_slice(&pkt.seq.to_le_bytes());
    out.extend_from_slice(&(len as u16).to_le_bytes());
    out.extend_from_slice(&truncated.as_bytes()[..len]);
    out
}

/// Decodes a [`CompanionClipboardPacket`] from its binary BLE frame.
#[must_use]
pub fn decode_clipboard_packet(bytes: &[u8]) -> Option<CompanionClipboardPacket> {
    if bytes.len() < 6 {
        return None;
    }
    let seq = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let len = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if len > MAX_BLE_CLIPBOARD_BYTES || bytes.len() < 6 + len {
        return None;
    }
    let text = std::str::from_utf8(&bytes[6..6 + len]).ok()?.to_owned();
    Some(CompanionClipboardPacket { seq, text })
}

fn truncate_utf8_on_char_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Slot implemented by a future optional BLE companion transport.
pub trait CompanionGattSlot: Send + Sync {
    fn is_attached(&self) -> bool;
    fn push_text(&self, text: &str) -> anyhow::Result<()>;
}

/// Default no-op implementation keeping zero BLE overhead until attached.
#[derive(Default)]
pub struct NoopCompanionSlot;

impl CompanionGattSlot for NoopCompanionSlot {
    fn is_attached(&self) -> bool {
        false
    }

    fn push_text(&self, _text: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_packet_roundtrip_and_utf8_truncation() {
        let pkt = CompanionClipboardPacket {
            seq: 7,
            text: "你好 Winova Clipboard 🚀".to_owned(),
        };
        let encoded = encode_clipboard_packet(&pkt);
        let decoded = decode_clipboard_packet(&encoded).unwrap();
        assert_eq!(decoded, pkt);

        // Ensure truncation lands on a valid UTF-8 boundary for 4-byte emojis / 3-byte CJK chars.
        let long = "中".repeat(MAX_BLE_CLIPBOARD_BYTES); // 3 * 4096 bytes
        let long_pkt = CompanionClipboardPacket {
            seq: 99,
            text: long,
        };
        let long_encoded = encode_clipboard_packet(&long_pkt);
        let long_decoded = decode_clipboard_packet(&long_encoded).unwrap();
        assert_eq!(long_decoded.seq, 99);
        assert!(long_decoded.text.len() <= MAX_BLE_CLIPBOARD_BYTES);
        assert_eq!(long_decoded.text.len() % 3, 0);

        let slot = NoopCompanionSlot;
        assert!(!slot.is_attached());
        assert!(slot.push_text("hi").is_ok());
    }
}
