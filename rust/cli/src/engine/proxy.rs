//! OpenAI-compatible Context-Hygiene Proxy (`aria-native proxy`).
//!
//! Any third-party AI client (Cursor, Cline, Roo Code, Continue, Cherry Studio,
//! OpenClaw, or custom scripts) can point its OpenAI `BASE_URL` at this local
//! proxy to automatically evict stale tool outputs and compact bloated message
//! histories before requests reach the upstream model.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::compact;

#[derive(Debug, Default)]
pub struct ProxyStats {
    pub total_requests: AtomicU64,
    pub compacted_requests: AtomicU64,
    pub evicted_tool_results: AtomicU64,
    pub estimated_tokens_saved: AtomicU64,
}

impl ProxyStats {
    pub fn record(&self, evicted: usize, compacted: bool, saved_tokens: usize) {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        if compacted {
            self.compacted_requests.fetch_add(1, Ordering::Relaxed);
        }
        if evicted > 0 {
            self.evicted_tool_results
                .fetch_add(evicted as u64, Ordering::Relaxed);
        }
        if saved_tokens > 0 {
            self.estimated_tokens_saved
                .fetch_add(saved_tokens as u64, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> Value {
        json!({
            "total_requests": self.total_requests.load(Ordering::Relaxed),
            "compacted_requests": self.compacted_requests.load(Ordering::Relaxed),
            "evicted_tool_results": self.evicted_tool_results.load(Ordering::Relaxed),
            "estimated_tokens_saved": self.estimated_tokens_saved.load(Ordering::Relaxed),
        })
    }
}

pub const DEFAULT_PROXY_LISTEN: &str = "127.0.0.1:8787";
pub const DEFAULT_PROXY_UPSTREAM: &str = "https://api.openai.com/v1";
pub const DEFAULT_PROXY_MAX_TOKENS: usize = 24_000;
pub const DEFAULT_PROXY_KEEP_RECENT: usize = 8;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub listen: String,
    pub upstream: String,
    pub max_tokens: usize,
    pub keep_recent: usize,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen: std::env::var("ARIA_PROXY_LISTEN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_PROXY_LISTEN.to_owned()),
            upstream: std::env::var("ARIA_PROXY_UPSTREAM")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_PROXY_UPSTREAM.to_owned()),
            max_tokens: DEFAULT_PROXY_MAX_TOKENS,
            keep_recent: DEFAULT_PROXY_KEEP_RECENT,
        }
    }
}

fn join_upstream_url(upstream: &str, path: &str) -> String {
    let base = upstream.trim_end_matches('/');
    let rel = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    if base.ends_with("/v1") && rel.starts_with("/v1/") {
        format!("{base}{}", &rel[3..])
    } else if base.ends_with("/v1") && rel == "/v1" {
        base.to_owned()
    } else {
        format!("{base}{rel}")
    }
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> Result<Option<ParsedHttpRequest>, String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|e| format!("read request line: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    let trimmed = request_line.trim_end_matches(&['\r', '\n'][..]);
    let mut parts = trimmed.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?
        .to_uppercase();
    let path = parts
        .next()
        .ok_or_else(|| "missing HTTP path".to_owned())?
        .to_owned();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| format!("read header: {e}"))?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_owned();
            let val = v.trim().to_owned();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("read request body: {e}"))?;
    }

    Ok(Some(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    payload: &Value,
) -> Result<(), String> {
    let body = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write response: {e}"))
}

fn forward_to_upstream(
    stream: &mut TcpStream,
    req: ParsedHttpRequest,
    config: &ProxyConfig,
    stats: Option<&ProxyStats>,
) -> Result<(), String> {
    let is_openai_chat = req.method == "POST"
        && (req.path == "/v1/chat/completions" || req.path == "/chat/completions");
    let is_openai_responses =
        req.method == "POST" && (req.path == "/v1/responses" || req.path == "/responses");
    let is_anthropic_messages =
        req.method == "POST" && (req.path == "/v1/messages" || req.path == "/messages");
    let is_json_compacted = is_openai_chat || is_openai_responses || is_anthropic_messages;

    let original_bytes = req.body.len();
    let mut evicted_stale = 0usize;
    let mut compacted = false;
    let forward_body = if is_openai_chat {
        let mut parsed: Value = serde_json::from_slice(&req.body)
            .map_err(|e| format!("invalid JSON request body: {e}"))?;
        (evicted_stale, compacted) = compact::compact_openai_request_body(
            &mut parsed,
            config.max_tokens,
            config.keep_recent,
        );
        serde_json::to_vec(&parsed).map_err(|e| format!("serialize request body: {e}"))?
    } else if is_openai_responses {
        let mut parsed: Value = serde_json::from_slice(&req.body)
            .map_err(|e| format!("invalid JSON request body: {e}"))?;
        (evicted_stale, compacted) = compact::compact_openai_responses_body(&mut parsed);
        serde_json::to_vec(&parsed).map_err(|e| format!("serialize request body: {e}"))?
    } else if is_anthropic_messages {
        let mut parsed: Value = serde_json::from_slice(&req.body)
            .map_err(|e| format!("invalid JSON request body: {e}"))?;
        (evicted_stale, compacted) = compact::compact_anthropic_request_body(
            &mut parsed,
            config.max_tokens,
            config.keep_recent,
        );
        serde_json::to_vec(&parsed).map_err(|e| format!("serialize request body: {e}"))?
    } else {
        req.body
    };

    if let Some(s) = stats {
        let saved_chars = original_bytes.saturating_sub(forward_body.len());
        let saved_tokens = if saved_chars == 0 {
            0
        } else {
            (saved_chars * 10).div_ceil(35)
        };
        s.record(evicted_stale, compacted, saved_tokens);
    }

    let target_url = join_upstream_url(&config.upstream, &req.path);
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(300)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    let should_forward_header = |k: &str| {
        k.eq_ignore_ascii_case("authorization")
            || k.eq_ignore_ascii_case("x-api-key")
            || k.eq_ignore_ascii_case("anthropic-version")
            || k.eq_ignore_ascii_case("anthropic-beta")
            || k.eq_ignore_ascii_case("openai-organization")
            || k.eq_ignore_ascii_case("openai-project")
            || k.eq_ignore_ascii_case("accept")
    };

    let apply_headers = |mut b: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
        let mut saw_ct = false;
        for (k, v) in &req.headers {
            if should_forward_header(k) {
                b = b.header(k, v);
            } else if k.eq_ignore_ascii_case("content-type") {
                saw_ct = true;
                b = b.header(k, v);
            }
        }
        if is_json_compacted && !saw_ct {
            b = b.header("Content-Type", "application/json");
        }
        b
    };

    let apply_body_headers = |mut b: ureq::RequestBuilder<ureq::typestate::WithBody>| {
        let mut saw_ct = false;
        for (k, v) in &req.headers {
            if should_forward_header(k) {
                b = b.header(k, v);
            } else if k.eq_ignore_ascii_case("content-type") {
                saw_ct = true;
                b = b.header(k, v);
            }
        }
        if is_json_compacted && !saw_ct {
            b = b.header("Content-Type", "application/json");
        }
        b
    };

    let upstream_resp = match req.method.as_str() {
        "GET" => apply_headers(agent.get(&target_url)).call(),
        "DELETE" => apply_headers(agent.delete(&target_url)).call(),
        "POST" => apply_body_headers(agent.post(&target_url)).send(&forward_body),
        "PUT" => apply_body_headers(agent.put(&target_url)).send(&forward_body),
        other => {
            return write_json_response(
                stream,
                405,
                "Method Not Allowed",
                &json!({"error": {"message": format!("unsupported method: {other}")}}),
            );
        }
    }
    .map_err(|e| format!("upstream request failed: {e}"))?;

    let status_code = upstream_resp.status().as_u16();
    let content_type = upstream_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();

    if content_type
        .to_ascii_lowercase()
        .contains("text/event-stream")
    {
        let head = format!(
            "HTTP/1.1 {status_code} OK\r\nContent-Type: {content_type}\r\nCache-Control: no-cache\r\nX-Aria-Evicted-Stale: {evicted_stale}\r\nX-Aria-Compacted: {compacted}\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(head.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| format!("write sse headers: {e}"))?;
        let mut reader = upstream_resp.into_body().into_reader();
        let mut buf = [0u8; 4096];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("read sse upstream: {e}"))?;
            if n == 0 {
                break;
            }
            stream
                .write_all(&buf[..n])
                .and_then(|_| stream.flush())
                .map_err(|e| format!("write sse client: {e}"))?;
        }
        return Ok(());
    }

    let mut resp_bytes = Vec::new();
    upstream_resp
        .into_body()
        .into_reader()
        .read_to_end(&mut resp_bytes)
        .map_err(|e| format!("read upstream response: {e}"))?;

    let head = format!(
        "HTTP/1.1 {status_code} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nX-Aria-Evicted-Stale: {evicted_stale}\r\nX-Aria-Compacted: {compacted}\r\nConnection: close\r\n\r\n",
        resp_bytes.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(&resp_bytes))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write client response: {e}"))
}

pub fn handle_connection_with_stats(
    mut stream: TcpStream,
    config: &ProxyConfig,
    stats: Option<&ProxyStats>,
) {
    let req = match read_http_request(&mut stream) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(err) => {
            let _ = write_json_response(&mut stream, 400, "Bad Request", &json!({"error": err}));
            return;
        }
    };

    if req.method == "GET" && (req.path == "/health" || req.path == "/v1/health") {
        let stats_val = stats.map(ProxyStats::snapshot).unwrap_or_else(|| json!({}));
        let _ = write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "service": "aria-context-proxy",
                "upstream": config.upstream,
                "max_tokens": config.max_tokens,
                "keep_recent": config.keep_recent,
                "stats": stats_val,
            }),
        );
        return;
    }

    if req.method == "GET" && (req.path == "/stats" || req.path == "/v1/stats") {
        let stats_val = stats.map(ProxyStats::snapshot).unwrap_or_else(|| json!({}));
        let _ = write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "stats": stats_val,
            }),
        );
        return;
    }

    if let Err(err) = forward_to_upstream(&mut stream, req, config, stats) {
        let _ = write_json_response(
            &mut stream,
            502,
            "Bad Gateway",
            &json!({"error": {"message": err}}),
        );
    }
}

pub fn serve_proxy(config: &ProxyConfig) -> Result<(), String> {
    let listener = TcpListener::bind(&config.listen)
        .map_err(|e| format!("Failed to bind proxy on {}: {e}", config.listen))?;
    eprintln!(
        "aria-context-proxy listening on http://{} -> {} (max_tokens={}, keep_recent={})",
        config.listen, config.upstream, config.max_tokens, config.keep_recent
    );
    let shared_cfg = Arc::new(config.clone());
    let shared_stats = Arc::new(ProxyStats::default());
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let cfg = Arc::clone(&shared_cfg);
                let stats = Arc::clone(&shared_stats);
                std::thread::spawn(move || {
                    handle_connection_with_stats(stream, &cfg, Some(&stats))
                });
            }
            Err(err) => eprintln!("aria-context-proxy accept error: {err}"),
        }
    }
    Ok(())
}

/// Render copy-paste configuration snippets for external AI clients (`claude`, `cursor`, `cline`, `openai`, `all`).
pub fn render_client_config(target: &str, listen: &str) -> Result<String, String> {
    let base_http = format!("http://{listen}");
    let normalized = target.trim().to_ascii_lowercase();
    let claude = format!(
        "## Claude Code (Anthropic Proxy + Clean-Slate MCP)\n```bash\n# Terminal 1 (start proxy):\naria-native proxy --listen {listen} --upstream https://api.anthropic.com/v1\n\n# Terminal 2 (run Claude Code):\nANTHROPIC_BASE_URL={base_http} claude\n```"
    );
    let cursor = format!(
        "## Cursor / Windsurf / Antigravity (MCP Handoff + OpenAI Base URL)\n```json\n{{\n  \"mcpServers\": {{\n    \"aria-context\": {{\n      \"command\": \"aria-native\",\n      \"args\": [\"mcp-serve\", \"--allow-write\"]\n    }}\n  }}\n}}\n```\nOpenAI-compatible Base URL: `{base_http}/v1`"
    );
    let openai = format!(
        "## Cline / Roo Code / Continue / OpenAI Clients\n- **Base URL**: `{base_http}/v1`\n- **Start Proxy**: `aria-native proxy --listen {listen} --upstream https://api.openai.com/v1`\n- **Health & Token Savings**: `curl {base_http}/stats`"
    );

    match normalized.as_str() {
        "claude" | "claude-code" | "anthropic" => Ok(claude),
        "cursor" | "windsurf" | "antigravity" | "mcp" => Ok(cursor),
        "cline" | "openai" | "roo" | "continue" => Ok(openai),
        "all" => Ok(format!("{claude}\n\n{cursor}\n\n{openai}")),
        _ => Err(format!(
            "Unknown --print-config target `{target}`. Expected one of: claude, cursor, cline, openai, all"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn joins_upstream_urls_without_duplicate_v1() {
        assert_eq!(
            join_upstream_url("https://api.openai.com/v1", "/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            join_upstream_url("http://127.0.0.1:11434/v1/", "/chat/completions"),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
        assert_eq!(
            join_upstream_url("http://127.0.0.1:8080", "/v1/chat/completions"),
            "http://127.0.0.1:8080/v1/chat/completions"
        );
    }

    #[test]
    fn proxy_health_and_chat_completions_evict_stale_tools() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<Value>();

        std::thread::spawn(move || {
            if let Ok((mut conn, _)) = upstream_listener.accept() {
                let req = read_http_request(&mut conn).unwrap().unwrap();
                let parsed: Value = serde_json::from_slice(&req.body).unwrap();
                tx.send(parsed).unwrap();
                let _ = write_json_response(
                    &mut conn,
                    200,
                    "OK",
                    &json!({
                        "id": "chatcmpl-test",
                        "choices": [{"message": {"role": "assistant", "content": "ok"}}]
                    }),
                );
            }
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let cfg = ProxyConfig {
            listen: proxy_addr.to_string(),
            upstream: format!("http://{upstream_addr}/v1"),
            max_tokens: 24_000,
            keep_recent: 8,
        };
        let cfg_clone = cfg.clone();
        std::thread::spawn(move || {
            for conn in proxy_listener.incoming().flatten().take(2) {
                handle_connection_with_stats(conn, &cfg_clone, None);
            }
        });

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();

        let health = agent
            .get(&format!("http://{proxy_addr}/health"))
            .call()
            .unwrap();
        assert_eq!(health.status(), 200);
        let health_json: Value = serde_json::from_reader(health.into_body().into_reader()).unwrap();
        assert_eq!(health_json["ok"], true);
        assert_eq!(health_json["service"], "aria-context-proxy");

        let long_old = format!("fn old() {{\n{}\n}}", "let x = 1;\n".repeat(40));
        let payload = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "system", "content": "sys"},
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": {"path": "src/lib.rs"}}}]
                },
                {"role": "tool", "tool_call_id": "c1", "content": long_old},
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "c2", "function": {"name": "edit_file", "arguments": {"path": "src/lib.rs"}}}]
                },
                {"role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}"}
            ]
        });

        let resp = agent
            .post(&format!("http://{proxy_addr}/v1/chat/completions"))
            .header("Authorization", "Bearer test-key")
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.headers()
                .get("X-Aria-Evicted-Stale")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        assert_eq!(
            resp.headers()
                .get("X-Aria-Compacted")
                .and_then(|v| v.to_str().ok()),
            Some("false")
        );

        let forwarded = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let evicted_msg = forwarded["messages"][2]["content"].as_str().unwrap();
        assert!(evicted_msg.starts_with("[evicted stale read_file for src/lib.rs"));
    }

    #[test]
    fn proxy_evicts_stale_anthropic_messages_and_streams_sse() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<(Value, bool)>();

        std::thread::spawn(move || {
            if let Ok((mut conn, _)) = upstream_listener.accept() {
                let req = read_http_request(&mut conn).unwrap().unwrap();
                let saw_version = req
                    .headers
                    .iter()
                    .any(|(k, v)| k.eq_ignore_ascii_case("anthropic-version") && v == "2023-06-01");
                let parsed: Value = serde_json::from_slice(&req.body).unwrap();
                tx.send((parsed, saw_version)).unwrap();
                let sse_body = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    sse_body.len()
                );
                let _ = conn.write_all(head.as_bytes());
                let _ = conn.write_all(sse_body.as_bytes());
                let _ = conn.flush();
            }
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let cfg = ProxyConfig {
            listen: proxy_addr.to_string(),
            upstream: format!("http://{upstream_addr}/v1"),
            max_tokens: 24_000,
            keep_recent: 8,
        };
        std::thread::spawn(move || {
            if let Ok((conn, _)) = proxy_listener.accept() {
                handle_connection_with_stats(conn, &cfg, None);
            }
        });

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();

        let old_code = format!("fn old() {{\n{}\n}}", "let a = 1;\n".repeat(40));
        let payload = json!({
            "model": "claude-sonnet-4-5",
            "stream": true,
            "messages": [
                {
                    "role": "assistant",
                    "content": [{"type": "tool_use", "id": "tu_1", "name": "Read", "input": {"file_path": "src/lib.rs"}}]
                },
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "tu_1", "content": old_code}]
                },
                {
                    "role": "assistant",
                    "content": [{"type": "tool_use", "id": "tu_2", "name": "Edit", "input": {"file_path": "src/lib.rs"}}]
                },
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "tu_2", "content": "ok"}]
                }
            ]
        });

        let resp = agent
            .post(&format!("http://{proxy_addr}/v1/messages"))
            .header("x-api-key", "sk-ant-test")
            .header("anthropic-version", "2023-06-01")
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.headers()
                .get("X-Aria-Evicted-Stale")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        let mut body_str = String::new();
        resp.into_body()
            .into_reader()
            .read_to_string(&mut body_str)
            .unwrap();
        assert!(body_str.contains("event: message_start"));

        let (forwarded, saw_version) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(saw_version);
        let evicted_msg = forwarded["messages"][1]["content"][0]["content"]
            .as_str()
            .unwrap();
        assert!(evicted_msg.starts_with("[evicted stale Read for src/lib.rs"));
    }

    #[test]
    fn proxy_stats_tracks_evictions_and_saved_tokens() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();

        std::thread::spawn(move || {
            if let Ok((mut conn, _)) = upstream_listener.accept() {
                let _ = read_http_request(&mut conn);
                let _ = write_json_response(
                    &mut conn,
                    200,
                    "OK",
                    &json!({"id": "cmpl-stats", "choices": []}),
                );
            }
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let cfg = ProxyConfig {
            listen: proxy_addr.to_string(),
            upstream: format!("http://{upstream_addr}/v1"),
            max_tokens: 24_000,
            keep_recent: 8,
        };
        let stats = Arc::new(ProxyStats::default());
        let stats_clone = Arc::clone(&stats);
        std::thread::spawn(move || {
            for conn in proxy_listener.incoming().flatten().take(2) {
                handle_connection_with_stats(conn, &cfg, Some(&stats_clone));
            }
        });

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();

        let huge_read = "let x = 1;\n".repeat(40);
        let payload = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": {"path": "a.rs"}}}]},
                {"role": "tool", "tool_call_id": "c1", "content": huge_read},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c2", "function": {"name": "edit_file", "arguments": {"path": "a.rs"}}}]},
                {"role": "tool", "tool_call_id": "c2", "content": "ok"}
            ]
        });

        let resp = agent
            .post(&format!("http://{proxy_addr}/v1/chat/completions"))
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(resp.status(), 200);

        let stats_resp = agent
            .get(&format!("http://{proxy_addr}/stats"))
            .call()
            .unwrap();
        assert_eq!(stats_resp.status(), 200);
        let stats_json: Value =
            serde_json::from_reader(stats_resp.into_body().into_reader()).unwrap();
        assert_eq!(stats_json["ok"], true);
        assert_eq!(stats_json["stats"]["total_requests"], 1);
        assert_eq!(stats_json["stats"]["evicted_tool_results"], 1);
        assert!(
            stats_json["stats"]["estimated_tokens_saved"]
                .as_u64()
                .unwrap()
                > 0
        );
    }

    #[test]
    fn render_client_config_covers_claude_cursor_and_openai() {
        let claude = render_client_config("claude", "127.0.0.1:8787").unwrap();
        assert!(claude.contains("ANTHROPIC_BASE_URL=http://127.0.0.1:8787"));

        let cursor = render_client_config("cursor", "127.0.0.1:8787").unwrap();
        assert!(cursor.contains("\"mcp-serve\""));

        let all = render_client_config("all", "127.0.0.1:9000").unwrap();
        assert!(all.contains("http://127.0.0.1:9000/v1"));
        assert!(all.contains("http://127.0.0.1:9000/stats"));

        assert!(render_client_config("unknown-app", "127.0.0.1:8787").is_err());
    }

    #[test]
    fn proxy_evicts_stale_openai_responses_input_items() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<Value>();

        std::thread::spawn(move || {
            if let Ok((mut conn, _)) = upstream_listener.accept() {
                let req = read_http_request(&mut conn).unwrap().unwrap();
                let parsed: Value = serde_json::from_slice(&req.body).unwrap();
                tx.send(parsed).unwrap();
                let _ = write_json_response(
                    &mut conn,
                    200,
                    "OK",
                    &json!({"id": "resp-1", "output": []}),
                );
            }
        });

        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let cfg = ProxyConfig {
            listen: proxy_addr.to_string(),
            upstream: format!("http://{upstream_addr}/v1"),
            max_tokens: 24_000,
            keep_recent: 8,
        };
        std::thread::spawn(move || {
            if let Ok((conn, _)) = proxy_listener.accept() {
                handle_connection_with_stats(conn, &cfg, None);
            }
        });

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();

        let old_code = "let a = 1;\n".repeat(35);
        let payload = json!({
            "model": "gpt-4.1",
            "input": [
                {"type": "function_call", "call_id": "fc1", "name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"},
                {"type": "function_call_output", "call_id": "fc1", "output": old_code},
                {"type": "function_call", "call_id": "fc2", "name": "edit_file", "arguments": "{\"path\":\"src/lib.rs\"}"}
            ]
        });

        let resp = agent
            .post(&format!("http://{proxy_addr}/v1/responses"))
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.headers()
                .get("X-Aria-Evicted-Stale")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );

        let forwarded = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let replaced = forwarded["input"][1]["output"].as_str().unwrap();
        assert!(replaced.starts_with("[evicted stale read_file for src/lib.rs"));
    }
}
