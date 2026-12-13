//! Headless `stream --format=jsonl --prompt=...` runner for `aria-native`.
//!
//! Aligns with `aria-runtime stream` flags and `protocol: 1` JSONL events
//! while executing directly on `engine::agent` (cloud or local Ollama).

use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use super::{agent, cloud};

const MAX_PROMPT_BYTES: usize = 65_536;
const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOptions {
    pub prompt: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub url: Option<String>,
    pub local: bool,
    pub allow_write: bool,
    pub reasoning_effort: Option<String>,
    pub allow_tools: Vec<String>,
    pub read_dirs: Vec<String>,
    pub write_dirs: Vec<String>,
}

pub fn parse_stream_args(
    args: impl IntoIterator<Item = OsString>,
) -> Result<StreamOptions, String> {
    let mut format = String::from("jsonl");
    let mut prompt = String::new();
    let mut model: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut url: Option<String> = None;
    let mut local = false;
    let mut allow_write = false;
    let mut reasoning_effort: Option<String> = None;
    let mut allow_tools = Vec::new();
    let mut read_dirs = Vec::new();
    let mut write_dirs = Vec::new();

    let mut iter = args.into_iter().collect::<Vec<_>>().into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw
            .to_str()
            .ok_or_else(|| "stream arguments must be UTF-8".to_string())?;
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let next_val = |flag: &str,
                        inline: Option<&str>,
                        iter: &mut std::vec::IntoIter<OsString>|
         -> Result<String, String> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            iter.next()
                .and_then(|s| s.into_string().ok())
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag {
            "--format" => format = next_val(flag, inline, &mut iter)?,
            "--prompt" => prompt = next_val(flag, inline, &mut iter)?,
            "--model" => model = Some(next_val(flag, inline, &mut iter)?),
            "--provider" => provider = Some(next_val(flag, inline, &mut iter)?),
            "--url" => url = Some(next_val(flag, inline, &mut iter)?),
            "--local" => local = true,
            "--dangerously-skip-permissions" => allow_write = true,
            "--reasoning-effort" => {
                let raw = next_val(flag, inline, &mut iter)?;
                let normalized = cloud::normalize_reasoning_effort(&raw).ok_or_else(|| {
                    "reasoning-effort must be one of: low, medium, high, xhigh, max".to_string()
                })?;
                reasoning_effort = Some(normalized.to_string());
            }
            "--quiet" | "--no-banner" | "--thinking" | "--resume-last" => {}
            "--allow-tools" => {
                let raw = next_val(flag, inline, &mut iter)?;
                for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    allow_tools.push(item.to_string());
                }
            }
            "--read-dir" => read_dirs.push(next_val(flag, inline, &mut iter)?),
            "--add-dir" => write_dirs.push(next_val(flag, inline, &mut iter)?),
            "--banner" | "--resume" => {
                let _ = next_val(flag, inline, &mut iter)?;
            }
            _ => {
                return Err(format!("Unsupported stream option: {flag}"));
            }
        }
    }

    if format != "jsonl" || prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return Err(
            "stream requires --format=jsonl and a nonempty prompt up to 65536 bytes".into(),
        );
    }

    Ok(StreamOptions {
        prompt,
        model,
        provider,
        url,
        local,
        allow_write,
        reasoning_effort,
        allow_tools,
        read_dirs,
        write_dirs,
    })
}

fn emit_event<W: Write>(out: &mut W, event: &Value) -> Result<(), String> {
    let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
    writeln!(out, "{line}").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

pub fn resolve_provider_and_model(provider: Option<&str>, model: Option<&str>) -> (String, String) {
    let raw_model = model.unwrap_or("qwen2.5-coder:7b");
    if let Some(p) = provider {
        return (p.to_string(), raw_model.to_string());
    }
    if let Some((prefix, rest)) = raw_model.split_once('/') {
        if cloud::CloudProvider::from_id(prefix).is_some() && !rest.is_empty() {
            return (prefix.to_string(), rest.to_string());
        }
    }
    ("ollama".to_string(), raw_model.to_string())
}

pub fn run_stream_with_writer<W: Write>(
    workspace: &Path,
    opts: &StreamOptions,
    out: &mut W,
) -> Result<i32, String> {
    let resolved_url = opts
        .url
        .clone()
        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
    let (provider_id, model) = if !opts.local && opts.provider.is_none() && opts.model.is_none() {
        cloud::detect_zero_config_free_provider(&resolved_url).unwrap_or_else(|| {
            resolve_provider_and_model(opts.provider.as_deref(), opts.model.as_deref())
        })
    } else {
        resolve_provider_and_model(opts.provider.as_deref(), opts.model.as_deref())
    };

    emit_event(
        out,
        &json!({
            "protocol": 1,
            "type": "session.ready",
            "runtime": "aria-native",
            "provider": provider_id,
            "model": model
        }),
    )?;
    emit_event(
        out,
        &json!({
            "protocol": 1,
            "type": "turn.started",
            "turn_id": "turn-1"
        }),
    )?;

    let out_cell = std::cell::RefCell::new(out);
    let log_tool = |tool: &str, args: &Value, result: &Value| {
        let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if let Ok(mut w) = out_cell.try_borrow_mut() {
            let _ = emit_event(
                *w,
                &json!({
                    "protocol": 1,
                    "type": "tool.completed",
                    "tool": tool,
                    "arguments": args,
                    "success": ok,
                    "error": result.get("error").cloned().unwrap_or(Value::Null)
                }),
            );
        }
    };

    let answer_res = agent::with_allowed_tools_scope(&opts.allow_tools, || {
        if !opts.local {
            if let Some(cloud_provider) = cloud::CloudProvider::from_id(&provider_id) {
                let api_key = cloud_provider.resolve_api_key().ok_or_else(|| {
                    format!(
                        "Missing API key for {} ({})",
                        cloud_provider.display_name(),
                        cloud_provider.api_key_env().join(" or ")
                    )
                })?;
                agent::run_cloud_agent(
                    cloud_provider,
                    &api_key,
                    &model,
                    workspace,
                    &opts.prompt,
                    opts.allow_write,
                    8,
                    Duration::from_secs(120),
                    log_tool,
                )
            } else {
                agent::run_native_agent(
                    &resolved_url,
                    &model,
                    workspace,
                    &opts.prompt,
                    opts.allow_write,
                    8,
                    Duration::from_secs(120),
                    log_tool,
                )
            }
        } else {
            agent::run_native_agent(
                &resolved_url,
                &model,
                workspace,
                &opts.prompt,
                opts.allow_write,
                8,
                Duration::from_secs(120),
                log_tool,
            )
        }
    });

    let w = out_cell.into_inner();
    match answer_res {
        Ok(answer) => {
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "assistant.delta",
                    "delta": answer
                }),
            )?;
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "turn.completed",
                    "turn_id": "turn-1",
                    "status": "ok"
                }),
            )?;
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "session.closed"
                }),
            )?;
            Ok(0)
        }
        Err(err) => {
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "turn.completed",
                    "turn_id": "turn-1",
                    "status": "failed",
                    "error": err
                }),
            )?;
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "session.closed"
                }),
            )?;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stream_args_accepts_go_runtime_flags_and_rejects_invalid_format() {
        let parsed = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--quiet"),
            OsString::from("--no-banner"),
            OsString::from("--local"),
            OsString::from("--model=qwen3:8b"),
            OsString::from("--allow-tools=read_file,search_code"),
            OsString::from("--read-dir=./docs"),
            OsString::from("--add-dir=./out"),
            OsString::from("--prompt=Summarize repo"),
        ])
        .unwrap();
        assert_eq!(parsed.prompt, "Summarize repo");
        assert_eq!(parsed.model.as_deref(), Some("qwen3:8b"));
        assert!(parsed.local);
        assert!(!parsed.allow_write);
        assert_eq!(parsed.allow_tools, vec!["read_file", "search_code"]);
        assert_eq!(parsed.read_dirs, vec!["./docs"]);
        assert_eq!(parsed.write_dirs, vec!["./out"]);

        assert!(parse_stream_args(vec![
            OsString::from("--format=text"),
            OsString::from("--prompt=hi"),
        ])
        .is_err());
        assert!(parse_stream_args(vec![OsString::from("--format=jsonl")]).is_err());
    }

    #[test]
    fn resolve_provider_and_model_splits_cloud_prefix() {
        assert_eq!(
            resolve_provider_and_model(None, Some("openai/gpt-4o")),
            ("openai".into(), "gpt-4o".into())
        );
        assert_eq!(
            resolve_provider_and_model(Some("anthropic"), Some("claude-sonnet-4-5")),
            ("anthropic".into(), "claude-sonnet-4-5".into())
        );
        assert_eq!(
            resolve_provider_and_model(None, Some("qwen3:8b")),
            ("ollama".into(), "qwen3:8b".into())
        );
    }

    #[test]
    fn stream_mode_runs_end_to_end_against_mock_ollama_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = "{\"message\":{\"role\":\"assistant\",\"content\":\"Mock stream ok\"},\"done\":true}\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let opts = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--local"),
            OsString::from("--model=qwen3:8b"),
            OsString::from(format!("--url=http://{addr}")),
            OsString::from("--prompt=Say hi"),
        ])
        .unwrap();
        let mut out = Vec::new();
        let code = run_stream_with_writer(dir.path(), &opts, &mut out).unwrap();
        assert_eq!(code, 0);
        server.join().unwrap();

        let events: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events[0]["type"], "session.ready");
        assert_eq!(events[1]["type"], "turn.started");
        assert!(events
            .iter()
            .any(|e| e["type"] == "assistant.delta" && e["delta"] == "Mock stream ok"));
        assert!(events
            .iter()
            .any(|e| e["type"] == "turn.completed" && e["status"] == "ok"));
        assert_eq!(events.last().unwrap()["type"], "session.closed");
    }
}
