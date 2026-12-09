//! Native Rust Ollama HTTP client & health probe.
//! Eliminates Python cold-start overhead for local service checks and chat streaming.

use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaHealth {
    pub ok: bool,
    pub models: Vec<String>,
    pub latency_ms: u128,
    pub error: Option<String>,
}

/// Resolve a CLI local-mode endpoint to a literal loopback origin. Ollama's
/// native routes append /api/tags and /api/chat, so an API path is not a base.
pub(crate) fn loopback_origin(raw: &str) -> Result<String, String> {
    use std::net::{IpAddr, Ipv4Addr};
    const HINT: &str = "--local requires an Ollama loopback base URL, e.g. http://127.0.0.1:11434 (without /v1 or credentials)";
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
    if !matches!(uri.path(), "" | "/") || uri.query().is_some() || input.contains('#') {
        return Err(HINT.into());
    }
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let addr = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        host.parse::<IpAddr>()
            .ok()
            .filter(IpAddr::is_loopback)
            .ok_or(HINT)?
    };
    let port = if let Some(port) = authority.port() {
        format!(":{}", port.as_u16())
    } else if authority.as_str() == authority.host() {
        String::new()
    } else {
        return Err(HINT.into());
    };
    let host = match addr {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };
    Ok(format!("{scheme}://{host}{port}"))
}

pub(super) fn http_agent(base_url: &str, timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder().timeout_global(Some(timeout));
    // Loopback model traffic must not inherit a proxy or follow redirects.
    // Retain the existing transport for deliberately remote Ollama servers.
    if loopback_origin(base_url).is_ok() {
        builder = builder.proxy(None).max_redirects(0);
    }
    builder.build().new_agent()
}

/// Probe a local or remote Ollama server via `/api/tags`.
pub fn probe_ollama(base_url: &str, timeout: Duration) -> OllamaHealth {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let start = Instant::now();
    let agent = http_agent(base_url, timeout);
    match agent.get(&url).call() {
        Ok(resp) if !resp.status().is_success() => OllamaHealth {
            ok: false,
            models: Vec::new(),
            latency_ms: start.elapsed().as_millis(),
            error: Some(format!(
                "Ollama model listing returned HTTP {}",
                resp.status()
            )),
        },
        Ok(mut resp) => {
            let latency_ms = start.elapsed().as_millis();
            match resp.body_mut().read_to_string() {
                Ok(body) => {
                    let models = parse_tags_models(&body);
                    OllamaHealth {
                        ok: true,
                        models,
                        latency_ms,
                        error: None,
                    }
                }
                Err(err) => OllamaHealth {
                    ok: false,
                    models: Vec::new(),
                    latency_ms,
                    error: Some(err.to_string()),
                },
            }
        }
        Err(err) => OllamaHealth {
            ok: false,
            models: Vec::new(),
            latency_ms: start.elapsed().as_millis(),
            error: Some(err.to_string()),
        },
    }
}

/// Probe a local or remote Ollama server and verify that `requested` is
/// installed (exact match or `<name>:latest` when untagged).
#[allow(dead_code)]
pub fn verify_installed_model(
    base_url: &str,
    requested: &str,
    timeout: Duration,
) -> Result<String, String> {
    let health = probe_ollama(base_url, timeout);
    if !health.ok {
        let reason = health.error.unwrap_or_else(|| "unreachable".to_string());
        return Err(format!(
            "cannot verify installed Ollama models: {reason}; check Ollama and retry /model ollama"
        ));
    }
    super::ollama_models::require_ollama_model(&health.models, requested)
}

pub fn parse_tags_models(body: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    val.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// A diagnostic is not a guarantee that a model can complete a real task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ModelCheck {
    pub text: bool,
    /// None means not requested, or text generation did not pass first.
    pub tools: Option<bool>,
}

pub(crate) fn check_model(
    origin: &str,
    model: &str,
    tools: bool,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<ModelCheck, String> {
    // Never send a diagnostic to a remote endpoint, via a proxy, or via a redirect.
    let origin = loopback_origin(origin)?;
    let until = Instant::now() + timeout;
    let budget = || until.saturating_duration_since(Instant::now());
    let post = |messages: &[Value], tools: &[Value]| -> Result<Value, String> {
        let remaining = budget();
        if cancelled() || remaining.is_zero() {
            return Err("Model check cancelled or timed out.".into());
        }
        let agent = http_agent(&origin, remaining);
        let mut response = agent
            .post(&format!("{origin}/api/chat"))
            .content_type("application/json")
            .send(
                json!({"model": model, "messages": messages, "stream": false,
                         "tools": tools, "think": false, "options": {"temperature": 0, "num_predict": 128}})
                .to_string(),
            )
            .map_err(|_| "Ollama could not complete the diagnostic request.".to_owned())?;
        if !response.status().is_success() {
            return Err(format!(
                "Ollama diagnostic returned HTTP {}.",
                response.status()
            ));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_vec()
            .map_err(|_| "Ollama returned an unreadable diagnostic response.".to_owned())?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Ollama returned invalid diagnostic JSON.".to_owned())?;
        if value["done"].as_bool() != Some(true) {
            return Err("Ollama did not finish the diagnostic response.".into());
        }
        Ok(value)
    };
    let text = |value: &Value| -> bool {
        value["message"]["content"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
            && value["message"]["tool_calls"]
                .as_array()
                .is_none_or(Vec::is_empty)
    };
    let prompt = json!({"role": "user", "content": "Reply with the single word OK."});
    let result = post(&[prompt], &[])?;
    let passed = text(&result);
    if !passed || !tools {
        return Ok(ModelCheck {
            text: passed,
            tools: None,
        });
    }
    let tool = json!({"type": "function", "function": {"name": "aria_check_echo",
        "description": "Echo the supplied test value.", "parameters": {"type": "object",
        "properties": {"value": {"type": "string"}}, "required": ["value"]}}});
    let mut messages = vec![json!({"role": "user", "content":
        "Call aria_check_echo with value aria-test. After the result, reply with OK."})];
    let tool_defs = [tool];
    let tool_passed = (|| -> Result<bool, String> {
        let result = post(&messages, &tool_defs)?;
        let calls = &result["message"]["tool_calls"];
        if !calls.as_array().is_some_and(|a| a.len() == 1)
            || calls[0]["function"]["name"].as_str() != Some("aria_check_echo")
            || calls[0]["function"]["arguments"] != json!({"value": "aria-test"})
        {
            return Ok(false);
        }
        messages.push(json!({"role": "assistant", "content": "", "tool_calls": calls}));
        messages
            .push(json!({"role": "tool", "tool_name": "aria_check_echo", "content": "aria-test"}));
        Ok(text(&post(&messages, &tool_defs)?))
    })()
    .unwrap_or(false);
    Ok(ModelCheck {
        text: true,
        tools: Some(tool_passed),
    })
}

/// Parse one NDJSON line from Ollama `/api/chat` stream into `(delta_text, done)`.
pub fn parse_chat_chunk(line: &str) -> Option<(String, bool)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let done = val.get("done").and_then(Value::as_bool).unwrap_or(false);
    let content = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some((content, done))
}

/// Stream a chat completion natively from Ollama `/api/chat` without spawning Python.
pub fn stream_chat(
    base_url: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    mut on_token: impl FnMut(&str),
) -> Result<String, String> {
    stream_chat_cancelable(
        base_url,
        model,
        system_prompt,
        user_message,
        timeout,
        || false,
        &mut on_token,
    )
}

/// Stream a chat completion natively with a cancellation check evaluated between chunks.
pub fn stream_chat_cancelable(
    base_url: &str,
    model: &str,
    system_prompt: &str,
    user_message: &str,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    on_token: impl FnMut(&str),
) -> Result<String, String> {
    stream_chat_with_history_cancelable(
        base_url,
        model,
        system_prompt,
        &[],
        user_message,
        timeout,
        should_cancel,
        on_token,
    )
}

/// Stream a multi-turn chat completion natively with prior `(role, content)` history.
#[allow(clippy::too_many_arguments)]
pub fn stream_chat_with_history_cancelable(
    base_url: &str,
    model: &str,
    system_prompt: &str,
    history: &[(String, String)],
    user_message: &str,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut on_token: impl FnMut(&str),
) -> Result<String, String> {
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let mut messages = Vec::with_capacity(history.len() + 2);
    messages.push(json!({ "role": "system", "content": system_prompt }));
    for (role, content) in history {
        messages.push(json!({ "role": role, "content": content }));
    }
    messages.push(json!({ "role": "user", "content": user_message }));
    let payload = json!({
        "model": model,
        "stream": true,
        "messages": messages
    });
    let agent = http_agent(base_url, timeout);
    let mut resp = agent
        .post(&url)
        .content_type("application/json")
        .send(payload.to_string())
        .map_err(|e| format!("Ollama request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama chat returned HTTP {}", resp.status()));
    }

    let reader = BufReader::new(resp.body_mut().as_reader());
    let mut full = String::new();
    for line in reader.lines() {
        if should_cancel() {
            return Err("cancelled".into());
        }
        let line = line.map_err(|e| format!("Ollama stream read failed: {e}"))?;
        if let Some((delta, done)) = parse_chat_chunk(&line) {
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
    fn native_local_origins_only_accept_loopback_ollama_bases() {
        assert_eq!(
            loopback_origin("localhost:11435/").unwrap(),
            "http://127.0.0.1:11435"
        );
        assert_eq!(
            loopback_origin("http://[::1]:8080").unwrap(),
            "http://[::1]:8080"
        );
        for bad in [
            "https://192.0.2.1:11434",
            "http://localhost:11434/v1",
            "http://localhost.example.invalid",
            "http://user@localhost",
            "http://localhost:bad",
            "http://localhost/?x=1",
            "http://localhost/#path",
        ] {
            assert!(loopback_origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn native_local_ollama_health_does_not_follow_redirects() {
        use std::{io::Write, net::TcpListener, thread};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut request = String::new();
            BufReader::new(&sock).read_line(&mut request).unwrap();
            assert!(request.starts_with("GET /api/tags "));
            write!(
                sock,
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/not-followed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ).unwrap();
        });
        let outcome = probe_ollama(&format!("http://{addr}"), Duration::from_secs(2));
        server.join().unwrap();
        assert!(!outcome.ok);
        assert!(outcome.error.unwrap().contains("302"));
    }

    #[test]
    fn parses_ollama_tags_response() {
        let raw = r#"{"models":[{"name":"qwen2.5:7b"},{"name":"qwen2.5-coder:1.5b"}]}"#;
        assert_eq!(
            parse_tags_models(raw),
            vec!["qwen2.5:7b".to_string(), "qwen2.5-coder:1.5b".to_string()]
        );
    }

    #[test]
    fn parses_ndjson_chat_chunks() {
        let chunk = r#"{"model":"qwen2.5:7b","message":{"role":"assistant","content":"你好"},"done":false}"#;
        assert_eq!(parse_chat_chunk(chunk), Some(("你好".to_string(), false)));

        let final_chunk =
            r#"{"model":"qwen2.5:7b","message":{"role":"assistant","content":""},"done":true}"#;
        assert_eq!(parse_chat_chunk(final_chunk), Some(("".to_string(), true)));
    }
}
