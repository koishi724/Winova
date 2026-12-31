//! 0ms local natural-language search parser for `Win+S` — mirrors
//! `winova-ai/src/search_nl.rs` rules and adds off-thread index query building
//! and filename/extension matching helpers.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NlQuery {
    pub keywords: Vec<String>,
    pub extensions: Vec<String>,
    #[serde(rename = "modifiedDays")]
    pub modified_days: Option<i64>,
    pub action: Option<String>,
    #[serde(rename = "usedAi")]
    pub used_ai: bool,
}

const TIME_RULES: &[(&[&str], i64)] = &[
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
        if t.is_empty() {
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
        action: None,
        used_ai: false,
    }
}

impl NlQuery {
    pub fn has_structured(&self) -> bool {
        self.action.is_some()
            || self.modified_days.is_some()
            || !self.extensions.is_empty()
            || !self.keywords.is_empty()
    }
}

/// Whether a natural-language query should narrow index file hits rather than
/// run a literal substring search. Requires a time phrase (like `上周`/`昨天`) so
/// plain filename searches (`report.pdf`, `invoice`) keep their normal behavior.
pub fn is_nl_file_query(q: &NlQuery) -> bool {
    q.action.is_none()
        && q.modified_days.is_some()
        && (!q.extensions.is_empty() || !q.keywords.is_empty())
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

/// Client-side exact extension + filename-keyword check on an index hit path.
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
    filename_keywords(q)
        .iter()
        .all(|kw| low.contains(&kw.to_ascii_lowercase()))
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
        assert!(file_matches("D:\\work\\report.pdf", &a));
        assert!(!file_matches("D:\\work\\report.docx", &a));

        let b = parse_local("昨天改过的发票");
        assert_eq!(b.modified_days, Some(2));
        assert_eq!(b.extensions, vec!["pdf", "ofd"]);
        assert_eq!(index_queries(&b), vec![".pdf".to_owned(), ".ofd".to_owned()]);
        assert!(file_matches("D:\\报销单.pdf", &b), "invoice extension should suffice");
        assert!(file_matches("D:\\发票原件.ofd", &b));
        assert!(!file_matches("D:\\照片.png", &b));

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
    }
}
