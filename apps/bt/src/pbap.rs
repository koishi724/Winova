//! PBAP PSE (`0x112F`) contact lookup cache (purely in-memory, zero disk storage).

use std::collections::HashMap;

use anyhow::Context;

use crate::obex::{ObexClient, build_app_params};
use crate::rfcomm::{RfcommStream, UUID_PBAP_PSE};

/// Standard PBAP target UUID bytes.
pub const PBAP_TARGET: [u8; 16] = [
    0x79, 0x61, 0x35, 0xF0, 0xF0, 0xC5, 0x11, 0xD8, 0x09, 0x66, 0x08, 0x00, 0x20, 0x0C, 0x9A, 0x66,
];

/// In-memory phone number → display name map fetched via PBAP.
#[derive(Default, Clone, Debug)]
pub struct ContactBook {
    by_tail: HashMap<String, String>,
}

impl ContactBook {
    /// Normalizes a phone number by keeping ASCII digits, stripping a leading
    /// Chinese country code `86` when longer than 11 digits, and keeping the
    /// last 11 digits (or all digits if shorter).
    pub fn normalize_phone(raw: &str) -> String {
        let mut digits: String = raw.chars().filter(char::is_ascii_digit).collect();
        if digits.len() > 11 && digits.starts_with("86") {
            digits.drain(..2);
        }
        if digits.len() > 11 {
            digits[digits.len() - 11..].to_owned()
        } else {
            digits
        }
    }

    /// Looks up a contact display name by exact normalized number, falling back
    /// to a 7-digit tail match when the normalized number has at least 7 digits.
    pub fn lookup(&self, number: &str) -> Option<String> {
        let key = Self::normalize_phone(number);
        if key.is_empty() {
            return None;
        }
        if let Some(name) = self.by_tail.get(&key) {
            return Some(name.clone());
        }
        if key.len() >= 7 {
            let tail = &key[key.len() - 7..];
            for (stored, name) in &self.by_tail {
                if stored.len() >= 7 && stored.ends_with(tail) {
                    return Some(name.clone());
                }
            }
        }
        None
    }

    /// Number of indexed phone entries.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.by_tail.len()
    }

    /// Whether the contact book is empty.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.by_tail.is_empty()
    }

    /// Parses vCard 2.1 / 3.0 entries from a PBAP phonebook dump.
    pub fn parse_vcards(vcf_text: &str) -> Self {
        let mut by_tail = HashMap::new();
        let lines = unfold_vcard_lines(vcf_text);

        let mut in_card = false;
        let mut fn_name: Option<String> = None;
        let mut n_name: Option<String> = None;
        let mut tels: Vec<String> = Vec::new();

        for line in lines {
            let trimmed = line.trim();
            if trimmed.eq_ignore_ascii_case("BEGIN:VCARD") {
                in_card = true;
                fn_name = None;
                n_name = None;
                tels.clear();
                continue;
            }
            if trimmed.eq_ignore_ascii_case("END:VCARD") {
                if in_card {
                    let display = fn_name
                        .take()
                        .filter(|s| !s.is_empty())
                        .or_else(|| n_name.take().filter(|s| !s.is_empty()));
                    if let Some(name) = display {
                        for tel in &tels {
                            let norm = Self::normalize_phone(tel);
                            if !norm.is_empty() {
                                by_tail.insert(norm, name.clone());
                            }
                        }
                    }
                }
                in_card = false;
                tels.clear();
                continue;
            }
            if !in_card {
                continue;
            }
            let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
                continue;
            };
            let key_upper = raw_key.to_ascii_uppercase();
            let base_prop = key_upper.split(';').next().unwrap_or(&key_upper);
            let is_qp = key_upper.contains("QUOTED-PRINTABLE");

            match base_prop {
                "FN" => {
                    let decoded = if is_qp {
                        decode_quoted_printable(raw_val)
                    } else {
                        raw_val.to_owned()
                    };
                    let name = decoded.trim();
                    if !name.is_empty() {
                        fn_name = Some(name.to_owned());
                    }
                }
                "N" if n_name.is_none() => {
                    let decoded = if is_qp {
                        decode_quoted_printable(raw_val)
                    } else {
                        raw_val.to_owned()
                    };
                    let formatted = format_n_property(&decoded);
                    if !formatted.is_empty() {
                        n_name = Some(formatted);
                    }
                }
                "TEL" => {
                    let num = raw_val.trim();
                    if !num.is_empty() {
                        tels.push(num.to_owned());
                    }
                }
                _ => {}
            }
        }

        Self { by_tail }
    }

    /// Connects to the phone's PBAP PSE (`0x112F`) service and pulls up to
    /// 1000 vCard 3.0 entries into memory.
    pub fn fetch_from_device(bt_addr: u64) -> anyhow::Result<Self> {
        let stream = RfcommStream::connect(bt_addr, UUID_PBAP_PSE, 10_000)
            .context("failed to connect to PBAP PSE")?;
        let obex = ObexClient::connect(&stream, PBAP_TARGET)
            .context("PBAP OBEX CONNECT failed")?;
        // Format = 0x01 (vCard 3.0), MaxListCount = 1000 (0x03E8)
        let app_params = build_app_params(&[(0x07, &[0x01]), (0x04, &[0x03, 0xE8])]);
        let bytes = obex
            .get_bytes(Some("telecom/pb.vcf"), "x-bt/phonebook", Some(&app_params))
            .context("PBAP PullPhoneBook failed")?;
        obex.disconnect();
        let text = String::from_utf8_lossy(&bytes);
        Ok(Self::parse_vcards(&text))
    }
}

/// Unfolds standard vCard folded lines (`\r\n ` / `\r\n\t`) and quoted-printable
/// soft line breaks (`=\r\n` / `=\n`).
fn unfold_vcard_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(prev) = lines.last_mut() {
            if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
                prev.push_str(cont);
                continue;
            }
            if prev.to_ascii_uppercase().contains("QUOTED-PRINTABLE") && prev.ends_with('=') {
                prev.pop();
                prev.push_str(line);
                continue;
            }
        }
        lines.push(line.to_owned());
    }
    lines
}

/// Decodes a quoted-printable UTF-8 byte sequence (common in vCard 2.1 Chinese names).
pub fn decode_quoted_printable(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn format_n_property(raw: &str) -> String {
    let parts: Vec<&str> = raw.split(';').map(str::trim).collect();
    let last = parts.first().copied().unwrap_or("");
    let first = parts.get(1).copied().unwrap_or("");
    match (last.is_empty(), first.is_empty()) {
        (true, true) => String::new(),
        (false, true) => last.to_owned(),
        (true, false) => first.to_owned(),
        (false, false) => {
            if last.is_ascii() && first.is_ascii() {
                format!("{first} {last}")
            } else {
                format!("{last}{first}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vcard3_and_normalizes_cn_phone() {
        let vcf = "\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN:Alice Wang\r\n\
TEL;TYPE=CELL:+86 138-0013-8000\r\n\
TEL;TYPE=HOME:010-12345678\r\n\
END:VCARD\r\n";
        let book = ContactBook::parse_vcards(vcf);
        assert_eq!(ContactBook::normalize_phone("+86 138-0013-8000"), "13800138000");
        assert_eq!(book.lookup("13800138000").as_deref(), Some("Alice Wang"));
        assert_eq!(book.lookup("01012345678").as_deref(), Some("Alice Wang"));
    }

    #[test]
    fn decodes_vcard21_quoted_printable_chinese_name() {
        let vcf = "\
BEGIN:VCARD\r\n\
VERSION:2.1\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:=E5=BC=A0=E4=B8=89\r\n\
TEL;CELL:13912345678\r\n\
END:VCARD\r\n";
        let book = ContactBook::parse_vcards(vcf);
        assert_eq!(book.lookup("13912345678").as_deref(), Some("张三"));
        assert_eq!(decode_quoted_printable("=E5=BC=A0=E4=B8=89"), "张三");
    }

    #[test]
    fn lookup_matches_plus86_and_dashed_numbers() {
        let vcf = "\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN:李四\r\n\
TEL:13600001234\r\n\
END:VCARD\r\n";
        let book = ContactBook::parse_vcards(vcf);
        assert_eq!(book.lookup("+86-136-0000-1234").as_deref(), Some("李四"));
        assert_eq!(book.lookup("0001234").as_deref(), Some("李四"));
        assert_eq!(book.lookup("13999999999"), None);
    }
}
