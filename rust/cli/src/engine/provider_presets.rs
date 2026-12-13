#![allow(dead_code)]

//! Built-in OpenAI-compatible & Arthera gateway provider presets.
//!
//! Ported from `go/runtime/provider_presets.go`.

use serde_json::Value;

pub const GATEWAY_PROVIDER_ID: &str = "arthera";
pub const GATEWAY_DEFAULT_MODEL: &str = "google/gemini-3.8-flash";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub model: &'static str,
    pub env_key: &'static str,
    pub key_url: &'static str,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com",
        model: "gpt-6.3-astra",
        env_key: "OPENAI_API_KEY",
        key_url: "https://platform.openai.com/api-keys",
    },
    ProviderPreset {
        id: "anthropic",
        name: "Anthropic",
        base_url: "https://api.anthropic.com/v1",
        model: "claude-sonnet-5-5",
        env_key: "ANTHROPIC_API_KEY",
        key_url: "https://console.anthropic.com/settings/keys",
    },
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com",
        model: "deepseek-chat",
        env_key: "DEEPSEEK_API_KEY",
        key_url: "https://platform.deepseek.com/api_keys",
    },
    ProviderPreset {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api",
        model: "openai/gpt-6.3-astra",
        env_key: "OPENROUTER_API_KEY",
        key_url: "https://openrouter.ai/keys",
    },
    ProviderPreset {
        id: "siliconflow",
        name: "SiliconFlow",
        base_url: "https://api.siliconflow.cn",
        model: "deepseek-ai/DeepSeek-V3",
        env_key: "SILICONFLOW_API_KEY",
        key_url: "https://cloud.siliconflow.cn/account/ak",
    },
    ProviderPreset {
        id: "dashscope",
        name: "Alibaba DashScope",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode",
        model: "qwen-plus",
        env_key: "DASHSCOPE_API_KEY",
        key_url: "https://bailian.console.aliyun.com/",
    },
    ProviderPreset {
        id: "moonshot",
        name: "Moonshot",
        base_url: "https://api.moonshot.cn/v1",
        model: "moonshot-v1-8k",
        env_key: "MOONSHOT_API_KEY",
        key_url: "https://platform.moonshot.cn/console/api-keys",
    },
    ProviderPreset {
        id: "zhipu",
        name: "Zhipu",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        model: "glm-4-plus",
        env_key: "ZHIPUAI_API_KEY",
        key_url: "https://open.bigmodel.cn/usercenter/apikeys",
    },
    ProviderPreset {
        id: "minimax",
        name: "MiniMax",
        base_url: "https://api.minimax.chat/v1",
        model: "MiniMax-Text-01",
        env_key: "MINIMAX_API_KEY",
        key_url: "https://platform.minimaxi.com/",
    },
    ProviderPreset {
        id: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai",
        model: "llama-3.3-70b-versatile",
        env_key: "GROQ_API_KEY",
        key_url: "https://console.groq.com/keys",
    },
    ProviderPreset {
        id: "together",
        name: "Together",
        base_url: "https://api.together.xyz",
        model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
        env_key: "TOGETHER_API_KEY",
        key_url: "https://api.together.xyz/settings/api-keys",
    },
    ProviderPreset {
        id: "xai",
        name: "xAI (Grok)",
        base_url: "https://api.x.ai",
        model: "grok-4.7",
        env_key: "XAI_API_KEY",
        key_url: "https://console.x.ai/",
    },
    ProviderPreset {
        id: "github",
        name: "GitHub Models (Free Tier)",
        base_url: "https://models.github.ai/inference",
        model: "openai/gpt-4o-mini",
        env_key: "GITHUB_TOKEN",
        key_url: "https://github.com/settings/tokens",
    },
    ProviderPreset {
        id: "lmstudio",
        name: "LM Studio (local)",
        base_url: "http://localhost:1234",
        model: "",
        env_key: "",
        key_url: "",
    },
    ProviderPreset {
        id: "vllm",
        name: "vLLM (local)",
        base_url: "http://localhost:8000",
        model: "",
        env_key: "",
        key_url: "",
    },
    ProviderPreset {
        id: "llamacpp",
        name: "llama.cpp (local)",
        base_url: "http://localhost:8080",
        model: "",
        env_key: "",
        key_url: "",
    },
    ProviderPreset {
        id: "openai-compatible",
        name: "OpenAI Compatible",
        base_url: "http://localhost:8000/v1",
        model: "",
        env_key: "OPENAI_API_KEY",
        key_url: "",
    },
];

/// Returns true when `model` is a Google/Vertex ID or empty (fresh-install default).
pub fn cloud_styled_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    m.is_empty() || m.starts_with("google/") || m.starts_with("gemini-") || m.starts_with("gemma-")
}

/// Looks up a built-in provider preset by ID.
pub fn find_preset(id: &str) -> Option<&'static ProviderPreset> {
    PROVIDER_PRESETS.iter().find(|p| p.id == id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPreset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub env_key: String,
    pub instructions: String,
}

fn first_non_empty(candidates: &[&str]) -> String {
    candidates
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Resolves a built-in preset provider using explicit runtime config overrides
/// and environment variables.
pub fn resolve_preset_provider(config: &Value, name: &str) -> Option<ResolvedPreset> {
    if name == GATEWAY_PROVIDER_ID {
        let api_url = config
            .get("api_url")
            .and_then(Value::as_str)
            .unwrap_or("https://api.arthera.ai")
            .trim_end_matches('/');
        return Some(ResolvedPreset {
            id: GATEWAY_PROVIDER_ID.to_string(),
            name: "Arthera gateway".to_string(),
            base_url: format!("{api_url}/api/v2/llm/v1"),
            model: GATEWAY_DEFAULT_MODEL.to_string(),
            env_key: String::new(),
            instructions: "sign in with /login".to_string(),
        });
    }

    let p = find_preset(name)?;
    let cfg_base = config.get("base_url").and_then(Value::as_str).unwrap_or("");
    let cfg_endpoint = config
        .get("endpoint_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let named_base_key = format!("{name}_base_url");
    let cfg_named_base = config
        .get(&named_base_key)
        .and_then(Value::as_str)
        .unwrap_or("");
    let env_prefix = name.to_ascii_uppercase().replace('-', "_");
    let env_base = std::env::var(format!("{env_prefix}_BASE_URL")).unwrap_or_default();

    let base_url = match name {
        "lmstudio" | "vllm" | "llamacpp" | "ollama" | "openai-compatible" | "openai_compatible" => {
            first_non_empty(&[
                cfg_base,
                cfg_endpoint,
                cfg_named_base,
                &env_base,
                p.base_url,
            ])
        }
        _ => first_non_empty(&[cfg_base, cfg_endpoint, p.base_url]),
    };

    let cfg_model = config.get("model").and_then(Value::as_str).unwrap_or("");
    let named_model_key = format!("{name}_model");
    let cfg_named_model = config
        .get(&named_model_key)
        .and_then(Value::as_str)
        .unwrap_or("");
    let env_model = std::env::var(format!("{env_prefix}_MODEL")).unwrap_or_default();
    let model = first_non_empty(&[cfg_model, cfg_named_model, &env_model, p.model]);

    let instructions = if p.key_url.is_empty() {
        String::new()
    } else {
        format!("set {} (get one at {})", p.env_key, p.key_url)
    };

    Some(ResolvedPreset {
        id: p.id.to_string(),
        name: p.name.to_string(),
        base_url,
        model,
        env_key: p.env_key.to_string(),
        instructions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_builtin_and_gateway_presets() {
        let deepseek = resolve_preset_provider(&json!({}), "deepseek").expect("deepseek preset");
        assert_eq!(deepseek.base_url, "https://api.deepseek.com");
        assert_eq!(deepseek.model, "deepseek-chat");
        assert_eq!(deepseek.env_key, "DEEPSEEK_API_KEY");

        let gateway =
            resolve_preset_provider(&json!({"api_url": "https://example.test/"}), "arthera")
                .expect("gateway preset");
        assert_eq!(gateway.base_url, "https://example.test/api/v2/llm/v1");
        assert_eq!(gateway.model, GATEWAY_DEFAULT_MODEL);
    }

    #[test]
    fn cloud_styled_model_matches_google_and_empty() {
        assert!(cloud_styled_model(""));
        assert!(cloud_styled_model("google/gemini-2.5-pro"));
        assert!(cloud_styled_model("gemini-2.5-flash"));
        assert!(!cloud_styled_model("deepseek-chat"));
    }
}
