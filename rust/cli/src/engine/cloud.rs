//! Native Rust cloud LLM SSE streaming client (OpenAI-compatible, Anthropic, Gemini).
//! Keeps cloud provider routing and streaming compiled inside the native binary.

use serde_json::json;
use std::{
    env,
    io::{BufRead, BufReader},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudProvider {
    Arthera,
    OpenAI,
    Anthropic,
    Gemini,
    DeepSeek,
    OpenRouter,
    Xai,
    GitHub,
}

impl CloudProvider {
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "arthera" | "arthera-cloud" | "aria" => Some(Self::Arthera),
            "openai" => Some(Self::OpenAI),
            "anthropic" => Some(Self::Anthropic),
            "google" | "gemini" => Some(Self::Gemini),
            "deepseek" => Some(Self::DeepSeek),
            "openrouter" => Some(Self::OpenRouter),
            "xai" | "grok" => Some(Self::Xai),
            "github" | "github-models" => Some(Self::GitHub),
            _ => None,
        }
    }

    pub fn api_key_env(self) -> &'static [&'static str] {
        match self {
            Self::Arthera => &["ARIA_API_KEY", "ARTHERA_API_KEY"],
            Self::OpenAI => &["OPENAI_API_KEY"],
            Self::Anthropic => &["ANTHROPIC_API_KEY"],
            Self::Gemini => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
            Self::DeepSeek => &["DEEPSEEK_API_KEY"],
            Self::OpenRouter => &["OPENROUTER_API_KEY"],
            Self::Xai => &["XAI_API_KEY"],
            Self::GitHub => &["GITHUB_TOKEN"],
        }
    }

    pub fn resolve_api_key(self) -> Option<String> {
        if let Some(found) = self
            .api_key_env()
            .iter()
            .find_map(|name| env::var(name).ok().filter(|v| !v.trim().is_empty()))
        {
            return Some(found);
        }
        if self == Self::GitHub {
            return read_gh_cli_token();
        }
        None
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Arthera => "Arthera Backend",
            Self::OpenAI => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Google Gemini",
            Self::DeepSeek => "DeepSeek",
            Self::OpenRouter => "OpenRouter",
            Self::Xai => "xAI",
            Self::GitHub => "GitHub Models",
        }
    }

    pub fn arthera_base_url() -> String {
        env::var("ARIA_API_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "https://api.arthera.xyz".to_owned())
    }

    pub fn base_url_env(self) -> &'static [&'static str] {
        match self {
            Self::Arthera => &["ARIA_API_URL"],
            Self::OpenAI => &["OPENAI_BASE_URL", "OPENAI_API_BASE"],
            Self::Anthropic => &["ANTHROPIC_BASE_URL"],
            Self::Gemini => &["GEMINI_BASE_URL"],
            Self::DeepSeek => &["DEEPSEEK_BASE_URL"],
            Self::OpenRouter => &["OPENROUTER_BASE_URL"],
            Self::Xai => &["XAI_BASE_URL"],
            Self::GitHub => &["GITHUB_MODELS_BASE_URL"],
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Arthera => "https://api.arthera.xyz",
            Self::OpenAI => "https://api.openai.com",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::DeepSeek => "https://api.deepseek.com",
            Self::OpenRouter => "https://openrouter.ai/api",
            Self::Xai => "https://api.x.ai",
            Self::GitHub => "https://models.github.ai/inference",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::Arthera | Self::Gemini => "gemini-4-neon",
            Self::OpenAI => "gpt-6.3-astra",
            Self::Anthropic => "claude-sonnet-5-5",
            Self::DeepSeek => "deepseek-chat",
            Self::OpenRouter => "openai/gpt-6.3-astra",
            Self::Xai => "grok-4.7",
            Self::GitHub => "openai/gpt-4o-mini",
        }
    }

    pub fn wire_model_id(self, model: &str) -> &str {
        match self {
            Self::OpenRouter | Self::GitHub => model,
            _ => model.split('/').next_back().unwrap_or(model),
        }
    }

    pub fn resolve_base_url(self) -> String {
        self.base_url_env()
            .iter()
            .find_map(|name| env::var(name).ok().filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| self.default_base_url().to_owned())
    }

    pub fn endpoint_with_base(self, base: &str, model: &str, api_key: &str) -> String {
        let model_id = self.wire_model_id(model);
        let root = base.trim().trim_end_matches('/');
        match self {
            Self::Arthera | Self::OpenAI | Self::DeepSeek | Self::OpenRouter | Self::Xai => {
                if root.ends_with("/v1") {
                    format!("{root}/chat/completions")
                } else {
                    format!("{root}/v1/chat/completions")
                }
            }
            Self::GitHub => {
                if root.ends_with("/inference") || root.ends_with("/v1") {
                    format!("{root}/chat/completions")
                } else {
                    format!("{root}/v1/chat/completions")
                }
            }
            Self::Anthropic => {
                if root.ends_with("/v1") {
                    format!("{root}/messages")
                } else {
                    format!("{root}/v1/messages")
                }
            }
            Self::Gemini => {
                if root.ends_with("/v1beta") {
                    format!("{root}/models/{model_id}:streamGenerateContent?alt=sse&key={api_key}")
                } else {
                    format!(
                        "{root}/v1beta/models/{model_id}:streamGenerateContent?alt=sse&key={api_key}"
                    )
                }
            }
        }
    }

    /// Tool-calling loops consume one JSON response, including Gemini's
    /// non-streaming endpoint. Honor the same configured base as text streaming.
    pub fn agent_endpoint_with_base(self, base: &str, model: &str, api_key: &str) -> String {
        if self != Self::Gemini {
            return self.endpoint_with_base(base, model, api_key);
        }
        let model_id = self.wire_model_id(model);
        let root = base.trim().trim_end_matches('/');
        let root = if root.ends_with("/v1beta") {
            root.to_owned()
        } else {
            format!("{root}/v1beta")
        };
        format!("{root}/models/{model_id}:generateContent?key={api_key}")
    }

    pub fn agent_endpoint(self, model: &str, api_key: &str) -> String {
        self.agent_endpoint_with_base(&self.resolve_base_url(), model, api_key)
    }

    pub fn endpoint(self, model: &str, api_key: &str) -> String {
        self.endpoint_with_base(&self.resolve_base_url(), model, api_key)
    }
}

/// Probe the private Arthera cloud backend (`/health`) natively without Python.
pub fn probe_arthera_backend(timeout: Duration) -> (bool, u128, Option<String>) {
    let url = format!(
        "{}/health",
        CloudProvider::arthera_base_url().trim_end_matches('/')
    );
    let start = std::time::Instant::now();
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .new_agent();
    match agent.get(&url).call() {
        Ok(resp) => {
            let ms = start.elapsed().as_millis();
            let code = resp.status().as_u16();
            if (200..300).contains(&code) {
                (true, ms, None)
            } else {
                (false, ms, Some(format!("HTTP {code}")))
            }
        }
        Err(err) => (false, start.elapsed().as_millis(), Some(err.to_string())),
    }
}

pub use aria_core::response::{
    parse_anthropic_sse_data, parse_gemini_sse_data, parse_openai_sse_data,
};

pub fn read_gh_cli_token() -> Option<String> {
    let output = std::process::Command::new("gh")
        .args(["auth", "token"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// When the user did not specify `--provider` or `--model`, pick an available
/// zero-config free tier:
/// 1. If any cloud provider already has an API key configured, stay on default routing.
/// 2. If local Ollama is reachable with at least one installed model, use it.
/// 3. If `GITHUB_TOKEN` (or `gh auth token`) is available, use GitHub Models free tier.
pub fn detect_zero_config_free_provider(ollama_url: &str) -> Option<(String, String)> {
    let known_paid = [
        CloudProvider::Arthera,
        CloudProvider::OpenAI,
        CloudProvider::Anthropic,
        CloudProvider::Gemini,
        CloudProvider::DeepSeek,
        CloudProvider::OpenRouter,
        CloudProvider::Xai,
    ];
    let has_paid = known_paid.iter().any(|p| p.resolve_api_key().is_some());
    detect_zero_config_free_provider_inner(ollama_url, has_paid)
}

fn detect_zero_config_free_provider_inner(
    ollama_url: &str,
    has_paid_key: bool,
) -> Option<(String, String)> {
    if has_paid_key {
        return None;
    }
    let health = super::ollama::probe_ollama(ollama_url, Duration::from_millis(250));
    if health.ok {
        if let Some(first_model) = health.models.into_iter().next() {
            return Some(("ollama".to_string(), first_model));
        }
    }
    if CloudProvider::GitHub.resolve_api_key().is_some() {
        return Some((
            "github".to_string(),
            CloudProvider::GitHub.default_model().to_string(),
        ));
    }
    None
}

pub fn normalize_reasoning_effort(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

pub fn resolved_reasoning_effort(provider: CloudProvider, model: &str) -> Option<&'static str> {
    if !matches!(
        provider,
        CloudProvider::OpenAI | CloudProvider::Arthera | CloudProvider::OpenRouter
    ) {
        return None;
    }
    let _ = model;
    std::env::var("ARIA_REASONING_EFFORT")
        .ok()
        .and_then(|v| normalize_reasoning_effort(&v))
}

/// Stream a cloud LLM completion natively via SSE without spawning Python.
pub fn stream_cloud_chat_cancelable(
    provider: CloudProvider,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut on_token: impl FnMut(&str),
) -> Result<String, String> {
    let api_key = provider.resolve_api_key().ok_or_else(|| {
        format!(
            "Missing API key ({}) for {}",
            provider.api_key_env().join(" or "),
            provider.display_name()
        )
    })?;
    let model_id = provider.wire_model_id(model);
    let url = provider.endpoint(model, &api_key);
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .new_agent();

    let mut resp = match provider {
        CloudProvider::Arthera
        | CloudProvider::OpenAI
        | CloudProvider::DeepSeek
        | CloudProvider::OpenRouter
        | CloudProvider::Xai
        | CloudProvider::GitHub => {
            let mut payload = json!({
                "model": model_id,
                "stream": true,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_message }
                ]
            });
            if let Some(effort) = resolved_reasoning_effort(provider, model_id) {
                payload["reasoning_effort"] = json!(effort);
            }
            agent
                .post(&url)
                .header("Authorization", &format!("Bearer {api_key}"))
                .content_type("application/json")
                .send(payload.to_string())
        }
        CloudProvider::Anthropic => {
            let payload = json!({
                "model": model_id,
                "max_tokens": 4096,
                "stream": true,
                "system": system_prompt,
                "messages": [
                    { "role": "user", "content": user_message }
                ]
            });
            agent
                .post(&url)
                .header("x-api-key", &api_key)
                .header("anthropic-version", "2023-06-01")
                .content_type("application/json")
                .send(payload.to_string())
        }
        CloudProvider::Gemini => {
            let payload = json!({
                "system_instruction": {
                    "parts": [{ "text": system_prompt }]
                },
                "contents": [{
                    "role": "user",
                    "parts": [{ "text": user_message }]
                }]
            });
            agent
                .post(&url)
                .content_type("application/json")
                .send(payload.to_string())
        }
    }
    .map_err(|e| format!("{} request failed: {e}", provider.display_name()))?;

    let reader = BufReader::new(resp.body_mut().as_reader());
    let mut full = String::new();
    for line in reader.lines() {
        if should_cancel() {
            return Err("cancelled".into());
        }
        let line = line.map_err(|e| format!("SSE read failed: {e}"))?;
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let parsed = match provider {
            CloudProvider::Arthera
            | CloudProvider::OpenAI
            | CloudProvider::DeepSeek
            | CloudProvider::OpenRouter
            | CloudProvider::Xai
            | CloudProvider::GitHub => parse_openai_sse_data(data),
            CloudProvider::Anthropic => parse_anthropic_sse_data(data),
            CloudProvider::Gemini => parse_gemini_sse_data(data),
        };
        if let Some((delta, done)) = parsed {
            if !delta.is_empty() {
                on_token(&delta);
                full.push_str(&delta);
            }
            if done {
                break;
            }
        }
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_endpoints_keep_non_streaming_gemini_and_configured_roots() {
        for base in ["http://localhost:1234", "http://localhost:1234/v1beta/"] {
            assert_eq!(
                CloudProvider::Gemini.agent_endpoint_with_base(base, "google/fixture", "key"),
                "http://localhost:1234/v1beta/models/fixture:generateContent?key=key"
            );
        }
        assert_eq!(CloudProvider::Gemini.agent_endpoint_with_base(CloudProvider::Gemini.default_base_url(), "fixture", "key"),
            "https://generativelanguage.googleapis.com/v1beta/models/fixture:generateContent?key=key");
        for provider in [
            CloudProvider::OpenAI,
            CloudProvider::Anthropic,
            CloudProvider::DeepSeek,
        ] {
            assert_eq!(
                provider.agent_endpoint_with_base("http://localhost:1234/v1", "fixture", "key"),
                provider.endpoint_with_base("http://localhost:1234/v1", "fixture", "key")
            );
        }
    }

    #[test]
    fn parses_openai_anthropic_and_gemini_sse_chunks() {
        let oa = r#"{"choices":[{"delta":{"content":"Hello"},"finish_reason":null}]}"#;
        assert_eq!(parse_openai_sse_data(oa), Some(("Hello".into(), false)));
        assert_eq!(parse_openai_sse_data("[DONE]"), Some(("".into(), true)));

        let ant = r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"World"}}"#;
        assert_eq!(parse_anthropic_sse_data(ant), Some(("World".into(), false)));
        assert_eq!(
            parse_anthropic_sse_data(r#"{"type":"message_stop"}"#),
            Some(("".into(), true))
        );

        let gem = r#"{"candidates":[{"content":{"parts":[{"text":"Aria"},{"text":" Code"}]},"finishReason":"STOP"}]}"#;
        assert_eq!(parse_gemini_sse_data(gem), Some(("Aria Code".into(), true)));
    }

    #[test]
    fn resolves_custom_base_urls_without_duplicate_version_segments() {
        assert_eq!(
            CloudProvider::OpenAI.endpoint_with_base("https://proxy.corp/v1/", "gpt-4o", "k"),
            "https://proxy.corp/v1/chat/completions"
        );
        assert_eq!(
            CloudProvider::OpenAI.endpoint_with_base("https://proxy.corp", "gpt-4o", "k"),
            "https://proxy.corp/v1/chat/completions"
        );
        assert_eq!(
            CloudProvider::Anthropic.endpoint_with_base(
                "https://claude-proxy.corp/v1",
                "claude-3-7-sonnet",
                "k"
            ),
            "https://claude-proxy.corp/v1/messages"
        );
        assert_eq!(
            CloudProvider::Gemini.endpoint_with_base(
                "https://gemini-proxy.corp/v1beta",
                "google/gemini-3.8-flash",
                "k"
            ),
            "https://gemini-proxy.corp/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse&key=k"
        );
    }

    #[test]
    fn maps_provider_ids_and_endpoints() {
        assert_eq!(
            CloudProvider::from_id("arthera"),
            Some(CloudProvider::Arthera)
        );
        assert_eq!(
            CloudProvider::from_id("openai"),
            Some(CloudProvider::OpenAI)
        );
        assert_eq!(
            CloudProvider::from_id("google"),
            Some(CloudProvider::Gemini)
        );
        assert_eq!(
            CloudProvider::Arthera.endpoint("aria-pro", "k"),
            "https://api.arthera.xyz/v1/chat/completions"
        );
        assert_eq!(
            CloudProvider::Anthropic.endpoint("claude-3-7-sonnet", "k"),
            "https://api.anthropic.com/v1/messages"
        );
        assert!(CloudProvider::Gemini
            .endpoint("google/gemini-3.8-flash", "k")
            .contains("gemini-3.8-flash:streamGenerateContent"));
        assert_eq!(CloudProvider::from_id("xai"), Some(CloudProvider::Xai));
        assert_eq!(CloudProvider::from_id("grok"), Some(CloudProvider::Xai));
        assert_eq!(
            CloudProvider::Xai.endpoint_with_base("https://api.x.ai", "grok-4", "k"),
            "https://api.x.ai/v1/chat/completions"
        );
        assert_eq!(CloudProvider::Xai.default_model(), "grok-4.7");
        assert_eq!(CloudProvider::Gemini.default_model(), "gemini-4-neon");
        assert_eq!(
            CloudProvider::Anthropic.default_model(),
            "claude-sonnet-5-5"
        );
        assert_eq!(CloudProvider::OpenAI.default_model(), "gpt-6.3-astra");
        assert_eq!(CloudProvider::GitHub.default_model(), "openai/gpt-4o-mini");
        assert_eq!(
            CloudProvider::GitHub.endpoint("openai/gpt-4o-mini", "k"),
            "https://models.github.ai/inference/chat/completions"
        );
        assert_eq!(
            CloudProvider::GitHub.wire_model_id("openai/gpt-4o-mini"),
            "openai/gpt-4o-mini"
        );
    }

    #[test]
    fn normalize_reasoning_effort_supports_astra_levels() {
        for level in ["low", "medium", "high", "xhigh", "max"] {
            assert_eq!(
                normalize_reasoning_effort(&level.to_uppercase()),
                Some(level)
            );
        }
        assert_eq!(normalize_reasoning_effort("ultra"), None);
    }

    #[test]
    fn zero_config_free_provider_prefers_reachable_ollama_tags() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let body = "{\"models\":[{\"name\":\"qwen3:8b\"}]}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let picked = detect_zero_config_free_provider_inner(&format!("http://{addr}"), false);
        server.join().unwrap();
        assert_eq!(picked, Some(("ollama".to_string(), "qwen3:8b".to_string())));
    }
}
