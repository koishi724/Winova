//! Pure-Rust text extraction for local documents (no external runtime).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use calamine::{Data, Reader};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;
use zip::ZipArchive;

pub const MAX_FILE_BYTES: u64 = 15 * 1024 * 1024;
pub const MAX_TEXT_CHARS: usize = 60_000;

pub const SUPPORTED_EXTS: &[&str] = &[
    "txt", "md", "markdown", "json", "toml", "yaml", "yml", "csv", "log", "ini", "cfg", "rs", "py",
    "js", "ts", "tsx", "jsx", "html", "htm", "css", "sql", "xml", "docx", "pptx", "xlsx", "xls", "ods",
    "pdf",
];

pub const SKIP_DIR_NAMES: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    ".hg",
    ".svn",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    "venv",
    ".cache",
    "$recycle.bin",
];

const PLAIN_EXTS: &[&str] = &[
    "txt", "md", "markdown", "json", "toml", "yaml", "yml", "csv", "log", "ini", "cfg", "rs", "py",
    "js", "ts", "tsx", "jsx", "html", "htm", "css", "sql", "xml",
];

#[must_use]
pub fn extension_lower(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

#[must_use]
pub fn is_supported(path: &Path) -> bool {
    SUPPORTED_EXTS.contains(&extension_lower(path).as_str())
}

#[must_use]
pub fn is_skip_dir_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    SKIP_DIR_NAMES.contains(&low.as_str())
}

/// Extracts plain text from a supported file. Returns `None` for unsupported,
/// oversized, binary, or unreadable files. Never panics on malformed inputs.
#[must_use]
pub fn extract_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let ext = extension_lower(path);
    if !is_supported(path) {
        return None;
    }
    let raw = match ext.as_str() {
        e if PLAIN_EXTS.contains(&e) => extract_plain(path)?,
        "docx" => extract_docx(path)?,
        "pptx" => extract_pptx(path)?,
        "xlsx" | "xls" | "ods" => extract_sheet(path)?,
        "pdf" => extract_pdf(path)?,
        _ => return None,
    };
    let cleaned = collapse_and_truncate(&raw, MAX_TEXT_CHARS);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Collapses runs of whitespace into a single ASCII space and truncates to
/// `max_chars` Unicode scalar values on char boundaries.
#[must_use]
pub fn collapse_and_truncate(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    for word in s.split_whitespace() {
        let wc = word.chars().count();
        let sep = usize::from(!out.is_empty());
        if chars + sep + wc > max_chars {
            let remain = max_chars.saturating_sub(chars + sep);
            if remain > 0 {
                if sep > 0 {
                    out.push(' ');
                }
                out.extend(word.chars().take(remain));
            }
            return out.trim_end().to_owned();
        }
        if sep > 0 {
            out.push(' ');
            chars += 1;
        }
        out.push_str(word);
        chars += wc;
    }
    out
}

fn extract_plain(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    decode_text_bytes(&bytes)
}

fn decode_text_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let s: String = char::decode_utf16(units)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        return Some(s);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        let s: String = char::decode_utf16(units)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        return Some(s);
    }
    let nul = bytes.iter().filter(|&&b| b == 0).count();
    if nul * 100 > bytes.len() * 2 {
        return None;
    }
    match String::from_utf8(bytes.to_vec()) {
        Ok(s) => Some(s),
        Err(_) => Some(String::from_utf8_lossy(bytes).into_owned()),
    }
}

fn read_zip_string(archive: &mut ZipArchive<File>, name: &str) -> Option<String> {
    let entry = archive.by_name(name).ok()?;
    let mut s = String::new();
    entry.take(MAX_FILE_BYTES).read_to_string(&mut s).ok()?;
    Some(s)
}

fn xml_local_name(s: &str) -> &str {
    s.rsplit_once(':').map_or(s, |(_, local)| local)
}

fn extract_xml_text(xml: &str, para_tags: &[&str], run_space_tags: &[&str]) -> String {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut out = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Text(t)) => {
                let raw = t.xml10_content();
                match quick_xml::escape::unescape(&raw) {
                    Ok(u) => out.push_str(&u),
                    Err(_) => out.push_str(&raw),
                }
            }
            Ok(Event::CData(c)) => {
                out.push_str(c.as_ref());
            }
            Ok(Event::GeneralRef(r)) => {
                let name: &str = r.as_ref();
                let named = match name {
                    "amp" => Some("&".to_owned()),
                    "lt" => Some("<".to_owned()),
                    "gt" => Some(">".to_owned()),
                    "quot" => Some("\"".to_owned()),
                    "apos" => Some("'".to_owned()),
                    _ => quick_xml::escape::unescape(&format!("&{name};"))
                        .ok()
                        .map(|c| c.into_owned()),
                };
                if let Some(s) = named {
                    out.push_str(&s);
                }
            }
            Ok(Event::End(e)) => {
                let tag = xml_local_name(e.name().as_ref()).to_owned();
                if para_tags.contains(&tag.as_str()) {
                    out.push('\n');
                } else if run_space_tags.contains(&tag.as_str()) {
                    out.push(' ');
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = xml_local_name(e.name().as_ref()).to_owned();
                if tag == "tab" || tag == "br" {
                    out.push(' ');
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        if out.len() > MAX_FILE_BYTES as usize {
            break;
        }
    }
    out
}

fn extract_docx(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    let mut xmls = Vec::new();
    if let Some(doc) = read_zip_string(&mut archive, "word/document.xml") {
        xmls.push(doc);
    }
    let mut header_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let e = archive.by_index(i).ok()?;
            e.name().ok().map(|n| n.to_string())
        })
        .filter(|n| n.starts_with("word/header") && n.ends_with(".xml"))
        .collect();
    header_names.sort();
    for name in header_names {
        if let Some(h) = read_zip_string(&mut archive, &name) {
            xmls.push(h);
        }
    }
    if xmls.is_empty() {
        return None;
    }
    let mut out = String::new();
    for xml in xmls {
        out.push_str(&extract_xml_text(&xml, &["p", "tr"], &[]));
        out.push('\n');
    }
    Some(out)
}

fn slide_sort_key(name: &str) -> (u32, String) {
    let stem = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_end_matches(".xml");
    let digits: String = stem.chars().filter(|c| c.is_ascii_digit()).collect();
    (digits.parse::<u32>().unwrap_or(u32::MAX), name.to_owned())
}

fn extract_pptx(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    let mut slides: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let e = archive.by_index(i).ok()?;
            e.name().ok().map(|n| n.to_string())
        })
        .filter(|n| {
            n.starts_with("ppt/slides/slide")
                && n.ends_with(".xml")
                && !n.contains("notesSlide")
        })
        .collect();
    slides.sort_by_key(|n| slide_sort_key(n));
    let mut out = String::new();
    for name in slides {
        if let Some(xml) = read_zip_string(&mut archive, &name) {
            out.push_str(&extract_xml_text(&xml, &["a:p"], &["a:r"]));
            out.push('\n');
        }
        if out.len() > (MAX_TEXT_CHARS * 4) {
            break;
        }
    }
    Some(out)
}

fn extract_sheet(path: &Path) -> Option<String> {
    let mut wb = calamine::open_workbook_auto(path).ok()?;
    let names = wb.sheet_names();
    let mut out = String::new();
    let mut chars = 0usize;
    'sheets: for sheet in names {
        let Ok(range) = wb.worksheet_range(&sheet) else {
            continue;
        };
        for row in range.rows() {
            let mut row_out = String::new();
            for cell in row {
                let piece: Option<String> = match cell {
                    Data::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    Data::Float(f) => Some(format!("{f}")),
                    Data::Int(i) => Some(i.to_string()),
                    Data::Bool(b) => Some(b.to_string()),
                    _ => None,
                };
                if let Some(p) = piece {
                    if !row_out.is_empty() {
                        row_out.push(' ');
                    }
                    row_out.push_str(&p);
                }
            }
            if !row_out.trim().is_empty() {
                chars += row_out.chars().count() + 1;
                out.push_str(&row_out);
                out.push('\n');
            }
            if chars >= MAX_TEXT_CHARS {
                break 'sheets;
            }
        }
    }
    Some(out)
}

fn extract_pdf(path: &Path) -> Option<String> {
    // Wrap the entire lopdf load + page loop in catch_unwind: malformed or
    // encrypted PDFs must never abort the indexing process.
    let path_owned = path.to_path_buf();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let doc = lopdf::Document::load(&path_owned).ok()?;
        let pages: Vec<u32> = doc.get_pages().into_keys().take(80).collect();
        let mut out = String::new();
        for page in pages {
            let page_text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                doc.extract_text(&[page]).unwrap_or_default()
            }))
            .unwrap_or_default();
            out.push_str(&page_text);
            out.push('\n');
            if out.chars().count() >= MAX_TEXT_CHARS {
                break;
            }
        }
        Some(out)
    }));
    result.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winova-content-extract-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn extracts_utf8_and_utf16le_chinese_text() {
        let dir = temp_dir("plain");
        let p1 = dir.join("a.txt");
        std::fs::write(&p1, "关于合同违约金的说明\n第二行\t缩进").unwrap();
        let t1 = extract_text(&p1).expect("utf8 extract");
        assert_eq!(t1, "关于合同违约金的说明 第二行 缩进");

        let p2 = dir.join("b.md");
        let mut bytes = vec![0xFF, 0xFE];
        for u in "中文编码测试内容".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(&p2, bytes).unwrap();
        let t2 = extract_text(&p2).expect("utf16 extract");
        assert!(t2.contains("中文编码测试内容"), "got: {t2}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extracts_real_zipped_docx_and_pptx_without_xml_tags() {
        let dir = temp_dir("ooxml");
        let docx = dir.join("contract.docx");
        {
            let f = File::create(&docx).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("word/document.xml", opts).unwrap();
            zip.write_all(
                r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>合同违约金上限</w:t></w:r><w:r><w:t xml:space="preserve"> 与 &amp; 赔偿</w:t></w:r></w:p><w:p><w:r><w:t>第二段约定</w:t></w:r></w:p></w:body></w:document>"#.as_bytes(),
            )
            .unwrap();
            zip.start_file("word/header1.xml", opts).unwrap();
            zip.write_all(
                r#"<w:hdr xmlns:w="x"><w:p><w:r><w:t>机密页眉</w:t></w:r></w:p></w:hdr>"#.as_bytes(),
            )
            .unwrap();
            zip.finish().unwrap();
        }
        let text = extract_text(&docx).expect("docx text");
        assert!(text.contains("合同违约金上限"), "got {text}");
        assert!(text.contains("与 & 赔偿"), "entity unescape failed: {text}");
        assert!(text.contains("第二段约定") && text.contains("机密页眉"));
        assert!(!text.contains("<w:") && !text.contains("document"), "tags leaked: {text}");

        let pptx = dir.join("deck.pptx");
        {
            let f = File::create(&pptx).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("ppt/slides/slide2.xml", opts).unwrap();
            zip.write_all(r#"<p:sld xmlns:p="p" xmlns:a="a"><p:sp><a:p><a:r><a:t>第二页要点</a:t></a:r></a:p></p:sp></p:sld>"#.as_bytes()).unwrap();
            zip.start_file("ppt/slides/slide1.xml", opts).unwrap();
            zip.write_all(r#"<p:sld xmlns:p="p" xmlns:a="a"><p:sp><a:p><a:r><a:t>第一页标题</a:t></a:r></a:p></p:sp></p:sld>"#.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let ptext = extract_text(&pptx).expect("pptx text");
        assert!(ptext.contains("第一页标题") && ptext.contains("第二页要点"));
        assert!(ptext.find("第一页标题").unwrap() < ptext.find("第二页要点").unwrap());
        assert!(!ptext.contains("p:sld"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn skips_binary_oversized_and_unsupported_files() {
        let dir = temp_dir("skip");
        let bin = dir.join("blob.txt");
        std::fs::write(&bin, vec![0u8; 1024]).unwrap();
        assert!(extract_text(&bin).is_none());

        let big = dir.join("huge.txt");
        let f = File::create(&big).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(extract_text(&big).is_none());

        let exe = dir.join("app.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert!(extract_text(&exe).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncates_utf8_chinese_on_char_boundary() {
        let s = "违约金条款说明 ".repeat(20_000);
        let out = collapse_and_truncate(&s, MAX_TEXT_CHARS);
        assert!(out.chars().count() <= MAX_TEXT_CHARS);
        assert!(out.chars().count() > MAX_TEXT_CHARS - 32);
        // Direct multibyte truncation helper must never panic mid-character.
        let cjk = "汉".repeat(MAX_TEXT_CHARS + 500);
        assert_eq!(collapse_and_truncate(&cjk, MAX_TEXT_CHARS).chars().count(), MAX_TEXT_CHARS);
    }

    #[test]
    fn skips_expected_directory_names() {
        assert!(is_skip_dir_name("node_modules"));
        assert!(is_skip_dir_name("TARGET"));
        assert!(is_skip_dir_name(".git"));
        assert!(!is_skip_dir_name("Documents"));
    }
}
