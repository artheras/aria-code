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

/// Reasoning effort configured for this invocation, regardless of provider:
/// `--reasoning-effort` / `--effort` first, then `ARIA_REASONING_EFFORT`.
pub fn configured_reasoning_effort() -> Option<&'static str> {
    if let Some(effort) = cli_reasoning_effort() {
        return Some(effort);
    }
    std::env::var("ARIA_REASONING_EFFORT")
        .ok()
        .and_then(|v| normalize_reasoning_effort(&v))
}

/// Accepted `--reasoning-summary` values.
pub const REASONING_SUMMARY_VALUES: &str = "auto, concise, detailed, none";

/// Normalize a reasoning summary preference. `off` is accepted as an alias
/// for `none`.
pub fn normalize_reasoning_summary(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        "concise" => Some("concise"),
        "detailed" => Some("detailed"),
        "none" | "off" => Some("none"),
        _ => None,
    }
}

/// Reasoning summary configured for this invocation:
/// `--reasoning-summary` first, then `ARIA_REASONING_SUMMARY`, else unset.
pub fn resolved_reasoning_summary() -> Option<&'static str> {
    if let Some(summary) = CLI_REASONING_SUMMARY
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .to_owned()
    {
        return Some(summary);
    }
    std::env::var("ARIA_REASONING_SUMMARY")
        .ok()
        .and_then(|v| normalize_reasoning_summary(&v))
}

/// Per-invocation override set from `--reasoning-summary`. It takes
/// precedence over `ARIA_REASONING_SUMMARY` for the whole process.
static CLI_REASONING_SUMMARY: std::sync::RwLock<Option<&'static str>> =
    std::sync::RwLock::new(None);

/// Record the reasoning summary requested on the command line. `None`
/// (flag not passed) leaves the environment variable in charge. Invalid
/// values are ignored; callers validate while parsing.
pub fn apply_cli_reasoning_summary(summary: Option<&str>) -> Option<&'static str> {
    let normalized = normalize_reasoning_summary(summary?)?;
    *CLI_REASONING_SUMMARY
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(normalized);
    Some(normalized)
}

/// Map a reasoning effort onto Gemini `thinkingConfig.thinkingLevel`.
/// Gemini exposes `minimal`, `low`, `medium` and `high`, so the two
/// strongest aria-code levels both map to `high`.
pub fn gemini_thinking_level(effort: &str) -> Option<&'static str> {
    match effort {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" | "xhigh" | "max" => Some("high"),
        _ => None,
    }
}

/// Apply the configured reasoning effort and summary to a provider request
/// body. Providers without a reasoning control in their request schema
/// (DeepSeek, xAI, GitHub Models) are left unchanged.
pub fn apply_reasoning_controls(provider: CloudProvider, payload: &mut serde_json::Value) {
    apply_reasoning_controls_with(
        provider,
        payload,
        configured_reasoning_effort(),
        resolved_reasoning_summary(),
    );
}

/// Pure form of [`apply_reasoning_controls`] with explicit settings.
///
/// - OpenAI-compatible effort providers: top-level `reasoning_effort`
///   (unchanged from before). Reasoning summaries are only exposed by the
///   Responses API, which the native client does not call, so a summary
///   preference is not serialized for these providers.
/// - Anthropic Messages: `thinking: {"type": "adaptive"}` plus
///   `output_config: {"effort": <effort>}` (Anthropic accepts `low`,
///   `medium`, `high`, `xhigh`, `max`). A summary preference sets
///   `thinking.display` to `summarized`, or `omitted` for `none`.
/// - Gemini generateContent: `generationConfig.thinkingConfig` with
///   `thinkingLevel` and, when a summary preference is set,
///   `includeThoughts` (`false` for `none`).
pub fn apply_reasoning_controls_with(
    provider: CloudProvider,
    payload: &mut serde_json::Value,
    effort: Option<&str>,
    summary: Option<&str>,
) {
    use serde_json::json;
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    match provider {
        CloudProvider::OpenAI | CloudProvider::Arthera | CloudProvider::OpenRouter => {
            if let Some(effort) = effort {
                obj.insert("reasoning_effort".into(), json!(effort));
            }
        }
        CloudProvider::Anthropic => {
            if effort.is_none() && summary.is_none() {
                return;
            }
            let mut thinking = serde_json::Map::new();
            thinking.insert("type".into(), json!("adaptive"));
            match summary {
                Some("none") => {
                    thinking.insert("display".into(), json!("omitted"));
                }
                Some(_) => {
                    thinking.insert("display".into(), json!("summarized"));
                }
                None => {}
            }
            obj.insert("thinking".into(), serde_json::Value::Object(thinking));
            if let Some(effort) = effort {
                obj.insert("output_config".into(), json!({ "effort": effort }));
            }
        }
        CloudProvider::Gemini => {
            if effort.is_none() && summary.is_none() {
                return;
            }
            let generation = obj.entry("generationConfig").or_insert_with(|| json!({}));
            if !generation.is_object() {
                *generation = json!({});
            }
            let Some(generation) = generation.as_object_mut() else {
                return;
            };
            let thinking = generation
                .entry("thinkingConfig")
                .or_insert_with(|| json!({}));
            if !thinking.is_object() {
                *thinking = json!({});
            }
            let Some(thinking) = thinking.as_object_mut() else {
                return;
            };
            if let Some(level) = effort.and_then(gemini_thinking_level) {
                thinking.insert("thinkingLevel".into(), json!(level));
            }
            if let Some(summary) = summary {
                thinking.insert("includeThoughts".into(), json!(summary != "none"));
            }
        }
        CloudProvider::DeepSeek | CloudProvider::Xai | CloudProvider::GitHub => {}
    }
}

/// Per-invocation override set from `--reasoning-effort` (or `--effort`).
/// It takes precedence over `ARIA_REASONING_EFFORT` for the whole process,
/// including worker threads spawned by `app` mode.
static CLI_REASONING_EFFORT: std::sync::RwLock<Option<&'static str>> = std::sync::RwLock::new(None);

fn cli_reasoning_effort() -> Option<&'static str> {
    CLI_REASONING_EFFORT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .to_owned()
}

/// Record the reasoning effort requested on the command line for this
/// invocation. `None` (flag not passed) leaves the environment variable in
/// charge. Invalid values are ignored; callers validate while parsing.
/// Returns the normalized effort when one was applied.
pub fn apply_cli_reasoning_effort(effort: Option<&str>) -> Option<&'static str> {
    let normalized = normalize_reasoning_effort(effort?)?;
    *CLI_REASONING_EFFORT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(normalized);
    Some(normalized)
}

/// Stream a cloud LLM completion natively via SSE without spawning Python.
pub fn stream_cloud_chat_cancelable(
    provider: CloudProvider,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    on_token: impl FnMut(&str),
) -> Result<String, String> {
    let api_key = provider.resolve_api_key().ok_or_else(|| {
        format!(
            "Missing API key ({}) for {}",
            provider.api_key_env().join(" or "),
            provider.display_name()
        )
    })?;
    let url = provider.endpoint(model, &api_key);
    stream_cloud_chat_at_endpoint_cancelable(
        provider,
        &url,
        &api_key,
        model,
        system_prompt,
        user_message,
        timeout,
        should_cancel,
        on_token,
    )
}

/// Stream a completion against an explicit endpoint URL and API key
/// (used by custom `model_providers` such as vLLM, third-party gateways, or Aria staging).
#[allow(clippy::too_many_arguments)]
pub fn stream_cloud_chat_at_endpoint_cancelable(
    provider: CloudProvider,
    url: &str,
    api_key: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut on_token: impl FnMut(&str),
) -> Result<String, String> {
    let model_id = provider.wire_model_id(model);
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
            apply_reasoning_controls(provider, &mut payload);
            agent
                .post(url)
                .header("Authorization", &format!("Bearer {api_key}"))
                .content_type("application/json")
                .send(payload.to_string())
        }
        CloudProvider::Anthropic => {
            let mut payload = json!({
                "model": model_id,
                "max_tokens": 4096,
                "stream": true,
                "system": system_prompt,
                "messages": [
                    { "role": "user", "content": user_message }
                ]
            });
            apply_reasoning_controls(provider, &mut payload);
            agent
                .post(url)
                .header("x-api-key", api_key)
                .header("anthropic-version", "2023-06-01")
                .content_type("application/json")
                .send(payload.to_string())
        }
        CloudProvider::Gemini => {
            let mut payload = json!({
                "system_instruction": {
                    "parts": [{ "text": system_prompt }]
                },
                "contents": [{
                    "role": "user",
                    "parts": [{ "text": user_message }]
                }]
            });
            apply_reasoning_controls(provider, &mut payload);
            agent
                .post(url)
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

/// User-defined third-party, local, or future Aria model provider declared in
/// `~/.aria-code/config.json` or `<workspace>/.aria/config.json` under `model_providers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub protocol: String,
    pub api_key_env: Option<String>,
    pub default_model: Option<String>,
}

impl CustomProviderConfig {
    pub fn api_key_is_set(&self) -> Option<bool> {
        self.api_key_env
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .map(|k| env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
    }

    pub fn resolve_api_key(&self) -> Option<String> {
        self.api_key_env
            .as_deref()
            .filter(|k| !k.trim().is_empty())
            .and_then(|k| env::var(k).ok().filter(|v| !v.trim().is_empty()))
    }

    pub fn cloud_provider(&self) -> Option<CloudProvider> {
        match self.protocol.as_str() {
            "openai" => Some(CloudProvider::OpenAI),
            "anthropic" => Some(CloudProvider::Anthropic),
            "gemini" => Some(CloudProvider::Gemini),
            _ => None,
        }
    }
}

pub fn load_custom_providers_from_file(
    path: &std::path::Path,
) -> std::collections::BTreeMap<String, CustomProviderConfig> {
    let mut out = std::collections::BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(map) = root.get("model_providers").and_then(|v| v.as_object()) else {
        return out;
    };
    for (id, entry) in map {
        let trimmed_id = id.trim();
        let Some(base_url) = entry
            .get("base_url")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if trimmed_id.is_empty() {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed_id)
            .to_owned();
        let protocol = entry
            .get("protocol")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "openai" | "anthropic" | "gemini" | "ollama"))
            .unwrap_or_else(|| "openai".to_owned());
        let api_key_env = entry
            .get("api_key_env")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let default_model = entry
            .get("default_model")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.insert(
            trimmed_id.to_owned(),
            CustomProviderConfig {
                id: trimmed_id.to_owned(),
                name,
                base_url: base_url.to_owned(),
                protocol,
                api_key_env,
                default_model,
            },
        );
    }
    out
}

/// Validates a custom provider wire protocol.
pub fn validate_custom_provider_protocol(raw: &str) -> Result<String, String> {
    let norm = raw.trim().to_ascii_lowercase();
    if matches!(norm.as_str(), "openai" | "anthropic" | "gemini" | "ollama") {
        Ok(norm)
    } else {
        Err(format!(
            "Unsupported protocol `{raw}`; expected openai, anthropic, gemini, or ollama"
        ))
    }
}

/// Validates that `api_key_env` is an environment variable name rather than a literal secret.
pub fn validate_env_var_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("api_key_env cannot be empty".to_owned());
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return Err("api_key_env cannot be empty".to_owned());
    };
    let valid_first = first.is_ascii_alphabetic() || first == '_';
    let valid_rest = chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid_first || !valid_rest {
        return Err(format!(
            "Invalid env var name `{trimmed}`; pass an environment variable name (e.g. OPENAI_API_KEY), never a literal API key"
        ));
    }
    Ok(trimmed.to_owned())
}

fn atomic_write_json(path: &std::path::Path, value: &serde_json::Value) -> Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| {
        format!(
            "Failed to create config directory {}: {e}",
            parent.display()
        )
    })?;
    let body = serde_json::to_string_pretty(value)
        .map_err(|e| format!("Failed to serialize config JSON: {e}"))?;
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.json"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    {
        let mut file = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp config {}: {e}", tmp_path.display()))?;
        file.write_all(body.as_bytes())
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("Failed to write temp config {}: {e}", tmp_path.display()))?;
    }
    std::fs::rename(&tmp_path, path)
        .map_err(|e| format!("Failed to update config {}: {e}", path.display()))
}

/// Inserts or updates a custom provider under `model_providers` in the given config file,
/// preserving all unrelated keys. Never writes literal API keys — only `api_key_env` names.
pub fn save_custom_provider_to_file(
    path: &std::path::Path,
    cfg: &CustomProviderConfig,
) -> Result<(), String> {
    let id = cfg.id.trim().to_ascii_lowercase();
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "Invalid provider id `{}`; use letters, digits, '-', '_', or '.'",
            cfg.id
        ));
    }
    let base_url = cfg.base_url.trim();
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err(format!(
            "Invalid base_url `{base_url}`; must start with http:// or https://"
        ));
    }
    let protocol = validate_custom_provider_protocol(&cfg.protocol)?;
    let api_key_env = match cfg.api_key_env.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(validate_env_var_name(s)?),
        _ => None,
    };

    let mut root = match std::fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?,
        _ => serde_json::json!({}),
    };
    let Some(root_obj) = root.as_object_mut() else {
        return Err(format!(
            "Config file {} must contain a JSON object",
            path.display()
        ));
    };
    let entry_map = root_obj
        .entry("model_providers")
        .or_insert_with(|| serde_json::json!({}));
    let Some(providers_obj) = entry_map.as_object_mut() else {
        return Err("Config field `model_providers` must be a JSON object".to_owned());
    };

    let mut entry = serde_json::Map::new();
    let name = cfg.name.trim();
    if !name.is_empty() && name != id {
        entry.insert(
            "name".to_owned(),
            serde_json::Value::String(name.to_owned()),
        );
    }
    entry.insert(
        "base_url".to_owned(),
        serde_json::Value::String(base_url.to_owned()),
    );
    entry.insert("protocol".to_owned(), serde_json::Value::String(protocol));
    if let Some(env_name) = api_key_env {
        entry.insert(
            "api_key_env".to_owned(),
            serde_json::Value::String(env_name),
        );
    }
    if let Some(model) = cfg
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        entry.insert(
            "default_model".to_owned(),
            serde_json::Value::String(model.to_owned()),
        );
    }
    providers_obj.insert(id, serde_json::Value::Object(entry));
    atomic_write_json(path, &root)
}

/// Removes a custom provider entry from `model_providers` in the given config file,
/// preserving all unrelated keys. Returns `Ok(true)` if an entry was removed.
pub fn remove_custom_provider_from_file(path: &std::path::Path, id: &str) -> Result<bool, String> {
    let key = id.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Err("Provider id cannot be empty".to_owned());
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Failed to read {}: {e}", path.display())),
    };
    let mut root: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;
    let Some(providers_obj) = root
        .get_mut("model_providers")
        .and_then(|v| v.as_object_mut())
    else {
        return Ok(false);
    };
    let removed = providers_obj.remove(&key).is_some()
        || providers_obj
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&key))
            .cloned()
            .is_some_and(|orig| providers_obj.remove(&orig).is_some());
    if !removed {
        return Ok(false);
    }
    atomic_write_json(path, &root)?;
    Ok(true)
}

/// Loads `model_providers` strictly from the user-level config file
/// (`~/.aria-code/config.json`). Workspace configs are intentionally ignored
/// so untrusted cloned repositories cannot redirect prompts or API keys.
pub fn load_custom_providers(
    _workspace: &std::path::Path,
) -> std::collections::BTreeMap<String, CustomProviderConfig> {
    let mut merged = std::collections::BTreeMap::new();
    if let Ok(root) = crate::state::root() {
        merged.extend(load_custom_providers_from_file(&root.join("config.json")));
    }
    merged
}

/// Formats a concise `/status` summary showing the active model, effective
/// endpoint URL, wire protocol, key presence (never values), and custom providers.
pub fn format_endpoint_status_report(
    model: &str,
    provider: &str,
    local_ollama_url: &str,
    permission: &str,
    workspace: &std::path::Path,
    zh: bool,
) -> String {
    let custom = load_custom_providers(workspace);
    format_endpoint_status_report_with_providers(
        model,
        provider,
        local_ollama_url,
        permission,
        workspace,
        &custom,
        zh,
    )
}

pub fn format_endpoint_status_report_with_providers(
    model: &str,
    provider: &str,
    local_ollama_url: &str,
    permission: &str,
    workspace: &std::path::Path,
    custom: &std::collections::BTreeMap<String, CustomProviderConfig>,
    zh: bool,
) -> String {
    let provider_key = provider.trim().to_ascii_lowercase();

    let (protocol, base_url, key_status) = if let Some(cfg) = custom.get(&provider_key) {
        let key_desc = match cfg.api_key_is_set() {
            Some(true) => format!("set ({})", cfg.api_key_env.as_deref().unwrap_or("")),
            Some(false) => format!("missing ({})", cfg.api_key_env.as_deref().unwrap_or("")),
            None => "not required".to_owned(),
        };
        (cfg.protocol.clone(), cfg.base_url.clone(), key_desc)
    } else if provider_key == "ollama" || provider_key.is_empty() {
        (
            "ollama".to_owned(),
            local_ollama_url.to_owned(),
            "local (no key needed)".to_owned(),
        )
    } else if provider_key == "lmstudio" {
        (
            "openai-compatible".to_owned(),
            local_ollama_url.to_owned(),
            "local (no key needed)".to_owned(),
        )
    } else if let Some(cp) = CloudProvider::from_id(&provider_key) {
        let proto = match cp {
            CloudProvider::Anthropic => "anthropic-messages",
            CloudProvider::Gemini => "gemini",
            _ => "openai-compatible",
        };
        let key_desc = if cp.resolve_api_key().is_some() {
            "set".to_owned()
        } else {
            format!("missing ({})", cp.api_key_env().join(" / "))
        };
        (proto.to_owned(), cp.resolve_base_url(), key_desc)
    } else {
        (
            "unknown".to_owned(),
            "not configured".to_owned(),
            "unknown".to_owned(),
        )
    };

    let mut lines = vec![if zh {
        "### 当前连接状态 (`/status`)".to_owned()
    } else {
        "### Active Runtime Status (`/status`)".to_owned()
    }];
    lines.push(format!(
        "- Model: `{}`",
        if model.is_empty() { "unset" } else { model }
    ));
    lines.push(format!(
        "- Provider: `{}` ({protocol})",
        if provider.is_empty() {
            "auto"
        } else {
            provider
        }
    ));
    lines.push(format!("- Base URL: `{base_url}`"));
    lines.push(format!("- API Key: `{key_status}`"));
    lines.push(format!("- Permission: `{permission}`"));
    lines.push(format!("- Workspace: `{}`", workspace.display()));

    if !custom.is_empty() {
        lines.push(String::new());
        lines.push(if zh {
            "**自定义 `model_providers`（可在 `config.json` 中配置第三方或 Aria 模型）**".to_owned()
        } else {
            "**Custom `model_providers` (configured via `config.json`)**".to_owned()
        });
        for cfg in custom.values() {
            let model_hint = cfg
                .default_model
                .as_deref()
                .map(|m| format!(" · default `{m}`"))
                .unwrap_or_default();
            lines.push(format!(
                "- `{}` ({}) — `{}` [{}]{model_hint}",
                cfg.id, cfg.name, cfg.base_url, cfg.protocol
            ));
        }
    }
    lines.join("\n")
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

    fn clear_cli_reasoning_effort() {
        *CLI_REASONING_EFFORT
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    #[test]
    fn cli_reasoning_effort_overrides_env_which_overrides_default() {
        // Process-wide state: keep this test's mutations from interleaving
        // with other tests that resolve reasoning effort.
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous_env = std::env::var("ARIA_REASONING_EFFORT").ok();
        clear_cli_reasoning_effort();

        // Default: nothing configured.
        unsafe { std::env::remove_var("ARIA_REASONING_EFFORT") };
        assert_eq!(apply_cli_reasoning_effort(None), None);
        assert_eq!(configured_reasoning_effort(), None);

        // Env var applies when no CLI flag was passed.
        unsafe { std::env::set_var("ARIA_REASONING_EFFORT", "medium") };
        assert_eq!(configured_reasoning_effort(), Some("medium"));

        // CLI flag wins over the env var, normalized.
        assert_eq!(apply_cli_reasoning_effort(Some("HIGH")), Some("high"));
        assert_eq!(configured_reasoning_effort(), Some("high"));
        // The configured effort is provider-independent; per-provider mapping
        // happens in `apply_reasoning_controls_with`.
        assert_eq!(configured_reasoning_effort(), Some("high"));

        // CLI flag alone, without env.
        unsafe { std::env::remove_var("ARIA_REASONING_EFFORT") };
        assert_eq!(configured_reasoning_effort(), Some("high"));

        // Invalid CLI values are ignored and do not clobber the override.
        assert_eq!(apply_cli_reasoning_effort(Some("ultra")), None);
        assert_eq!(configured_reasoning_effort(), Some("high"));

        clear_cli_reasoning_effort();
        match previous_env {
            Some(value) => unsafe { std::env::set_var("ARIA_REASONING_EFFORT", value) },
            None => unsafe { std::env::remove_var("ARIA_REASONING_EFFORT") },
        }
    }

    #[test]
    fn normalize_reasoning_summary_accepts_known_levels() {
        for level in ["auto", "concise", "detailed", "none"] {
            assert_eq!(
                normalize_reasoning_summary(&format!("  {} ", level.to_uppercase())),
                Some(level)
            );
        }
        assert_eq!(normalize_reasoning_summary("off"), Some("none"));
        assert_eq!(normalize_reasoning_summary("verbose"), None);
        assert_eq!(normalize_reasoning_summary(""), None);
    }

    fn clear_cli_reasoning_summary() {
        *CLI_REASONING_SUMMARY
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    #[test]
    fn cli_reasoning_summary_overrides_env_which_overrides_default() {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous_env = std::env::var("ARIA_REASONING_SUMMARY").ok();
        clear_cli_reasoning_summary();

        // Default: nothing configured.
        unsafe { std::env::remove_var("ARIA_REASONING_SUMMARY") };
        assert_eq!(apply_cli_reasoning_summary(None), None);
        assert_eq!(resolved_reasoning_summary(), None);

        // Env var applies when no CLI flag was passed.
        unsafe { std::env::set_var("ARIA_REASONING_SUMMARY", "Detailed") };
        assert_eq!(resolved_reasoning_summary(), Some("detailed"));

        // CLI flag wins over the env var, normalized.
        assert_eq!(
            apply_cli_reasoning_summary(Some("CONCISE")),
            Some("concise")
        );
        assert_eq!(resolved_reasoning_summary(), Some("concise"));

        // CLI flag alone, without env.
        unsafe { std::env::remove_var("ARIA_REASONING_SUMMARY") };
        assert_eq!(resolved_reasoning_summary(), Some("concise"));

        // Invalid values are ignored and do not clobber the override.
        assert_eq!(apply_cli_reasoning_summary(Some("verbose")), None);
        assert_eq!(resolved_reasoning_summary(), Some("concise"));

        // An invalid env value falls back to the default.
        clear_cli_reasoning_summary();
        unsafe { std::env::set_var("ARIA_REASONING_SUMMARY", "verbose") };
        assert_eq!(resolved_reasoning_summary(), None);

        clear_cli_reasoning_summary();
        match previous_env {
            Some(value) => unsafe { std::env::set_var("ARIA_REASONING_SUMMARY", value) },
            None => unsafe { std::env::remove_var("ARIA_REASONING_SUMMARY") },
        }
    }

    #[test]
    fn openai_compatible_payloads_keep_reasoning_effort_only() {
        for provider in [
            CloudProvider::OpenAI,
            CloudProvider::Arthera,
            CloudProvider::OpenRouter,
        ] {
            let mut payload = json!({"model": "m", "messages": []});
            apply_reasoning_controls_with(provider, &mut payload, Some("xhigh"), Some("detailed"));
            assert_eq!(
                payload,
                json!({"model": "m", "messages": [], "reasoning_effort": "xhigh"})
            );

            // Summary alone leaves the chat-completions body untouched.
            let mut payload = json!({"model": "m"});
            apply_reasoning_controls_with(provider, &mut payload, None, Some("auto"));
            assert_eq!(payload, json!({"model": "m"}));
        }
    }

    #[test]
    fn providers_without_reasoning_controls_are_unchanged() {
        for provider in [
            CloudProvider::DeepSeek,
            CloudProvider::Xai,
            CloudProvider::GitHub,
        ] {
            let mut payload = json!({"model": "m"});
            apply_reasoning_controls_with(provider, &mut payload, Some("high"), Some("auto"));
            assert_eq!(payload, json!({"model": "m"}));
        }
    }

    #[test]
    fn anthropic_payload_maps_effort_and_summary() {
        let base = json!({"model": "claude", "max_tokens": 4096});

        // Nothing configured: request is unchanged.
        let mut payload = base.clone();
        apply_reasoning_controls_with(CloudProvider::Anthropic, &mut payload, None, None);
        assert_eq!(payload, base);

        // Every accepted effort passes through to output_config.effort.
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            let mut payload = base.clone();
            apply_reasoning_controls_with(
                CloudProvider::Anthropic,
                &mut payload,
                Some(effort),
                None,
            );
            assert_eq!(
                payload,
                json!({
                    "model": "claude",
                    "max_tokens": 4096,
                    "thinking": {"type": "adaptive"},
                    "output_config": {"effort": effort},
                })
            );
        }

        // Summary preference controls thinking.display.
        for (summary, display) in [
            ("auto", "summarized"),
            ("concise", "summarized"),
            ("detailed", "summarized"),
            ("none", "omitted"),
        ] {
            let mut payload = base.clone();
            apply_reasoning_controls_with(
                CloudProvider::Anthropic,
                &mut payload,
                Some("medium"),
                Some(summary),
            );
            assert_eq!(
                payload["thinking"],
                json!({"type": "adaptive", "display": display})
            );
            assert_eq!(payload["output_config"], json!({"effort": "medium"}));
        }

        // Summary without effort enables adaptive thinking without output_config.
        let mut payload = base.clone();
        apply_reasoning_controls_with(CloudProvider::Anthropic, &mut payload, None, Some("auto"));
        assert_eq!(
            payload,
            json!({
                "model": "claude",
                "max_tokens": 4096,
                "thinking": {"type": "adaptive", "display": "summarized"},
            })
        );
    }

    #[test]
    fn gemini_payload_maps_thinking_level_and_thoughts() {
        assert_eq!(gemini_thinking_level("low"), Some("low"));
        assert_eq!(gemini_thinking_level("medium"), Some("medium"));
        assert_eq!(gemini_thinking_level("high"), Some("high"));
        assert_eq!(gemini_thinking_level("xhigh"), Some("high"));
        assert_eq!(gemini_thinking_level("max"), Some("high"));

        let base = json!({"contents": []});
        let mut payload = base.clone();
        apply_reasoning_controls_with(CloudProvider::Gemini, &mut payload, None, None);
        assert_eq!(payload, base);

        let mut payload = base.clone();
        apply_reasoning_controls_with(CloudProvider::Gemini, &mut payload, Some("max"), None);
        assert_eq!(
            payload,
            json!({"contents": [], "generationConfig": {"thinkingConfig": {"thinkingLevel": "high"}}})
        );

        let mut payload = base.clone();
        apply_reasoning_controls_with(
            CloudProvider::Gemini,
            &mut payload,
            Some("low"),
            Some("concise"),
        );
        assert_eq!(
            payload["generationConfig"]["thinkingConfig"],
            json!({"thinkingLevel": "low", "includeThoughts": true})
        );

        // Summary `none` asks Gemini not to return thoughts.
        let mut payload = base.clone();
        apply_reasoning_controls_with(CloudProvider::Gemini, &mut payload, None, Some("none"));
        assert_eq!(
            payload,
            json!({"contents": [], "generationConfig": {"thinkingConfig": {"includeThoughts": false}}})
        );

        // Existing generationConfig keys are preserved.
        let mut payload = json!({"generationConfig": {"temperature": 0.2, "thinkingConfig": {"thinkingBudget": 5}}});
        apply_reasoning_controls_with(CloudProvider::Gemini, &mut payload, Some("medium"), None);
        assert_eq!(payload["generationConfig"]["temperature"], json!(0.2));
        assert_eq!(
            payload["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            json!(5)
        );
        assert_eq!(
            payload["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            json!("medium")
        );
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

    #[test]
    fn custom_providers_load_and_status_report_omits_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = dir.path().join(".aria");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.json"),
            r#"{
              "model_providers": {
                "aria-dev": {
                  "name": "Aria Model Staging",
                  "base_url": "https://staging.arthera.xyz/v1",
                  "protocol": "openai",
                  "api_key_env": "ARIA_DEV_TEST_KEY_UNSET",
                  "default_model": "aria-coder-7b"
                },
                "invalid": { "name": "Missing URL" }
              }
            }"#,
        )
        .unwrap();

        let providers = load_custom_providers_from_file(&cfg_dir.join("config.json"));
        assert_eq!(providers.len(), 1);
        let aria = &providers["aria-dev"];
        assert_eq!(aria.base_url, "https://staging.arthera.xyz/v1");
        assert_eq!(aria.protocol, "openai");
        assert_eq!(aria.default_model.as_deref(), Some("aria-coder-7b"));

        let report = format_endpoint_status_report_with_providers(
            "aria-coder-7b",
            "aria-dev",
            "http://127.0.0.1:11434",
            "read-only",
            dir.path(),
            &providers,
            false,
        );
        assert!(report.contains("https://staging.arthera.xyz/v1"));
        assert!(report.contains("missing (ARIA_DEV_TEST_KEY_UNSET)"));
        assert!(report.contains("Aria Model Staging"));
    }

    #[test]
    fn stream_cloud_chat_at_custom_endpoint_routes_to_base_url() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                headers.push_str(&line);
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            let mut body = vec![0u8; content_length];
            if content_length > 0 {
                reader.read_exact(&mut body).unwrap();
            }
            let req = format!("{headers}{}", String::from_utf8_lossy(&body));
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello Aria\"}}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            stream.write_all(resp.as_bytes()).unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            req
        });

        let endpoint = CloudProvider::OpenAI.endpoint_with_base(
            &format!("http://{addr}/v1"),
            "aria-coder-7b",
            "local",
        );
        let mut streamed = String::new();
        let result = stream_cloud_chat_at_endpoint_cancelable(
            CloudProvider::OpenAI,
            &endpoint,
            "local",
            "aria-coder-7b",
            "system",
            "hi",
            Duration::from_secs(5),
            || false,
            |d| streamed.push_str(d),
        )
        .unwrap();
        let req = server.join().unwrap();
        assert!(req.contains("POST /v1/chat/completions HTTP/1.1"));
        assert!(req
            .to_ascii_lowercase()
            .contains("authorization: bearer local"));
        assert!(req.contains("aria-coder-7b"));
        assert_eq!(streamed, "Hello Aria");
        assert_eq!(result, "Hello Aria");
    }

    #[test]
    fn save_and_remove_custom_provider_preserves_config_and_rejects_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.json");
        std::fs::write(&cfg_path, r#"{"theme": "light", "language": "zh"}"#).unwrap();

        let ollama_cfg = CustomProviderConfig {
            id: "lan-ollama".to_owned(),
            name: "LAN Ollama".to_owned(),
            base_url: "http://192.168.1.50:11434".to_owned(),
            protocol: "ollama".to_owned(),
            api_key_env: None,
            default_model: Some("qwen2.5:7b".to_owned()),
        };
        save_custom_provider_to_file(&cfg_path, &ollama_cfg).unwrap();

        let loaded = load_custom_providers_from_file(&cfg_path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded["lan-ollama"].protocol, "ollama");
        assert_eq!(loaded["lan-ollama"].base_url, "http://192.168.1.50:11434");
        assert_eq!(
            loaded["lan-ollama"].default_model.as_deref(),
            Some("qwen2.5:7b")
        );

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(raw["theme"], "light");
        assert_eq!(raw["language"], "zh");

        let bad_key = CustomProviderConfig {
            id: "bad".to_owned(),
            name: "Bad".to_owned(),
            base_url: "https://api.example.com/v1".to_owned(),
            protocol: "openai".to_owned(),
            api_key_env: Some("sk-secret-123".to_owned()),
            default_model: None,
        };
        assert!(save_custom_provider_to_file(&cfg_path, &bad_key).is_err());

        let bad_url = CustomProviderConfig {
            id: "bad-url".to_owned(),
            name: "Bad URL".to_owned(),
            base_url: "ftp://example.com".to_owned(),
            protocol: "openai".to_owned(),
            api_key_env: None,
            default_model: None,
        };
        assert!(save_custom_provider_to_file(&cfg_path, &bad_url).is_err());

        assert!(remove_custom_provider_from_file(&cfg_path, "lan-ollama").unwrap());
        assert!(!remove_custom_provider_from_file(&cfg_path, "lan-ollama").unwrap());
        let after = load_custom_providers_from_file(&cfg_path);
        assert!(after.is_empty());
        let raw_after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(raw_after["theme"], "light");
    }
}
