//! Pure, zero-dependency SMS OTP (verification code) extractor shared by
//! `winova-drop` (Wi-Fi webhook) and `winova-bt` (Bluetooth MAP + BLE ANCS).
//!
//! Extracts Chinese/English verification codes (4–8 digits or 6-char alnum),
//! normalizes `【...】` / `[...]` sender signatures, and filters out false
//! positives such as dates, timestamps, currency amounts, card tail numbers,
//! years (2024–2030), and operator/bank hotlines (`10086`, `95588`, `400-*`).

/// Extracted SMS verification code and human-readable metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtpExtract {
    pub sender: String,
    pub code: String,
    pub preview: String,
}

const CN_KEYWORDS: &[&str] = &[
    "验证码",
    "校验码",
    "动态密码",
    "动态码",
    "确认码",
    "安全码",
    "登录码",
    "随机码",
];
const EN_KEYWORDS: &[&str] = &["passcode", "verification", "code", "otp", "pin"];

/// Extracts a verification code from raw SMS / notification text.
/// Returns `None` when no verification keyword or valid code token is present.
#[must_use]
pub fn extract_otp(text: &str, sender_hint: Option<&str>) -> Option<OtpExtract> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    // 1. Source / signature extraction (`【...】` or `[...]` at start or end).
    let (cleaned, bracket_sender) = strip_signature(text);
    let sender = bracket_sender
        .or_else(|| {
            sender_hint
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(24).collect::<String>())
        })
        .unwrap_or_else(|| "短信".to_owned());

    // 2. Semantic keyword positions (in char indices).
    let chars: Vec<char> = cleaned.chars().collect();
    let lower_ascii: String = chars.iter().map(|c| c.to_ascii_lowercase()).collect();
    let lower_chars: Vec<char> = lower_ascii.chars().collect();
    let mut spans: Vec<(usize, usize)> = Vec::new();

    for kw in CN_KEYWORDS {
        let kw_chars: Vec<char> = kw.chars().collect();
        if kw_chars.is_empty() || chars.len() < kw_chars.len() {
            continue;
        }
        for i in 0..=(chars.len() - kw_chars.len()) {
            if chars[i..i + kw_chars.len()] == kw_chars[..] {
                spans.push((i, i + kw_chars.len()));
            }
        }
    }
    for kw in EN_KEYWORDS {
        for (s, e) in find_word_ci(&lower_chars, kw) {
            spans.push((s, e));
        }
    }
    if spans.is_empty() {
        return None;
    }

    // 3. Candidate tokens with boundary and false-positive rules.
    let candidates = scan_candidates(&chars);
    let mut best: Option<(i32, String)> = None; // (score, code); lower score = better
    for cand in &candidates {
        let mut best_dist = i32::MAX;
        for &(ks, ke) in &spans {
            let dist = if cand.end <= ks {
                (ks - cand.end) as i32
            } else if cand.start >= ke {
                (cand.start - ke) as i32
            } else {
                0
            };
            if dist <= 20 && dist < best_dist {
                best_dist = dist;
            }
        }
        if best_dist == i32::MAX {
            continue;
        }
        let after = spans
            .iter()
            .any(|&(_, ke)| cand.start >= ke && (cand.start - ke) <= 20);
        let score = best_dist * 10 + if after { 0 } else { 3 } + cand.penalty;
        match &best {
            Some((s, _)) if *s <= score => {}
            _ => best = Some((score, cand.text.clone())),
        }
    }

    let code = best.map(|(_, c)| c)?;
    let preview: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let preview = if preview.chars().count() > 90 {
        format!("{}…", preview.chars().take(89).collect::<String>())
    } else {
        preview
    };
    Some(OtpExtract {
        sender,
        code,
        preview,
    })
}

fn find_word_ci(chars: &[char], kw: &str) -> Vec<(usize, usize)> {
    let target: Vec<char> = kw.chars().collect();
    let mut out = Vec::new();
    if target.is_empty() || chars.len() < target.len() {
        return out;
    }
    for i in 0..=(chars.len() - target.len()) {
        if chars[i..i + target.len()] == target[..] {
            let before_ok = i == 0 || !chars[i - 1].is_ascii_alphabetic();
            let after_idx = i + target.len();
            let after_ok = after_idx >= chars.len() || !chars[after_idx].is_ascii_alphabetic();
            if before_ok && after_ok {
                out.push((i, after_idx));
            }
        }
    }
    out
}

fn strip_signature(text: &str) -> (String, Option<String>) {
    let t = text.trim();
    if let Some(rest) = t.strip_prefix('【')
        && let Some(close) = rest.find('】')
        && close <= 48
    {
        let inner = &rest[..close];
        if !inner.trim().is_empty() {
            return (
                rest[close + '】'.len_utf8()..].trim().to_owned(),
                Some(inner.trim().to_owned()),
            );
        }
    }
    if let Some(open) = t.rfind('【')
        && t.ends_with('】')
    {
        let inner = &t[open + '【'.len_utf8()..t.len() - '】'.len_utf8()];
        if !inner.trim().is_empty() && open > 0 {
            let cleaned = &t[..open];
            return (cleaned.trim().to_owned(), Some(inner.trim().to_owned()));
        }
    }
    let is_sig_inner = |s: &str| {
        let n = s.chars().count();
        (2..=30).contains(&n)
            && s.chars().any(|c| c.is_alphabetic() || !c.is_ascii())
            && !s.contains(' ')
    };
    if let Some(rest) = t.strip_prefix('[')
        && let Some(close) = rest.find(']')
    {
        let inner = &rest[..close];
        if is_sig_inner(inner) {
            return (
                rest[close + 1..].trim().to_owned(),
                Some(inner.trim().to_owned()),
            );
        }
    }
    if let Some(open) = t.rfind('[')
        && t.ends_with(']')
    {
        let inner = &t[open + 1..t.len() - 1];
        if is_sig_inner(inner) {
            return (t[..open].trim().to_owned(), Some(inner.trim().to_owned()));
        }
    }
    (t.to_owned(), None)
}

struct Candidate {
    start: usize,
    end: usize,
    text: String,
    penalty: i32,
}

fn scan_candidates(chars: &[char]) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let end = i;
            let token: String = chars[start..end].iter().collect();
            if let Some(cand) = validate_token(chars, start, end, &token) {
                out.push(cand);
            }
        } else {
            i += 1;
        }
    }
    out
}

fn validate_token(chars: &[char], start: usize, end: usize, token: &str) -> Option<Candidate> {
    let len = token.chars().count();
    let all_digits = token.bytes().all(|b| b.is_ascii_digit());
    let prev = if start > 0 { Some(chars[start - 1]) } else { None };
    let next = if end < chars.len() { Some(chars[end]) } else { None };

    let colon_time = (next == Some(':') && end + 1 < chars.len() && chars[end + 1].is_ascii_digit())
        || (prev == Some(':') && start >= 2 && chars[start - 2].is_ascii_digit());
    let dash_date = (next == Some('-') && end + 1 < chars.len() && chars[end + 1].is_ascii_digit())
        || (prev == Some('-') && start >= 2 && chars[start - 2].is_ascii_digit());
    if colon_time || dash_date {
        return None;
    }

    if all_digits {
        if !(4..=8).contains(&len) {
            return None;
        }
        let dot_after_digit = next == Some('.')
            && end + 1 < chars.len()
            && chars[end + 1].is_ascii_digit();
        let dot_before_digit = prev == Some('.')
            && start >= 2
            && chars[start - 2].is_ascii_digit();
        if dot_after_digit || dot_before_digit {
            return None;
        }
        if next.is_some_and(|c| matches!(c, '元' | '块'))
            || prev.is_some_and(|c| matches!(c, '¥' | '￥' | '$'))
        {
            return None;
        }
        if start >= 2 {
            let p2 = chars[start - 2];
            if matches!(p2, '¥' | '￥' | '$') && chars[start - 1].is_whitespace() {
                return None;
            }
        }
        let year_num = token.parse::<u32>().unwrap_or(0);
        if (2024..=2030).contains(&year_num) || next == Some('年') {
            return None;
        }
        if matches!(token, "10086" | "10010" | "10000" | "10001" | "95588")
            || (len == 5 && (token.starts_with("955") || token.starts_with("400")))
        {
            return None;
        }
        if start >= 2 && chars[start - 2] == '尾' && chars[start - 1] == '号' {
            return None;
        }
        let penalty = if len == 6 { -1 } else { 0 };
        return Some(Candidate {
            start,
            end,
            text: token.to_owned(),
            penalty,
        });
    }

    if len == 6
        && token.chars().any(|c| c.is_ascii_alphabetic())
        && token.chars().any(|c| c.is_ascii_digit())
    {
        return Some(Candidate {
            start,
            end,
            text: token.to_owned(),
            penalty: 2,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_and_english_otp_extraction() {
        let r = extract_otp("【阿里云】您的验证码是482915，5分钟内有效。", Some("1069001")).unwrap();
        assert_eq!(r.code, "482915");
        assert_eq!(r.sender, "阿里云");

        let r2 = extract_otp("Your verification code is 638291. Valid for 10 min.", Some("Apple")).unwrap();
        assert_eq!(r2.code, "638291");
        assert_eq!(r2.sender, "Apple");
    }

    #[test]
    fn rejects_non_otp_and_hotlines() {
        assert!(extract_otp("您尾号8848的信用卡于2026-12-30消费¥128.50元", Some("招行")).is_none());
        let r = extract_otp("【微信支付】您的确认码为 739102，客服电话：95588", None).unwrap();
        assert_eq!(r.code, "739102");
    }
}
