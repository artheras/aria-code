//! Headless interactive `app` JSONL protocol server (`protocol: 1`).
//!
//! Aligns with `go/runtime/server.go` (`aria-runtime app`) so `aria-native`
//! can serve line-delimited `turn.submit`, `turn.cancel`, `completion.request`,
//! and `shutdown` requests over stdio.

use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use super::{agent, cloud};

const MAX_MESSAGE_BYTES: usize = 1_048_576;
const MAX_TEXT_BYTES: usize = 65_536;
const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOptions {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub url: Option<String>,
    pub local: bool,
    pub allow_write: bool,
}

pub fn parse_app_args(args: impl IntoIterator<Item = OsString>) -> Result<AppOptions, String> {
    let mut model: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut url: Option<String> = None;
    let mut local = false;
    let mut allow_write = false;

    let mut iter = args.into_iter().collect::<Vec<_>>().into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw
            .to_str()
            .ok_or_else(|| "app arguments must be UTF-8".to_string())?;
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
            "--model" => model = Some(next_val(flag, inline, &mut iter)?),
            "--provider" => provider = Some(next_val(flag, inline, &mut iter)?),
            "--url" => url = Some(next_val(flag, inline, &mut iter)?),
            "--local" => local = true,
            "--dangerously-skip-permissions" => allow_write = true,
            "--quiet" | "--no-banner" | "--thinking" | "--resume-last" => {}
            "--banner" | "--allow-tools" | "--read-dir" | "--add-dir" | "--resume" => {
                let _ = next_val(flag, inline, &mut iter)?;
            }
            _ => return Err(format!("Unsupported app option: {flag}")),
        }
    }

    Ok(AppOptions {
        model,
        provider,
        url,
        local,
        allow_write,
    })
}

fn emit_event<W: Write>(out: &mut W, event: &Value) -> Result<(), String> {
    let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
    writeln!(out, "{line}").map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

fn is_valid_turn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

pub fn serve_app_with_io<R: Read, W: Write>(
    workspace: &Path,
    opts: &AppOptions,
    reader: R,
    out: &mut W,
    require_barrier: bool,
) -> Result<i32, String> {
    let mut buf = BufReader::new(reader);
    if require_barrier {
        let mut line = String::new();
        let n = buf
            .read_line(&mut line)
            .map_err(|e| format!("Host containment barrier failed: {e}"))?;
        if n == 0 || !line.trim().is_empty() {
            return Err("application start requires the host containment barrier newline".into());
        }
    }

    let (provider_id, model) = super::stream_mode::resolve_provider_and_model(
        opts.provider.as_deref(),
        opts.model.as_deref(),
    );
    let resolved_url = opts
        .url
        .clone()
        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
    let mut session_id = "native-app-session".to_string();
    let mut session_counter: u64 = 1;

    emit_event(
        out,
        &json!({
            "protocol": 1,
            "type": "session.ready",
            "session_id": session_id,
            "runtime": "aria-native",
            "provider": provider_id,
            "model": model
        }),
    )?;

    let mut raw_line = String::new();
    loop {
        raw_line.clear();
        let read_bytes = buf
            .by_ref()
            .take((MAX_MESSAGE_BYTES + 1) as u64)
            .read_line(&mut raw_line)
            .map_err(|e| format!("Failed reading app request: {e}"))?;
        if read_bytes == 0 {
            emit_event(out, &json!({ "protocol": 1, "type": "session.closed" }))?;
            return Ok(0);
        }
        if raw_line.len() > MAX_MESSAGE_BYTES {
            emit_event(
                out,
                &json!({
                    "protocol": 1,
                    "type": "protocol.error",
                    "error": "request exceeds 1 MiB"
                }),
            )?;
            continue;
        }
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            emit_event(
                out,
                &json!({
                    "protocol": 1,
                    "type": "protocol.error",
                    "error": "invalid protocol request"
                }),
            )?;
            continue;
        };
        if req.get("protocol").and_then(Value::as_i64) != Some(1) {
            emit_event(
                out,
                &json!({
                    "protocol": 1,
                    "type": "protocol.error",
                    "error": "invalid protocol request"
                }),
            )?;
            continue;
        }
        let req_type = req.get("type").and_then(Value::as_str).unwrap_or("");
        match req_type {
            "shutdown" => {
                emit_event(out, &json!({ "protocol": 1, "type": "session.closed" }))?;
                return Ok(0);
            }
            "turn.cancel" | "task.cancel" => {
                emit_event(
                    out,
                    &json!({
                        "protocol": 1,
                        "type": "protocol.error",
                        "error": "unknown turn"
                    }),
                )?;
            }
            "session.new" => {
                session_counter += 1;
                session_id = format!("native-app-session-{session_counter}");
                emit_event(
                    out,
                    &json!({
                        "protocol": 1,
                        "type": "session.ready",
                        "session_id": session_id,
                        "runtime": "aria-native",
                        "provider": provider_id,
                        "model": model
                    }),
                )?;
            }
            "session.resume" => {
                let target_id = req
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !is_valid_turn_id(target_id) {
                    emit_event(
                        out,
                        &json!({
                            "protocol": 1,
                            "type": "protocol.error",
                            "error": "invalid session ID"
                        }),
                    )?;
                } else {
                    session_id = target_id.to_string();
                    emit_event(
                        out,
                        &json!({
                            "protocol": 1,
                            "type": "session.ready",
                            "session_id": session_id,
                            "runtime": "aria-native",
                            "provider": provider_id,
                            "model": model
                        }),
                    )?;
                }
            }
            "completion.request" => {
                let text = req.get("text").and_then(Value::as_str).unwrap_or("");
                if text.len() <= MAX_TEXT_BYTES {
                    emit_event(
                        out,
                        &json!({
                            "protocol": 1,
                            "type": "completion.result",
                            "session_id": session_id,
                            "text": text,
                            "candidates": []
                        }),
                    )?;
                }
            }
            "turn.submit" => {
                let turn_id = req.get("turn_id").and_then(Value::as_str).unwrap_or("");
                let text = req.get("text").and_then(Value::as_str).unwrap_or("");
                if !is_valid_turn_id(turn_id)
                    || text.trim().is_empty()
                    || text.len() > MAX_TEXT_BYTES
                {
                    emit_event(
                        out,
                        &json!({
                            "protocol": 1,
                            "type": "protocol.error",
                            "error": "invalid turn ID or text"
                        }),
                    )?;
                    continue;
                }
                emit_event(
                    out,
                    &json!({
                        "protocol": 1,
                        "type": "turn.started",
                        "turn_id": turn_id
                    }),
                )?;
                let out_cell = std::cell::RefCell::new(&mut *out);
                let log_tool = |tool: &str, args: &Value, result: &Value| {
                    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    if let Ok(mut w) = out_cell.try_borrow_mut() {
                        let _ = emit_event(
                            *w,
                            &json!({
                                "protocol": 1,
                                "type": "tool.completed",
                                "turn_id": turn_id,
                                "tool": tool,
                                "arguments": args,
                                "success": ok,
                                "error": result.get("error").cloned().unwrap_or(Value::Null)
                            }),
                        );
                    }
                };
                let answer_res = if !opts.local {
                    if let Some(cloud_provider) = cloud::CloudProvider::from_id(&provider_id) {
                        match cloud_provider.resolve_api_key() {
                            Some(api_key) => agent::run_cloud_agent(
                                cloud_provider,
                                &api_key,
                                &model,
                                workspace,
                                text,
                                opts.allow_write,
                                8,
                                Duration::from_secs(120),
                                log_tool,
                            ),
                            None => Err(format!(
                                "Missing API key for {} ({})",
                                cloud_provider.display_name(),
                                cloud_provider.api_key_env().join(" or ")
                            )),
                        }
                    } else {
                        agent::run_native_agent(
                            &resolved_url,
                            &model,
                            workspace,
                            text,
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
                        text,
                        opts.allow_write,
                        8,
                        Duration::from_secs(120),
                        log_tool,
                    )
                };
                let w = out_cell.into_inner();
                match answer_res {
                    Ok(answer) => {
                        emit_event(
                            w,
                            &json!({
                                "protocol": 1,
                                "type": "assistant.delta",
                                "turn_id": turn_id,
                                "delta": answer
                            }),
                        )?;
                        emit_event(
                            w,
                            &json!({
                                "protocol": 1,
                                "type": "turn.completed",
                                "turn_id": turn_id,
                                "status": "ok"
                            }),
                        )?;
                    }
                    Err(err) => {
                        emit_event(
                            w,
                            &json!({
                                "protocol": 1,
                                "type": "turn.completed",
                                "turn_id": turn_id,
                                "status": "failed",
                                "error": err
                            }),
                        )?;
                    }
                }
            }
            _ => {
                emit_event(
                    out,
                    &json!({
                        "protocol": 1,
                        "type": "protocol.error",
                        "error": "unknown application request"
                    }),
                )?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn app_mode_handles_ready_completion_errors_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let opts = parse_app_args(vec![
            OsString::from("--local"),
            OsString::from("--model=qwen3:8b"),
        ])
        .unwrap();
        let input = concat!(
            "\n",
            "{\"protocol\":1,\"type\":\"completion.request\",\"text\":\"src/\"}\n",
            "{\"protocol\":1,\"type\":\"session.new\"}\n",
            "{\"protocol\":1,\"type\":\"session.resume\",\"session_id\":\"saved-42\"}\n",
            "{\"protocol\":1,\"type\":\"turn.submit\",\"turn_id\":\"bad id!\",\"text\":\"hi\"}\n",
            "{\"protocol\":1,\"type\":\"shutdown\"}\n"
        );
        let mut out = Vec::new();
        let code = serve_app_with_io(
            dir.path(),
            &opts,
            Cursor::new(input.as_bytes()),
            &mut out,
            true,
        )
        .unwrap();
        assert_eq!(code, 0);
        let events: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 6);
        assert_eq!(events[0]["type"], "session.ready");
        assert_eq!(events[1]["type"], "completion.result");
        assert_eq!(events[2]["type"], "session.ready");
        assert_eq!(events[2]["session_id"], "native-app-session-2");
        assert_eq!(events[3]["type"], "session.ready");
        assert_eq!(events[3]["session_id"], "saved-42");
        assert_eq!(events[4]["type"], "protocol.error");
        assert_eq!(events[5]["type"], "session.closed");
    }
}
