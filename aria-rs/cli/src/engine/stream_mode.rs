//! Headless `stream --format=jsonl --prompt=...` runner for `aria`.
//!
//! Aligns with `aria-runtime stream` flags and `protocol: 1` JSONL events
//! while executing directly on `engine::agent` (cloud or local Ollama).

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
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
    pub plan_mode: bool,
    pub reasoning_effort: Option<String>,
    pub reasoning_summary: Option<String>,
    pub allow_tools: Vec<String>,
    pub read_dirs: Vec<String>,
    pub write_dirs: Vec<String>,
    pub approval: Option<String>,
    pub max_retry_wait: Option<u64>,
    pub trust_workspace_config: bool,
    pub worktree: Option<Option<String>>,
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
    let mut plan_mode = false;
    let mut reasoning_effort: Option<String> = None;
    let mut reasoning_summary: Option<String> = None;
    let mut allow_tools = Vec::new();
    let mut read_dirs = Vec::new();
    let mut write_dirs = Vec::new();
    let mut approval: Option<String> = None;
    let mut max_retry_wait: Option<u64> = None;
    let mut trust_workspace_config = false;
    let mut worktree: Option<Option<String>> = None;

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
            "--plan-mode" => plan_mode = true,
            "--trust-workspace-config" => trust_workspace_config = true,
            "--approval" => {
                let raw = next_val(flag, inline, &mut iter)?;
                let mode = crate::engine::approval::ApprovalPolicyMode::parse_cli(&raw)?;
                approval = Some(mode.as_str().to_string());
            }
            "--max-retry-wait" => {
                let raw = next_val(flag, inline, &mut iter)?;
                max_retry_wait = Some(crate::engine::rate_limit::parse_max_retry_wait(&raw)?);
            }
            "--worktree" => {
                if let Some(v) = inline {
                    if v.trim().is_empty() {
                        return Err("--worktree requires a non-empty name when given =VALUE".into());
                    }
                    worktree = Some(Some(v.to_string()));
                } else {
                    worktree = Some(None);
                }
            }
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
        plan_mode,
        reasoning_effort,
        reasoning_summary,
        allow_tools,
        read_dirs,
        write_dirs,
        approval,
        max_retry_wait,
        trust_workspace_config,
        worktree,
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

/// Outcome of one run_command call, keyed so a retry of the same check can
/// resolve an earlier failure. The key hashes the workspace and command, so
/// the normal event stream never carries the command text in it.
fn command_completion(workspace: &Path, args: &Value, result: &Value) -> (String, &'static str) {
    let command = args.get("command").and_then(Value::as_str).unwrap_or("");
    let mut hasher = Sha256::new();
    hasher.update(workspace.to_string_lossy().as_bytes());
    hasher.update([0u8]);
    hasher.update(command.as_bytes());
    let id = format!("{:x}", hasher.finalize());
    let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
    let code = result.get("exit_code").and_then(Value::as_i64);
    let stderr = result
        .get("stderr")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let sandboxed = stderr.starts_with("bwrap:") || stderr.starts_with("sandbox-exec:");
    let status = match code {
        None => "blocked",
        Some(_) if !ok => "blocked",
        Some(code) if code != 0 && sandboxed => "blocked",
        Some(0) => "passed",
        Some(_) => "failed",
    };
    (id, status)
}

/// Command checks that failed or could not run and were not later rerun
/// successfully. A turn whose checks are red did not succeed, however it ended.
#[derive(Debug, Default)]
struct CommandChecks {
    unresolved: BTreeMap<String, &'static str>,
}

impl CommandChecks {
    fn record(&mut self, id: String, status: &'static str) {
        if status == "passed" {
            self.unresolved.remove(&id);
        } else {
            self.unresolved.insert(id, status);
        }
    }

    /// (failed, blocked)
    fn counts(&self) -> (usize, usize) {
        let blocked = self
            .unresolved
            .values()
            .filter(|status| **status == "blocked")
            .count();
        (self.unresolved.len() - blocked, blocked)
    }
}

/// The tool.completed event, with run_command classified as passed, failed or blocked.
fn tool_completed_event(
    workspace: &Path,
    checks: &mut CommandChecks,
    tool: &str,
    args: &Value,
    result: &Value,
) -> Value {
    let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let mut event = json!({
        "protocol": 1,
        "type": "tool.completed",
        "tool": tool,
        "arguments": args,
        "success": ok,
        "error": result.get("error").cloned().unwrap_or(Value::Null)
    });
    if tool == "run_command" {
        let (id, status) = command_completion(workspace, args, result);
        event["command_id"] = json!(id);
        event["command_status"] = json!(status);
        if let Some(code) = result.get("exit_code") {
            event["exit_code"] = code.clone();
        }
        if status != "passed" {
            event["success"] = json!(false);
        }
        if status == "blocked" && event["error"].is_null() {
            event["error"] = json!("Command could not run in the configured environment.");
        }
        checks.record(id, status);
    }
    event
}

/// The final turn.completed event for a turn whose agent loop returned.
fn completed_turn_event(checks: &CommandChecks) -> Value {
    let (failed, blocked) = checks.counts();
    if failed + blocked == 0 {
        return json!({
            "protocol": 1,
            "type": "turn.completed",
            "turn_id": "turn-1",
            "status": "ok",
            "success": true
        });
    }
    json!({
        "protocol": 1,
        "type": "turn.completed",
        "turn_id": "turn-1",
        "status": "failed",
        "success": false,
        "error": format!("Unresolved command checks: {failed} failed, {blocked} could not run."),
        "command_checks": { "failed": failed, "blocked": blocked }
    })
}

pub fn run_stream_with_writer<W: Write>(
    workspace: &Path,
    opts: &StreamOptions,
    out: &mut W,
) -> Result<i32, String> {
    let managed_wt = if let Some(ref wt_opt) = opts.worktree {
        Some(crate::engine::tools::ensure_managed_worktree(
            workspace,
            wt_opt.as_deref(),
        )?)
    } else {
        None
    };
    let workspace = managed_wt
        .as_ref()
        .map(|wt| wt.path.as_path())
        .unwrap_or(workspace);

    let eff_policy = crate::engine::approval::resolve_effective_approval_policy(
        opts.approval.as_deref(),
        opts.allow_write,
        &opts.allow_tools,
        false,
        workspace,
    )?;
    let (max_retry_wait_secs, max_retry_wait_source) =
        crate::engine::rate_limit::resolve_max_retry_wait(opts.max_retry_wait)?;
    // P1-3: Always emit effective approval policy & source as the first JSONL event.
    let mut policy_evt = eff_policy.to_jsonl_event();
    if let Some(obj) = policy_evt.as_object_mut() {
        obj.insert("max_retry_wait_secs".into(), json!(max_retry_wait_secs));
        obj.insert("max_retry_wait_source".into(), json!(max_retry_wait_source));
        obj.insert("plan_mode".into(), json!(opts.plan_mode));
    }
    emit_event(out, &policy_evt)?;

    // P1-1: Report any untrusted workspace hooks/MCP configs skipped in headless mode.
    if !opts.trust_workspace_config {
        for kind in [
            crate::engine::trust::WorkspaceConfigKind::Hooks,
            crate::engine::trust::WorkspaceConfigKind::Mcp,
        ] {
            let state = crate::engine::trust::check_workspace_config_trust(workspace, kind);
            if matches!(
                state,
                crate::engine::trust::TrustState::Untrusted { .. }
                    | crate::engine::trust::TrustState::Changed { .. }
            ) {
                let msg = format!(
                    "Skipped {} workspace {} in headless mode (pass --trust-workspace-config to enable)",
                    state.as_str(),
                    kind.label()
                );
                eprintln!("[aria trust-gate] {msg}");
                emit_event(
                    out,
                    &json!({
                        "protocol": 1,
                        "type": "trust.skipped",
                        "config": kind.label(),
                        "state": state.as_str(),
                        "message": msg,
                    }),
                )?;
            }
        }
    }

    let headless_approval_ctx = crate::engine::approval::ApprovalContext {
        policy: eff_policy.clone(),
        session_grants: crate::engine::approval::SessionGrants::new(),
        prompt: None,
    };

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

    let turn_started_at = std::time::Instant::now();
    let out_cell = std::cell::RefCell::new(out);
    let checks_cell = std::cell::RefCell::new(CommandChecks::default());
    let tool_calls_cell = std::cell::Cell::new(0usize);
    let progress_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let progress_sink_buf = std::sync::Arc::clone(&progress_events);
    let progress_sink = std::sync::Arc::new(move |ev: &super::mcp::McpProgressEvent| {
        let event = ev.to_protocol_event(Some("turn-1"));
        if let Ok(mut buf) = progress_sink_buf.lock() {
            buf.push(event);
        }
    });
    let flush_progress = |w: &mut W| {
        if let Ok(mut buf) = progress_events.lock() {
            for ev in buf.drain(..) {
                let _ = emit_event(w, &ev);
            }
        }
    };
    let log_tool = |tool: &str, args: &Value, result: &Value| {
        tool_calls_cell.set(tool_calls_cell.get() + 1);
        let event =
            tool_completed_event(workspace, &mut checks_cell.borrow_mut(), tool, args, result);
        if let Ok(mut w) = out_cell.try_borrow_mut() {
            flush_progress(*w);
            let _ = emit_event(*w, &event);
        }
    };

    cloud::apply_cli_reasoning_effort(opts.reasoning_effort.as_deref());
    cloud::apply_cli_reasoning_summary(opts.reasoning_summary.as_deref());

    let answer_res = super::mcp::with_progress_sink(progress_sink, || {
        crate::engine::rate_limit::with_max_retry_wait_scope(Some(max_retry_wait_secs), || {
            crate::engine::trust::with_trust_workspace_config(opts.trust_workspace_config, || {
                crate::engine::approval::with_approval_scope(headless_approval_ctx, || {
                    crate::engine::plan::with_plan_mode_write_lock(opts.plan_mode, || {
                        super::tools::with_scoped_instructions_dedup(|| {
                            agent::with_allowed_tools_scope(&opts.allow_tools, || {
                                if !opts.local {
                                    if let Some(cloud_provider) =
                                        cloud::CloudProvider::from_id(&provider_id)
                                    {
                                        let api_key =
                                            cloud_provider.resolve_api_key().ok_or_else(|| {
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
                            })
                        })
                    })
                })
            })
        })
    });

    let w = out_cell.into_inner();
    flush_progress(w);
    if let Some(ref wt) = managed_wt {
        emit_event(
            w,
            &json!({
                "protocol": 1,
                "type": "worktree.info",
                "name": wt.name,
                "path": wt.path.display().to_string(),
                "branch": wt.branch,
                "reused": wt.reused,
            }),
        )?;
        eprintln!("Worktree: {} (branch: {})", wt.path.display(), wt.branch);
    }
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
            let mut completed = completed_turn_event(&checks_cell.borrow());
            if let Some(obj) = completed.as_object_mut() {
                obj.insert(
                    "elapsed_ms".into(),
                    json!(turn_started_at.elapsed().as_millis() as u64),
                );
                obj.insert("tool_calls".into(), json!(tool_calls_cell.get()));
            }
            let succeeded = completed["success"] == true;
            emit_event(w, &completed)?;
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "session.closed"
                }),
            )?;
            Ok(if succeeded { 0 } else { 1 })
        }
        Err(err) => {
            if let Some(abort) = crate::engine::rate_limit::take_last_abort() {
                let handoff_input = json!({
                    "handoff_id": "rate-limit-checkpoint",
                    "platform": "aria-exec",
                    "goal": opts.prompt,
                    "decisions": [
                        format!(
                            "Aborted on HTTP {} from {} ({}) because Retry-After ({}s) exceeded --max-retry-wait ({}s)",
                            abort.status_code,
                            abort.provider,
                            abort.model,
                            abort.retry_after_secs,
                            abort.max_retry_wait_secs
                        )
                    ],
                    "next_steps": [
                        "Resume later with: aria handoff load",
                        r#"Or switch explicitly to local Ollama: aria exec --local --model <ollama-model> "<prompt>""#,
                        r#"Or switch explicitly to another model: aria exec --model <provider/model> "<prompt>""#
                    ],
                });
                let checkpoint_path =
                    crate::engine::compact::save_context_handoff(workspace, &handoff_input)
                        .ok()
                        .and_then(|v| {
                            v.get("latest_path")
                                .or_else(|| v.get("path"))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| {
                            workspace
                                .join(".aria")
                                .join("handoffs")
                                .join("latest.json")
                                .display()
                                .to_string()
                        });
                let message = abort.format_message(Some(&checkpoint_path));
                let fallback_options = vec![
                    "Resume later after inspecting saved state: aria handoff load".to_owned(),
                    r#"Switch explicitly to local Ollama: aria exec --local --model <ollama-model> "<prompt>""#.to_owned(),
                    r#"Switch explicitly to another model: aria exec --model <provider/model> "<prompt>""#.to_owned(),
                ];
                eprintln!("[aria rate-limit] {message}");
                emit_event(
                    w,
                    &json!({
                        "protocol": 1,
                        "type": "rate_limit.aborted",
                        "provider": abort.provider,
                        "model": abort.model,
                        "status_code": abort.status_code,
                        "retry_after_secs": abort.retry_after_secs,
                        "max_retry_wait_secs": abort.max_retry_wait_secs,
                        "checkpoint_path": checkpoint_path,
                        "fallback_options": fallback_options,
                        "message": message,
                    }),
                )?;
                emit_event(
                    w,
                    &json!({
                        "protocol": 1,
                        "type": "turn.completed",
                        "turn_id": "turn-1",
                        "status": "failed",
                        "success": false,
                        "reason": "rate_limit_exceeded",
                        "exit_code": crate::engine::rate_limit::RATE_LIMIT_EXIT_CODE,
                        "checkpoint_path": checkpoint_path,
                        "error": message,
                    }),
                )?;
                emit_event(
                    w,
                    &json!({
                        "protocol": 1,
                        "type": "session.closed"
                    }),
                )?;
                return Ok(crate::engine::rate_limit::RATE_LIMIT_EXIT_CODE);
            }
            emit_event(
                w,
                &json!({
                    "protocol": 1,
                    "type": "turn.completed",
                    "turn_id": "turn-1",
                    "status": "failed",
                    "elapsed_ms": turn_started_at.elapsed().as_millis() as u64,
                    "tool_calls": tool_calls_cell.get(),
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

    // A single TCP read may return only the headers (or a prefix of them).
    // Reply only after the full request, so closing the mock cannot discard unread bytes.
    fn read_mock_ollama_request(input: &mut impl std::io::BufRead) -> std::io::Result<Vec<u8>> {
        use std::io::{Error, ErrorKind};

        let mut line = String::new();
        if input.read_line(&mut line)? == 0 || !line.starts_with("POST ") {
            return Err(Error::new(ErrorKind::InvalidData, "expected an HTTP POST"));
        }
        let mut length = None;
        loop {
            line.clear();
            if input.read_line(&mut line)? == 0 {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "incomplete HTTP headers",
                ));
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("Content-Length") {
                    length = value.trim().parse::<usize>().ok();
                }
            }
        }
        let length = length
            .filter(|length| (1..=1024 * 1024).contains(length))
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "invalid HTTP request length"))?;
        let mut body = vec![0; length];
        input.read_exact(&mut body)?;
        Ok(body)
    }

    #[test]
    fn mock_ollama_reader_consumes_fragmented_headers_and_body() {
        use std::io::{BufReader, ErrorKind};
        let prefix = b"POST /api/chat HTTP/1.1\r\ncontent-length: 5\r\n\r\n";
        let request = [prefix.as_slice(), b"hello"].concat();
        let mut fragmented = BufReader::with_capacity(3, request.as_slice());
        assert_eq!(read_mock_ollama_request(&mut fragmented).unwrap(), b"hello");
        let mut truncated = &request[..request.len() - 1];
        assert_eq!(
            read_mock_ollama_request(&mut truncated).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn stream_mode_runs_end_to_end_against_mock_ollama_server() {
        use std::io::{BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let body = read_mock_ollama_request(&mut BufReader::new(&mut stream))
                .expect("mock Ollama must receive the full HTTP request");
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["model"], "qwen3:8b");
            let body = "{\"message\":{\"role\":\"assistant\",\"content\":\"Mock stream ok\"},\"done\":true}\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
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
        assert_eq!(events[0]["type"], "policy.effective");
        assert_eq!(events[0]["approval_policy"], "deny");
        assert_eq!(events[0]["source"], "default");
        assert_eq!(events[1]["type"], "session.ready");
        assert_eq!(events[2]["type"], "turn.started");
        assert!(events
            .iter()
            .any(|e| e["type"] == "assistant.delta" && e["delta"] == "Mock stream ok"));
        assert!(events
            .iter()
            .any(|e| e["type"] == "turn.completed" && e["status"] == "ok"));
        assert_eq!(events.last().unwrap()["type"], "session.closed");
    }

    #[test]
    fn command_completion_separates_passed_failed_and_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let args = json!({ "command": "python3 -m unittest" });
        for (name, result, want) in [
            (
                "passed",
                json!({"ok": true, "exit_code": 0, "stderr": ""}),
                "passed",
            ),
            (
                "test failed",
                json!({"ok": true, "exit_code": 1, "stderr": "AssertionError"}),
                "failed",
            ),
            (
                "sandbox blocked",
                json!({"ok": true, "exit_code": 1, "stderr": "bwrap: loopback: Operation not permitted"}),
                "blocked",
            ),
            (
                "denied before spawn",
                json!({"ok": false, "error": "Command execution denied: --allow-write is required for non-readonly commands"}),
                "blocked",
            ),
        ] {
            let (id, status) = command_completion(dir.path(), &args, &result);
            assert_eq!(status, want, "{name}");
            assert_eq!(id.len(), 64, "{name}");
            assert!(!id.contains("unittest"), "{name}");
        }
    }

    #[test]
    fn unresolved_command_checks_fail_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let a = json!({ "command": "cargo test" });
        let b = json!({ "command": "cargo check" });
        let passed = json!({"ok": true, "exit_code": 0, "stderr": ""});
        let failed = json!({"ok": true, "exit_code": 1, "stderr": "assertion failed"});
        let blocked = json!({"ok": false, "error": "Command blocked by native safety policy"});
        // (name, run_command calls, turn succeeds, failed, blocked)
        type Case<'a> = (&'a str, Vec<(&'a Value, &'a Value)>, bool, usize, usize);
        let cases: Vec<Case> = vec![
            ("passed", vec![(&a, &passed)], true, 0, 0),
            ("assertion failed", vec![(&a, &failed)], false, 1, 0),
            ("execution blocked", vec![(&a, &blocked)], false, 0, 1),
            (
                "same check reran successfully",
                vec![(&a, &failed), (&a, &passed)],
                true,
                0,
                0,
            ),
            (
                "different success does not conceal failure",
                vec![(&a, &failed), (&b, &passed)],
                false,
                1,
                0,
            ),
        ];
        for (name, calls, want_success, want_failed, want_blocked) in cases {
            let mut checks = CommandChecks::default();
            for (args, result) in calls {
                let event =
                    tool_completed_event(dir.path(), &mut checks, "run_command", args, result);
                let status = event["command_status"].as_str().unwrap();
                assert_eq!(event["success"] == true, status == "passed", "{name}");
                assert!(event.get("arguments").is_some(), "{name}");
            }
            let completed = completed_turn_event(&checks);
            assert_eq!(completed["success"] == true, want_success, "{name}");
            if want_success {
                assert_eq!(completed["status"], "ok", "{name}");
            } else {
                assert_eq!(completed["status"], "failed", "{name}");
                assert_eq!(completed["command_checks"]["failed"], want_failed, "{name}");
                assert_eq!(
                    completed["command_checks"]["blocked"], want_blocked,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn other_tools_do_not_affect_command_checks() {
        let dir = tempfile::tempdir().unwrap();
        let mut checks = CommandChecks::default();
        let event = tool_completed_event(
            dir.path(),
            &mut checks,
            "read_file",
            &json!({"path": "missing.txt"}),
            &json!({"ok": false, "error": "not found"}),
        );
        assert!(event.get("command_status").is_none());
        assert_eq!(completed_turn_event(&checks)["status"], "ok");
    }

    #[test]
    fn parses_reasoning_effort_flag_and_effort_alias() {
        for flag in ["--reasoning-effort", "--effort"] {
            let inline = parse_stream_args(vec![
                OsString::from("--format=jsonl"),
                OsString::from("--prompt=hi"),
                OsString::from(format!("{flag}=XHigh")),
            ])
            .unwrap();
            assert_eq!(inline.reasoning_effort.as_deref(), Some("xhigh"));
            let separate = parse_stream_args(vec![
                OsString::from("--format=jsonl"),
                OsString::from("--prompt=hi"),
                OsString::from(flag),
                OsString::from("max"),
            ])
            .unwrap();
            assert_eq!(separate.reasoning_effort.as_deref(), Some("max"));
        }
        let absent = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
        ])
        .unwrap();
        assert_eq!(absent.reasoning_effort, None);
        assert!(parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--reasoning-effort=ultra"),
        ])
        .is_err());
        assert!(parse_stream_args(vec![OsString::from("--effort")]).is_err());
    }

    #[test]
    fn parses_reasoning_summary_flag() {
        let inline = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--reasoning-summary=Detailed"),
        ])
        .unwrap();
        assert_eq!(inline.reasoning_summary.as_deref(), Some("detailed"));
        let separate = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--reasoning-summary"),
            OsString::from("off"),
        ])
        .unwrap();
        assert_eq!(separate.reasoning_summary.as_deref(), Some("none"));
        let absent = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
        ])
        .unwrap();
        assert_eq!(absent.reasoning_summary, None);
        assert!(parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--reasoning-summary=verbose")
        ])
        .is_err());
        assert!(parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--reasoning-summary")
        ])
        .is_err());
    }

    #[test]
    fn parses_approval_trust_and_worktree_flags() {
        let opts = parse_stream_args([
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--approval=allow-listed"),
            OsString::from("--trust-workspace-config"),
            OsString::from("--worktree=ci-fix"),
        ])
        .unwrap();
        assert_eq!(opts.approval.as_deref(), Some("allow-listed"));
        assert!(opts.trust_workspace_config);
        assert_eq!(opts.worktree, Some(Some("ci-fix".to_owned())));

        let opts_auto = parse_stream_args([
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--worktree"),
        ])
        .unwrap();
        assert_eq!(opts_auto.worktree, Some(None));

        assert!(parse_stream_args([
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hi"),
            OsString::from("--approval=auto"),
        ])
        .is_err());
    }

    #[test]
    fn parse_stream_args_supports_max_retry_wait_and_rejects_invalid_values() {
        let parsed = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--max-retry-wait=45"),
            OsString::from("--prompt=Check status"),
        ])
        .unwrap();
        assert_eq!(parsed.max_retry_wait, Some(45));

        assert!(parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--max-retry-wait=not-a-number"),
            OsString::from("--prompt=Check status"),
        ])
        .is_err());
    }

    #[test]
    fn parse_stream_args_supports_plan_mode_flag() {
        let default_opts = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=Check status"),
        ])
        .unwrap();
        assert!(!default_opts.plan_mode);

        let plan_opts = parse_stream_args(vec![
            OsString::from("--format=jsonl"),
            OsString::from("--plan-mode"),
            OsString::from("--prompt=Draft plan"),
        ])
        .unwrap();
        assert!(plan_opts.plan_mode);
    }
}
