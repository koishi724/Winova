//! 0ms local natural-language search parser for `Win+S` — mirrors
//! `winova-ai/src/search_nl.rs` rules and adds off-thread index query building
//! and filename/extension matching helpers.

use serde::{Deserialize, Serialize};

use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NlQuery {
    pub keywords: Vec<String>,
    pub extensions: Vec<String>,
    #[serde(rename = "modifiedDays")]
    pub modified_days: Option<i64>,
    #[serde(rename = "minSizeBytes", alias = "min_size_bytes")]
    pub min_size_bytes: Option<u64>,
    #[serde(rename = "maxSizeBytes", alias = "max_size_bytes")]
    pub max_size_bytes: Option<u64>,
    #[serde(rename = "olderThanDays", alias = "older_than_days")]
    pub older_than_days: Option<i64>,
    pub action: Option<String>,
    #[serde(rename = "usedAi")]
    pub used_ai: bool,
}

const TIME_RULES: &[(&[&str], i64)] = &[
    (&["近两周", "最近两周", "半个月"], 15),
    (
        &["近三天", "最近3天", "最近三天", "近3天"], 3,
    ),
    (&["今年", "this year"], 365),
    (&["前天"], 3),
    (
        &["最近一个月", "本月", "上个月", "上月", "这月", "last month", "past month", "近一个月"],
        31,
    ),
    (
        &["上周", "最近一周", "这周", "近7天", "最近7天", "last week", "past week"],
        7,
    ),
    (&["昨天", "yesterday"], 2),
    (&["今天", "today"], 1),
];

const TYPE_RULES: &[(&[&str], &[&str])] = &[
    (&["安装包"], &["exe", "msi", "msix", "dmg"]),
    (&["压缩包"], &["zip", "rar", "7z", "tar", "gz"]),
    (&["音频", "音乐"], &["mp3", "flac", "wav", "m4a"]),
    (&["设计稿"], &["psd", "ai", "fig", "sketch"]),
    (&["发票", "invoice"], &["pdf", "ofd"]),
    (&["pdf"], &["pdf"]),
    (&["表格", "excel", "xlsx", "xls"], &["xlsx", "xls", "csv"]),
    (&["文档", "word", "docx"], &["docx", "doc", "md", "txt"]),
    (&["演示", "pptx", "ppt", "幻灯片"], &["pptx", "ppt"]),
    (&["图片", "截图", "照片"], &["png", "jpg", "jpeg", "webp"]),
    (&["视频"], &["mp4", "mkv", "mov"]),
    (&["代码"], &["rs", "ts", "tsx", "py", "js", "go", "cpp"]),
];

const ACTION_RULES: &[(&[&str], &str)] = &[
    (&["手机传文件", "扫码传", "手机传"], "open_drop"),
    (&["清空回收站", "empty bin", "empty trash"], "empty_bin"),
    (&["专注模式", "勿扰", "focus mode"], "toggle_focus"),
    (&["锁定屏幕", "锁屏"], "lock"),
    (&["睡眠", "休眠"], "sleep"),
    (&["lock", "sleep", "drop", "focus"], "bare_en"),
];

fn contains_word_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.to_ascii_lowercase();
    if !needle.is_ascii() {
        return h.contains(needle);
    }
    let chars: Vec<char> = h.chars().collect();
    let target: Vec<char> = needle.to_ascii_lowercase().chars().collect();
    if target.is_empty() || chars.len() < target.len() {
        return false;
    }
    for i in 0..=(chars.len() - target.len()) {
        if chars[i..i + target.len()] == target[..] {
            let before_ok = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
            let after = i + target.len();
            let after_ok = after >= chars.len() || !chars[after].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

fn remove_phrase(text: &str, phrase: &str) -> String {
    if !phrase.is_ascii() {
        return text.replace(phrase, " ");
    }
    let mut out = String::new();
    let low_t = text.to_ascii_lowercase();
    let low_p = phrase.to_ascii_lowercase();
    let mut pos = 0usize;
    while pos < text.len() {
        if let Some(rel) = low_t[pos..].find(&low_p) {
            let s = pos + rel;
            let e = s + low_p.len();
            let before_ok = s == 0
                || !text[..s]
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            let after_ok = e >= text.len()
                || !text[e..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if before_ok && after_ok {
                out.push_str(&text[pos..s]);
                pos = e;
                continue;
            }
        }
        if let Some(ch) = text[pos..].chars().next() {
            out.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn find_subseq(chars: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || chars.len() < needle.len() || from > chars.len() - needle.len() {
        return None;
    }
    for i in from..=(chars.len() - needle.len()) {
        if chars[i..i + needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
        {
            return Some(i);
        }
    }
    None
}

/// Parses `<number><unit>` starting at char index `start` (whitespace allowed
/// around the number). Returns `(bytes, end_char_index)`.
fn scan_number_unit(chars: &[char], start: usize) -> Option<(u64, usize)> {
    let mut i = start;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let num_start = i;
    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
        i += 1;
    }
    if i == num_start {
        return None;
    }
    let num_str: String = chars[num_start..i].iter().collect();
    let value: f64 = num_str.parse().ok()?;
    if value <= 0.0 || !value.is_finite() {
        return None;
    }
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    // Longest units first so "MB" is not read as "M".
    const UNITS: &[(&str, f64)] = &[
        ("kb", 1024.0),
        ("mb", 1024.0 * 1024.0),
        ("gb", 1024.0 * 1024.0 * 1024.0),
        ("兆", 1024.0 * 1024.0),
        ("k", 1024.0),
        ("m", 1024.0 * 1024.0),
        ("g", 1024.0 * 1024.0 * 1024.0),
    ];
    let rest_str: String = chars[i..].iter().take(3).collect::<String>().to_ascii_lowercase();
    for (unit, mult) in UNITS {
        if rest_str.starts_with(unit) {
            let end = i + unit.chars().count();
            // Reject "MBps" / partial words such as "50months".
            if chars.get(end).is_some_and(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            let bytes = (value * mult).min(u64::MAX as f64).round() as u64;
            return Some((bytes, end));
        }
    }
    None
}

fn remove_char_range(text: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if start >= end || end > chars.len() {
        return text.to_owned();
    }
    chars[..start].iter().chain(&chars[end..]).collect()
}

/// Extracts a `min` or `max` size expression from `text` and returns
/// `(bytes, cleaned_text)`.
fn extract_size(text: &str, keywords: &[&str]) -> Option<(u64, String)> {
    let chars: Vec<char> = text.chars().collect();
    for kw in keywords {
        let kw_chars: Vec<char> = kw.chars().collect();
        let mut from = 0usize;
        while let Some(pos) = find_subseq(&chars, &kw_chars, from) {
            // Prefix form: `<kw> 50MB`
            if let Some((bytes, end)) = scan_number_unit(&chars, pos + kw_chars.len()) {
                let cleaned = remove_char_range(text, pos, end);
                return Some((bytes, cleaned));
            }
            // Postfix form: `50MB 以上` / `10M 以下`
            let window_start = pos.saturating_sub(32);
            for candidate in (window_start..pos).rev() {
                if let Some((bytes, end)) = scan_number_unit(&chars, candidate)
                    && end <= pos
                    && chars[end..pos].iter().all(|c| c.is_whitespace())
                {
                    let cleaned = remove_char_range(text, candidate, pos + kw_chars.len());
                    return Some((bytes, cleaned));
                }
            }
            from = pos + kw_chars.len().max(1);
        }
    }
    None
}

/// Extracts `超过 N 天` or `N 天前` → `(days, cleaned_text)`.
fn extract_older_than_days(text: &str) -> Option<(i64, String)> {
    let chars: Vec<char> = text.chars().collect();
    // `超过 N 天` (guard the unit with `天` so `超过 100MB` never matches).
    if let Some(kw_pos) = find_subseq(&chars, &['超', '过'], 0) {
        let mut i = kw_pos + 2;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let num_start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        let num_str: String = chars[num_start..i].iter().collect();
        if !num_str.is_empty() && i < chars.len() {
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if chars.get(j) == Some(&'天')
                && let Ok(days) = num_str.parse::<i64>()
            {
                return Some((days.max(0), remove_char_range(text, kw_pos, j + 1)));
            }
        }
    }
    // `<N> 天前`
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let num_str: String = chars[start..i].iter().collect();
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if chars.get(j) == Some(&'天') {
                let mut k = j + 1;
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                if chars.get(k) == Some(&'前')
                    && let Ok(days) = num_str.parse::<i64>()
                {
                    return Some((days.max(0), remove_char_range(text, start, k + 1)));
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

pub fn parse_local(query: &str) -> NlQuery {
    let q = query.trim();
    let low = q.to_ascii_lowercase();

    for (phrases, action) in ACTION_RULES {
        for p in *phrases {
            if !contains_word_ci(&low, p) {
                continue;
            }
            if *action == "bare_en" {
                // Bare English system verbs only fire on exact standalone word
                // so searching filenames like `lockscreen` is never hijacked.
                if !q.eq_ignore_ascii_case(p) {
                    continue;
                }
                let canonical = match p.to_ascii_lowercase().as_str() {
                    "lock" => "lock",
                    "sleep" => "sleep",
                    "drop" => "open_drop",
                    _ => "toggle_focus",
                };
                return NlQuery {
                    action: Some(canonical.to_owned()),
                    ..NlQuery::default()
                };
            }
            return NlQuery {
                action: Some((*action).to_owned()),
                ..NlQuery::default()
            };
        }
    }

    let mut modified_days = None;
    let mut rest = q.to_owned();
    for (phrases, days) in TIME_RULES {
        let matched = phrases.iter().find(|p| contains_word_ci(&low, p)).copied();
        if let Some(p) = matched {
            modified_days = Some(*days);
            rest = remove_phrase(&rest, p);
            break;
        }
    }

    // Extract size and "older than" expressions before keywords are split, so
    // `大于 50M 安装包` leaves no `50M` or `大于` residue in `keywords`.
    let mut max_size_bytes = None;
    if let Some((bytes, cleaned)) = extract_size(&rest, &["不超过", "小于", "以下"]) {
        max_size_bytes = Some(bytes);
        rest = cleaned;
    }
    let mut older_than_days = None;
    if let Some((days, cleaned)) = extract_older_than_days(&rest) {
        older_than_days = Some(days);
        rest = cleaned;
    }
    let mut min_size_bytes = None;
    if let Some((bytes, cleaned)) = extract_size(&rest, &["大于", "超过", "以上"]) {
        min_size_bytes = Some(bytes);
        rest = cleaned;
    }
    if min_size_bytes.is_none() && contains_word_ci(&rest, "大文件") {
        min_size_bytes = Some(50 * 1024 * 1024);
        rest = rest.replace("大文件", " ");
    }

    let mut extensions: Vec<String> = Vec::new();
    let mut invoice_kw = false;
    for (phrases, exts) in TYPE_RULES {
        let matched = phrases.iter().find(|p| contains_word_ci(&rest, p)).copied();
        if let Some(p) = matched {
            for e in *exts {
                if !extensions.iter().any(|x| x == e) {
                    extensions.push((*e).to_owned());
                }
            }
            if p.eq_ignore_ascii_case("发票") {
                invoice_kw = true;
            }
            rest = remove_phrase(&rest, p);
        }
    }

    for filler in [
        "帮我找一下", "帮我查一下", "帮我找", "帮我查", "给我找", "给我查", "找一下", "查一下",
        "搜索一下", "改过的", "修改过的", "修改过", "保存过的", "做过的", "搜索", "查找", "文件",
        "最近", "一下", "的",
    ] {
        rest = rest.replace(filler, " ");
    }
    let mut keywords: Vec<String> = Vec::new();
    if invoice_kw {
        keywords.push("发票".to_owned());
    }
    for piece in rest.split(|c: char| {
        c.is_whitespace() || matches!(c, '，' | '。' | '、' | '：' | ':' | ';' | ',' | '（' | '）' | '(' | ')')
    }) {
        let t = piece.trim();
        if t.is_empty() || t.starts_with('.') {
            // Leading-dot fragments are suffix leftovers of a removed type word
            // (e.g. `invoice.pdf` → `.pdf`), not filename keywords.
            continue;
        }
        let short: String = t.chars().take(40).collect();
        if !keywords.iter().any(|k| k == &short) {
            keywords.push(short);
        }
        if keywords.len() >= 8 {
            break;
        }
    }

    NlQuery {
        keywords,
        extensions,
        modified_days,
        min_size_bytes,
        max_size_bytes,
        older_than_days,
        action: None,
        used_ai: false,
    }
}

impl NlQuery {
    pub fn has_structured(&self) -> bool {
        self.action.is_some()
            || self.modified_days.is_some()
            || self.min_size_bytes.is_some()
            || self.max_size_bytes.is_some()
            || self.older_than_days.is_some()
            || !self.extensions.is_empty()
            || !self.keywords.is_empty()
    }
}

/// Whether a natural-language query should narrow index file hits rather than
/// run a literal substring search. Fires for time, size, or age constraints, or
/// an explicit type phrase together with filename keywords — plain filename
/// searches (`start_without_steam.bat`) still take the literal path.
pub fn is_nl_file_query(q: &NlQuery) -> bool {
    q.action.is_none()
        && (q.modified_days.is_some()
            || q.older_than_days.is_some()
            || q.min_size_bytes.is_some()
            || q.max_size_bytes.is_some()
            || (!q.extensions.is_empty() && !q.keywords.is_empty()))
}

/// Whether `file_matches` needs to call `fs::metadata` for this filter.
pub fn needs_metadata(q: &NlQuery) -> bool {
    q.modified_days.is_some()
        || q.older_than_days.is_some()
        || q.min_size_bytes.is_some()
        || q.max_size_bytes.is_some()
}

/// Extra filename keywords beyond type words (type word `发票` is already
/// expressed by `pdf`/`ofd` extensions, so we don't exclude `报销单.pdf`).
pub fn filename_keywords(q: &NlQuery) -> Vec<String> {
    q.keywords
        .iter()
        .filter(|k| !(k.as_str() == "发票" && !q.extensions.is_empty()))
        .cloned()
        .collect()
}

/// Index query strings to issue from a background worker. One per extension so
/// multi-extension filters (`pdf` + `ofd`) never require one file to end in two
/// suffixes at once. Index `Multi` mode ANDs space-separated tokens on filename.
pub fn index_queries(q: &NlQuery) -> Vec<String> {
    let fks = filename_keywords(q);
    if !q.extensions.is_empty() {
        q.extensions
            .iter()
            .map(|e| {
                if fks.is_empty() {
                    format!(".{e}")
                } else {
                    format!("{} .{}", fks.join(" "), e)
                }
            })
            .collect()
    } else {
        let joined = fks.join(" ");
        if joined.is_empty() { Vec::new() } else { vec![joined] }
    }
}

/// Client-side check on an index hit path: extension + filename keywords in
/// memory, then (only when size/time/age filters exist and ext+kw matched) one
/// `fs::metadata` call for size and modification time. Callers run this on the
/// background worker thread, never on the UI thread.
pub fn file_matches(path: &str, q: &NlQuery) -> bool {
    if !q.extensions.is_empty() {
        let ext_ok = std::path::Path::new(path)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| q.extensions.iter().any(|x| x.eq_ignore_ascii_case(&ext)));
        if !ext_ok {
            return false;
        }
    }
    let low = path.to_ascii_lowercase();
    let kw_ok = filename_keywords(q)
        .iter()
        .all(|kw| low.contains(&kw.to_ascii_lowercase()));
    if !kw_ok {
        return false;
    }
    if !needs_metadata(q) {
        return true;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let size = meta.len();
    if let Some(min) = q.min_size_bytes
        && size < min
    {
        return false;
    }
    if let Some(max) = q.max_size_bytes
        && size > max
    {
        return false;
    }
    if q.modified_days.is_some() || q.older_than_days.is_some() {
        let Ok(mt) = meta.modified() else {
            return false;
        };
        let now = SystemTime::now();
        if let Some(days) = q.modified_days {
            let cut = now
                .checked_sub(Duration::from_secs(days.max(0) as u64 * 86_400))
                .unwrap_or(UNIX_EPOCH);
            if mt < cut {
                return false;
            }
        }
        if let Some(days) = q.older_than_days {
            let cut = now
                .checked_sub(Duration::from_secs(days.max(0) as u64 * 86_400))
                .unwrap_or(UNIX_EPOCH);
            if mt > cut {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_file_nl_examples_parse_and_match() {
        let a = parse_local("上周的 pdf");
        assert_eq!(a.modified_days, Some(7));
        assert_eq!(a.extensions, vec!["pdf"]);
        assert!(is_nl_file_query(&a));
        assert_eq!(index_queries(&a), vec![".pdf".to_owned()]);
        // Pure extension / keyword matching without metadata constraints works
        // on paths regardless of whether they exist on disk.
        let a_ext_only = NlQuery { modified_days: None, ..a.clone() };
        assert!(file_matches("D:\\work\\report.pdf", &a_ext_only));
        assert!(!file_matches("D:\\work\\report.docx", &a_ext_only));

        let b = parse_local("昨天改过的发票");
        assert_eq!(b.modified_days, Some(2));
        assert_eq!(b.extensions, vec!["pdf", "ofd"]);
        assert_eq!(index_queries(&b), vec![".pdf".to_owned(), ".ofd".to_owned()]);
        let b_ext_only = NlQuery { modified_days: None, ..b.clone() };
        assert!(file_matches("D:\\报销单.pdf", &b_ext_only), "invoice extension should suffice");
        assert!(file_matches("D:\\发票原件.ofd", &b_ext_only));
        assert!(!file_matches("D:\\照片.png", &b_ext_only));

        let c = parse_local("今天的表格");
        assert_eq!(c.modified_days, Some(1));
        assert_eq!(c.extensions, vec!["xlsx", "xls", "csv"]);
    }

    #[test]
    fn spec_system_actions_parse_and_explicit_en_guard() {
        for (q, expect) in [
            ("锁屏", "lock"),
            ("专注模式", "toggle_focus"),
            ("清空回收站", "empty_bin"),
            ("手机传文件", "open_drop"),
        ] {
            let r = parse_local(q);
            assert_eq!(r.action.as_deref(), Some(expect), "query {q}");
            assert!(!is_nl_file_query(&r));
        }
        assert_eq!(parse_local("lock").action.as_deref(), Some("lock"));
        assert!(parse_local("lockscreen driver").action.is_none());
    }

    #[test]
    fn ai_json_field_names_match_winova_ai_output() {
        let parsed: NlQuery = serde_json::from_str(
            r#"{"keywords":["财务报销"],"extensions":["xlsx"],"modifiedDays":31,"action":null,"usedAi":true}"#,
        )
        .unwrap();
        assert_eq!(parsed.modified_days, Some(31));
        assert_eq!(parsed.extensions, vec!["xlsx"]);
        assert!(parsed.used_ai);
        assert_eq!(parsed.min_size_bytes, None);
        assert_eq!(parsed.max_size_bytes, None);
        assert_eq!(parsed.older_than_days, None);
    }

    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_dir(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "winova-search-nl-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    fn make_sized_file(dir: &std::path::Path, name: &str, bytes: u64, age_days: u64) -> String {
        let path = dir.join(name);
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(bytes).unwrap();
        let mtime = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        f.set_times(std::fs::FileTimes::new().set_modified(mtime)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn yesterday_pdf_parses_time_and_type_without_keywords() {
        let q = parse_local("昨天 PDF");
        assert_eq!(q.modified_days, Some(2));
        assert_eq!(q.extensions, vec!["pdf"]);
        assert!(q.keywords.is_empty(), "no stray keywords: {:?}", q.keywords);
        assert!(is_nl_file_query(&q));
        assert_eq!(index_queries(&q), vec![".pdf".to_owned()]);
    }

    #[test]
    fn size_filter_installers_matches_disk_files_and_index_queries() {
        let q = parse_local("大于 50M 安装包");
        assert_eq!(q.min_size_bytes, Some(50 * 1024 * 1024));
        assert_eq!(q.max_size_bytes, None);
        assert_eq!(q.older_than_days, None);
        assert_eq!(q.extensions, vec!["exe", "msi", "msix", "dmg"]);
        assert!(q.keywords.is_empty(), "size phrase stripped from keywords: {:?}", q.keywords);
        assert!(is_nl_file_query(&q));
        let queries = index_queries(&q);
        for ext in [".exe", ".msi", ".msix", ".dmg"] {
            assert!(queries.iter().any(|x| x == ext), "missing index query {ext}: {queries:?}");
        }

        let dir = make_temp_dir("biginst");
        let small = make_sized_file(&dir.0, "tiny.exe", 1024, 1);
        let big = make_sized_file(&dir.0, "setup-full.exe", 60 * 1024 * 1024, 1);
        let big_zip = make_sized_file(&dir.0, "bundle.zip", 60 * 1024 * 1024, 1);
        assert!(!file_matches(&small, &q));
        assert!(file_matches(&big, &q));
        assert!(!file_matches(&big_zip, &q), "extension still enforced alongside size");
    }

    #[test]
    fn over_100mb_archives_sets_min_size_not_older_than() {
        let q = parse_local("超过 100MB 压缩包");
        assert_eq!(q.min_size_bytes, Some(100 * 1024 * 1024));
        assert_eq!(q.older_than_days, None, "100MB must not parse as 超过 N 天");
        assert_eq!(q.extensions, vec!["zip", "rar", "7z", "tar", "gz"]);
        assert!(q.keywords.is_empty(), "keywords: {:?}", q.keywords);
        assert!(is_nl_file_query(&q));

        let dir = make_temp_dir("bigarc");
        let big_zip = make_sized_file(&dir.0, "data.rar", 120 * 1024 * 1024, 20);
        assert!(file_matches(&big_zip, &q), "size-only check does not apply age filter");
    }

    #[test]
    fn day_before_yesterday_screenshot_parses_cleanly() {
        let q = parse_local("前天的截图");
        assert_eq!(q.modified_days, Some(3));
        assert_eq!(q.extensions, vec!["png", "jpg", "jpeg", "webp"]);
        assert!(q.keywords.is_empty(), "keywords: {:?}", q.keywords);
        assert!(is_nl_file_query(&q));
        assert!(index_queries(&q).contains(&".png".to_string()));
    }

    #[test]
    fn plain_filename_is_not_hijacked_as_nl_file_query() {
        let q = parse_local("start_without_steam.bat");
        assert!(q.modified_days.is_none());
        assert!(q.min_size_bytes.is_none() && q.max_size_bytes.is_none() && q.older_than_days.is_none());
        assert!(!is_nl_file_query(&q));
        // An ordinary dot-suffixed filename that happens to contain a type word
        // inside an alphanumeric word (`report.pdf` / `invoice`) stays literal.
        assert!(!is_nl_file_query(&parse_local("invoice.pdf")));
    }

    #[test]
    fn max_size_and_older_than_days_filter_metadata_correctly() {
        let max_q = parse_local("小于 10M 音频");
        assert_eq!(max_q.max_size_bytes, Some(10 * 1024 * 1024));
        assert_eq!(max_q.min_size_bytes, None);
        assert_eq!(max_q.extensions, vec!["mp3", "flac", "wav", "m4a"]);

        let no_exceed = parse_local("不超过20MB压缩包");
        assert_eq!(no_exceed.max_size_bytes, Some(20 * 1024 * 1024));
        assert_eq!(no_exceed.min_size_bytes, None, "不超过 must not also trigger 超过 min");

        let old_q = parse_local("超过 14 天 压缩包");
        assert_eq!(old_q.older_than_days, Some(14));
        assert_eq!(old_q.min_size_bytes, None);
        assert!(old_q.keywords.is_empty(), "keywords: {:?}", old_q.keywords);
        assert!(is_nl_file_query(&old_q));

        let ago_q = parse_local("30天前的设计稿");
        assert_eq!(ago_q.older_than_days, Some(30));
        assert_eq!(ago_q.extensions, vec!["psd", "ai", "fig", "sketch"]);

        let dir = make_temp_dir("oldmax");
        let old_big = make_sized_file(&dir.0, "old.zip", 5 * 1024 * 1024, 20);
        let fresh_big = make_sized_file(&dir.0, "fresh.zip", 5 * 1024 * 1024, 2);
        assert!(file_matches(&old_big, &old_q));
        assert!(!file_matches(&fresh_big, &old_q));

        let small_mp3 = make_sized_file(&dir.0, "a.mp3", 1024 * 1024, 1);
        let large_mp3 = make_sized_file(&dir.0, "b.mp3", 15 * 1024 * 1024, 1);
        assert!(file_matches(&small_mp3, &max_q));
        assert!(!file_matches(&large_mp3, &max_q));

        let big_file_kw = parse_local("大文件");
        assert_eq!(big_file_kw.min_size_bytes, Some(50 * 1024 * 1024));
        assert!(is_nl_file_query(&big_file_kw));
    }
}
