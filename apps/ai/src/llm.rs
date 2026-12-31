//! OpenAI-compatible synchronous `/chat/completions` client for DeepSeek,
//! OpenAI and local Ollama. 25s total timeout; Ollama allows an empty API key.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use muelle_config::AiAssistantConfig;
use serde_json::{Value, json};

pub struct LlmClient {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub enabled: bool,
}

impl LlmClient {
    pub fn from_config(cfg: &AiAssistantConfig) -> Self {
        let provider = cfg.provider.trim().to_ascii_lowercase();
        let mut base_url = cfg.base_url.trim().trim_end_matches('/').to_owned();
        if provider == "ollama" && base_url.contains("deepseek.com") {
            base_url = "http://127.0.0.1:11434/v1".to_owned();
        }
        if provider == "ollama" && base_url.is_empty() {
            base_url = "http://127.0.0.1:11434/v1".to_owned();
        }
        Self {
            provider,
            base_url,
            api_key: cfg.api_key.trim().to_owned(),
            model: cfg.model.trim().to_owned(),
            enabled: cfg.enabled,
        }
    }

    /// Whether remote calls are allowed by config + credentials.
    pub fn can_call(&self) -> bool {
        self.enabled
            && !self.model.is_empty()
            && !self.base_url.is_empty()
            && (self.provider == "ollama" || !self.api_key.is_empty())
    }

    fn endpoint(&self) -> String {
        let b = self.base_url.trim_end_matches('/');
        if b.ends_with("/chat/completions") {
            b.to_owned()
        } else if b.ends_with("/v1") {
            format!("{b}/chat/completions")
        } else if self.provider == "ollama" {
            // Accept bare `http://127.0.0.1:11434` too.
            format!("{b}/v1/chat/completions")
        } else {
            format!("{b}/chat/completions")
        }
    }

    pub fn chat(&self, system: &str, user: &str, json_mode: bool) -> Result<String> {
        if !self.can_call() {
            bail!("AI assistant disabled or API key missing");
        }
        let mut builder = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(25))
            .connect_timeout(Duration::from_secs(8));
        // Never route loopback Ollama traffic through a corporate HTTP proxy.
        let lower_base = self.base_url.to_ascii_lowercase();
        if lower_base.contains("127.0.0.1") || lower_base.contains("localhost") {
            builder = builder.no_proxy();
        }
        let client = builder.build().context("build HTTP client")?;

        let mut payload = json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user }
            ],
            "temperature": 0.2,
            "stream": false
        });
        if json_mode && self.provider != "ollama" {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("response_format".into(), json!({ "type": "json_object" }));
            }
        }

        let body_str = serde_json::to_string(&payload).context("serialize LLM payload")?;
        let url = self.endpoint();
        let mut req = client
            .post(&url)
            .header("Content-Type", "application/json; charset=utf-8")
            .body(body_str);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let resp = req.send().with_context(|| format!("POST {url} failed"))?;
        let status = resp.status();
        let text = resp.text().context("read LLM response body")?;
        if !status.is_success() {
            let short: String = text.chars().take(240).collect();
            bail!("LLM HTTP {status}: {short}");
        }
        let v: Value = serde_json::from_str(&text).context("LLM response is not JSON")?;
        if let Some(err) = v.get("error") {
            bail!("LLM error: {}", err);
        }
        let content = v
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("LLM response missing choices[0].message.content"))?;
        Ok(content.trim().to_owned())
    }
}

/// Strips Markdown code fences and extracts the outermost JSON object.
#[must_use]
pub fn extract_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && v.is_object()
    {
        return Some(v);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end > start {
        return serde_json::from_str::<Value>(&trimmed[start..=end]).ok();
    }
    None
}
