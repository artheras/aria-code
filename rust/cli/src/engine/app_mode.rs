//! Headless interactive `app` JSONL protocol server (`protocol: 1`).
//!
//! Aligns with `go/runtime/server.go` (`aria-runtime app`) so `aria-native`
//! can serve line-delimited `turn.submit`, `turn.cancel`, `session.new`,
//! `session.resume`, `completion.request`, and `shutdown` requests over stdio.

use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{agent, cloud};

const MAX_MESSAGE_BYTES: usize = 1_048_576;
const MAX_TEXT_BYTES: usize = 65_536;
const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOptions {
    pub resume: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub url: Option<String>,
    pub local: bool,
    pub allow_write: bool,
    pub reasoning_effort: Option<String>,
    pub reasoning_summary: Option<String>,
    pub allow_tools: Vec<String>,
    pub read_dirs: Vec<String>,
    pub write_dirs: Vec<String>,
}

pub fn parse_app_args(args: impl IntoIterator<Item = OsString>) -> Result<AppOptions, String> {
    let mut resume = None;
    let mut model: Option<String> = None;
    let mut provider: Option<String> = None;
    let mut url: Option<String> = None;
    let mut local = false;
    let mut allow_write = false;
    let mut reasoning_effort: Option<String> = None;
    let mut reasoning_summary: Option<String> = None;
    let mut allow_tools = Vec::new();
    let mut read_dirs = Vec::new();
    let mut write_dirs = Vec::new();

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
            "--reasoning-effort" | "--effort" => {
                let raw = next_val(flag, inline, &mut iter)?;
                let normalized = cloud::normalize_reasoning_effort(&raw).ok_or_else(|| {
                    "reasoning-effort must be one of: low, medium, high, xhigh, max".to_string()
                })?;
                reasoning_effort = Some(normalized.to_string());
            }
            "--reasoning-summary" => {
                let raw = next_val(flag, inline, &mut iter)?;
                let normalized = cloud::normalize_reasoning_summary(&raw).ok_or_else(|| {
                    format!(
                        "reasoning-summary must be one of: {}",
                        cloud::REASONING_SUMMARY_VALUES
                    )
                })?;
                reasoning_summary = Some(normalized.to_string());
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
            "--resume" => {
                let id = next_val(flag, inline, &mut iter)?;
                crate::sessions::validate_id(&id)?;
                resume = Some(id);
            }
            "--banner" => {
                let _ = next_val(flag, inline, &mut iter)?;
            }
            _ => return Err(format!("Unsupported app option: {flag}")),
        }
    }

    Ok(AppOptions {
        resume,
        model,
        provider,
        url,
        local,
        allow_write,
        reasoning_effort,
        reasoning_summary,
        allow_tools,
        read_dirs,
        write_dirs,
    })
}

fn emit_event<W: Write>(out: &Mutex<&mut W>, event: &Value) -> Result<(), String> {
    let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
    let mut guard = out
        .lock()
        .map_err(|_| "output mutex poisoned".to_string())?;
    writeln!(*guard, "{line}").map_err(|e| e.to_string())?;
    guard.flush().map_err(|e| e.to_string())
}

fn is_valid_turn_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn load_session_history_from(root: &Path, id: &str) -> Vec<(String, String)> {
    let Ok(data) = crate::sessions::show(root, id, false) else {
        return Vec::new();
    };
    text_history(&data)
}

fn text_history(data: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for msg in data["messages"].as_array().into_iter().flatten() {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = match msg.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(blocks)) => blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        if !text.is_empty() {
            out.push((role.to_string(), text));
        }
    }
    out
}

fn load_startup_session(workspace: &Path, id: &str) -> Result<Vec<(String, String)>, String> {
    // Like interactive resume, require a writable-format snapshot. Resuming a
    // read-only JSONL log would shadow its old history on the first saved turn.
    let data = crate::sessions::root()
        .and_then(|root| crate::sessions::show(&root, id, true))
        .map_err(|_| {
            "Could not resume: saved session snapshot is missing or invalid".to_string()
        })?;
    if let Some(saved) = data.pointer("/metadata/workspace").and_then(Value::as_str) {
        let saved = Path::new(saved);
        if saved != workspace
            && !matches!((saved.canonicalize(), workspace.canonicalize()), (Ok(a), Ok(b)) if a == b)
        {
            return Err(
                "Saved session belongs to another workspace; open that workspace before resuming"
                    .into(),
            );
        }
    }
    Ok(text_history(&data))
}

struct ActiveTurn<'scope> {
    turn_id: String,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    handle: std::thread::ScopedJoinHandle<'scope, ()>,
}

pub fn serve_app_with_io<R: Read, W: Write + Send>(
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

    cloud::apply_cli_reasoning_effort(opts.reasoning_effort.as_deref());
    cloud::apply_cli_reasoning_summary(opts.reasoning_summary.as_deref());

    let out_sync = Mutex::new(out);
    let (mut session_id, restored) = match opts.resume.as_deref() {
        None => ("native-app-session".to_string(), Vec::new()),
        Some(id) => match load_startup_session(workspace, id) {
            Ok(history) => (id.to_string(), history),
            Err(error) => {
                emit_event(
                    &out_sync,
                    &json!({"protocol": 1, "type": "protocol.error", "error": error}),
                )?;
                emit_event(&out_sync, &json!({"protocol": 1, "type": "session.closed"}))?;
                return Ok(1);
            }
        },
    };
    let restored_count = restored.len();

    let resolved_url = opts
        .url
        .clone()
        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
    let (provider_id, model) = if !opts.local && opts.provider.is_none() && opts.model.is_none() {
        cloud::detect_zero_config_free_provider(&resolved_url).unwrap_or_else(|| {
            super::stream_mode::resolve_provider_and_model(
                opts.provider.as_deref(),
                opts.model.as_deref(),
            )
        })
    } else {
        super::stream_mode::resolve_provider_and_model(
            opts.provider.as_deref(),
            opts.model.as_deref(),
        )
    };
    let mut session_counter: u64 = 1;
    let history = Arc::new(Mutex::new(restored));

    let mut ready = json!({
        "protocol": 1,
        "type": "session.ready",
        "session_id": session_id,
        "runtime": "aria-native",
        "version": env!("ARIA_PRODUCT_VERSION"),
        "provider": provider_id,
        "model": model
    });
    if opts.resume.is_some() {
        ready["restored_messages"] = json!(restored_count);
    }
    emit_event(&out_sync, &ready)?;

    std::thread::scope(|scope| {
        let mut active: Option<ActiveTurn<'_>> = None;
        let mut raw_line = String::new();

        let finish_active = |active: &mut Option<ActiveTurn<'_>>, cancel_first: bool| {
            if let Some(turn) = active.take() {
                if cancel_first {
                    turn.cancel.store(true, Ordering::SeqCst);
                }
                let _ = turn.handle.join();
            }
        };

        loop {
            if let Some(turn) = active.as_ref() {
                if turn.done.load(Ordering::SeqCst) {
                    finish_active(&mut active, false);
                }
            }

            raw_line.clear();
            let read_bytes = buf
                .by_ref()
                .take((MAX_MESSAGE_BYTES + 1) as u64)
                .read_line(&mut raw_line)
                .map_err(|e| format!("Failed reading app request: {e}"))?;
            if read_bytes == 0 {
                finish_active(&mut active, true);
                emit_event(
                    &out_sync,
                    &json!({ "protocol": 1, "type": "session.closed" }),
                )?;
                return Ok(0);
            }
            if raw_line.len() > MAX_MESSAGE_BYTES {
                emit_event(
                    &out_sync,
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
                    &out_sync,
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
                    &out_sync,
                    &json!({
                        "protocol": 1,
                        "type": "protocol.error",
                        "error": "invalid protocol request"
                    }),
                )?;
                continue;
            }
            if let Some(turn) = active.as_ref() {
                if turn.done.load(Ordering::SeqCst) {
                    finish_active(&mut active, false);
                }
            }

            let req_type = req.get("type").and_then(Value::as_str).unwrap_or("");
            match req_type {
                "shutdown" => {
                    finish_active(&mut active, true);
                    emit_event(
                        &out_sync,
                        &json!({ "protocol": 1, "type": "session.closed" }),
                    )?;
                    return Ok(0);
                }
                "turn.cancel" => {
                    let req_turn_id = req.get("turn_id").and_then(Value::as_str).unwrap_or("");
                    if let Some(turn) = active.as_ref().filter(|t| t.turn_id == req_turn_id) {
                        turn.cancel.store(true, Ordering::SeqCst);
                    } else {
                        emit_event(
                            &out_sync,
                            &json!({
                                "protocol": 1,
                                "type": "protocol.error",
                                "error": "unknown turn"
                            }),
                        )?;
                    }
                    continue;
                }
                "task.cancel" => {
                    emit_event(
                        &out_sync,
                        &json!({
                            "protocol": 1,
                            "type": "protocol.error",
                            "error": "unknown task"
                        }),
                    )?;
                    continue;
                }
                _ => {}
            }

            if active.is_some() {
                emit_event(
                    &out_sync,
                    &json!({
                        "protocol": 1,
                        "type": "protocol.error",
                        "error": "a turn is already running"
                    }),
                )?;
                continue;
            }

            match req_type {
                "session.new" => {
                    session_counter += 1;
                    session_id = format!("native-app-session-{session_counter}");
                    if let Ok(mut h) = history.lock() {
                        h.clear();
                    }
                    emit_event(
                        &out_sync,
                        &json!({
                            "protocol": 1,
                            "type": "session.ready",
                            "session_id": session_id,
                            "runtime": "aria-native",
                            "version": env!("ARIA_PRODUCT_VERSION"),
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
                            &out_sync,
                            &json!({
                                "protocol": 1,
                                "type": "protocol.error",
                                "error": "invalid session ID"
                            }),
                        )?;
                    } else {
                        session_id = target_id.to_string();
                        let loaded = crate::sessions::root()
                            .map(|r| load_session_history_from(&r, &session_id))
                            .unwrap_or_default();
                        let restored_count = loaded.len();
                        if let Ok(mut h) = history.lock() {
                            *h = loaded;
                        }
                        emit_event(
                            &out_sync,
                            &json!({
                                "protocol": 1,
                                "type": "session.ready",
                                "session_id": session_id,
                                "restored_messages": restored_count,
                                "runtime": "aria-native",
                                "version": env!("ARIA_PRODUCT_VERSION"),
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
                            &out_sync,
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
                    let turn_id = req
                        .get("turn_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let text = req
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !is_valid_turn_id(&turn_id)
                        || text.trim().is_empty()
                        || text.len() > MAX_TEXT_BYTES
                    {
                        emit_event(
                            &out_sync,
                            &json!({
                                "protocol": 1,
                                "type": "protocol.error",
                                "error": "invalid turn ID or text"
                            }),
                        )?;
                        continue;
                    }
                    let cancel = Arc::new(AtomicBool::new(false));
                    let done = Arc::new(AtomicBool::new(false));
                    let cancel_worker = Arc::clone(&cancel);
                    let done_worker = Arc::clone(&done);
                    let history_worker = Arc::clone(&history);
                    let out_ref = &out_sync;
                    let provider_ref = provider_id.clone();
                    let model_ref = model.clone();
                    let url_ref = resolved_url.clone();
                    let turn_id_worker = turn_id.clone();
                    let session_id_worker = session_id.clone();
                    let workspace_str = workspace.display().to_string();
                    let allow_write = opts.allow_write;
                    let allow_tools_worker = opts.allow_tools.clone();
                    let local_only = opts.local;

                    let handle = scope.spawn(move || {
                        let _ = emit_event(
                            out_ref,
                            &json!({
                                "protocol": 1,
                                "type": "turn.started",
                                "turn_id": turn_id_worker
                            }),
                        );
                        let snapshot = history_worker.lock().map(|h| h.clone()).unwrap_or_default();
                        let should_cancel = || cancel_worker.load(Ordering::SeqCst);
                        let on_tool_start = |tool: &str, args: &Value| {
                            let _ = emit_event(
                                out_ref,
                                &json!({
                                    "protocol": 1,
                                    "type": "tool.started",
                                    "turn_id": turn_id_worker,
                                    "tool": tool,
                                    "arguments": args
                                }),
                            );
                        };
                        let on_tool = |tool: &str, args: &Value, result: &Value| {
                            let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let _ = emit_event(
                                out_ref,
                                &json!({
                                    "protocol": 1,
                                    "type": "tool.completed",
                                    "turn_id": turn_id_worker,
                                    "tool": tool,
                                    "arguments": args,
                                    "success": ok,
                                    "error": result.get("error").cloned().unwrap_or(Value::Null)
                                }),
                            );
                        };

                        let progress_turn_id = turn_id_worker.clone();
                        let progress_sink =
                            std::sync::Arc::new(move |ev: &super::mcp::McpProgressEvent| {
                                let line = serde_json::to_string(
                                    &ev.to_protocol_event(Some(&progress_turn_id)),
                                );
                                if let Ok(line) = line {
                                    let mut stdout = std::io::stdout().lock();
                                    let _ = writeln!(stdout, "{line}");
                                    let _ = std::io::Write::flush(&mut stdout);
                                }
                            });
                        let answer_res = super::mcp::with_progress_sink(progress_sink, || {
                            agent::with_allowed_tools_scope(&allow_tools_worker, || {
                                if !local_only {
                                    if let Some(cloud_provider) =
                                        cloud::CloudProvider::from_id(&provider_ref)
                                    {
                                        match cloud_provider.resolve_api_key() {
                                            Some(api_key) => {
                                                agent::run_cloud_agent_with_history_cancelable(
                                                    cloud_provider,
                                                    &api_key,
                                                    &model_ref,
                                                    workspace,
                                                    &snapshot,
                                                    &text,
                                                    allow_write,
                                                    8,
                                                    Duration::from_secs(120),
                                                    should_cancel,
                                                    on_tool_start,
                                                    on_tool,
                                                )
                                            }
                                            None => Err(format!(
                                                "Missing API key for {} ({})",
                                                cloud_provider.display_name(),
                                                cloud_provider.api_key_env().join(" or ")
                                            )),
                                        }
                                    } else {
                                        agent::run_native_agent_with_history_streaming_cancelable(
                                            &url_ref,
                                            &model_ref,
                                            workspace,
                                            &snapshot,
                                            &text,
                                            allow_write,
                                            8,
                                            Duration::from_secs(120),
                                            should_cancel,
                                            on_tool_start,
                                            on_tool,
                                            |delta| {
                                                if !delta.is_empty() {
                                                    let _ = emit_event(
                                                        out_ref,
                                                        &json!({
                                                            "protocol": 1,
                                                            "type": "assistant.delta",
                                                            "turn_id": turn_id_worker,
                                                            "delta": delta
                                                        }),
                                                    );
                                                }
                                            },
                                        )
                                    }
                                } else {
                                    agent::run_native_agent_with_history_streaming_cancelable(
                                        &url_ref,
                                        &model_ref,
                                        workspace,
                                        &snapshot,
                                        &text,
                                        allow_write,
                                        8,
                                        Duration::from_secs(120),
                                        should_cancel,
                                        on_tool_start,
                                        on_tool,
                                        |delta| {
                                            if !delta.is_empty() {
                                                let _ = emit_event(
                                                    out_ref,
                                                    &json!({
                                                        "protocol": 1,
                                                        "type": "assistant.delta",
                                                        "turn_id": turn_id_worker,
                                                        "delta": delta
                                                    }),
                                                );
                                            }
                                        },
                                    )
                                }
                            })
                        });

                        match answer_res {
                            Ok(answer) => {
                                if let Ok(mut h) = history_worker.lock() {
                                    h.push(("user".to_string(), text.clone()));
                                    h.push(("assistant".to_string(), answer.clone()));
                                }
                                if let Ok(root) = crate::sessions::root() {
                                    let _ = crate::sessions::save_native_turn(
                                        &root,
                                        &session_id_worker,
                                        &workspace_str,
                                        &model_ref,
                                        &text,
                                        &answer,
                                    );
                                }
                                let _ = emit_event(
                                    out_ref,
                                    &json!({
                                        "protocol": 1,
                                        "type": "turn.completed",
                                        "turn_id": turn_id_worker,
                                        "status": "ok"
                                    }),
                                );
                            }
                            Err(err) => {
                                let status = if cancel_worker.load(Ordering::SeqCst) {
                                    "cancelled"
                                } else {
                                    "failed"
                                };
                                let _ = emit_event(
                                    out_ref,
                                    &json!({
                                        "protocol": 1,
                                        "type": "turn.completed",
                                        "turn_id": turn_id_worker,
                                        "status": status,
                                        "error": err
                                    }),
                                );
                            }
                        }
                        done_worker.store(true, Ordering::SeqCst);
                    });
                    active = Some(ActiveTurn {
                        turn_id,
                        cancel,
                        done,
                        handle,
                    });
                }
                _ => {
                    emit_event(
                        &out_sync,
                        &json!({
                            "protocol": 1,
                            "type": "protocol.error",
                            "error": "unknown application request"
                        }),
                    )?;
                }
            }
        }
    })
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
            "{\"protocol\":1,\"type\":\"turn.cancel\",\"turn_id\":\"missing\"}\n",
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
        assert_eq!(events.len(), 7);
        assert_eq!(events[0]["type"], "session.ready");
        assert_eq!(events[1]["type"], "completion.result");
        assert_eq!(events[2]["type"], "session.ready");
        assert_eq!(events[2]["session_id"], "native-app-session-2");
        assert_eq!(events[3]["type"], "session.ready");
        assert_eq!(events[3]["session_id"], "saved-42");
        for ready in [&events[0], &events[2], &events[3]] {
            assert_eq!(ready["runtime"], "aria-native");
            assert_eq!(ready["version"], env!("ARIA_PRODUCT_VERSION"));
        }
        assert_eq!(events[4]["type"], "protocol.error");
        assert_eq!(events[5]["type"], "protocol.error");
        assert_eq!(events[5]["error"], "unknown turn");
        assert_eq!(events[6]["type"], "session.closed");
    }

    #[test]
    fn app_mode_executes_turn_and_tracks_history_against_mock_ollama() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            req.extend_from_slice(&buf[..n]);
                            if header_end.is_none() {
                                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                                    header_end = Some(pos + 4);
                                    let headers = String::from_utf8_lossy(&req[..pos]);
                                    for line in headers.lines() {
                                        if let Some((k, v)) = line.split_once(':') {
                                            if k.trim().eq_ignore_ascii_case("content-length") {
                                                content_len = v.trim().parse().unwrap_or(0);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(end) = header_end {
                                if req.len() >= end + content_len {
                                    break;
                                }
                            }
                        }
                    }
                }
                let body = "{\"message\":{\"role\":\"assistant\",\"content\":\"Mock app reply\"},\"done\":true}\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        struct ChannelReader {
            rx: std::sync::mpsc::Receiver<Vec<u8>>,
            buf: Vec<u8>,
            pos: usize,
        }
        impl Read for ChannelReader {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                while self.pos >= self.buf.len() {
                    match self.rx.recv() {
                        Ok(chunk) => {
                            self.buf = chunk;
                            self.pos = 0;
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let n = out.len().min(self.buf.len() - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        tx.send(
            b"\n{\"protocol\":1,\"type\":\"turn.submit\",\"turn_id\":\"t1\",\"text\":\"Hello\"}\n"
                .to_vec(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let opts = parse_app_args(vec![
            OsString::from("--local"),
            OsString::from("--model=qwen3:8b"),
            OsString::from(format!("--url=http://{addr}")),
        ])
        .unwrap();

        struct EventOutput {
            bytes: Vec<u8>,
            flushed: usize,
            completion: Option<std::sync::mpsc::Sender<()>>,
        }

        impl Write for EventOutput {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.bytes.write(bytes)
            }

            fn flush(&mut self) -> std::io::Result<()> {
                let event = serde_json::from_slice::<Value>(&self.bytes[self.flushed..])
                    .map_err(std::io::Error::other)?;
                self.flushed = self.bytes.len();
                if event["type"] == "turn.completed" && event["turn_id"] == "t1" {
                    if let Some(completion) = self.completion.take() {
                        let _ = completion.send(());
                    }
                }
                Ok(())
            }
        }

        let (completion, completed) = std::sync::mpsc::channel();
        let feeder = std::thread::spawn(move || {
            let result = completed.recv_timeout(Duration::from_secs(10));
            let _ = tx.send(b"{\"protocol\":1,\"type\":\"shutdown\"}\n".to_vec());
            result
        });

        let mut out = EventOutput {
            bytes: Vec::new(),
            flushed: 0,
            completion: Some(completion),
        };
        let code = serve_app_with_io(
            dir.path(),
            &opts,
            ChannelReader {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
            &mut out,
            true,
        )
        .unwrap();
        assert_eq!(code, 0);
        let wait_result = feeder.join().unwrap();

        let events: Vec<Value> = String::from_utf8(out.bytes)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(
            wait_result.is_ok(),
            "app did not complete turn t1 before shutdown: {events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e["type"] == "turn.completed" && e["turn_id"] == "t1" && e["status"] == "ok"
            }),
            "turn t1 failed: {events:?}"
        );
        server.join().unwrap();
        assert_eq!(events[0]["type"], "session.ready");
        assert!(events
            .iter()
            .any(|e| e["type"] == "turn.started" && e["turn_id"] == "t1"));
        assert!(events
            .iter()
            .any(|e| e["type"] == "assistant.delta" && e["delta"] == "Mock app reply"));
        assert_eq!(events.last().unwrap()["type"], "session.closed");
    }

    #[test]
    fn app_mode_cancels_in_flight_turn_and_rejects_concurrent_submit() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = accepted_tx.send(());
                let _ = release_rx.recv();
                let body =
                    "{\"message\":{\"role\":\"assistant\",\"content\":\"slow\"},\"done\":true}\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        struct ChannelReader {
            rx: std::sync::mpsc::Receiver<Vec<u8>>,
            buf: Vec<u8>,
            pos: usize,
        }
        impl Read for ChannelReader {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                while self.pos >= self.buf.len() {
                    match self.rx.recv() {
                        Ok(chunk) => {
                            self.buf = chunk;
                            self.pos = 0;
                        }
                        Err(_) => return Ok(0),
                    }
                }
                let n = out.len().min(self.buf.len() - self.pos);
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        tx.send(
            b"\n{\"protocol\":1,\"type\":\"turn.submit\",\"turn_id\":\"t-slow\",\"text\":\"Wait\"}\n"
                .to_vec(),
        )
        .unwrap();

        let driver = std::thread::spawn(move || {
            accepted_rx.recv().unwrap();
            tx.send(
                b"{\"protocol\":1,\"type\":\"turn.submit\",\"turn_id\":\"t-dup\",\"text\":\"Dup\"}\n"
                    .to_vec(),
            )
            .unwrap();
            tx.send(b"{\"protocol\":1,\"type\":\"turn.cancel\",\"turn_id\":\"t-slow\"}\n".to_vec())
                .unwrap();
            std::thread::sleep(Duration::from_millis(20));
            let _ = release_tx.send(());
            std::thread::sleep(Duration::from_millis(20));
            tx.send(b"{\"protocol\":1,\"type\":\"shutdown\"}\n".to_vec())
                .unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        let opts = parse_app_args(vec![
            OsString::from("--local"),
            OsString::from("--model=qwen3:8b"),
            OsString::from(format!("--url=http://{addr}")),
        ])
        .unwrap();
        let mut out = Vec::new();
        let code = serve_app_with_io(
            dir.path(),
            &opts,
            ChannelReader {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
            &mut out,
            true,
        )
        .unwrap();
        assert_eq!(code, 0);
        driver.join().unwrap();
        server.join().unwrap();

        let events: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(events
            .iter()
            .any(|e| e["type"] == "protocol.error" && e["error"] == "a turn is already running"));
        assert!(events.iter().any(|e| {
            e["type"] == "turn.completed" && e["turn_id"] == "t-slow" && e["status"] == "cancelled"
        }));
        assert_eq!(events.last().unwrap()["type"], "session.closed");
    }

    #[test]
    fn app_mode_load_session_history_restores_saved_turns() {
        let dir = tempfile::tempdir().unwrap();
        crate::sessions::save_native_turn(
            dir.path(),
            "sess-1",
            "/tmp/ws",
            "qwen3:8b",
            "Check Cargo.toml",
            "Verified dependencies.",
        )
        .unwrap();
        let restored = load_session_history_from(dir.path(), "sess-1");
        assert_eq!(
            restored,
            vec![
                ("user".to_string(), "Check Cargo.toml".to_string()),
                (
                    "assistant".to_string(),
                    "Verified dependencies.".to_string()
                ),
            ]
        );
    }

    #[test]
    fn parses_reasoning_effort_flag_and_effort_alias() {
        for flag in ["--reasoning-effort", "--effort"] {
            let inline = parse_app_args(vec![OsString::from(format!("{flag}=XHigh"))]).unwrap();
            assert_eq!(inline.reasoning_effort.as_deref(), Some("xhigh"));
            let separate =
                parse_app_args(vec![OsString::from(flag), OsString::from("max")]).unwrap();
            assert_eq!(separate.reasoning_effort.as_deref(), Some("max"));
        }
        let absent = parse_app_args(vec![]).unwrap();
        assert_eq!(absent.reasoning_effort, None);
        assert!(parse_app_args(vec![OsString::from("--reasoning-effort=ultra"),]).is_err());
        assert!(parse_app_args(vec![OsString::from("--effort")]).is_err());
    }

    #[test]
    fn parses_reasoning_summary_flag() {
        let inline = parse_app_args(vec![OsString::from("--reasoning-summary=Detailed")]).unwrap();
        assert_eq!(inline.reasoning_summary.as_deref(), Some("detailed"));
        let separate = parse_app_args(vec![
            OsString::from("--reasoning-summary"),
            OsString::from("off"),
        ])
        .unwrap();
        assert_eq!(separate.reasoning_summary.as_deref(), Some("none"));
        let absent = parse_app_args(vec![]).unwrap();
        assert_eq!(absent.reasoning_summary, None);
        assert!(parse_app_args(vec![OsString::from("--reasoning-summary=verbose")]).is_err());
        assert!(parse_app_args(vec![OsString::from("--reasoning-summary")]).is_err());
    }
}
