use super::*;

#[cfg(test)]
std::thread_local! {
    static TEST_STEP_BUDGET_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn resolve_step_budget(max_rounds_clamped: usize) -> usize {
    #[cfg(test)]
    if let Some(override_steps) = TEST_STEP_BUDGET_OVERRIDE.with(|c| c.get()) {
        return override_steps;
    }
    max_rounds_clamped * 2
}

#[cfg(test)]
#[allow(dead_code)]
pub(super) fn with_step_budget_override<R>(max_steps: usize, f: impl FnOnce() -> R) -> R {
    let prev = TEST_STEP_BUDGET_OVERRIDE.with(|c| c.replace(Some(max_steps)));
    let out = f();
    TEST_STEP_BUDGET_OVERRIDE.with(|c| c.set(prev));
    out
}

#[allow(dead_code)]
fn cloud_io_error(cancelled: bool, context: &str, error: impl std::fmt::Display) -> String {
    if cancelled {
        aria_core::execution::Cancelled.into()
    } else {
        format!("{context}: {error}")
    }
}

/// Thinking blocks (`thinking` / `redacted_thinking`) from an Anthropic
/// Messages response, in their original order.
fn anthropic_thinking_blocks(raw: &str) -> Vec<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|val| val.get("content").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        })
        .collect()
}

/// The model's response parts from a Gemini response when any part carries
/// a `thoughtSignature` or is a thought summary; `None` otherwise.
fn gemini_signed_model_parts(raw: &str) -> Option<Vec<Value>> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    let parts = val
        .get("candidates")?
        .get(0)?
        .get("content")?
        .get("parts")?
        .as_array()?;
    let signed = parts.iter().any(|part| {
        part.get("thoughtSignature").is_some()
            || part.get("thought").and_then(Value::as_bool) == Some(true)
    });
    signed.then(|| parts.clone())
}

/// Compact older Gemini `contents` entries when estimated token usage exceeds
/// `max_tokens`, always cutting at a plain `user` text turn so `functionCall` /
/// Shared per-turn retry state across Ollama, OpenAI, Anthropic, and Gemini agent loops.
#[derive(Default)]
pub(super) struct LoopRetryState {
    saw_tool_call: bool,
    empty_answer_retries: usize,
    asset_warning_retries: usize,
    plan_only_retries: usize,
    pending_asset_warning: Option<String>,
    failure_guard: super::super::auto_verify::FailureStreakGuard,
    modified_files: Vec<String>,
    pending_handoff_card: Option<String>,
}

fn looks_like_unexecuted_plan(content: &str) -> bool {
    let lower = content.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 800 {
        return false;
    }
    [
        "let's start by",
        "i will first",
        "first, i will",
        "i'll start by",
        "let me start by",
        "我会先",
        "我将先",
        "首先我会",
        "首先我将",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

/// Unwrap `execute_tool`'s `{"ok": ..., "data": {...}}` envelope while remaining
/// compatible with bare payload objects.
pub(super) fn tool_payload(parsed: &Value) -> &Value {
    parsed.get("data").unwrap_or(parsed)
}

impl LoopRetryState {
    pub(super) fn mark_tool_call(&mut self) {
        self.saw_tool_call = true;
    }

    pub(super) fn record_tool_result(&mut self, tool_name: &str, result_json: &str) {
        update_pending_asset_warning(&mut self.pending_asset_warning, tool_name, result_json);
        let Ok(parsed) = serde_json::from_str::<Value>(result_json) else {
            return;
        };
        let payload = tool_payload(&parsed);
        if matches!(tool_name, "write_file" | "edit_file" | "multi_edit") {
            if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
                if let Some(path) = payload.get("path").and_then(Value::as_str) {
                    let trimmed = path.trim();
                    if !trimmed.is_empty() && !self.modified_files.iter().any(|p| p == trimmed) {
                        self.modified_files.push(trimmed.to_owned());
                    }
                }
            }
            return;
        }
        if tool_name != "run_command" {
            return;
        }
        let Some(exit_code) = payload.get("exit_code").and_then(Value::as_i64) else {
            return;
        };
        if exit_code == 0 {
            self.failure_guard.reset();
            self.pending_handoff_card = None;
            return;
        }
        let diags: Vec<super::super::auto_verify::FailureDiagnostic> = payload
            .get("diagnostics")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let message = item.get("message").and_then(Value::as_str)?.trim();
                        if message.is_empty() {
                            return None;
                        }
                        Some(super::super::auto_verify::FailureDiagnostic {
                            file: item.get("file").and_then(Value::as_str).map(str::to_owned),
                            line: item.get("line").and_then(Value::as_u64).map(|n| n as usize),
                            code: item.get("code").and_then(Value::as_str).map(str::to_owned),
                            message: message.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let signature = if let Some(first) = diags.first() {
            let loc = match (&first.file, first.line) {
                (Some(f), Some(l)) => format!("{f}:{l}"),
                (Some(f), None) => f.clone(),
                _ => "cmd".to_owned(),
            };
            let code = first
                .code
                .as_deref()
                .map(|c| format!("[{c}]"))
                .unwrap_or_default();
            format!("{loc}{code}:{}", first.message)
        } else {
            payload
                .get("stderr")
                .and_then(Value::as_str)
                .and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty()))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("exit_code:{exit_code}"))
        };
        if self.failure_guard.record_failure(&signature) {
            let mod_refs: Vec<&str> = self.modified_files.iter().map(String::as_str).collect();
            let mut card =
                super::super::auto_verify::format_handoff_card(&signature, &mod_refs, &diags);
            let action = super::super::routing::recommend_escalation(
                self.failure_guard.streak(),
                self.modified_files.len(),
                true,
            );
            if let Some(hint) = action.hint() {
                card.push_str(&format!("\n{hint}"));
            }
            self.pending_handoff_card = Some(card);
        }
    }

    pub(super) fn take_handoff_card(&mut self) -> Option<String> {
        self.pending_handoff_card.take()
    }

    pub(super) fn final_answer_nudge(&mut self, content: &str) -> Option<String> {
        if let Some(warning) = self.pending_asset_warning.take() {
            if self.asset_warning_retries < 1 {
                self.asset_warning_retries += 1;
                return Some(format!(
                    "Tool validation reported unresolved file warning(s):\n{warning}\nPlease fix the file before finishing."
                ));
            }
        }
        if !self.saw_tool_call && self.plan_only_retries < 1 && looks_like_unexecuted_plan(content)
        {
            self.plan_only_retries += 1;
            return Some(
                "You described a plan without calling any tools. Please execute the next step now using the appropriate tool(s)."
                    .to_owned(),
            );
        }
        if content.trim().is_empty() && self.saw_tool_call && self.empty_answer_retries < 1 {
            self.empty_answer_retries += 1;
            return Some(
                "You executed tool(s) but returned an empty response. Complete any remaining requested steps or provide a concise summary of what was created and verified."
                    .to_owned(),
            );
        }
        None
    }
}

/// Tracks the latest unresolved 3D/HTML/JSON/Python validation warning emitted by file-writing tools.
/// Clears the pending warning when a subsequent write/edit succeeds with no warnings.
pub(super) fn update_pending_asset_warning(
    pending: &mut Option<String>,
    tool_name: &str,
    result_json: &str,
) {
    if !matches!(tool_name, "write_file" | "edit_file" | "multi_edit") {
        return;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(result_json) else {
        return;
    };
    let payload = tool_payload(&parsed);
    let mut found = Vec::new();
    if let Some(arr) = payload.get("warnings").and_then(Value::as_array) {
        for item in arr.iter().filter_map(Value::as_str) {
            found.push(item.to_owned());
        }
    } else {
        if let Some(w) = payload.get("mesh_warning").and_then(Value::as_str) {
            found.push(w.to_owned());
        }
        if let Some(w) = payload.get("json_warning").and_then(Value::as_str) {
            found.push(w.to_owned());
        }
        if let Some(w) = payload.get("syntax_warning").and_then(Value::as_str) {
            found.push(w.to_owned());
        }
        if let Some(arr) = payload.get("html_warnings").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str) {
                found.push(item.to_owned());
            }
        }
    }
    if !found.is_empty() {
        *pending = Some(found.join("\n- "));
    } else if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
        *pending = None;
    }
}

/// `functionResponse` pairs are never orphaned.
fn compact_gemini_contents_if_needed(
    contents: &mut Vec<Value>,
    max_tokens: usize,
    keep_recent: usize,
) -> bool {
    let est_tokens: usize = contents.iter().map(|m| m.to_string().len() / 4).sum();
    if est_tokens <= max_tokens || contents.len() <= keep_recent {
        return false;
    }
    let min_keep_start = contents.len().saturating_sub(keep_recent);
    let mut cut = min_keep_start;
    while cut < contents.len() {
        let entry = &contents[cut];
        let is_user = entry["role"].as_str() == Some("user");
        let is_fn_response = entry["parts"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p.get("functionResponse").is_some()));
        if is_user && !is_fn_response {
            break;
        }
        cut += 1;
    }
    if cut == 0 || cut >= contents.len() {
        return false;
    }
    let dropped: Vec<Value> = contents.drain(0..cut).collect();
    let mut notes = Vec::new();
    for entry in &dropped {
        let role = entry["role"].as_str().unwrap_or("user");
        if let Some(parts) = entry["parts"].as_array() {
            for p in parts {
                if let Some(text) = p["text"].as_str() {
                    let first = text.lines().next().unwrap_or("").trim();
                    if !first.is_empty() {
                        let clipped: String = first.chars().take(80).collect();
                        notes.push(format!("- {role}: {clipped}"));
                    }
                }
            }
        }
    }
    let summary = format!(
        "[Earlier conversation compacted: {} turn(s) summarized]\n{}",
        dropped.len(),
        notes
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    contents.insert(0, json!({ "role": "user", "parts": [{ "text": summary }] }));
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_messages_agent_with_history(
    endpoint_url: &str,
    api_key: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: &impl Fn() -> bool,
    on_tool_start: &mut impl FnMut(&str, &Value),
    on_tool: &mut impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    let model_id = model.split('/').next_back().unwrap_or(model);
    let mut guard = ToolLoopGuard::new(workspace);
    let mut system_prompt = build_system_prompt_for_turn(workspace, prompt);
    if let Some(mcp_catalog) = guard.mcp_catalog_prompt_section() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&mcp_catalog);
    }
    let mut messages: Vec<Value> = history
        .iter()
        .filter(|(r, c)| (r == "user" || r == "assistant") && !c.trim().is_empty())
        .map(|(r, c)| json!({ "role": r, "content": c }))
        .collect();
    messages.push(json!({ "role": "user", "content": prompt }));
    let images = super::super::references::load_image_attachments(workspace, prompt);
    super::super::references::attach_images_anthropic(&mut messages, &images);

    let mut text_tool_retries = 0usize;
    let mut prompt_echo_retries = 0usize;
    let mut retry_state = LoopRetryState::default();
    let mut repeat_guard = super::super::turn_recovery::RepeatCallGuard::new(2);
    let max_rounds_clamped = max_rounds.clamp(1, 16);
    let mut budget = super::super::turn_recovery::TurnBudget::new(
        resolve_step_budget(max_rounds_clamped),
        timeout.as_secs().max(15),
    );
    let loop_started = std::time::Instant::now();

    for _ in 0..max_rounds_clamped {
        aria_core::execution::ensure_running(should_cancel())?;
        if let Some(report) = super::super::compact::compact_messages_with_anchor(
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
        let schemas = messages_tool_schemas(&guard.all_tool_schemas());
        let mut payload = json!({
            "model": model_id,
            "max_tokens": 4096,
            "system": system_prompt,
            "messages": messages,
            "tools": schemas,
        });
        super::super::cloud::apply_reasoning_controls(CloudProvider::Anthropic, &mut payload);
        let raw = super::super::rate_limit::post_json_with_rate_limit_guard(
            "Anthropic",
            model_id,
            endpoint_url,
            &[("x-api-key", api_key), ("anthropic-version", "2023-06-01")],
            &payload.to_string(),
            timeout,
            &should_cancel,
        )?;
        let (content, calls) = parse_messages_turn(&raw)?;
        if calls.is_empty() {
            if super::super::turn_recovery::looks_like_text_tool_calls(&content)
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
            aria_core::execution::ensure_running(should_cancel())?;
            return Ok(guard.finalize_turn(workspace, content));
        }

        if calls
            .iter()
            .any(|(_, c)| repeat_guard.record(&c.name, &c.arguments.to_string()))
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

        // Extended thinking requires the assistant's thinking blocks to be
        // passed back unchanged ahead of the tool_use blocks.
        let mut assistant_blocks = anthropic_thinking_blocks(&raw);
        if !content.is_empty() {
            assistant_blocks.push(json!({ "type": "text", "text": content }));
        }
        for (id, c) in &calls {
            assistant_blocks.push(json!({
                "type": "tool_use",
                "id": id,
                "name": c.name,
                "input": c.arguments,
            }));
        }
        messages.push(json!({ "role": "assistant", "content": assistant_blocks }));
        retry_state.mark_tool_call();

        let planned: Vec<_> = calls.iter().map(|(_, call)| call.clone()).collect();
        let results = guard.execute_serial_batch_cancelable(
            workspace,
            &planned,
            allow_write,
            should_cancel,
            &mut *on_tool_start,
            &mut *on_tool,
        )?;
        let tool_results: Vec<_> = calls
            .into_iter()
            .zip(results)
            .map(|((id, call), content)| {
                retry_state.record_tool_result(&call.name, &content);
                json!({
                    "type":"tool_result","tool_use_id":id,"content":content
                })
            })
            .collect();
        aria_core::execution::ensure_running(should_cancel())?;
        if let Some(card) = retry_state.take_handoff_card() {
            return Ok(guard.finalize_turn(workspace, card));
        }
        messages.push(json!({ "role": "user", "content": tool_results }));
    }
    aria_core::execution::ensure_running(should_cancel())?;
    Err("Native cloud agent exceeded max_rounds without final answer".into())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_gemini_agent_with_history(
    endpoint_url: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: &impl Fn() -> bool,
    on_tool_start: &mut impl FnMut(&str, &Value),
    on_tool: &mut impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    let mut guard = ToolLoopGuard::new(workspace);
    let mut system_prompt = build_system_prompt_for_turn(workspace, prompt);
    if let Some(mcp_catalog) = guard.mcp_catalog_prompt_section() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&mcp_catalog);
    }
    let mut contents: Vec<Value> = history
        .iter()
        .filter(|(r, c)| (r == "user" || r == "assistant") && !c.trim().is_empty())
        .map(|(r, c)| {
            let role = if r == "assistant" { "model" } else { "user" };
            json!({ "role": role, "parts": [{ "text": c }] })
        })
        .collect();
    contents.push(json!({ "role": "user", "parts": [{ "text": prompt }] }));
    let images = super::super::references::load_image_attachments(workspace, prompt);
    super::super::references::attach_images_gemini(&mut contents, &images);

    let mut text_tool_retries = 0usize;
    let mut prompt_echo_retries = 0usize;
    let mut retry_state = LoopRetryState::default();
    let mut repeat_guard = super::super::turn_recovery::RepeatCallGuard::new(2);
    let max_rounds_clamped = max_rounds.clamp(1, 16);
    let mut budget = super::super::turn_recovery::TurnBudget::new(
        resolve_step_budget(max_rounds_clamped),
        timeout.as_secs().max(15),
    );
    let loop_started = std::time::Instant::now();

    for _ in 0..max_rounds_clamped {
        aria_core::execution::ensure_running(should_cancel())?;
        if compact_gemini_contents_if_needed(&mut contents, 24_000, 8) {
            on_tool(
                "context_compact",
                &json!({}),
                &json!({"ok": true, "summary": "Compacted older conversation context"}),
            );
        }
        let tools_decl = gemini_tool_schemas(&guard.all_tool_schemas());
        let mut payload = json!({
            "systemInstruction": { "parts": [{ "text": system_prompt }] },
            "contents": contents,
            "tools": tools_decl,
        });
        super::super::cloud::apply_reasoning_controls(CloudProvider::Gemini, &mut payload);
        let raw = super::super::rate_limit::post_json_with_rate_limit_guard(
            "Gemini",
            "gemini",
            endpoint_url,
            &[],
            &payload.to_string(),
            timeout,
            &should_cancel,
        )?;
        let (content, calls) = parse_gemini_turn(&raw)?;
        if calls.is_empty() {
            if super::super::turn_recovery::looks_like_text_tool_calls(&content)
                && text_tool_retries < super::super::turn_recovery::MAX_TEXT_TOOL_CALL_RETRIES
            {
                text_tool_retries += 1;
                if !content.is_empty() {
                    contents.push(json!({ "role": "model", "parts": [{ "text": content }] }));
                }
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": super::super::turn_recovery::TEXT_TOOL_CALL_DIRECTIVE }]
                }));
                continue;
            }
            if super::super::turn_recovery::looks_like_prompt_echo(&content)
                && prompt_echo_retries < super::super::turn_recovery::MAX_PROMPT_ECHO_RETRIES
            {
                prompt_echo_retries += 1;
                if !content.is_empty() {
                    contents.push(json!({ "role": "model", "parts": [{ "text": content }] }));
                }
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": super::super::turn_recovery::PROMPT_ECHO_DIRECTIVE }]
                }));
                continue;
            }
            if let Some(nudge) = retry_state.final_answer_nudge(&content) {
                if !content.is_empty() {
                    contents.push(json!({ "role": "model", "parts": [{ "text": content }] }));
                }
                contents.push(json!({ "role": "user", "parts": [{ "text": nudge }] }));
                continue;
            }
            if let Some(nudge) = guard.verify_nudge(workspace) {
                if !content.is_empty() {
                    contents.push(json!({ "role": "model", "parts": [{ "text": content }] }));
                }
                contents.push(json!({ "role": "user", "parts": [{ "text": nudge }] }));
                continue;
            }
            aria_core::execution::ensure_running(should_cancel())?;
            return Ok(guard.finalize_turn(workspace, content));
        }

        if calls
            .iter()
            .any(|c| repeat_guard.record(&c.name, &c.arguments.to_string()))
        {
            contents.push(json!({
                "role": "user",
                "parts": [{ "text": super::super::turn_recovery::REPEATED_TOOL_CALL_DIRECTIVE }]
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

        // Keep the model's parts verbatim when they carry thought
        // signatures or thought summaries, which must be returned as-is.
        let mut model_parts = gemini_signed_model_parts(&raw).unwrap_or_default();
        if model_parts.is_empty() {
            if !content.is_empty() {
                model_parts.push(json!({ "text": content }));
            }
            for c in &calls {
                model_parts.push(json!({
                    "functionCall": { "name": c.name, "args": c.arguments }
                }));
            }
        }
        contents.push(json!({ "role": "model", "parts": model_parts }));
        retry_state.mark_tool_call();

        let results = guard.execute_batch_cancelable(
            workspace,
            &calls,
            allow_write,
            should_cancel,
            &mut *on_tool_start,
            &mut *on_tool,
        )?;
        let mut response_parts = Vec::new();
        for (call, content_str) in calls.into_iter().zip(results) {
            retry_state.record_tool_result(&call.name, &content_str);
            response_parts.push(json!({
                "functionResponse": {
                    "name": call.name,
                    "response": { "result": content_str }
                }
            }));
        }
        if let Some(card) = retry_state.take_handoff_card() {
            return Ok(guard.finalize_turn(workspace, card));
        }
        contents.push(json!({ "role": "user", "parts": response_parts }));
    }
    aria_core::execution::ensure_running(should_cancel())?;
    Err("Native cloud agent exceeded max_rounds without final answer".into())
}

/// Run a bounded multi-round coding/inspection loop against an OpenAI-compatible cloud endpoint.
#[allow(clippy::too_many_arguments)]
pub fn run_cloud_agent(
    provider: CloudProvider,
    api_key: &str,
    model: &str,
    workspace: &Path,
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_cloud_agent_with_history(
        provider,
        api_key,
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

/// Run a bounded multi-round coding/inspection loop against an OpenAI-compatible cloud endpoint with prior turn history.
#[allow(clippy::too_many_arguments)]
pub fn run_cloud_agent_with_history(
    provider: CloudProvider,
    api_key: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_cloud_agent_with_history_cancelable(
        provider,
        api_key,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        || false,
        |_, _| {},
        on_tool,
    )
}

/// Cooperative cancellation at provider-response and tool-dispatch boundaries.
/// Also honors `ARIA_FALLBACK_PROVIDER` / `ARIA_FALLBACK_MODEL` for automatic
/// resilient failover on transient 429/5xx/timeout errors.
#[allow(clippy::too_many_arguments)]
pub fn run_cloud_agent_with_history_cancelable(
    provider: CloudProvider,
    api_key: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut on_tool_start: impl FnMut(&str, &Value),
    mut on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    let endpoint = provider.agent_endpoint(model, api_key);
    let primary_res = run_cloud_agent_at_endpoint(
        provider,
        &endpoint,
        api_key,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        &should_cancel,
        &mut on_tool_start,
        &mut on_tool,
    );
    let Ok(fb_provider_raw) = std::env::var("ARIA_FALLBACK_PROVIDER") else {
        return primary_res;
    };
    let Some(fb_provider) = CloudProvider::from_id(&fb_provider_raw) else {
        return primary_res;
    };
    let Some(fb_key) = fb_provider.resolve_api_key() else {
        return primary_res;
    };
    let fb_model = std::env::var("ARIA_FALLBACK_MODEL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            provider_presets::resolve_preset_provider(&json!({}), &fb_provider_raw)
                .map(|p| p.model)
                .filter(|m| !m.is_empty())
        })
        .unwrap_or_else(|| fb_provider.default_model().to_string());

    let failover = provider_resilient::ResilientFailover::new(
        provider.display_name(),
        Some(format!("{}:{}", fb_provider.display_name(), fb_model)),
    );
    let mut primary_opt = Some(primary_res);
    failover.execute(
        should_cancel(),
        || {
            primary_opt
                .take()
                .unwrap_or_else(|| Err("unavailable".into()))
        },
        |_| {
            let fb_endpoint = fb_provider.agent_endpoint(&fb_model, &fb_key);
            run_cloud_agent_at_endpoint(
                fb_provider,
                &fb_endpoint,
                &fb_key,
                &fb_model,
                workspace,
                history,
                prompt,
                allow_write,
                max_rounds,
                timeout,
                &should_cancel,
                &mut on_tool_start,
                &mut on_tool,
            )
        },
    )
}

/// Run a tool-calling agent turn against an explicit custom endpoint URL
/// (used by user-defined `model_providers` such as vLLM, third-party gateways, or Aria staging).
#[allow(clippy::too_many_arguments)]
pub fn run_cloud_agent_at_custom_endpoint(
    provider: CloudProvider,
    endpoint_url: &str,
    api_key: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut on_tool_start: impl FnMut(&str, &Value),
    mut on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_cloud_agent_at_endpoint(
        provider,
        endpoint_url,
        api_key,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        &should_cancel,
        &mut on_tool_start,
        &mut on_tool,
    )
}

/// Loads `<workspace>/.aria/config.json` (if present) and resolves any
/// `<role>_provider` / `<role>_model` override via [`role_router::RoleRouter`].
pub fn resolve_role_target(
    base_provider: &str,
    base_model: &str,
    workspace: &Path,
    role: role_router::AgentRole,
) -> role_router::RoleTarget {
    let cfg_path = workspace.join(".aria").join("config.json");
    let cfg = std::fs::read_to_string(cfg_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| json!({}));
    let mut router = role_router::RoleRouter::new(base_provider, base_model, &cfg);
    router.target_for_role(role)
}

// Endpoint injection is private and used by real loopback transport tests.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_cloud_agent_at_endpoint(
    provider: CloudProvider,
    endpoint_url: &str,
    api_key: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: &impl Fn() -> bool,
    on_tool_start: &mut impl FnMut(&str, &Value),
    on_tool: &mut impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    aria_core::execution::ensure_running(should_cancel())?;
    if matches!(provider, CloudProvider::Anthropic) {
        return run_messages_agent_with_history(
            endpoint_url,
            api_key,
            model,
            workspace,
            history,
            prompt,
            allow_write,
            max_rounds,
            timeout,
            should_cancel,
            on_tool_start,
            on_tool,
        );
    }
    if matches!(provider, CloudProvider::Gemini) {
        return run_gemini_agent_with_history(
            endpoint_url,
            workspace,
            history,
            prompt,
            allow_write,
            max_rounds,
            timeout,
            should_cancel,
            on_tool_start,
            on_tool,
        );
    }
    let model_id = provider.wire_model_id(model);
    let mut guard = ToolLoopGuard::new(workspace);
    let mut system_prompt = build_system_prompt_for_turn(workspace, prompt);
    if let Some(mcp_catalog) = guard.mcp_catalog_prompt_section() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&mcp_catalog);
    }
    let mut messages = build_agent_messages(system_prompt, history, prompt);
    let images = super::super::references::load_image_attachments(workspace, prompt);
    super::super::references::attach_images_openai(&mut messages, &images);
    let is_home = is_home_workspace(workspace);

    let mut text_tool_retries = 0usize;
    let mut prompt_echo_retries = 0usize;
    let mut retry_state = LoopRetryState::default();
    let mut repeat_guard = super::super::turn_recovery::RepeatCallGuard::new(2);
    let max_rounds_clamped = max_rounds.clamp(1, 16);
    let mut budget = super::super::turn_recovery::TurnBudget::new(
        resolve_step_budget(max_rounds_clamped),
        timeout.as_secs().max(15),
    );
    let loop_started = std::time::Instant::now();

    for _ in 0..max_rounds_clamped {
        aria_core::execution::ensure_running(should_cancel())?;
        if let Some(report) = super::super::compact::compact_messages_with_anchor(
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
        let schemas = guard.tool_schemas_for_mode(allow_write, is_home);
        let mut payload = json!({
            "model": model_id,
            "messages": messages,
            "tools": schemas,
        });
        super::super::cloud::apply_reasoning_controls(provider, &mut payload);
        let auth_header = format!("Bearer {api_key}");
        let raw = super::super::rate_limit::post_json_with_rate_limit_guard(
            provider.display_name(),
            model_id,
            endpoint_url,
            &[("Authorization", auth_header.as_str())],
            &payload.to_string(),
            timeout,
            &should_cancel,
        )?;
        let (content, calls) = parse_openai_turn(&raw)?;
        if calls.is_empty() {
            if super::super::turn_recovery::looks_like_text_tool_calls(&content)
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
            aria_core::execution::ensure_running(should_cancel())?;
            return Ok(guard.finalize_turn(workspace, content));
        }

        if calls
            .iter()
            .any(|(_, c)| repeat_guard.record(&c.name, &c.arguments.to_string()))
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
            "tool_calls": calls.iter().map(|(id, c)| json!({
                "id": id,
                "type": "function",
                "function": { "name": c.name, "arguments": c.arguments.to_string() }
            })).collect::<Vec<_>>()
        }));
        let planned: Vec<_> = calls.iter().map(|(_, call)| call.clone()).collect();
        retry_state.mark_tool_call();
        let results = guard.execute_serial_batch_cancelable(
            workspace,
            &planned,
            allow_write,
            should_cancel,
            &mut *on_tool_start,
            &mut *on_tool,
        )?;
        for ((id, call), content) in calls.into_iter().zip(results) {
            retry_state.record_tool_result(&call.name, &content);
            messages.push(json!({"role":"tool","tool_call_id":id,"content":content}));
        }
        if let Some(card) = retry_state.take_handoff_card() {
            return Ok(guard.finalize_turn(workspace, card));
        }
    }
    aria_core::execution::ensure_running(should_cancel())?;
    Err("Cloud agent exceeded max_rounds without final answer".into())
}

#[cfg(test)]
mod gemini_compact_tests {
    use super::*;

    #[test]
    fn compacts_long_gemini_history_without_splitting_function_pairs() {
        let big = "a".repeat(2000);
        let mut contents = vec![
            json!({"role": "user", "parts": [{"text": format!("old question {big}")}]}),
            json!({"role": "model", "parts": [{"text": format!("old answer {big}")}]}),
            json!({"role": "model", "parts": [{"functionCall": {"name": "read_file", "args": {"path": "a.rs"}}}]}),
            json!({"role": "user", "parts": [{"functionResponse": {"name": "read_file", "response": {"result": "ok"}}}]}),
            json!({"role": "user", "parts": [{"text": "recent question"}]}),
            json!({"role": "model", "parts": [{"text": "recent answer"}]}),
        ];
        assert!(compact_gemini_contents_if_needed(&mut contents, 200, 4));
        let summary = contents[0]["parts"][0]["text"].as_str().unwrap();
        assert!(summary.contains("Earlier conversation compacted"));
        // The functionResponse pair must never sit at index 1 without its matching functionCall.
        assert!(
            contents.iter().all(|c| {
                c["parts"]
                    .as_array()
                    .is_none_or(|ps| ps.iter().all(|p| p.get("functionResponse").is_none()))
            }) || contents.iter().any(|c| {
                c["parts"]
                    .as_array()
                    .is_some_and(|ps| ps.iter().any(|p| p.get("functionCall").is_some()))
            })
        );
    }
}

#[cfg(test)]
mod reasoning_echo_tests {
    use super::*;

    #[test]
    fn anthropic_thinking_blocks_are_kept_in_order() {
        let raw = json!({"content": [
            {"type": "thinking", "thinking": "plan", "signature": "sig"},
            {"type": "text", "text": "ok"},
            {"type": "redacted_thinking", "data": "xyz"},
            {"type": "tool_use", "id": "t1", "name": "read_file", "input": {}}
        ]})
        .to_string();
        assert_eq!(
            anthropic_thinking_blocks(&raw),
            vec![
                json!({"type": "thinking", "thinking": "plan", "signature": "sig"}),
                json!({"type": "redacted_thinking", "data": "xyz"}),
            ]
        );
        assert!(anthropic_thinking_blocks("not json").is_empty());
        assert!(
            anthropic_thinking_blocks(r#"{"content":[{"type":"text","text":"hi"}]}"#).is_empty()
        );
    }

    #[test]
    fn gemini_signed_parts_are_returned_verbatim() {
        let signed = json!({"candidates": [{"content": {"parts": [
            {"text": "summary", "thought": true},
            {"functionCall": {"name": "read_file", "args": {"path": "a.rs"}}, "thoughtSignature": "abc"}
        ]}}]})
        .to_string();
        let parts = gemini_signed_model_parts(&signed).expect("signed parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1]["thoughtSignature"], json!("abc"));

        let unsigned = json!({"candidates": [{"content": {"parts": [
            {"functionCall": {"name": "read_file", "args": {}}}
        ]}}]})
        .to_string();
        assert_eq!(gemini_signed_model_parts(&unsigned), None);
        assert_eq!(gemini_signed_model_parts("not json"), None);
    }

    #[test]
    fn loop_retry_state_nudges_once_for_asset_warning_and_empty_reply() {
        let mut st = LoopRetryState::default();
        st.mark_tool_call();
        st.record_tool_result("write_file", r#"{"ok":true,"mesh_warning":"0 triangles"}"#);
        let first = st.final_answer_nudge("Done").unwrap();
        assert!(first.contains("0 triangles"));
        assert!(st.final_answer_nudge("Done").is_none());

        // Subsequent clean write clears warning.
        st.record_tool_result(
            "write_file",
            r#"{"ok":true,"mesh_warning":"non-watertight"}"#,
        );
        st.record_tool_result("write_file", r#"{"ok":true}"#);
        assert!(st.final_answer_nudge("Done").is_none());

        // Empty reply after tool call nudges once.
        assert!(st
            .final_answer_nudge("   ")
            .unwrap()
            .contains("empty response"));
        assert!(st.final_answer_nudge("   ").is_none());

        // Plan-only reply without tool call nudges once.
        let mut plan_st = LoopRetryState::default();
        assert!(plan_st
            .final_answer_nudge("I will first write arm.urdf. Let's start by creating it.")
            .unwrap()
            .contains("without calling any tools"));
        assert!(plan_st
            .final_answer_nudge("I will first write arm.urdf.")
            .is_none());

        // json_warning is tracked and nudged once.
        let mut json_st = LoopRetryState::default();
        json_st.mark_tool_call();
        json_st.record_tool_result(
            "write_file",
            r#"{"ok":true,"json_warning":"Invalid JSON syntax"}"#,
        );
        assert!(json_st
            .final_answer_nudge("Done")
            .unwrap()
            .contains("Invalid JSON syntax"));

        // edit_file syntax_warning (including wrapped {"ok":true,"data":{...}}) is tracked and nudged once.
        let mut py_st = LoopRetryState::default();
        py_st.mark_tool_call();
        py_st.record_tool_result(
            "edit_file",
            r#"{"ok":true,"data":{"syntax_warning":"IndentationError at line 4"}}"#,
        );
        let pn = py_st.final_answer_nudge("Done").unwrap();
        assert!(pn.contains("IndentationError at line 4"));
        assert!(py_st.final_answer_nudge("Fixed").is_none());
    }

    #[test]
    fn loop_retry_state_emits_handoff_card_on_repeated_failure_and_resets_on_pass() {
        let mut st = LoopRetryState::default();
        st.record_tool_result("edit_file", r#"{"ok":true,"data":{"path":"src/lib.rs"}}"#);
        let fail = json!({
            "ok": true,
            "data": {
                "exit_code": 101,
                "stderr": "error[E0308]: mismatched types",
                "diagnostics": [{
                    "file": "src/lib.rs",
                    "line": 42,
                    "code": "E0308",
                    "message": "mismatched types"
                }]
            }
        })
        .to_string();

        st.record_tool_result("run_command", &fail);
        assert!(st.take_handoff_card().is_none());

        st.record_tool_result("run_command", &fail);
        let card = st.take_handoff_card().expect("expected handoff card");
        assert!(card.contains("Stopped After Repeated Failure"));
        assert!(card.contains("src/lib.rs:42"));
        assert!(card.contains("`src/lib.rs`"));

        st.record_tool_result("run_command", r#"{"ok":true,"data":{"exit_code":0}}"#);
        st.record_tool_result("run_command", &fail);
        assert!(st.take_handoff_card().is_none());
    }

    #[test]
    fn real_execute_tool_syntax_warning_flows_into_loop_retry_state() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("math_util.py");
        std::fs::write(&target, "def add(a, b): return a - b\n").unwrap();

        let out = crate::engine::tools::execute_tool(
            dir.path(),
            "edit_file",
            &json!({
                "path": "math_util.py",
                "old_string": "def add(a, b):",
                "new_string": "def add(a, b): return a + b"
            }),
            true,
        );
        assert_eq!(out["ok"], true);
        let mut st = LoopRetryState::default();
        st.mark_tool_call();
        st.record_tool_result("edit_file", &out.to_string());
        let nudge = st
            .final_answer_nudge("Updated math_util.py.")
            .expect("expected syntax warning nudge from real execute_tool output");
        assert!(nudge.to_ascii_lowercase().contains("syntax"));
    }
}
