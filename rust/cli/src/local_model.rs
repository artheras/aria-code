//! Pure, offline policy shared by the interactive shell and the Go exec host.
//! Network transport and per-request address enforcement remain host-owned.

use std::net::{IpAddr, Ipv4Addr};

pub(crate) fn is_local_provider(provider: &str) -> bool {
    matches!(provider, "ollama" | "lmstudio" | "llamacpp" | "vllm")
}

fn local_id(raw: &str) -> String {
    let raw = raw.trim().to_ascii_lowercase();
    if raw == "local" {
        "ollama".into()
    } else {
        raw
    }
}

fn cloud_prefix(prefix: &str) -> bool {
    matches!(
        prefix,
        "google"
            | "gemini"
            | "vertexai"
            | "vertex-ai"
            | "google-genai"
            | "gcp"
            | "openai"
            | "anthropic"
            | "deepseek"
            | "groq"
            | "openrouter"
            | "siliconflow"
            | "dashscope"
            | "moonshot"
            | "zhipu"
            | "minimax"
            | "together"
            | "openai-compatible"
            | "openai_compatible"
            | "xai"
            | "grok"
            | "arthera"
    )
}

pub(crate) fn explicit_selection(
    provider: &str,
    raw: &str,
    interactive: bool,
) -> Result<(String, String), String> {
    let mut provider = local_id(provider);
    if !provider.is_empty() && !is_local_provider(&provider) {
        return Err(format!("{provider:?} is not a local model provider; --local supports Ollama, LM Studio, llama.cpp and vLLM"));
    }
    let mut model = raw.trim();
    // A qualified local tag wins over a saved provider. An explicit local
    // provider also allows ids such as openai/gpt-oss, served on loopback.
    if let Some((prefix, tail)) = model.split_once(|c: char| c == '/' || c.is_whitespace()) {
        let prefix = local_id(prefix);
        let tail = tail.trim_start();
        if !tail.is_empty()
            && is_local_provider(&prefix)
            && (provider.is_empty() || provider == prefix)
        {
            provider = prefix;
            model = tail;
        } else if !tail.is_empty() && provider.is_empty() && cloud_prefix(&prefix) {
            return Err(format!("--local cannot use model prefix {prefix:?}; use --model ollama/<installed-tag> or explicitly select a local provider"));
        }
    }
    if interactive && !provider.is_empty() && provider != "ollama" {
        return Err(format!("{provider} is not supported by the native interactive terminal; use the Go-backed aria-native exec command with this provider's full model ID"));
    }
    Ok((provider, model.to_owned()))
}

pub(crate) fn endpoint(
    raw: &str,
    provider: &str,
    literal_localhost: bool,
) -> Result<String, String> {
    const HINT: &str = "--local requires a loopback model URL without credentials, query or fragment, e.g. http://127.0.0.1:11434";
    let raw = raw.trim();
    let input = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    let uri = input
        .parse::<ureq::http::Uri>()
        .map_err(|_| HINT.to_owned())?;
    let scheme = uri
        .scheme_str()
        .filter(|s| matches!(*s, "http" | "https"))
        .ok_or(HINT)?;
    let authority = uri
        .authority()
        .filter(|a| !a.as_str().contains('@'))
        .ok_or(HINT)?;
    if uri.query().is_some() || input.contains('#') {
        return Err(HINT.into());
    }
    let path = uri.path().trim_end_matches('/');
    if provider == "ollama" && !matches!(path, "" | "/v1") {
        return Err(
            "--local Ollama URL must be the loopback origin or that origin with /v1".into(),
        );
    }
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let host = if host.eq_ignore_ascii_case("localhost") {
        if literal_localhost {
            Ipv4Addr::LOCALHOST.to_string()
        } else {
            "localhost".into()
        }
    } else {
        let addr = host
            .parse::<IpAddr>()
            .ok()
            .filter(IpAddr::is_loopback)
            .ok_or(HINT)?;
        match addr {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        }
    };
    let port = if let Some(port) = authority.port() {
        format!(":{}", port.as_u16())
    } else if authority.as_str() == authority.host() {
        String::new()
    } else {
        return Err(HINT.into());
    };
    Ok(format!(
        "{scheme}://{host}{port}{}",
        if provider == "ollama" { "" } else { path }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_local_tags_with_namespaces_and_blocks_unqualified_cloud_prefixes() {
        assert_eq!(
            explicit_selection("", "ollama/OpenAI/MyModel:Q4", true).unwrap(),
            ("ollama".into(), "OpenAI/MyModel:Q4".into())
        );
        assert_eq!(
            explicit_selection("", "research-team/custom:Q4", true).unwrap(),
            ("".into(), "research-team/custom:Q4".into())
        );
        assert_eq!(
            explicit_selection("ollama", "openai/gpt-oss:20b", false).unwrap(),
            ("ollama".into(), "openai/gpt-oss:20b".into())
        );
        for bad in [
            "OPENAI/gpt-5",
            "together/custom",
            "vertex-ai/xyz",
            "grok/xyz",
        ] {
            assert!(explicit_selection("", bad, true).is_err(), "{bad}");
            assert!(explicit_selection("", bad, false).is_err(), "{bad}");
        }
        assert!(explicit_selection("openai", "other", true).is_err());
        assert!(explicit_selection("", "lmstudio/vendor/model", true).is_err());
        assert_eq!(
            explicit_selection("", "lmstudio/vendor/model", false).unwrap(),
            ("lmstudio".into(), "vendor/model".into())
        );
    }

    #[test]
    fn equivalent_endpoints_normalize_without_losing_port_or_compatible_api_path() {
        assert_eq!(
            endpoint("localhost:19022/v1/", "ollama", true).unwrap(),
            "http://127.0.0.1:19022"
        );
        assert_eq!(
            endpoint("http://[::1]:19022/v1", "ollama", false).unwrap(),
            "http://[::1]:19022"
        );
        assert_eq!(
            endpoint("http://localhost:29022/service/v1/", "llamacpp", false).unwrap(),
            "http://localhost:29022/service/v1"
        );
        for raw in [
            "http://user@localhost",
            "http://127.0.0.1:bad",
            "http://127.0.0.1/?secret=",
            "http://localhost:123#",
            "http://localhost.test:123",
            "ftp://127.0.0.1:99",
        ] {
            assert!(endpoint(raw, "ollama", false).is_err(), "{raw}");
        }
    }
}
