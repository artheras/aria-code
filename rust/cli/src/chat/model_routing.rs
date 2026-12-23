//! Provider and model selection helpers for the interactive chat TUI.

pub(super) fn ollama_base_url() -> String {
    std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned())
}

pub(super) fn cloud_styled_model(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    model.is_empty()
        || model.starts_with("google/")
        || model.starts_with("gemini-")
        || model.starts_with("gemma-")
}

pub(super) fn model_provider_word(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "ollama"
            | "local"
            | "lmstudio"
            | "vllm"
            | "llamacpp"
            | "openai-compatible"
            | "arthera"
            | "google"
            | "gemini"
            | "vertexai"
            | "gcp"
            | "openai"
            | "anthropic"
            | "deepseek"
            | "groq"
            | "openrouter"
            | "xai"
    )
}

/// `/model ollama qwen2.5-coder:7b` and `/model ollama/qwen2.5-coder:7b` select
/// the provider and the installed tag. A bare tag stays a model id. Vertex
/// resource names (`projects/...`) are not provider prefixes.
pub(super) fn split_model_selection(raw: &str) -> (Option<String>, String) {
    let raw = raw.trim();
    if let Some((head, rest)) = raw.split_once(char::is_whitespace) {
        let head = head.trim().to_ascii_lowercase();
        let rest = rest.trim();
        if model_provider_word(&head) && !rest.is_empty() {
            return (Some(head), rest.to_owned());
        }
    }
    if !raw.starts_with("projects/") {
        if let Some((head, rest)) = raw.split_once('/') {
            let head = head.trim().to_ascii_lowercase();
            if model_provider_word(&head) && !rest.is_empty() {
                return (Some(head), rest.to_owned());
            }
        }
    }
    (None, raw.to_owned())
}

pub(super) fn validate_native_model_provider(provider: &str, local: bool) -> Result<(), String> {
    if matches!(provider, "ollama" | "local") {
        return Ok(());
    }
    if matches!(
        provider,
        "lmstudio" | "llamacpp" | "vllm" | "openai-compatible"
    ) {
        return Err(format!(
            "{provider} is not supported by the native interactive terminal; use the Go-backed aria-native exec command with this provider's full model ID"
        ));
    }
    if local {
        return Err(format!(
            "--local uses Ollama only in the native terminal; use --model ollama/<installed-tag>, not {provider}"
        ));
    }
    Ok(())
}

pub(super) fn native_start_model(
    explicit: Option<&str>,
    saved: Option<&str>,
    local: bool,
) -> Result<Option<String>, String> {
    if let Some(explicit) = explicit {
        if local {
            let (_, model) = crate::local_model::explicit_selection("", explicit, true)?;
            return Ok(Some(model));
        }
        let (provider, _) = split_model_selection(explicit);
        if let Some(provider) = provider {
            validate_native_model_provider(&provider, local)?;
        }
        return Ok(Some(explicit.to_owned()));
    }
    if !local {
        return Ok(saved.map(str::to_owned));
    }
    Ok(saved.and_then(|saved| {
        let (provider, model) = split_model_selection(saved);
        match provider.as_deref() {
            Some("ollama" | "local") => Some(model),
            None if !cloud_styled_model(&model) => Some(model),
            _ => None,
        }
    }))
}

pub(super) fn model_switch_message(
    model: &str,
    provider: &str,
    session_only: bool,
    zh: bool,
) -> String {
    if zh {
        let scope = if session_only { "本次会话" } else { "" };
        format!("{scope}已切换模型为 `{model}` ({provider})")
    } else {
        let scope = if session_only {
            " for this session"
        } else {
            ""
        };
        format!("Switched model to `{model}` ({provider}){scope}")
    }
}

pub(super) fn choose_local_ollama_model(
    selected: Option<&str>,
    explicit: bool,
    probe: &crate::engine::ollama::OllamaHealth,
) -> Result<String, String> {
    if let Some(selected) = selected {
        if probe.ok {
            let matched =
                crate::engine::ollama_models::require_ollama_model(&probe.models, selected);
            if explicit || matched.is_ok() {
                return matched;
            }
        } else if explicit {
            return Err("cannot verify the requested Ollama tag; start your local Ollama server and check ollama list".into());
        } else {
            return Ok(selected.to_owned());
        }
    }
    Ok(probe
        .models
        .iter()
        .find(|name| name.as_str() == "qwen2.5-coder:7b")
        .or_else(|| probe.models.first())
        .cloned()
        .unwrap_or_else(|| "qwen2.5-coder:7b".to_owned()))
}

pub(super) fn model_check_note(
    check: Option<crate::engine::ollama::ModelCheck>,
    zh: bool,
) -> String {
    let conversation = match (check.map(|v| v.text), zh) {
        (None, true) => "对话未验证",
        (None, false) => "chat unchecked",
        (Some(true), true) => "对话通过",
        (Some(true), false) => "chat passed",
        (Some(false), true) => "对话未通过",
        (Some(false), false) => "chat not passed",
    };
    let tools = match (check.and_then(|v| v.tools), zh) {
        (None, true) => "工具未验证",
        (None, false) => "tools unchecked",
        (Some(true), true) => "工具通过",
        (Some(true), false) => "tools passed",
        (Some(false), true) => "工具未通过",
        (Some(false), false) => "tools not passed",
    };
    format!("{conversation} · {tools}")
}
