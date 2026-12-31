//! Pure-Rust electronic invoice text-layer parser (OFD zip XML + PDF stream /
//! FlateDecode / ToUnicode CMap). Returns `None` for non-invoices and
//! image-only scanned PDFs without a text layer (never renames blindly).

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use flate2::read::ZlibDecoder;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceInfo {
    pub date: Option<String>,
    pub amount: Option<String>,
    pub seller: Option<String>,
}

impl InvoiceInfo {
    pub fn suggested_stem(&self) -> String {
        let mut parts = Vec::new();
        if let Some(d) = &self.date {
            parts.push(d.clone());
        }
        parts.push("电子发票".to_owned());
        if let Some(s) = &self.seller {
            if !s.is_empty() {
                parts.push(s.clone());
            }
        }
        let mut out = parts.join("_");
        if let Some(a) = &self.amount {
            out.push('_');
            out.push_str(a);
            out.push('元');
        }
        out
    }
}

/// Returns the suggested filename stem (without extension) for verifiable
/// electronic invoice `.ofd` / `.pdf` files, or `None`.
pub fn parse_invoice(path: &Path) -> Option<String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let text = match ext.as_str() {
        "ofd" => extract_ofd_text(path).ok()?,
        "pdf" => extract_pdf_text(path).ok()?,
        _ => return None,
    };
    extract_invoice_fields(&text).map(|info| info.suggested_stem())
}

pub fn extract_invoice_fields(raw_text: &str) -> Option<InvoiceInfo> {
    if raw_text.trim().is_empty() {
        return None;
    }
    let lower = raw_text.to_ascii_lowercase();
    let looks_invoice = raw_text.contains("发票")
        || lower.contains("invoice")
        || raw_text.contains("纳税人识别号")
        || raw_text.contains("价税合计");
    if !looks_invoice {
        return None;
    }

    let compact: String = raw_text.chars().filter(|c| !c.is_whitespace()).collect();
    Some(InvoiceInfo {
        date: find_date(&compact),
        amount: find_amount(&compact),
        seller: find_seller(&compact),
    })
}

fn parse_ndigits(chars: &[char], pos: &mut usize, min_n: usize, max_n: usize) -> Option<u32> {
    let start = *pos;
    let mut val = 0u32;
    while *pos < chars.len() && *pos - start < max_n && chars[*pos].is_ascii_digit() {
        val = val * 10 + chars[*pos].to_digit(10)?;
        *pos += 1;
    }
    if *pos - start < min_n {
        return None;
    }
    Some(val)
}

fn find_date(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len().saturating_sub(6) {
        if !(chars[i] == '2'
            && chars[i + 1] == '0'
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit())
        {
            continue;
        }
        let year = 2000u32
            + chars[i + 2].to_digit(10).unwrap_or(0) * 10
            + chars[i + 3].to_digit(10).unwrap_or(0);
        let mut pos = i + 4;
        if chars.get(pos) == Some(&'年') {
            pos += 1;
            let m = parse_ndigits(&chars, &mut pos, 1, 2);
            if chars.get(pos) == Some(&'月') {
                pos += 1;
                let d = parse_ndigits(&chars, &mut pos, 1, 2);
                if chars.get(pos) == Some(&'日')
                    && let (Some(m), Some(d)) = (m, d)
                    && valid_md(m, d)
                {
                    return Some(format!("{year:04}-{m:02}-{d:02}"));
                }
            }
        } else if matches!(chars.get(pos), Some('-') | Some('/')) {
            let sep = chars[pos];
            pos += 1;
            let m = parse_ndigits(&chars, &mut pos, 1, 2);
            if chars.get(pos) == Some(&sep) {
                pos += 1;
                let d = parse_ndigits(&chars, &mut pos, 1, 2);
                if let (Some(m), Some(d)) = (m, d)
                    && valid_md(m, d)
                {
                    return Some(format!("{year:04}-{m:02}-{d:02}"));
                }
            }
        }
    }
    None
}

fn valid_md(m: u32, d: u32) -> bool {
    (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn find_amount(text: &str) -> Option<String> {
    // 1. `小写` label — highest precision.
    if let Some(idx) = text.find("小写") {
        let after = &text[idx + "小写".len()..];
        if let Some(a) = amount_after_label(after, true) {
            return Some(a);
        }
    }
    // 2. `价税合计` label: prefer currency symbol inside window (skips adjacent dates).
    if let Some(idx) = text.find("价税合计") {
        let after = &text[idx + "价税合计".len()..];
        let window: String = after.chars().take(64).collect();
        for (ci, ch) in window.char_indices() {
            if ch == '¥' || ch == '￥' {
                if let Some(a) = amount_after_label(&window[ci + ch.len_utf8()..], false) {
                    return Some(a);
                }
            }
        }
        if let Some(a) = amount_after_label(&window, false) {
            return Some(a);
        }
    }
    // 3. First `¥` / `￥` anywhere in text.
    for (i, ch) in text.char_indices() {
        if ch == '¥' || ch == '￥' {
            if let Some(a) = amount_after_label(&text[i + ch.len_utf8()..], false) {
                return Some(a);
            }
        }
    }
    None
}

fn amount_after_label(after: &str, is_xiaoxie: bool) -> Option<String> {
    let chars: Vec<char> = after.chars().take(32).collect();
    for i in 0..chars.len() {
        if !chars[i].is_ascii_digit() {
            continue;
        }
        let prev_ch = if i > 0 { Some(chars[i - 1]) } else { None };
        // Skip digit runs embedded inside date segments like `2026-11-05`.
        if matches!(prev_ch, Some('-') | Some('/') | Some('.')) {
            continue;
        }
        let start = i;
        let mut j = i;
        while j < chars.len() && chars[j].is_ascii_digit() {
            j += 1;
        }
        let int_len = j - start;
        let int_str: String = chars[start..j].iter().collect();
        let mut frac_str = String::new();
        if j + 1 < chars.len() && chars[j] == '.' && chars[j + 1].is_ascii_digit() {
            let fs = j + 1;
            let mut k = fs;
            while k < chars.len() && chars[k].is_ascii_digit() && k - fs < 2 {
                k += 1;
            }
            frac_str = chars[fs..k].iter().collect();
            j = k;
        }
        if matches!(chars.get(j), Some('年') | Some('-') | Some('/') | Some(':')) {
            continue;
        }
        let prefix: String = chars[..start].iter().collect();
        let has_ccy = prefix.contains('¥') || prefix.contains('￥');
        if int_len >= 4 && frac_str.is_empty() && !(is_xiaoxie || has_ccy) {
            continue;
        }
        let val_str = if frac_str.is_empty() {
            int_str
        } else {
            format!("{int_str}.{frac_str}")
        };
        if let Ok(val) = val_str.parse::<f64>()
            && val.is_finite()
            && val >= 0.0
            && val < 1_000_000_000.0
        {
            return Some(format!("{val:.2}"));
        }
    }
    None
}

fn find_seller(compact: &str) -> Option<String> {
    const SUFFIXES: [&str; 9] = [
        "有限责任公司",
        "股份有限公司",
        "有限公司",
        "公司",
        "事务所",
        "工作室",
        "商行",
        "商店",
        "中心",
    ];
    let label_pos = compact.find("销售方")? + "销售方".len();
    let mut rest = &compact[label_pos..];
    for prefix in ["名称", "称", "：", ":"] {
        while let Some(stripped) = rest.strip_prefix(prefix) {
            rest = stripped;
        }
    }
    let delims = [
        "纳税人识别号",
        "统一社会信用代码",
        "地址、电话",
        "地址电话",
        "地址",
        "开户行",
        "电话",
        "密码区",
        "备注",
        "复核",
        "开票人",
        "价税合计",
        "购买方",
    ];
    let mut end = rest.len();
    for d in delims {
        if let Some(idx) = rest.find(d)
            && idx >= 4
        {
            end = end.min(idx);
        }
    }
    let segment: String = rest[..end].chars().take(64).collect();

    let mut best_end: Option<usize> = None;
    for suffix in SUFFIXES {
        if let Some(pos) = segment.find(suffix) {
            if pos >= 3 {
                let e = pos + suffix.len();
                best_end = Some(best_end.map_or(e, |prev| prev.min(e)));
            }
        }
    }
    if let Some(e) = best_end {
        let cleaned = clean_seller_name(&segment[..e]);
        if cleaned.chars().count() >= 3 {
            return Some(cleaned);
        }
    }
    None
}

pub fn clean_seller_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '【' | '】' | '[' | ']'
                )
                && !c.is_whitespace()
        })
        .take(16)
        .collect()
}

fn xml_unescape(s: &str) -> String {
    let mut out = s.to_owned();
    // Decode numeric character references (&#x...; / &#...;) before named ones.
    while let Some(start) = out.find("&#") {
        let Some(end_rel) = out[start..].find(';') else { break };
        let end = start + end_rel;
        let code_str = &out[start + 2..end];
        let code = if let Some(hex) = code_str.strip_prefix('x').or_else(|| code_str.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            code_str.parse::<u32>().ok()
        };
        let Some(ch) = code.and_then(char::from_u32) else {
            out.replace_range(start..=end, " ");
            continue;
        };
        out.replace_range(start..=end, &ch.to_string());
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Extracts text node content from XML, joining CJK glyph runs without
/// inserting spurious spaces and separating adjacent ASCII tokens.
pub fn extract_xml_text(xml: &str) -> String {
    let mut out = String::new();
    let mut pos = 0usize;
    while pos < xml.len() {
        let rest = &xml[pos..];
        if let Some(lt) = rest.find('<') {
            let text_chunk = rest[..lt].trim();
            if !text_chunk.is_empty() {
                append_text_piece(&mut out, &xml_unescape(text_chunk));
            }
            // Skip comments / CDATA cleanly enough for OFD XML.
            if let Some(gt) = rest[lt..].find('>') {
                pos += lt + gt + 1;
            } else {
                break;
            }
        } else {
            let t = rest.trim();
            if !t.is_empty() {
                append_text_piece(&mut out, &xml_unescape(t));
            }
            break;
        }
    }
    out
}

fn append_text_piece(out: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    let prev_ascii = out.chars().last().is_some_and(|c| c.is_ascii_alphanumeric());
    let cur_ascii = piece
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    if prev_ascii && cur_ascii && !out.ends_with(' ') {
        out.push(' ');
    }
    out.push_str(piece);
}

fn extract_ofd_text(path: &Path) -> io::Result<String> {
    let file = File::open(path)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let mut names: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            if entry.is_dir() {
                continue;
            }
            if let Ok(n) = entry.name()
                && n.to_ascii_lowercase().ends_with(".xml")
            {
                names.push(n.to_string());
            }
        }
    }
    names.sort();
    let mut all = String::new();
    for name in names {
        if let Ok(entry) = zip.by_name(&name) {
            let mut buf = Vec::new();
            entry
                .take(16 * 1024 * 1024)
                .read_to_end(&mut buf)
                .map_err(|e| io::Error::other(e.to_string()))?;
            if let Ok(xml) = String::from_utf8(buf) {
                let t = extract_xml_text(&xml);
                if !t.is_empty() {
                    all.push('\n');
                    all.push_str(&t);
                }
            }
        }
    }
    Ok(all)
}

/* ---------------------------------------------------------------- PDF */

pub fn extract_pdf_text(path: &Path) -> io::Result<String> {
    let mut raw = Vec::new();
    File::open(path)?.take(64 * 1024 * 1024).read_to_end(&mut raw)?;
    Ok(parse_pdf_bytes(&raw))
}

pub fn extract_pdf_head_text(path: &Path, max_chars: usize) -> String {
    extract_pdf_text(path)
        .unwrap_or_default()
        .chars()
        .take(max_chars)
        .collect()
}

pub fn parse_pdf_bytes(raw: &[u8]) -> String {
    let streams = scan_pdf_streams(raw);
    let mut cmap: HashMap<u16, String> = HashMap::new();
    for s in &streams {
        if s.contains("beginbfchar") || s.contains("beginbfrange") {
            parse_tounicode_cmap(s.as_bytes(), &mut cmap);
        }
    }

    let mut out = String::new();
    for s in &streams {
        for line in extract_pdf_text_lines(s.as_bytes(), &cmap) {
            if line.trim().is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line.trim());
        }
    }
    out
}

fn find_last_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).rposition(|w| w == needle)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn scan_pdf_streams(raw: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 6 <= raw.len() {
        let Some(rel) = find_subslice(&raw[pos..], b"stream") else {
            break;
        };
        let kw_start = pos + rel;
        if kw_start >= 3 && &raw[kw_start - 3..kw_start] == b"end" {
            pos = kw_start + 6;
            continue;
        }
        let mut body_start = kw_start + 6;
        if raw.get(body_start) == Some(&b'\r') {
            body_start += 1;
        }
        if raw.get(body_start) == Some(&b'\n') {
            body_start += 1;
        }
        let Some(end_rel) = find_subslice(&raw[body_start..], b"endstream") else {
            break;
        };
        let mut body_end = body_start + end_rel;
        while body_end > body_start && matches!(raw[body_end - 1], b'\r' | b'\n') {
            body_end -= 1;
        }

        let before = &raw[..kw_start];
        let mut dict_start = 0usize;
        if let Some(p) = find_last_subslice(before, b"obj") {
            dict_start = p + 3;
        }
        if let Some(p) = find_last_subslice(before, b"endstream") {
            dict_start = dict_start.max(p + 9);
        }
        let dict = &raw[dict_start.min(kw_start)..kw_start];
        let has_flate = find_subslice(dict, b"/FlateDecode").is_some();

        let stream_slice = &raw[body_start..body_end];
        if has_flate {
            let decoder = ZlibDecoder::new(stream_slice);
            let mut decompressed = Vec::new();
            if decoder
                .take(32 * 1024 * 1024)
                .read_to_end(&mut decompressed)
                .is_ok()
            {
                if String::from_utf8_lossy(&decompressed).contains("beginbfchar")
                    || String::from_utf8_lossy(&decompressed).contains("beginbfrange")
                    || find_subslice(&decompressed, b"Tj").is_some()
                    || find_subslice(&decompressed, b"TJ").is_some()
                {
                    out.push(String::from_utf8_lossy(&decompressed).into_owned());
                }
            }
        } else if find_subslice(stream_slice, b"Tj").is_some()
            || find_subslice(stream_slice, b"TJ").is_some()
            || find_subslice(stream_slice, b"beginbf").is_some()
        {
            out.push(String::from_utf8_lossy(stream_slice).into_owned());
        }
        pos = body_start + end_rel + "endstream".len();
    }
    out
}

fn parse_hex_bytes(hex: &[u8]) -> Vec<u8> {
    let nibbles: Vec<u8> = hex
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(nibbles.len() / 2 + 1);
    for chunk in nibbles.chunks(2) {
        let hi = (chunk[0] as char).to_digit(16).unwrap_or(0);
        let lo = chunk
            .get(1)
            .and_then(|c| (*c as char).to_digit(16))
            .unwrap_or(0);
        out.push(((hi << 4) | lo) as u8);
    }
    out
}

fn parse_tounicode_cmap(data: &[u8], map: &mut HashMap<u16, String>) {
    // Tokenize into `<hex>`, `[`, `]`, or bare words.
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        if data[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if data[i] == b'<' && data.get(i + 1) != Some(&b'<') {
            if let Some(gt) = data[i + 1..].iter().position(|&b| b == b'>') {
                tokens.push(String::from_utf8_lossy(&data[i..i + 2 + gt]).into_owned());
                i += gt + 2;
            } else {
                break;
            }
        } else if data[i] == b'[' || data[i] == b']' {
            tokens.push((data[i] as char).to_string());
            i += 1;
        } else {
            let start = i;
            while i < data.len() && !data[i].is_ascii_whitespace() && data[i] != b'<' && data[i] != b'[' && data[i] != b']' {
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&data[start..i]).into_owned());
        }
    }

    let hex_u16 = |tok: &str| -> Option<u16> {
        let t = tok.trim_start_matches('<').trim_end_matches('>');
        u16::from_str_radix(t, 16).ok()
    };
    let hex_utf16_str = |tok: &str| -> Option<String> {
        let bytes = parse_hex_bytes(tok.trim_start_matches('<').trim_end_matches('>').as_bytes());
        if bytes.len() % 2 == 0 {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]]))
                .collect();
            Some(String::from_utf16_lossy(&units))
        } else {
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
    };

    let mut idx = 0usize;
    while idx < tokens.len() {
        if tokens[idx] == "beginbfchar" {
            idx += 1;
            while idx + 1 < tokens.len() && tokens[idx] != "endbfchar" {
                if tokens[idx].starts_with('<')
                    && let (Some(src), Some(dst)) =
                        (hex_u16(&tokens[idx]), hex_utf16_str(&tokens[idx + 1]))
                {
                    map.insert(src, dst);
                    idx += 2;
                    continue;
                }
                idx += 1;
            }
        } else if tokens[idx] == "beginbfrange" {
            idx += 1;
            while idx + 2 < tokens.len() && tokens[idx] != "endbfrange" {
                let lo = hex_u16(&tokens[idx]);
                let hi = hex_u16(&tokens[idx + 1]);
                if let (Some(lo), Some(hi)) = (lo, hi) {
                    if hi >= lo && hi - lo <= 4096 && tokens[idx + 2].starts_with('<') {
                        if let Some(dst) = hex_utf16_str(&tokens[idx + 2]) {
                            let base_cp = dst.chars().last().map(|c| c as u32).unwrap_or(0);
                            for off in 0..=(hi - lo) as u32 {
                                if let Some(ch) = char::from_u32(base_cp + off) {
                                    map.insert(lo + off as u16, ch.to_string());
                                }
                            }
                        }
                        idx += 3;
                        continue;
                    }
                    if tokens[idx + 2] == "[" {
                        let mut k = idx + 3;
                        let mut code = lo;
                        while k < tokens.len() && tokens[k] != "]" {
                            if tokens[k].starts_with('<')
                                && let Some(s) = hex_utf16_str(&tokens[k])
                            {
                                map.insert(code, s);
                                code += 1;
                            }
                            k += 1;
                        }
                        idx = k + 1;
                        continue;
                    }
                }
                idx += 3;
            }
        } else {
            idx += 1;
        }
    }
}

#[derive(Debug)]
enum Token {
    Str(Vec<u8>),
    Num(f64),
    LBracket,
    RBracket,
    Op(String),
}

fn extract_pdf_text_lines(data: &[u8], cmap: &HashMap<u16, String>) -> Vec<String> {
    let tokens = tokenize_content(data);
    let mut stack: Vec<Token> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();

    for tok in tokens {
        match tok {
            Token::Str(b) => stack.push(Token::Str(b)),
            Token::Num(n) => stack.push(Token::Num(n)),
            Token::LBracket => stack.push(Token::LBracket),
            Token::RBracket => {
                // RBracket stays only as part of TJ handling: collapse array
                // items into a single Str token with kern spaces.
                let mut items = Vec::new();
                while let Some(t) = stack.pop() {
                    if matches!(t, Token::LBracket) {
                        break;
                    }
                    items.push(t);
                }
                items.reverse();
                let mut bytes = Vec::new();
                for item in items {
                    match item {
                        Token::Str(s) => bytes.extend_from_slice(&s),
                        Token::Num(n) if n < -150.0 => bytes.push(b' '),
                        _ => {}
                    }
                }
                stack.push(Token::Str(bytes));
            }
            Token::Op(op) => match op.as_str() {
                "Tj" | "'" | "\"" => {
                    if let Some(idx) = stack.iter().rposition(|t| matches!(t, Token::Str(_))) {
                        if let Token::Str(bytes) = stack.remove(idx) {
                            current.push_str(&decode_pdf_string(&bytes, cmap));
                        }
                    }
                    stack.clear();
                }
                "TJ" => {
                    if let Some(idx) = stack.iter().rposition(|t| matches!(t, Token::Str(_))) {
                        if let Token::Str(bytes) = stack.remove(idx) {
                            current.push_str(&decode_pdf_string(&bytes, cmap));
                        }
                    }
                    stack.clear();
                }
                "Td" | "TD" | "T*" | "ET" => {
                    if !current.trim().is_empty() {
                        lines.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                    stack.clear();
                }
                _ => stack.clear(),
            },
        }
    }
    if !current.trim().is_empty() {
        lines.push(current);
    }
    lines
}

fn tokenize_content(data: &[u8]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < data.len() {
        let b = data[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < data.len() && data[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        match b {
            b'(' => {
                let (s, next) = read_pdf_literal_string(data, i);
                out.push(Token::Str(s));
                i = next;
            }
            b'<' if data.get(i + 1) != Some(&b'<') => {
                if let Some(gt) = data[i + 1..].iter().position(|&v| v == b'>') {
                    out.push(Token::Str(parse_hex_bytes(&data[i + 1..i + 1 + gt])));
                    i += gt + 2;
                } else {
                    break;
                }
            }
            b'[' => {
                out.push(Token::LBracket);
                i += 1;
            }
            b']' => {
                out.push(Token::RBracket);
                i += 1;
            }
            b'<' => {
                // Dictionary `<<` skip balanced-ish until `>>` or word end.
                while i + 1 < data.len() && !(data[i] == b'>' && data[i + 1] == b'>') {
                    i += 1;
                }
                i = (i + 2).min(data.len());
            }
            b'-' | b'+' | b'0'..=b'9' | b'.' => {
                let start = i;
                while i < data.len()
                    && (data[i].is_ascii_digit() || matches!(data[i], b'-' | b'+' | b'.'))
                {
                    i += 1;
                }
                if let Ok(s) = std::str::from_utf8(&data[start..i])
                    && let Ok(n) = s.parse::<f64>()
                {
                    out.push(Token::Num(n));
                }
            }
            _ if b.is_ascii_alphabetic() || b == b'\'' || b == b'"' => {
                let start = i;
                while i < data.len()
                    && (data[i].is_ascii_alphabetic() || matches!(data[i], b'\'' | b'"' | b'*'))
                {
                    i += 1;
                }
                out.push(Token::Op(
                    String::from_utf8_lossy(&data[start..i]).into_owned(),
                ));
            }
            _ => {
                i += 1;
            }
        }
    }
    out
}

fn read_pdf_literal_string(data: &[u8], start: usize) -> (Vec<u8>, usize) {
    let mut depth = 1i32;
    let mut out = Vec::new();
    let mut i = start + 1;
    while i < data.len() && depth > 0 {
        let b = data[i];
        match b {
            b'\\' => {
                i += 1;
                if i >= data.len() {
                    break;
                }
                let e = data[i];
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'\n' => {}
                    b'\r' => {
                        if data.get(i + 1) == Some(&b'\n') {
                            i += 1;
                        }
                    }
                    b'0'..=b'7' => {
                        let mut val = u32::from(e - b'0');
                        let mut digits = 1;
                        while digits < 3
                            && i + 1 < data.len()
                            && (b'0'..=b'7').contains(&data[i + 1])
                        {
                            i += 1;
                            val = val * 8 + u32::from(data[i] - b'0');
                            digits += 1;
                        }
                        out.push(val as u8);
                    }
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b);
            }
            b')' => {
                depth -= 1;
                if depth > 0 {
                    out.push(b);
                }
            }
            other => out.push(other),
        }
        i += 1;
    }
    (out, i)
}

fn decode_pdf_string(bytes: &[u8], cmap: &HashMap<u16, String>) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|p| u16::from_be_bytes([p[0], p[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if !cmap.is_empty() && bytes.len() >= 2 {
        let mut mapped = String::new();
        let mut hits = 0usize;
        let total = bytes.len() / 2;
        for pair in bytes.chunks_exact(2) {
            let code = u16::from_be_bytes([pair[0], pair[1]]);
            if let Some(s) = cmap.get(&code) {
                mapped.push_str(s);
                hits += 1;
            }
        }
        if total > 0 && hits * 2 >= total {
            return mapped;
        }
        let mut single = String::new();
        let mut s_hits = 0usize;
        for &b in bytes {
            if let Some(s) = cmap.get(&u16::from(b)) {
                single.push_str(s);
                s_hits += 1;
            } else if b.is_ascii() {
                single.push(b as char);
            }
        }
        if s_hits * 2 >= bytes.len() {
            return single;
        }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    bytes.iter().map(|&b| b as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winova-ai-inv-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02X}")).collect()
    }

    fn pdf_hex_utf16(s: &str) -> String {
        let mut u: Vec<u8> = vec![0xFE, 0xFF];
        for unit in s.encode_utf16() {
            u.extend_from_slice(&unit.to_be_bytes());
        }
        format!("<{}>", hex_of(&u))
    }

    fn make_ofd(dir: &Path, name: &str, xml: &str) -> PathBuf {
        let path = dir.join(name);
        let file = File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("Doc_0/Pages/Page_0/Content.xml", opts).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    #[test]
    fn ofd_zip_invoice_xml_parsed_into_expected_stem() {
        let dir = temp_dir("ofd");
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ofd:PageContent xmlns:ofd="http://www.ofdspec.org/2016">
 <ofd:Content>
  <ofd:TextObject><ofd:TextCode>电子发票（普通发票）</ofd:TextCode></ofd:TextObject>
  <ofd:TextObject><ofd:TextCode>价税合计（大写）壹佰贰拾捌元伍角</ofd:TextCode></ofd:TextObject>
  <ofd:TextObject><ofd:TextCode>（小写）</ofd:TextCode><ofd:TextCode>¥128.50</ofd:TextCode></ofd:TextObject>
  <ofd:TextObject><ofd:TextCode>2026年12月29日</ofd:TextCode></ofd:TextObject>
  <ofd:TextObject><ofd:TextCode>销售方名称：</ofd:TextCode><ofd:TextCode>杭州云栖软件有限公司</ofd:TextCode></ofd:TextObject>
  <ofd:TextObject><ofd:TextCode>纳税人识别号</ofd:TextCode></ofd:TextObject>
 </ofd:Content>
</ofd:PageContent>"#;
        let path = make_ofd(&dir, "inv1.ofd", xml);
        let stem = parse_invoice(&path).expect("OFD invoice parsed");
        assert_eq!(stem, "2026-12-29_电子发票_杭州云栖软件有限公司_128.50元");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ofd_missing_optional_fields_omits_them_gracefully() {
        let dir = temp_dir("ofd-min");
        let xml = r#"<root><TextCode>电子发票</TextCode><TextCode>开票日期：2026年1月5日</TextCode></root>"#;
        let path = make_ofd(&dir, "min.ofd", xml);
        let stem = parse_invoice(&path).expect("parsed minimal OFD");
        assert_eq!(stem, "2026-01-05_电子发票");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ofd_without_invoice_keywords_rejected() {
        let dir = temp_dir("ofd-neg");
        let path = make_ofd(&dir, "memo.ofd", "<root><p>会议纪要 2026年12月29日 预算128.50元</p></root>");
        assert!(parse_invoice(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_plaintext_stream_and_literal_strings_parsed() {
        let dir = temp_dir("pdf-plain");
        let stream = format!(
            "BT {} Tj T* {} Tj T* {} Tj <{}> Tj T* (备注：测试括号\\(1\\)) Tj ET",
            pdf_hex_utf16("增值税电子普通发票"),
            pdf_hex_utf16("开票日期 2026-12-28"),
            pdf_hex_utf16("小写"),
            hex_of("¥128.50".as_bytes()),
        );
        // Include seller in hex `Tj` form as well.
        let stream2 = format!(
            "{stream}\nBT {} Tj {} Tj ET",
            pdf_hex_utf16("销售方"),
            pdf_hex_utf16("深圳市星海科技有限公司")
        );
        let pdf = format!(
            "%PDF-1.4\n1 0 obj << /Length {} >>\nstream\n{}\nendstream\nendobj\n%%EOF",
            stream2.len(),
            stream2
        );
        let path = dir.join("plain.pdf");
        std::fs::write(&path, pdf.as_bytes()).unwrap();
        let info = extract_invoice_fields(&extract_pdf_text(&path).unwrap()).unwrap();
        assert_eq!(info.date.as_deref(), Some("2026-12-28"));
        assert_eq!(info.amount.as_deref(), Some("128.50"));
        let seller = info.seller.unwrap();
        assert!(seller.contains("深圳市星海科技有限公司"), "{seller}");
        assert!(seller.chars().count() <= 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_flate_decode_stream_parsed() {
        let dir = temp_dir("pdf-flate");
        let stream = format!(
            "BT {} Tj {} Tj (2026-11-05) Tj <{}> Tj <{}> Tj ET",
            pdf_hex_utf16("电子发票"),
            pdf_hex_utf16("价税合计"),
            hex_of("￥56.80".as_bytes()),
            pdf_hex_utf16("上海云杉贸易有限公司"),
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(stream.as_bytes()).unwrap();
        let comp = encoder.finish().unwrap();
        let mut pdf: Vec<u8> = format!("%PDF-1.5\n<< /Filter /FlateDecode /Length {} >>\nstream\n", comp.len()).into_bytes();
        pdf.extend_from_slice(&comp);
        pdf.extend_from_slice(b"\nendstream\n%%EOF");
        let path = dir.join("flate.pdf");
        std::fs::write(&path, &pdf).unwrap();
        let stem = parse_invoice(&path).expect("flate pdf parsed");
        assert!(stem.contains("2026-11-05"), "{stem}");
        assert!(stem.contains("56.80元"), "{stem}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_tounicode_bfchar_cmap_decodes_hex_glyphs() {
        let phrase = "电子发票销售方北京星河科技有限公司小写";
        let mut cmap = String::from("1 beginbfchar\n");
        let chars: Vec<char> = phrase.chars().collect();
        // Use unique chars only to avoid duplicate key confusion.
        let unique: Vec<char> = {
            let mut v = Vec::new();
            for c in chars {
                if !v.contains(&c) {
                    v.push(c);
                }
            }
            v
        };
        cmap.clear();
        cmap.push_str(&format!("{} beginbfchar\n", unique.len()));
        for (i, ch) in unique.iter().enumerate() {
            cmap.push_str(&format!("<{:04X}> <{:04X}>\n", i + 1, *ch as u32));
        }
        cmap.push_str("endbfchar\n");

        let enc_phrase = |s: &str| -> String {
            let mut out = String::from("<");
            for ch in s.chars() {
                let idx = unique.iter().position(|u| u == &ch).unwrap() + 1;
                out.push_str(&format!("{idx:04X}"));
            }
            out.push('>');
            out
        };
        let content = format!(
            "BT {} Tj T* {} Tj <{}> Tj T* {} Tj {} Tj T* (2026-12-29) Tj ET",
            enc_phrase("电子发票"),
            enc_phrase("小写"),
            hex_of("¥99.00".as_bytes()),
            enc_phrase("销售方"),
            enc_phrase("北京星河科技有限公司"),
        );
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(content.as_bytes()).unwrap();
        let comp = encoder.finish().unwrap();
        let mut pdf: Vec<u8> = format!("%PDF-1.5\n<< /Filter /FlateDecode >>\nstream\n").into_bytes();
        pdf.extend_from_slice(&comp);
        pdf.extend_from_slice(b"\nendstream\n");
        pdf.extend_from_slice(
            format!("2 0 obj << /Length {} >>\nstream\n{}\nendstream\nendobj", cmap.len(), cmap).as_bytes(),
        );
        let parsed = parse_pdf_bytes(&pdf);
        let info = extract_invoice_fields(&parsed).expect("CMap invoice parsed");
        assert_eq!(info.amount.as_deref(), Some("99.00"));
        assert_eq!(info.date.as_deref(), Some("2026-12-29"));
        assert!(info.seller.as_deref().unwrap_or("").contains("北京星河科技"), "{:?}", info.seller);
    }

    #[test]
    fn scanned_image_pdf_without_text_returns_none() {
        let dir = temp_dir("pdf-img");
        let path = dir.join("scan.pdf");
        std::fs::write(&path, b"%PDF-1.4\n1 0 obj << /Subtype /Image /Width 1200 /Filter /DCTDecode >> stream\n\xff\xd8\xff\xe0\nendstream\nendobj").unwrap();
        assert!(parse_invoice(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
