//! Model filtering, natural version sorting, and preset suggestions for `aria-native model-select`.

use regex::Regex;
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::sync::OnceLock;

fn not_chat_model_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)embed|whisper|tts|transcribe|speech|audio|realtime|image|imagen|veo|lyria|omni-|nano-banana|moderation|rerank|guard|-live|robotics|computer-use|aqa").unwrap()
    })
}

fn digit_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d+|\D+").unwrap())
}

pub fn is_chat_model(id: &str) -> bool {
    !not_chat_model_re().is_match(id)
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let a_low = a.to_ascii_lowercase();
    let b_low = b.to_ascii_lowercase();
    let pa: Vec<&str> = digit_run_re()
        .find_iter(&a_low)
        .map(|m| m.as_str())
        .collect();
    let pb: Vec<&str> = digit_run_re()
        .find_iter(&b_low)
        .map(|m| m.as_str())
        .collect();

    for (sa, sb) in pa.iter().zip(pb.iter()) {
        if sa == sb {
            continue;
        }
        if let (Ok(na), Ok(nb)) = (sa.parse::<u64>(), sb.parse::<u64>()) {
            return na.cmp(&nb);
        }
        return sa.cmp(sb);
    }
    pa.len().cmp(&pb.len())
}

pub fn sort_newest_first(names: &mut [String]) {
    names.sort_by(|a, b| natural_cmp(b, a));
}

pub fn preset_suggested_models(name: &str) -> Vec<&'static str> {
    match name {
        "google" | "vertexai" | "gemini" => vec![
            "gemini-4-carbon",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-argon",
            "gemini-3.8-flash",
        ],
        "openai" => vec!["gpt-6.3-astra", "gpt-4o", "gpt-4o-mini", "o3-mini"],
        "anthropic" => vec![
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-fable-5-2",
            "claude-haiku-5-5",
        ],
        "xai" | "grok" => vec![
            "grok-4.7",
            "grok-4.20-reasoning",
            "grok-4.20",
            "grok-4-1-fast-reasoning",
            "grok-3-mini",
        ],
        "deepseek" => vec!["deepseek-chat", "deepseek-reasoner"],
        "dashscope" => vec!["qwen-max", "qwen-plus", "qwen2.5-coder-32b-instruct"],
        "siliconflow" => vec![
            "deepseek-ai/DeepSeek-V3",
            "deepseek-ai/DeepSeek-R1",
            "Qwen/Qwen2.5-Coder-32B-Instruct",
        ],
        "openrouter" => vec![
            "x-ai/grok-4-fast:free",
            "openai/gpt-6.3-astra",
            "anthropic/claude-sonnet-5-5",
            "google/gemini-4-neon",
            "deepseek/deepseek-r1",
        ],
        "github" | "github-models" => vec![
            "openai/gpt-4o-mini",
            "openai/gpt-4o",
            "xai/grok-3-mini",
            "deepseek/DeepSeek-V3",
        ],
        "ollama" => vec!["qwen2.5-coder", "deepseek-r1", "llama3.3"],
        "minimax" => vec!["MiniMax-Text-01", "abab6.5s-chat"],
        _ => Vec::new(),
    }
}

pub fn handle_model_select_cli(raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid model-select JSON: {e}"))?;
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let out = match op {
        "resolve_local_route_v1" => {
            let get = |key: &str| req[key].as_str().unwrap_or("");
            let route = (|| {
                let (explicit, model) =
                    crate::local_model::explicit_selection(get("provider"), get("model"), false)?;
                let saved = get("saved_provider").trim().to_ascii_lowercase();
                let provider = if !explicit.is_empty() {
                    explicit
                } else if crate::local_model::is_local_provider(&saved) {
                    saved
                } else {
                    "ollama".into()
                };
                let url = get("endpoint");
                let endpoint = if url.trim().is_empty() {
                    String::new()
                } else {
                    crate::local_model::endpoint(url, &provider, false)?
                };
                Ok::<_, String>((provider, model, endpoint))
            })();
            match route {
                Ok((provider, model, endpoint)) => {
                    json!({"schema":1,"provider":provider,"model":model,"endpoint":endpoint})
                }
                Err(error) => json!({"schema":1,"error":error}),
            }
        }
        "sort" => {
            let mut names: Vec<String> = req
                .get("names")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if req
                .get("filter_chat")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                names.retain(|n| is_chat_model(n));
            }
            sort_newest_first(&mut names);
            json!({ "names": names })
        }
        "filter_chat" => {
            let names: Vec<String> = req
                .get("names")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .filter(|id| is_chat_model(id))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            json!({ "names": names })
        }
        "suggested" => {
            let provider = req.get("provider").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "names": preset_suggested_models(provider) })
        }
        other => return Err(format!("Unknown model-select op: {other}")),
    };
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sort_newest_first_and_chat_filter() {
        let mut names = vec![
            "gemini-2.5-flash".to_string(),
            "gemini-3.9-pro".to_string(),
            "gemini-3.10-pro".to_string(),
            "gemini-embedding-001".to_string(),
            "gemini-4-argon".to_string(),
        ];
        names.retain(|n| is_chat_model(n));
        sort_newest_first(&mut names);
        assert_eq!(
            names,
            vec![
                "gemini-4-argon",
                "gemini-3.10-pro",
                "gemini-3.9-pro",
                "gemini-2.5-flash",
            ]
        );
    }

    #[test]
    fn test_preset_suggested_models() {
        assert_eq!(preset_suggested_models("openai")[0], "gpt-6.3-astra");
        assert_eq!(preset_suggested_models("anthropic")[0], "claude-opus-5-5");
        assert_eq!(preset_suggested_models("google")[0], "gemini-4-carbon");
        assert_eq!(preset_suggested_models("xai")[0], "grok-4.7");
        assert_eq!(preset_suggested_models("github")[0], "openai/gpt-4o-mini");
        assert_eq!(
            preset_suggested_models("openrouter")[0],
            "x-ai/grok-4-fast:free"
        );
        assert!(preset_suggested_models("unknown-custom").is_empty());
    }
}
