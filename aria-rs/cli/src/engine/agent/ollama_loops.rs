//! Local Ollama native agent loops (extracted from `engine::agent` to mirror `cloud_loops`).

use super::{
    build_agent_messages, build_system_prompt_for_turn, cloud_loops, compact, is_home_workspace,
    mcp, parse_ollama_stream_line, ToolCall, ToolLoopGuard,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    time::Duration,
};

/// Run a bounded multi-round coding/inspection loop natively in Rust.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent(
    base_url: &str,
    model: &str,
    workspace: &Path,
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_native_agent_with_history(
        base_url,
        model,
        workspace,
        &[],
        prompt,
        allow_write,
        max_rounds,
        timeout,
        on_tool,
    )
}

/// Stream a single Ollama `/api/chat` agent turn, forwarding text deltas live as NDJSON chunks arrive.
#[cfg(test)]
pub(super) fn stream_ollama_agent_turn(
    agent: &ureq::Agent,
    url: &str,
    model: &str,
    messages: &[Value],
    schemas: &Value,
    on_delta: impl FnMut(&str),
) -> Result<(String, Vec<ToolCall>), String> {
    stream_ollama_agent_turn_cancelable(agent, url, model, messages, schemas, || false, on_delta)
}

fn stream_ollama_agent_turn_cancelable(
    agent: &ureq::Agent,
    url: &str,
    model: &str,
    messages: &[Value],
    schemas: &Value,
    should_cancel: impl Fn() -> bool,
    mut on_delta: impl FnMut(&str),
) -> Result<(String, Vec<ToolCall>), String> {
    if should_cancel() {
        return Err("cancelled".into());
    }
    let payload = json!({
        "model": model,
        "stream": true,
        "messages": messages,
        "tools": schemas,
    });
    let mut resp = agent
        .post(url)
        .content_type("application/json")
        .send(payload.to_string())
        .map_err(|e| format!("Ollama agent request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama agent returned HTTP {}", resp.status()));
    }
    let reader = BufReader::new(resp.body_mut().as_reader());
    let mut content = String::new();
    let mut calls = Vec::new();
    let mut saw_chunk = false;
    for line in reader.lines() {
        if should_cancel() {
            return Err("cancelled".into());
        }
        let line = line.map_err(|e| format!("Read stream failed: {e}"))?;
        if let Some((delta, chunk_calls, done)) = parse_ollama_stream_line(&line) {
            saw_chunk = true;
            if !delta.is_empty() {
                on_delta(&delta);
                content.push_str(&delta);
            }
            calls.extend(chunk_calls);
            if done {
                break;
            }
        }
    }
    if !saw_chunk {
        return Err("Empty response from Ollama agent".into());
    }
    Ok((content, calls))
}

/// Run a bounded multi-round coding/inspection loop natively in Rust with prior turn history.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_native_agent_with_history_streaming(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        |_, _| {},
        on_tool,
        |_| {},
    )
}

/// Run a bounded multi-round coding/inspection loop natively in Rust, streaming token deltas
/// and emitting `on_tool_start` immediately before each tool runs.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool_start: impl FnMut(&str, &Value),
    on_tool: impl FnMut(&str, &Value, &Value),
    on_delta: impl FnMut(&str),
) -> Result<String, String> {
    run_native_agent_with_history_streaming_cancelable(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        || false,
        on_tool_start,
        on_tool,
        on_delta,
    )
}

/// Cancelable variant of [`run_native_agent_with_history_streaming`].
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming_cancelable(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    on_tool_start: impl FnMut(&str, &Value),
    on_tool: impl FnMut(&str, &Value, &Value),
    on_delta: impl FnMut(&str),
) -> Result<String, String> {
    run_native_agent_with_history_streaming_steerable(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        false,
        max_rounds,
        timeout,
        should_cancel,
        Vec::new,
        on_tool_start,
        on_tool,
        on_delta,
    )
}

/// Cancelable and mid-turn steerable (`ctx.steer`-style) native agent loop.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming_steerable(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    local_model_only: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut drain_steer: impl FnMut() -> Vec<String>,
    mut on_tool_start: impl FnMut(&str, &Value),
    mut on_tool: impl FnMut(&str, &Value, &Value),
    mut on_delta: impl FnMut(&str),
) -> Result<String, String> {
    let local_origin;
    let base_url = if local_model_only {
        local_origin = super::super::ollama::loopback_origin(base_url)?;
        &local_origin
    } else {
        base_url
    };
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let mut guard = ToolLoopGuard::new(workspace);
    guard.local_model_only = local_model_only;
    let mut system_prompt = build_system_prompt_for_turn(workspace, prompt);
    if let Some(mcp_catalog) = guard.mcp_catalog_prompt_section() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&mcp_catalog);
    }
    let mut messages = build_agent_messages(system_prompt, history, prompt);
    let images = super::super::references::load_image_attachments(workspace, prompt);
    super::super::references::attach_images_ollama(&mut messages, &images);
    let is_home = is_home_workspace(workspace);
    let use_lite = super::super::turn_recovery::should_use_lite_tool_profile(model);
    let agent = super::super::ollama::http_agent(base_url, timeout);
    let mut text_tool_retries = 0usize;
    let mut prompt_echo_retries = 0usize;
    let mut executed_any_write_tool = false;
    let mut retry_state = cloud_loops::LoopRetryState::default();
    let mut repeat_guard = super::super::turn_recovery::RepeatCallGuard::new(2);
    let max_rounds_clamped = max_rounds.clamp(1, 16);
    let mut budget = super::super::turn_recovery::TurnBudget::new(
        max_rounds_clamped * 2,
        timeout.as_secs().max(15),
    );
    let loop_started = std::time::Instant::now();

    for _ in 0..max_rounds_clamped {
        if should_cancel() {
            return Err("cancelled".into());
        }
        if local_model_only {
            super::super::ollama::require_local_model_available(base_url, model, timeout)?;
        }
        let pre_steered = drain_steer();
        if !pre_steered.is_empty() {
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", pre_steered.join("\n"))
            }));
        }
        if let Some(report) = compact::compact_messages_with_anchor(
            workspace,
            &mut messages,
            24_000,
            8,
            &guard.loaded_skills,
        ) {
            guard.receipt.compacted = true;
            let restored = if report.restored_sections.is_empty() {
                String::new()
            } else {
                format!("; restored: {}", report.restored_sections.join(", "))
            };
            on_tool(
                "context_compact",
                &json!({}),
                &json!({
                    "ok": true,
                    "collapsed_messages": report.collapsed_messages,
                    "restored": report.restored_sections,
                    "summary": format!(
                        "Compacted {} older message(s){restored}",
                        report.collapsed_messages
                    ),
                }),
            );
        }
        let raw_schemas = guard.tool_schemas_for_mode(allow_write, is_home);
        let schemas = if use_lite {
            if let Some(arr) = raw_schemas.as_array() {
                let filtered: Vec<Value> = arr
                    .iter()
                    .filter(|item| {
                        item.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .or_else(|| item.get("name").and_then(Value::as_str))
                            .is_some_and(|n| {
                                super::super::turn_recovery::LITE_CORE_TOOLS.contains(&n)
                                    || n == mcp::DESCRIBE_MCP_TOOLS_NAME
                                    || n.starts_with("mcp__")
                            })
                    })
                    .cloned()
                    .collect();
                if filtered.is_empty() {
                    raw_schemas
                } else {
                    Value::Array(filtered)
                }
            } else {
                raw_schemas
            }
        } else {
            raw_schemas
        };
        let (content, calls) = stream_ollama_agent_turn_cancelable(
            &agent,
            &url,
            model,
            &messages,
            &schemas,
            &should_cancel,
            &mut on_delta,
        )?;
        let post_steered = drain_steer();
        if !post_steered.is_empty() && calls.is_empty() {
            if !content.is_empty() {
                messages.push(json!({ "role": "assistant", "content": content }));
            }
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", post_steered.join("\n"))
            }));
            continue;
        }
        if calls.is_empty() {
            let fake_tool_or_claim = allow_write
                && !executed_any_write_tool
                && (super::super::turn_recovery::looks_like_fenced_tool_call(&content)
                    || super::super::turn_recovery::looks_like_unverified_edit_claim(&content));
            if (super::super::turn_recovery::looks_like_text_tool_calls(&content)
                || fake_tool_or_claim)
                && text_tool_retries < super::super::turn_recovery::MAX_TEXT_TOOL_CALL_RETRIES
            {
                text_tool_retries += 1;
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({
                    "role": "user",
                    "content": super::super::turn_recovery::TEXT_TOOL_CALL_DIRECTIVE
                }));
                continue;
            }
            if super::super::turn_recovery::looks_like_prompt_echo(&content)
                && prompt_echo_retries < super::super::turn_recovery::MAX_PROMPT_ECHO_RETRIES
            {
                prompt_echo_retries += 1;
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({
                    "role": "user",
                    "content": super::super::turn_recovery::PROMPT_ECHO_DIRECTIVE
                }));
                continue;
            }
            if let Some(nudge) = retry_state.final_answer_nudge(&content) {
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({ "role": "user", "content": nudge }));
                continue;
            }
            if let Some(nudge) = guard.verify_nudge(workspace) {
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({ "role": "user", "content": nudge }));
                continue;
            }
            return Ok(guard.finalize_turn(workspace, content));
        }

        if should_cancel() {
            return Err("cancelled".into());
        }
        if calls
            .iter()
            .any(|c| repeat_guard.record(&c.name, &c.arguments.to_string()))
        {
            messages.push(json!({
                "role": "user",
                "content": super::super::turn_recovery::REPEATED_TOOL_CALL_DIRECTIVE
            }));
            continue;
        }
        if let super::super::turn_recovery::BudgetStatus::Exhausted(reason) =
            budget.tick_step(loop_started.elapsed().as_secs())
        {
            return Ok(guard.finalize_turn(
                workspace,
                format!("Stopped early because {reason}. Please review the progress so far and continue if needed."),
            ));
        }
        messages.push(json!({
            "role": "assistant",
            "content": content,
            "tool_calls": calls.iter().map(|c| json!({
                "function": { "name": c.name, "arguments": c.arguments }
            })).collect::<Vec<_>>()
        }));
        retry_state.mark_tool_call();
        if calls.iter().any(|c| {
            !matches!(
                c.name.as_str(),
                "read_file"
                    | "search_code"
                    | "list_files"
                    | "repo_map"
                    | "find_files"
                    | "glob"
                    | "git_status"
                    | "git_diff"
            )
        }) {
            executed_any_write_tool = true;
        }
        let results = guard.execute_batch_cancelable(
            workspace,
            &calls,
            allow_write,
            &should_cancel,
            &mut on_tool_start,
            &mut on_tool,
        )?;
        for (call, content_str) in calls.iter().zip(results.iter()) {
            retry_state.record_tool_result(&call.name, content_str);
            messages.push(json!({
                "role": "tool",
                "content": content_str,
            }));
        }
        if let Some(card) = retry_state.take_handoff_card() {
            return Ok(guard.finalize_turn(workspace, card));
        }
        if !post_steered.is_empty() {
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", post_steered.join("\n"))
            }));
        }
    }
    Err("Native agent exceeded max_rounds without final answer".into())
}
