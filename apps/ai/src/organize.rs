//! 70% local deterministic naming rules + 30% optional AI naming (strictly
//! first 300 characters of readable text, one batch of at most 15 files).
//! Emits an `OrganizePlan` JSON plan only — never renames files on disk itself.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use serde_json::{Value, json};

use crate::invoice::{extract_pdf_head_text, parse_invoice};
use crate::llm::{LlmClient, extract_json_object};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OrganizeItem {
    #[serde(rename = "oldPath")]
    pub old_path: String,
    #[serde(rename = "newPath")]
    pub new_path: String,
    pub reason: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct OrganizeOutput {
    pub items: Vec<OrganizeItem>,
}

#[derive(Clone, Debug)]
struct Draft {
    old_path: PathBuf,
    target_dir: PathBuf,
    new_stem: String,
    ext: String, // includes leading dot or empty
    reason: String,
    source: String,
}

pub fn run(
    target_dir: &Path,
    explicit_files: Option<Vec<PathBuf>>,
    group_folders: bool,
) -> Result<OrganizeOutput> {
    let candidates = collect_candidates(target_dir, explicit_files.as_ref());
    let (mut drafts, ai_pool) = classify_local(&candidates, target_dir, group_folders);

    // 30% optional AI naming — only for meaningless names with readable text.
    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let ai_cfg = cfg.ai_assistant;
    if ai_cfg.enabled && ai_cfg.file_organize_ai {
        let client = LlmClient::from_config(&ai_cfg);
        if client.can_call() {
            let mut readable: Vec<(PathBuf, String, String)> = Vec::new();
            for (old_path, ext) in ai_pool {
                if readable.len() >= 15 {
                    break; // Single batch of <=15 keeps whole run <30s timeout.
                }
                if let Some(head) = read_first_300_chars(&old_path, &ext) {
                    if head.trim().chars().count() >= 6 {
                        readable.push((old_path, ext, head));
                    }
                }
            }
            if !readable.is_empty() {
                let ai_names = request_ai_names(&client, &readable);
                for (path, _, _) in &readable {
                    if let Some(stem) = ai_names.get(path) {
                        // Find or create draft for this path.
                        let ai_dir = path.parent().unwrap_or(target_dir).to_owned();
                        let ext_str = path
                            .extension()
                            .map(|e| format!(".{}", e.to_string_lossy()))
                            .unwrap_or_default();
                        if let Some(d) = drafts.iter_mut().find(|d| &d.old_path == path) {
                            d.new_stem = stem.clone();
                            d.reason = "AI 前300字内容命名".to_owned();
                            d.source = "ai".to_owned();
                        } else {
                            let (new_stem, reason, source, tdir) = {
                                let cat = category_for_ext(&ext_str);
                                (
                                    stem.clone(),
                                    "AI 前300字内容命名".to_owned(),
                                    "ai".to_owned(),
                                    if group_folders {
                                        category_dir(&ai_dir, cat, group_folders)
                                    } else {
                                        ai_dir.clone()
                                    },
                                )
                            };
                            drafts.push(Draft {
                                old_path: path.clone(),
                                target_dir: tdir,
                                new_stem,
                                ext: ext_str,
                                reason,
                                source,
                            });
                        }
                    }
                }
            }
        }
    }

    Ok(OrganizeOutput {
        items: materialize_plan(&drafts),
    })
}

fn collect_candidates(target_dir: &Path, explicit: Option<&Vec<PathBuf>>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(list) = explicit {
        for p in list {
            if p.is_file() {
                files.push(p.clone());
            }
        }
    } else if let Ok(rd) = fs::read_dir(target_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() {
                files.push(p);
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

fn category_for_ext(ext_dot: &str) -> Option<&'static str> {
    let ext = ext_dot.trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "heic" => Some("图片与截图"),
        "xls" | "xlsx" | "csv" | "ppt" | "pptx" => Some("表格与演示"),
        "doc" | "docx" | "pdf" | "ofd" | "txt" | "md" => Some("文档"),
        "exe" | "msi" | "msix" | "zip" | "rar" | "7z" => Some("安装包与压缩包"),
        _ => None,
    }
}

fn category_dir(base: &Path, cat: Option<&'static str>, group: bool) -> PathBuf {
    if group {
        if let Some(c) = cat {
            return base.join(c);
        }
    }
    base.to_owned()
}

/// Returns `(drafts, ai_candidates)` where `ai_candidates` are meaningless
/// filenames not already renamed by deterministic rules.
fn classify_local(
    files: &[PathBuf],
    target_dir: &Path,
    group_folders: bool,
) -> (Vec<Draft>, Vec<(PathBuf, String)>) {
    let mut drafts = Vec::new();
    let mut ai_pool: Vec<(PathBuf, String)> = Vec::new();

    for path in files {
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if file_name.starts_with('.') || file_name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let parent = path.parent().unwrap_or(target_dir).to_owned();
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        // 1. Electronic invoice local parser.
        if let Some(inv_stem) = parse_invoice(path) {
            let tdir = category_dir(&parent, Some("发票"), group_folders);
            drafts.push(Draft {
                old_path: path.clone(),
                target_dir: tdir,
                new_stem: inv_stem,
                ext: ext.clone(),
                reason: "电子发票本地解析（日期/金额/销售方）".to_owned(),
                source: "invoice".to_owned(),
            });
            continue;
        }

        // 2. Deterministic filename cleanup rules.
        if let Some((new_stem, reason)) = clean_timestamp_stem(&stem) {
            let cat = category_for_ext(&ext);
            let tdir = category_dir(&parent, cat, group_folders);
            drafts.push(Draft {
                old_path: path.clone(),
                target_dir: tdir,
                new_stem,
                ext: ext.clone(),
                reason,
                source: "local_rule".to_owned(),
            });
            continue;
        }

        // 3. Meaningless / UUID / long hex -> optional AI content naming pool.
        if is_meaningless_stem(&stem) {
            ai_pool.push((path.clone(), ext.to_ascii_lowercase()));
            if group_folders {
                if let Some(cat) = category_for_ext(&ext) {
                    drafts.push(Draft {
                        old_path: path.clone(),
                        target_dir: parent.join(cat),
                        new_stem: stem.clone(),
                        ext: ext.clone(),
                        reason: "按文件类型归入子目录".to_owned(),
                        source: "local_rule".to_owned(),
                    });
                }
            }
            continue;
        }

        // 4. Optional folder grouping for ordinary files.
        if group_folders {
            if let Some(cat) = category_for_ext(&ext) {
                drafts.push(Draft {
                    old_path: path.clone(),
                    target_dir: parent.join(cat),
                    new_stem: stem.clone(),
                    ext: ext.clone(),
                    reason: "按文件类型归入子目录".to_owned(),
                    source: "local_rule".to_owned(),
                });
            }
        }
    }

    (drafts, ai_pool)
}

fn unix_stamp_to_local(digits: &str) -> Option<String> {
    let val: i64 = digits.parse().ok()?;
    let (secs, nanos) = if digits.len() == 13 {
        (val / 1000, ((val % 1000) as u32) * 1_000_000)
    } else if digits.len() == 10 {
        (val, 0)
    } else {
        return None;
    };
    let utc: DateTime<Utc> = DateTime::from_timestamp(secs, nanos)?;
    let local = utc.with_timezone(&Local);
    Some(local.format("%Y-%m-%d_%H%M%S").to_string())
}

fn leading_digits(s: &str) -> &str {
    let end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    &s[..end]
}

fn valid_ymd_hms(y: u32, m: u32, d: u32, h: u32, mi: u32, s: u32) -> bool {
    (1970..=2100).contains(&y)
        && (1..=12).contains(&m)
        && (1..=31).contains(&d)
        && h < 24
        && mi < 60
        && s < 60
}

fn format_compact_date(digits8: &str, digits6: &str) -> Option<String> {
    if digits8.len() != 8 || digits6.len() != 6 {
        return None;
    }
    let y: u32 = digits8[0..4].parse().ok()?;
    let m: u32 = digits8[4..6].parse().ok()?;
    let d: u32 = digits8[6..8].parse().ok()?;
    let h: u32 = digits6[0..2].parse().ok()?;
    let mi: u32 = digits6[2..4].parse().ok()?;
    let s: u32 = digits6[4..6].parse().ok()?;
    if valid_ymd_hms(y, m, d, h, mi, s) {
        Some(format!("{y:04}-{m:02}-{d:02}_{h:02}{mi:02}{s:02}"))
    } else {
        None
    }
}

pub fn clean_timestamp_stem(stem: &str) -> Option<(String, String)> {
    let lower = stem.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("mmexport") {
        let digits = leading_digits(rest);
        if let Some(ts) = unix_stamp_to_local(digits) {
            return Some((format!("微信图片_{ts}"), "清洗微信毫秒时间戳文件名".to_owned()));
        }
    }

    if let Some(rest) = lower.strip_prefix("wx_camera_") {
        let digits = leading_digits(rest);
        if let Some(ts) = unix_stamp_to_local(digits) {
            return Some((format!("微信视频_{ts}"), "清洗微信视频时间戳文件名".to_owned()));
        }
    }

    if let Some(rest) = lower.strip_prefix("screenshot_") {
        // Screenshot_2026-12-29-14-30-05-123_com.xxx or Screenshot_20261229143005
        let nums: Vec<&str> = rest
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .collect();
        if nums.first().map(|s| s.len()) == Some(4) && nums.len() >= 6 {
            let y: u32 = nums[0].parse().ok()?;
            let m: u32 = nums[1].parse().ok()?;
            let d: u32 = nums[2].parse().ok()?;
            let h: u32 = nums[3].parse().ok()?;
            let mi: u32 = nums[4].parse().ok()?;
            let s: u32 = nums[5].parse().ok()?;
            if valid_ymd_hms(y, m, d, h, mi, s) {
                return Some((
                    format!("截图_{y:04}-{m:02}-{d:02}_{h:02}{mi:02}{s:02}"),
                    "清洗系统截图文件名".to_owned(),
                ));
            }
        }
        // Compact 14-digit form.
        if let Some(first) = nums.first() {
            if first.len() == 14 {
                if let Some(ts) = format_compact_date(&first[..8], &first[8..14]) {
                    return Some((format!("截图_{ts}"), "清洗系统截图文件名".to_owned()));
                }
            }
        }
    }

    if let Some(rest) = lower.strip_prefix("snipaste_") {
        let nums: Vec<&str> = rest
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .collect();
        if nums.first().map(|s| s.len()) == Some(4) && nums.len() >= 6 {
            let y: u32 = nums[0].parse().ok()?;
            let m: u32 = nums[1].parse().ok()?;
            let d: u32 = nums[2].parse().ok()?;
            let h: u32 = nums[3].parse().ok()?;
            let mi: u32 = nums[4].parse().ok()?;
            let s: u32 = nums[5].parse().ok()?;
            if valid_ymd_hms(y, m, d, h, mi, s) {
                return Some((
                    format!("截图_{y:04}-{m:02}-{d:02}_{h:02}{mi:02}{s:02}"),
                    "清洗 Snipaste 截图文件名".to_owned(),
                ));
            }
        }
    }

    for (prefix, label) in [("img_", "照片"), ("pxl_", "照片"), ("vid_", "视频")] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let date_part = leading_digits(rest);
            let rest2 = &rest[date_part.len()..];
            let time_part = leading_digits(rest2.trim_start_matches(['_', '-']));
            if let Some(ts) = format_compact_date(date_part, time_part) {
                return Some((
                    format!("{label}_{ts}"),
                    format!("清洗{label}拍摄时间戳文件名"),
                ));
            }
        }
    }

    None
}

pub fn is_meaningless_stem(stem: &str) -> bool {
    let s = stem.trim();
    if s.len() < 6 {
        return false;
    }
    // UUID form 8-4-4-4-12.
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() == 5
        && parts.iter().map(|p| p.len()).collect::<Vec<_>>() == vec![8, 4, 4, 4, 12]
        && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return true;
    }
    if s.chars().all(|c| c.is_ascii_digit()) && s.len() >= 12 {
        return true;
    }
    if s.len() >= 16 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    // Long random alphanumeric token (>=24 chars, mixed letters+digits, no spaces/CJK).
    if s.len() >= 24
        && s.chars().all(|c| c.is_ascii_alphanumeric())
        && s.chars().any(|c| c.is_ascii_alphabetic())
        && s.chars().any(|c| c.is_ascii_digit())
    {
        return true;
    }
    false
}

/// Reads at most the first 300 Unicode scalar characters of readable text.
pub fn read_first_300_chars(path: &Path, ext_lower: &str) -> Option<String> {
    let ext = ext_lower.trim_start_matches('.');
    let text = match ext {
        "txt" | "md" | "csv" | "json" | "log" => {
            let mut bytes = Vec::new();
            File::open(path).ok()?.take(16 * 1024).read_to_end(&mut bytes).ok()?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
        "pdf" => extract_pdf_head_text(path, 300),
        _ => return None,
    };
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() && c != '\n' && c != '\t' { ' ' } else { c })
        .take(300)
        .collect();
    if cleaned.trim().is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn sanitize_ai_stem(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_matches(['"', '\'', '`', '《', '》', '<', '>']).to_owned();
    // If model returned `foo.txt` with a plain extension, strip a trailing short extension.
    if let Some((stem, ext)) = s.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 5 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            s = stem.to_owned();
        }
    }
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .trim_end_matches(['.', ' '])
        .trim()
        .to_owned();
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(40).collect())
}

/// Parses LLM response JSON for batch names (pure, unit-testable without net).
pub fn parse_ai_names_json(raw: &str) -> HashMap<usize, String> {
    let mut out = HashMap::new();
    let Some(v) = extract_json_object(raw) else { return out };
    // Accept either {"names":[{"index":0,"name":"..."}]} or {"names":["..."]}.
    if let Some(arr) = v.get("names").and_then(Value::as_array) {
        for (pos, item) in arr.iter().enumerate() {
            if let Some(obj) = item.as_object() {
                let idx = obj
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|u| u as usize)
                    .unwrap_or(pos);
                if let Some(name) = obj.get("name").and_then(Value::as_str) {
                    if let Some(clean) = sanitize_ai_stem(name) {
                        out.insert(idx, clean);
                    }
                }
            } else if let Some(name) = item.as_str() {
                if let Some(clean) = sanitize_ai_stem(name) {
                    out.insert(pos, clean);
                }
            }
        }
    }
    out
}

fn request_ai_names(
    client: &LlmClient,
    readable: &[(PathBuf, String, String)],
) -> HashMap<PathBuf, String> {
    let mut by_index: HashMap<usize, String> = HashMap::new();
    let entries: Vec<Value> = readable
        .iter()
        .enumerate()
        .map(|(i, (_, ext, head))| {
            json!({
                "index": i,
                "extension": ext,
                "preview_300_chars": head,
            })
        })
        .collect();
    let system = "你是文件命名助手。根据每个文件的前300字内容摘要，给出简洁可读的中文文件名（不含扩展名，不超过40字，不含路径分隔符或非法字符）。\
        只返回 JSON：{\"names\":[{\"index\":0,\"name\":\"文件名\"}]}，index 必须与输入一一对应。";
    let user = serde_json::to_string(&json!({ "files": entries })).unwrap_or_default();
    if let Ok(raw) = client.chat(system, &user, true) {
        by_index = parse_ai_names_json(&raw);
    }

    let mut out = HashMap::new();
    for (i, (path, _, _)) in readable.iter().enumerate() {
        if let Some(stem) = by_index.get(&i) {
            out.insert(path.clone(), stem.clone());
        }
    }
    out
}

fn norm_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

fn safe_stem(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect::<String>()
        .trim()
        .trim_end_matches(['.', ' '])
        .to_owned();
    if cleaned.is_empty() {
        "未命名".to_owned()
    } else {
        cleaned.chars().take(80).collect()
    }
}

/// Turns drafts into non-colliding `oldPath` / `newPath` pairs, never emitting
/// an item whose target equals its source or another item's target.
fn materialize_plan(drafts: &[Draft]) -> Vec<OrganizeItem> {
    let mut sorted = drafts.to_vec();
    sorted.sort_by(|a, b| a.old_path.cmp(&b.old_path));
    sorted.dedup_by(|a, b| a.old_path == b.old_path);

    let moving_out: HashSet<String> = sorted.iter().map(|d| norm_key(&d.old_path)).collect();
    let mut used_new: HashSet<String> = HashSet::new();
    let mut items = Vec::new();

    for d in sorted {
        let base_stem = safe_stem(&d.new_stem);
        let mut n = 0usize;
        loop {
            let candidate_stem = if n == 0 {
                base_stem.clone()
            } else {
                format!("{base_stem}_{n}")
            };
            let cand = d.target_dir.join(format!("{candidate_stem}{}", d.ext));
            let key = norm_key(&cand);
            let old_key = norm_key(&d.old_path);
            let blocked_by_disk = cand.exists() && key != old_key && !moving_out.contains(&key);
            if !used_new.contains(&key) && !blocked_by_disk {
                if key != old_key {
                    used_new.insert(key);
                    items.push(OrganizeItem {
                        old_path: d.old_path.to_string_lossy().into_owned(),
                        new_path: cand.to_string_lossy().into_owned(),
                        reason: d.reason.clone(),
                        source: d.source.clone(),
                    });
                }
                break;
            }
            n += 1;
            if n > 10_000 {
                break;
            }
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoice::clean_seller_name;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("winova-ai-org-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn timestamp_rules_match_expected_formats() {
        let ts = unix_stamp_to_local("1735459200000").unwrap();
        let (n1, _) = clean_timestamp_stem("mmexport1735459200000").unwrap();
        assert_eq!(n1, format!("微信图片_{ts}"));
        assert!(n1.starts_with("微信图片_"));

        let (n2, _) = clean_timestamp_stem("wx_camera_1735459200000").unwrap();
        assert_eq!(n2, format!("微信视频_{ts}"));

        let (n3, _) = clean_timestamp_stem("Screenshot_2026-12-29-14-30-05-123_com.tencent.mm").unwrap();
        assert_eq!(n3, "截图_2026-12-29_143005");

        let (n4, _) = clean_timestamp_stem("Snipaste_2026-12-29_14-30-05").unwrap();
        assert_eq!(n4, "截图_2026-12-29_143005");

        let (n5, _) = clean_timestamp_stem("IMG_20261229_143005").unwrap();
        assert_eq!(n5, "照片_2026-12-29_143005");

        let (n6, _) = clean_timestamp_stem("VID_20261229_143005").unwrap();
        assert_eq!(n6, "视频_2026-12-29_143005");

        // Ordinary human filename is untouched by local timestamp rules.
        assert!(clean_timestamp_stem("2026年度报告").is_none());
    }

    #[test]
    fn meaningless_names_detected_and_300_char_limit_respected() {
        assert!(is_meaningless_stem("a9f3c8e1b2d44f0a9123456789abcdef"));
        assert!(is_meaningless_stem("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_meaningless_stem("季度工作总结报告"));

        let dir = scratch("head300");
        let content = "汉字边界测试".repeat(100); // 600 Chinese chars = 1800 bytes
        let p = dir.join("a9f3c8e1b2d44f0a9123456789abcdef.txt");
        fs::write(&p, &content).unwrap();
        let head = read_first_300_chars(&p, ".txt").unwrap();
        assert_eq!(head.chars().count(), 300);
        assert!(content.starts_with(&head));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_dedupes_collisions_and_skips_equal_paths() {
        let dir = scratch("dedup");
        let a = dir.join("a.jpg");
        let b = dir.join("b.jpg");
        fs::write(&a, b"1").unwrap();
        fs::write(&b, b"2").unwrap();
        let same_target = dir.join("照片_2026-12-29_143005.jpg");
        fs::write(&same_target, b"existing").unwrap(); // Blocks direct name!

        let drafts = vec![
            Draft {
                old_path: a.clone(),
                target_dir: dir.clone(),
                new_stem: "照片_2026-12-29_143005".into(),
                ext: ".jpg".into(),
                reason: "t".into(),
                source: "local_rule".into(),
            },
            Draft {
                old_path: b.clone(),
                target_dir: dir.clone(),
                new_stem: "照片_2026-12-29_143005".into(),
                ext: ".jpg".into(),
                reason: "t".into(),
                source: "local_rule".into(),
            },
            Draft {
                old_path: dir.join("c.jpg"),
                target_dir: dir.clone(),
                new_stem: "c".into(), // would produce same oldPath name -> skipped
                ext: ".jpg".into(),
                reason: "t".into(),
                source: "local_rule".into(),
            },
        ];
        let items = materialize_plan(&drafts);
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].new_path, items[1].new_path);
        assert!(items.iter().all(|i| i.old_path != i.new_path));
        assert!(items[0].new_path.contains("_1.jpg") || items[1].new_path.contains("_1.jpg"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_plan_end_to_end_with_group_folders() {
        let dir = scratch("local");
        fs::write(dir.join("mmexport1735459200000.jpg"), b"x").unwrap();
        fs::write(dir.join("季度汇报.docx"), b"y").unwrap();
        let files = vec![
            dir.join("mmexport1735459200000.jpg"),
            dir.join("季度汇报.docx"),
        ];
        let (drafts, ai_pool) = classify_local(&files, &dir, true);
        assert!(ai_pool.is_empty());
        let items = materialize_plan(&drafts);
        assert_eq!(items.len(), 2);
        let img_item = items.iter().find(|i| i.old_path.ends_with(".jpg")).unwrap();
        assert!(img_item.new_path.contains("图片与截图"));
        assert!(img_item.new_path.contains("微信图片_"));
        assert_eq!(img_item.source, "local_rule");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ai_json_response_parsing_strips_ext_and_illegal_chars() {
        let raw = "```json\n{\"names\":[{\"index\":0,\"name\":\"2026年度预算表.txt\"},{\"index\":1,\"name\":\"客户/拜访:纪要\"}]}\n```";
        let map = parse_ai_names_json(raw);
        assert_eq!(map.get(&0).map(String::as_str), Some("2026年度预算表"));
        assert_eq!(map.get(&1).map(String::as_str), Some("客户_拜访_纪要"));
    }

    #[test]
    fn invoice_json_source_tag_and_stem_flow() {
        // Direct pure stem check via InvoiceInfo to avoid re-testing zip here.
        let info = crate::invoice::InvoiceInfo {
            date: Some("2026-12-29".into()),
            amount: Some("88.00".into()),
            seller: Some(clean_seller_name("某公司有限公司")),
        };
        assert_eq!(info.suggested_stem(), "2026-12-29_电子发票_某公司有限公司_88.00元");
    }
}
