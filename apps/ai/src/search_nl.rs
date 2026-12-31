//! Natural-language search parser: 0ms local rules first; optional LLM JSON
//! translation only with explicit `--use-ai` and config opt-in.

use anyhow::{Result, anyhow, bail};
use muelle_config::AiAssistantConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::llm::{LlmClient, extract_json_object};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    (&["最近一个月", "本月", "上个月", "上月", "这月", "last month", "past month", "近一个月"], 31),
    (&["上周", "最近一周", "这周", "近7天", "最近7天", "last week", "past week"], 7),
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

/// Ordered longest-first so multi-word system phrases match before bare words.
const ACTION_RULES: &[(&[&str], &str)] = &[
    (&["手机传文件", "扫码传", "手机传", "open drop"], "open_drop"),
    (&["清空回收站", "empty bin", "empty trash"], "empty_bin"),
    (&["专注模式", "勿扰", "focus mode", "do not disturb"], "toggle_focus"),
    (&["锁定屏幕", "锁屏"], "lock"),
    (&["睡眠", "休眠"], "sleep"),
    (&["lock", "sleep", "drop"], "lock_fallback"),
];

fn contains_word_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.to_ascii_lowercase();
    let n = needle.to_ascii_lowercase();
    if !needle.is_ascii() {
        return h.contains(&n);
    }
    let chars: Vec<char> = h.chars().collect();
    let target: Vec<char> = n.chars().collect();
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
    if phrase.is_ascii() {
        // Case-insensitive removal of ASCII phrase.
        let mut out = String::new();
        let low_t = text.to_ascii_lowercase();
        let low_p = phrase.to_ascii_lowercase();
        let mut pos = 0usize;
        while pos < text.len() {
            if let Some(rel) = low_t[pos..].find(&low_p) {
                let s = pos + rel;
                let e = s + low_p.len();
                // Word boundary check.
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
            // Push one char.
            if let Some(ch) = text[pos..].chars().next() {
                out.push(ch);
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    } else {
        text.replace(phrase, " ")
    }
}

pub fn parse_local(query: &str) -> NlQuery {
    let q = query.trim();
    let low = q.to_ascii_lowercase();

    // 1. System action words (with English word boundaries).
    for (phrases, action) in ACTION_RULES {
        for p in *phrases {
            let matched = contains_word_ci(&low, p);
            if !matched {
                continue;
            }
            if *action == "lock_fallback" {
                let canonical = if p.eq_ignore_ascii_case("lock") {
                    "lock"
                } else if p.eq_ignore_ascii_case("sleep") {
                    "sleep"
                } else {
                    "open_drop"
                };
                return NlQuery {
                    keywords: Vec::new(),
                    extensions: Vec::new(),
                    modified_days: None,
                    action: Some(canonical.to_owned()),
                    used_ai: false,
                };
            }
            return NlQuery {
                keywords: Vec::new(),
                extensions: Vec::new(),
                modified_days: None,
                action: Some((*action).to_owned()),
                used_ai: false,
            };
        }
    }

    // 2. Time range (first matching tier wins).
    let mut modified_days = None;
    let mut rest = q.to_owned();
    for (phrases, days) in TIME_RULES {
        let mut matched_phrase = None;
        for p in *phrases {
            if contains_word_ci(&low, p) {
                matched_phrase = Some(*p);
                break;
            }
        }
        if let Some(p) = matched_phrase {
            modified_days = Some(*days);
            rest = remove_phrase(&rest, p);
            break;
        }
    }

    // 3. Type / extension terms. `发票` also stays as a keyword per spec example.
    let mut extensions: Vec<String> = Vec::new();
    let mut invoice_kw = false;
    for (phrases, exts) in TYPE_RULES {
        let mut matched: Option<&str> = None;
        for p in *phrases {
            if contains_word_ci(&rest, p) {
                matched = Some(*p);
                break;
            }
        }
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

    // 4. Remaining keywords after stripping scaffolding words.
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
    for piece in rest.split(|c: char| c.is_whitespace() || matches!(c, '，' | '。' | '、' | '：' | ':' | ';' | ',' | '（' | '）' | '(' | ')')) {
        let t = piece.trim();
        if t.is_empty() || t.chars().count() < 1 {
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
    pub fn has_structured_conditions(&self) -> bool {
        self.action.is_some()
            || self.modified_days.is_some()
            || !self.extensions.is_empty()
            || !self.keywords.is_empty()
    }

    pub fn sanitize_from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let mut keywords = Vec::new();
        if let Some(arr) = obj.get("keywords").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str).take(8) {
                let s: String = item.trim().chars().take(40).collect();
                if !s.is_empty() {
                    keywords.push(s);
                }
            }
        }
        let mut extensions = Vec::new();
        if let Some(arr) = obj.get("extensions").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str).take(10) {
                let e: String = item
                    .trim()
                    .trim_start_matches('.')
                    .to_ascii_lowercase();
                if !e.is_empty() && e.len() <= 10 && e.chars().all(|c| c.is_ascii_alphanumeric()) {
                    if !extensions.contains(&e) {
                        extensions.push(e);
                    }
                }
            }
        }
        let modified_days = obj
            .get("modifiedDays")
            .and_then(Value::as_i64)
            .filter(|d| (1..=3650).contains(d));
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .filter(|a| matches!(*a, "lock" | "toggle_focus" | "empty_bin" | "sleep" | "open_drop"))
            .map(str::to_owned);
        Some(Self {
            keywords,
            extensions,
            modified_days,
            action,
            used_ai: true,
        })
    }
}

pub fn run(query: &str, use_ai: bool) -> Result<NlQuery> {
    let local = parse_local(query);
    if !use_ai {
        return Ok(local);
    }
    if local.has_structured_conditions() {
        return Ok(local);
    }

    let cfg = muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default();
    let ai_cfg: AiAssistantConfig = cfg.ai_assistant;
    if !ai_cfg.enabled || !ai_cfg.search_nl_ai {
        return Ok(local);
    }
    let client = LlmClient::from_config(&ai_cfg);
    if !client.can_call() {
        return Ok(local);
    }

    let system = "你是文件搜索查询解析器。把用户的自然语言搜索请求翻译成严格 JSON（不要输出任何其他文字）：\
        {\"keywords\":[\"关键词\"],\"extensions\":[\"pdf\"],\"modifiedDays\":7,\"action\":null}。\
        modifiedDays 表示最近 N 天内修改（今天=1，昨天=2，上周/最近一周=7，上个月/最近一个月=31，没有则 null）。\
        extensions 为不带点的扩展名数组。action 仅可为 lock / toggle_focus / empty_bin / sleep / open_drop 或 null。\
        绝不编造或索取文件正文。";
    match client.chat(system, query, true) {
        Ok(raw) => {
            if let Some(v) = extract_json_object(&raw)
                && let Some(mut parsed) = NlQuery::sanitize_from_json(&v)
            {
                if parsed.keywords.is_empty()
                    && parsed.extensions.is_empty()
                    && parsed.modified_days.is_none()
                    && parsed.action.is_none()
                {
                    return Ok(local);
                }
                parsed.used_ai = true;
                return Ok(parsed);
            }
            Err(anyhow!("LLM returned unparseable search JSON"))
        }
        Err(e) => bail!("LLM search-nl failed: {e}"),
    }
}

#[cfg(test)]
pub fn to_json_string(q: &NlQuery) -> String {
    serde_json::to_string(q).unwrap_or_else(|_| "{\"keywords\":[]}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_examples_parse_locally() {
        let a = parse_local("上周的发票");
        assert_eq!(a.keywords, vec!["发票".to_owned()]);
        assert_eq!(a.extensions, vec!["pdf".to_owned(), "ofd".to_owned()]);
        assert_eq!(a.modified_days, Some(7));
        assert_eq!(a.action, None);
        assert!(!a.used_ai);

        let b = parse_local("昨天改过的表格");
        assert_eq!(b.modified_days, Some(2));
        assert_eq!(b.extensions, vec!["xlsx", "xls", "csv"]);
        assert!(b.keywords.is_empty(), "{:?}", b.keywords);

        let c = parse_local("锁屏");
        assert_eq!(c.action.as_deref(), Some("lock"));
        assert_eq!(c.modified_days, None);
        assert!(c.keywords.is_empty());
    }

    #[test]
    fn more_time_types_and_actions() {
        assert_eq!(parse_local("今天的 PDF 文件").modified_days, Some(1));
        assert_eq!(parse_local("今天的 PDF 文件").extensions, vec!["pdf"]);
        assert_eq!(parse_local("本月演示 ppt").extensions, vec!["pptx", "ppt"]);
        assert_eq!(parse_local("找一下最近的截图").extensions, vec!["png", "jpg", "jpeg", "webp"]);
        assert_eq!(parse_local("帮我找代码文件").extensions, vec!["rs", "ts", "tsx", "py", "js", "go", "cpp"]);
        assert_eq!(parse_local("开启专注模式").action.as_deref(), Some("toggle_focus"));
        assert_eq!(parse_local("清空回收站").action.as_deref(), Some("empty_bin"));
        assert_eq!(parse_local("电脑睡眠").action.as_deref(), Some("sleep"));
        assert_eq!(parse_local("手机传文件").action.as_deref(), Some("open_drop"));
        assert_eq!(parse_local("Lock screen now").action.as_deref(), Some("lock"));
        assert_eq!(parse_local("上个月的发票").modified_days, Some(31));
    }

    #[test]
    fn fallback_keyword_extraction_and_sanitize() {
        let q = parse_local("帮我找上个月做的财务报销表");
        assert_eq!(q.modified_days, Some(31));
        assert!(q.keywords.iter().any(|k| k.contains("财务报销")), "{:?}", q.keywords);
        // Serialization shape uses modifiedDays / usedAi.
        let s = to_json_string(&parse_local("今天的pdf"));
        assert!(s.contains("\"modifiedDays\":1"));
        assert!(s.contains("\"usedAi\":false"));
    }
}
