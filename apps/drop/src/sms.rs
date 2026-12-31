//! High-precision SMS OTP extractor supporting iPhone Shortcuts and Android
//! SmsForwarder payloads (JSON, form-urlencoded, plain text) with sender
//! signature extraction and false-positive filtering.

use std::collections::BTreeSet;

use serde_json::Value;
pub use winova_sms_otp::{OtpExtract, extract_otp};

use crate::http::{Request, form_decode};

const BODY_KEYS: &[&str] = &["text", "content", "msg", "message", "body"];
const SENDER_KEYS: &[&str] = &["sender", "from", "title", "org"];

/// Parses incoming SMS HTTP request payload by content type (or shape).
pub fn parse_payload(
    method: &str,
    query: &[(String, String)],
    content_type: &str,
    body: &[u8],
) -> (String, Option<String>) {
    let ct = content_type.to_ascii_lowercase();
    let trimmed = String::from_utf8_lossy(body);
    let trimmed_s = trimmed.trim_start();

    let mut fields: Vec<(String, String)> = Vec::new();
    if ct.contains("application/json") || trimmed_s.starts_with('{') {
        if let Ok(v) = serde_json::from_slice::<Value>(body) {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    if let Some(s) = val.as_str() {
                        fields.push((k.to_ascii_lowercase(), s.to_owned()));
                    } else if val.is_number() {
                        fields.push((k.to_ascii_lowercase(), val.to_string()));
                    }
                }
                // SmsForwarder / custom relays sometimes nest under `data`.
                if let Some(inner) = obj.get("data").and_then(Value::as_object) {
                    for (k, val) in inner {
                        if let Some(s) = val.as_str() {
                            fields.push((k.to_ascii_lowercase(), s.to_owned()));
                        }
                    }
                }
            }
        }
    } else if ct.contains("application/x-www-form-urlencoded")
        || (!ct.contains("text/plain") && body_looks_form(&trimmed))
    {
        for pair in trimmed.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            fields.push((form_decode(k).to_ascii_lowercase(), form_decode(v)));
        }
    } else {
        let _ = (method, query);
        return (trimmed.into_owned(), None);
    }

    let text = find_field(&fields, BODY_KEYS).unwrap_or_default();
    let sender = find_field(&fields, SENDER_KEYS).filter(|s| !s.trim().is_empty());
    (text, sender)
}

fn find_field(fields: &[(String, String)], keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some((_, v)) = fields.iter().find(|(k, _)| k == key) {
            if !v.trim().is_empty() {
                return Some(v.clone());
            }
        }
    }
    None
}

fn body_looks_form(text: &str) -> bool {
    BODY_KEYS.iter().any(|k| text.contains(&format!("{k}=")))
        && text.contains('=')
        && !text.contains('\n')
}

/// Extracts query helper for callers that pass query params (`?text=...` from
/// simple GET webhooks, optional).
pub fn text_from_query(pairs: &[(String, String)]) -> Option<String> {
    let mut seen = BTreeSet::new();
    for k in BODY_KEYS {
        if seen.insert(*k) {
            for (key, val) in pairs {
                if key.eq_ignore_ascii_case(k) && !val.trim().is_empty() {
                    return Some(val.clone());
                }
            }
        }
    }
    None
}

pub fn sender_from_query(pairs: &[(String, String)]) -> Option<String> {
    for k in SENDER_KEYS {
        for (key, val) in pairs {
            if key.eq_ignore_ascii_case(k) && !val.trim().is_empty() {
                return Some(val.clone());
            }
        }
    }
    None
}

/// Helper used by router so `Request` query is consulted too.
pub fn handle_sms_body<R: std::io::Read>(req: &mut Request<'_, R>, body: &[u8]) -> Option<OtpExtract> {
    let (text, sender) = parse_payload(&req.method, &req.query, &req.content_type, body);
    let text = if text.trim().is_empty() {
        text_from_query(&req.query).unwrap_or_default()
    } else {
        text
    };
    let sender = sender.or_else(|| sender_from_query(&req.query));
    extract_otp(&text, sender.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn from_json(v: &Value) -> (String, Option<String>) {
        let b = serde_json::to_vec(v).unwrap();
        parse_payload("POST", &[], "application/json", &b)
    }

    #[test]
    fn chinese_aliyun_leading_signature() {
        let (t, s) = from_json(&json!({"text": "【阿里云】您的验证码是482915，5分钟内有效。如非本人操作请忽略。", "sender": "1069001"}));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "482915");
        assert_eq!(r.sender, "阿里云");
    }

    #[test]
    fn chinese_wechat_pay_rejects_service_hotline_95588() {
        let (t, s) = from_json(&json!({"content": "【微信支付】您的确认码为 739102，请勿泄露。客服电话：95588"}));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "739102");
        assert_eq!(r.sender, "微信支付");
    }

    #[test]
    fn english_github_bracket_sender_and_8_digit_code() {
        let (t, s) = from_json(&json!({"message": "[GitHub] Your GitHub launch code is 48291037. Enter it to continue.", "from": "GitHub"}));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "48291037");
        assert_eq!(r.sender, "GitHub");
    }

    #[test]
    fn english_apple_id_fallback_sender() {
        let r = extract_otp("Your Apple ID verification code is 638291. Don't share it.", None).unwrap();
        assert_eq!(r.code, "638291");
        assert_eq!(r.sender, "短信");
        assert!(!r.preview.is_empty());
    }

    #[test]
    fn trailing_signature_and_alphanumeric_code() {
        let r = extract_otp("您的动态密码为 A7K9P2，10分钟内有效。【腾讯云】", Some("fallback")).unwrap();
        assert_eq!(r.code, "A7K9P2");
        assert_eq!(r.sender, "腾讯云");
    }

    #[test]
    fn bank_sms_excludes_card_tail_amount_time_and_year() {
        let text = "【招商银行】尾号4821卡12:30消费¥2000元，2026年12月29日验证码901234，切勿告知。";
        let r = extract_otp(text, None).unwrap();
        assert_eq!(r.code, "901234");
        assert_eq!(r.sender, "招商银行");
    }

    #[test]
    fn year_and_money_not_picked_over_real_code() {
        let r = extract_otp("【美团】2026年12月29日您的验证码为552019，订单金额¥129.00元。", None).unwrap();
        assert_eq!(r.code, "552019");
        assert_eq!(r.sender, "美团");
    }

    #[test]
    fn phone_number_and_operator_hotline_excluded() {
        let r = extract_otp("【中国移动】手机13800138000已续费，您的随机码是667788，详询10086。", None).unwrap();
        assert_eq!(r.code, "667788");
        assert_eq!(r.sender, "中国移动");
    }

    #[test]
    fn google_g_dash_numeric_code_supported() {
        let r = extract_otp("Google verification code: G-482910. Do not share.", None).unwrap();
        assert_eq!(r.code, "482910");
    }

    #[test]
    fn sms_forwarder_from_key_maps_sender() {
        let (t, s) = from_json(&json!({"from": "+447700900123", "content": "【抖音】您的登录码是 319045，5分钟内有效。"}));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "319045");
        assert_eq!(r.sender, "抖音");
    }

    #[test]
    fn form_urlencoded_payload_decodes_utf8_and_plus() {
        let body = "text=%E3%80%90%E7%9F%A5%E4%B9%8E%E3%80%91%E9%AA%8C%E8%AF%81%E7%A0%81%3A741258&sender=1069001";
        let (t, s) = parse_payload("POST", &[], "application/x-www-form-urlencoded", body.as_bytes());
        assert_eq!(s.as_deref(), Some("1069001"));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "741258");
        assert_eq!(r.sender, "知乎");
    }

    #[test]
    fn plain_text_body_with_query_sender() {
        let (t, s) = parse_payload("POST", &[], "text/plain; charset=utf-8", b"Your OTP is 804122");
        assert!(s.is_none());
        let r = extract_otp(&t, Some("Twilio")).unwrap();
        assert_eq!(r.code, "804122");
        assert_eq!(r.sender, "Twilio");
    }

    #[test]
    fn sms_without_verification_keyword_returns_none() {
        assert!(extract_otp("【菜鸟驿站】您的包裹取件码为884213，请尽快取件。", None).is_none());
        assert!(extract_otp("【银行】2026年账单流水号12345678已生成，尾号4821。", None).is_none());
    }

    #[test]
    fn keyword_with_only_year_or_hotline_returns_none() {
        assert!(extract_otp("验证码查询请拨95588或10086，办公年份2026。", None).is_none());
        assert!(extract_otp("2024年验证码系统升级，金额¥100元。", None).is_none());
    }

    #[test]
    fn code_farther_than_20_chars_is_not_matched() {
        let far = format!("验证码{}", "忽略".repeat(22));
        assert!(extract_otp(&format!("{far} 123456"), None).is_none());
    }

    #[test]
    fn english_pin_and_passcode_word_boundaries() {
        let r = extract_otp("Your passcode is 552134.", None).unwrap();
        assert_eq!(r.code, "552134");
        let r2 = extract_otp("PIN: 8842 is your security pin.", None).unwrap();
        assert_eq!(r2.code, "8842");
        assert_eq!(extract_otp("验证码:112358 请尽快验证", None).unwrap().code, "112358");
        // `postcode` must not match keyword `code`.
        assert!(extract_otp("Your postcode is 90210.", None).is_none());
    }

    #[test]
    fn generic_sender_keys_title_org_supported() {
        let (t, s) = from_json(&json!({"body": "安全码 628190 请在页面输入", "org": "Apple"}));
        let r = extract_otp(&t, s.as_deref()).unwrap();
        assert_eq!(r.code, "628190");
        assert_eq!(r.sender, "Apple");
        let (t2, s2) = from_json(&json!({"msg": "验证码：112233", "title": "WeChat"}));
        let r2 = extract_otp(&t2, s2.as_deref()).unwrap();
        assert_eq!(r2.code, "112233");
        assert_eq!(r2.sender, "WeChat");
    }
}
