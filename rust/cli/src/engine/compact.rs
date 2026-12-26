//! Native context auto-compaction for long multi-turn coding sessions.
//!
//! Keeps the system prompt and the most recent turns intact while collapsing older
//! middle turns into a bounded structured summary when estimated token usage exceeds
//! the configured context budget.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

/// Conservative token estimate (~3.5 chars per token, handles mixed ASCII/CJK safely).
pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        (chars * 10).div_ceil(35)
    }
}

pub fn estimate_messages_tokens(messages: &[Value]) -> usize {
    messages
        .iter()
        .map(|m| {
            let content = m.get("content").and_then(Value::as_str).unwrap_or("");
            let tool_calls = m
                .get("tool_calls")
                .map(|v| v.to_string())
                .unwrap_or_default();
            estimate_tokens(content) + estimate_tokens(&tool_calls) + 6
        })
        .sum()
}

/// Compact `messages` in place when estimated tokens exceed `max_tokens`.
/// Preserves the leading system message (if any) and the last `keep_recent` messages.
/// Returns `true` if compaction occurred.
pub fn compact_messages_if_needed(
    messages: &mut Vec<Value>,
    max_tokens: usize,
    keep_recent: usize,
) -> bool {
    evict_stale_tool_results(messages);
    truncate_oversized_tool_outputs(messages, OVERSIZED_TOOL_OUTPUT_CHARS);
    if estimate_messages_tokens(messages) <= max_tokens {
        return false;
    }
    let has_system = messages
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("system");
    let start_idx = usize::from(has_system);
    let keep = keep_recent.max(2);
    if messages.len() <= start_idx + keep {
        return false;
    }
    let mut split_at = messages.len().saturating_sub(keep);
    // Never split right before a `tool` result message: doing so orphans the `tool`
    // message from its preceding `assistant` `tool_calls` message and triggers HTTP 400
    // on OpenAI/DeepSeek/Anthropic/Ollama.
    while split_at > start_idx
        && messages[split_at].get("role").and_then(Value::as_str) == Some("tool")
    {
        split_at -= 1;
    }
    if split_at <= start_idx {
        // Every candidate keep-boundary landed inside a tool batch starting at `start_idx`;
        // advance past the leading tool results instead so we never leave an orphan.
        split_at = messages.len().saturating_sub(keep);
        while split_at < messages.len()
            && messages[split_at].get("role").and_then(Value::as_str) == Some("tool")
        {
            split_at += 1;
        }
    }
    if split_at <= start_idx || split_at >= messages.len() {
        return false;
    }
    let dropped = &messages[start_idx..split_at];
    let mut candidates: Vec<(usize, u8, String)> = Vec::new();
    for (idx, msg) in dropped.iter().enumerate() {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("unknown");
        let content = msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if content.is_empty() {
            if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
                let names: Vec<&str> = calls
                    .iter()
                    .filter_map(|c| {
                        c.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                    })
                    .collect();
                if !names.is_empty() {
                    let priority = if names.iter().any(|n| {
                        matches!(
                            *n,
                            "write_file"
                                | "edit_file"
                                | "multi_edit"
                                | "verify_workspace"
                                | "bash"
                                | "run_command"
                        )
                    }) {
                        3
                    } else {
                        1
                    };
                    candidates.push((
                        idx,
                        priority,
                        format!("- [{role}] called tools: {}", names.join(", ")),
                    ));
                }
            }
            continue;
        }
        let lower = content.to_ascii_lowercase();
        let priority = if lower.contains("error")
            || lower.contains("failed")
            || lower.contains("panic")
            || lower.contains("exception")
        {
            4
        } else if role == "user" {
            3
        } else if role == "assistant" {
            2
        } else {
            1
        };
        let snippet: String = content.chars().take(180).collect();
        let suffix = if content.chars().count() > 180 {
            "…"
        } else {
            ""
        };
        candidates.push((idx, priority, format!("- [{role}] {snippet}{suffix}")));
    }
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    candidates.truncate(18);
    candidates.sort_by_key(|c| c.0);
    let bullets: Vec<String> = candidates.into_iter().map(|c| c.2).collect();
    let working_set = extract_working_set(dropped);
    let summary = if working_set.is_empty() {
        format!(
            "[Auto-compacted earlier context: {} message(s) collapsed to stay within token budget]\n{}",
            dropped.len(),
            bullets.join("\n")
        )
    } else {
        format!(
            "[Auto-compacted earlier context: {} message(s) collapsed to stay within token budget]\n{}\n{}",
            dropped.len(),
            working_set,
            bullets.join("\n")
        )
    };
    let mut next = Vec::with_capacity(keep + 2);
    if has_system {
        next.push(messages[0].clone());
    }
    next.push(json!({ "role": "system", "content": summary }));
    next.extend_from_slice(&messages[split_at..]);
    *messages = next;
    true
}

const ANCHOR_USER_CONSTRAINTS_MAX_ITEMS: usize = 12;
const ANCHOR_USER_CONSTRAINTS_MAX_CHARS: usize = 1_600;
const ANCHOR_TOTAL_MAX_CHARS: usize = 3_600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionReport {
    pub collapsed_messages: usize,
    pub restored_sections: Vec<String>,
    pub anchor: String,
}

fn contains_constraint_marker(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let markers = [
        "do not", "don't", "never", "only ", " must ", "must not", "不要", "别",
    ];
    markers
        .iter()
        .any(|m| lower.contains(m) || line.contains(m))
        || lower.starts_with("only ")
        || lower.starts_with("must ")
}

/// Extract verbatim user constraint lines from dropped user messages.
pub fn extract_user_constraints(dropped: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total_chars = 0usize;
    for msg in dropped {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(content) = msg.get("content").and_then(Value::as_str) else {
            continue;
        };
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || !contains_constraint_marker(line) {
                continue;
            }
            if !seen.insert(line.to_owned()) {
                continue;
            }
            let len = line.chars().count();
            if out.len() >= ANCHOR_USER_CONSTRAINTS_MAX_ITEMS
                || total_chars.saturating_add(len) > ANCHOR_USER_CONSTRAINTS_MAX_CHARS
            {
                break;
            }
            total_chars += len;
            out.push(line.to_owned());
        }
    }
    out
}

/// Build the deterministic `[Session Anchor]` system block from workspace state + dropped turns (P0-3).
pub fn build_session_anchor(
    workspace: &Path,
    dropped: &[Value],
    loaded_skills: &[String],
) -> (String, Vec<String>) {
    let mut sections: Vec<String> = Vec::new();
    let mut restored: Vec<String> = Vec::new();

    // 1. Open /plan steps
    let open_plan: Vec<String> = crate::engine::plan::load_plan(workspace)
        .into_iter()
        .enumerate()
        .filter(|(_, step)| {
            !matches!(
                step.status.to_ascii_lowercase().as_str(),
                "done" | "completed" | "ok" | "passed"
            )
        })
        .take(10)
        .map(|(idx, step)| format!("- #{}: {} [{}]", idx + 1, step.command, step.status))
        .collect();
    if !open_plan.is_empty() {
        restored.push(format!("plan({})", open_plan.len()));
        sections.push(format!("[Open Plan]\n{}", open_plan.join("\n")));
    }

    // 2. Open /todo items
    let open_todos: Vec<String> = crate::engine::memory::load_todos(workspace)
        .into_iter()
        .filter(|t| !t.done)
        .take(12)
        .map(|t| format!("- [ ] {}", t.text))
        .collect();
    if !open_todos.is_empty() {
        restored.push(format!("todos({})", open_todos.len()));
        sections.push(format!("[Open Todos]\n{}", open_todos.join("\n")));
    }

    // 3. .aria/handoffs/latest.json decisions & next steps
    let handoff_path = workspace.join(".aria").join("handoffs").join("latest.json");
    if let Ok(raw) = std::fs::read_to_string(&handoff_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            let mut h_lines = Vec::new();
            if let Some(decisions) = val.get("decisions").and_then(Value::as_array) {
                for d in decisions.iter().filter_map(Value::as_str).take(6) {
                    h_lines.push(format!("- decision: {d}"));
                }
            }
            if let Some(next_steps) = val.get("next_steps").and_then(Value::as_array) {
                for s in next_steps.iter().filter_map(Value::as_str).take(6) {
                    h_lines.push(format!("- next: {s}"));
                }
            }
            if !h_lines.is_empty() {
                restored.push("handoff".to_owned());
                sections.push(format!("[Handoff Anchor]\n{}", h_lines.join("\n")));
            }
        }
    }

    // 4. Loaded skills this session
    if !loaded_skills.is_empty() {
        let mut uniq = Vec::new();
        for s in loaded_skills {
            if !uniq.contains(s) {
                uniq.push(s.clone());
            }
        }
        restored.push(format!("skills({})", uniq.len()));
        sections.push(format!(
            "[Loaded Skills]\nSkills loaded earlier in this session: {}. Call `read_skill` again before relying on their detailed steps.",
            uniq.join(", ")
        ));
    }

    // 5. Verbatim user constraints from dropped turns
    let constraints = extract_user_constraints(dropped);
    if !constraints.is_empty() {
        restored.push(format!("constraints({})", constraints.len()));
        let bullets: Vec<String> = constraints.iter().map(|c| format!("- {c}")).collect();
        sections.push(format!("[User constraints]\n{}", bullets.join("\n")));
    }

    if sections.is_empty() {
        return (String::new(), restored);
    }

    let mut anchor = format!("[Session Anchor]\n{}", sections.join("\n\n"));
    if anchor.chars().count() > ANCHOR_TOTAL_MAX_CHARS {
        anchor = anchor.chars().take(ANCHOR_TOTAL_MAX_CHARS).collect();
        anchor.push_str("\n…[truncated]");
    }
    (anchor, restored)
}

/// Compact `messages` if above `max_tokens` and insert a deterministic `[Session Anchor]`
/// system message right after the compaction summary (P0-3).
pub fn compact_messages_with_anchor(
    workspace: &Path,
    messages: &mut Vec<Value>,
    max_tokens: usize,
    keep_recent: usize,
    loaded_skills: &[String],
) -> Option<CompactionReport> {
    if estimate_messages_tokens(messages) <= max_tokens || messages.len() <= keep_recent + 2 {
        return None;
    }
    let has_system = messages
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("system");
    let start_idx = usize::from(has_system);
    let mut split_at = messages.len().saturating_sub(keep_recent);
    while split_at > start_idx
        && messages[split_at].get("role").and_then(Value::as_str) == Some("tool")
    {
        split_at -= 1;
    }
    if split_at <= start_idx + 1 {
        return None;
    }
    let dropped_snapshot: Vec<Value> = messages[start_idx..split_at].to_vec();
    let collapsed_messages = dropped_snapshot.len();
    if !compact_messages_if_needed(messages, max_tokens, keep_recent) {
        return None;
    }
    let (anchor, restored_sections) =
        build_session_anchor(workspace, &dropped_snapshot, loaded_skills);
    if !anchor.is_empty() {
        let insert_idx = usize::from(has_system) + 1;
        messages.insert(insert_idx, json!({ "role": "system", "content": anchor }));
    }
    Some(CompactionReport {
        collapsed_messages,
        restored_sections,
        anchor,
    })
}

/// Extract a compact `[Working Set]` preserving edited files, inspected files,
/// latest verification status, and the latest failure snippet.
fn extract_working_set(dropped: &[Value]) -> String {
    let mut edited_files: Vec<String> = Vec::new();
    let mut inspected_files: Vec<String> = Vec::new();
    let mut verify_call_ids: Vec<String> = Vec::new();
    let mut latest_verification: Option<String> = None;
    let mut latest_error: Option<String> = None;

    for msg in dropped {
        if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let Some(fn_obj) = call.get("function") else {
                    continue;
                };
                let name = fn_obj.get("name").and_then(Value::as_str).unwrap_or("");
                if matches!(name, "write_file" | "edit_file" | "multi_edit") {
                    if let Some(p_str) = parse_tool_call_path(fn_obj) {
                        if !edited_files.contains(&p_str) {
                            edited_files.push(p_str);
                        }
                    }
                } else if name == "read_file" {
                    if let Some(p_str) = parse_tool_call_path(fn_obj) {
                        if !inspected_files.contains(&p_str) {
                            inspected_files.push(p_str);
                        }
                    }
                } else if matches!(name, "verify_workspace" | "run_command") {
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        verify_call_ids.push(id.to_owned());
                    }
                }
            }
        }
        if msg.get("role").and_then(Value::as_str) == Some("tool") {
            let txt = msg.get("content").and_then(Value::as_str).unwrap_or("");
            let lc = txt.to_ascii_lowercase();
            let is_err =
                lc.contains("\"ok\":false") || lc.contains("failed") || lc.contains("error");
            if is_err {
                let clip: String = txt.chars().take(160).collect();
                latest_error = Some(clip);
            }
            let call_id = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !call_id.is_empty() && verify_call_ids.iter().any(|id| id == call_id) {
                latest_verification = Some(if is_err {
                    "failed".to_owned()
                } else {
                    "passed".to_owned()
                });
            }
        }
    }

    if inspected_files.len() > 8 {
        inspected_files.drain(..inspected_files.len() - 8);
    }

    let mut parts = Vec::new();
    if !edited_files.is_empty() {
        parts.push(format!("Edited files: {}", edited_files.join(", ")));
    }
    if !inspected_files.is_empty() {
        parts.push(format!("Inspected files: {}", inspected_files.join(", ")));
    }
    if let Some(ver) = latest_verification {
        parts.push(format!("Latest verification: {ver}"));
    }
    if let Some(err) = latest_error {
        parts.push(format!("Latest failure: {err}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("[Working Set] {}", parts.join(" | "))
    }
}

fn parse_tool_call_path(fn_obj: &Value) -> Option<String> {
    let args = fn_obj.get("arguments")?;
    let parsed: Value = if let Some(s) = args.as_str() {
        serde_json::from_str(s).ok()?
    } else {
        args.clone()
    };
    parsed
        .get("path")
        .or_else(|| parsed.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Evict earlier `read_file` tool outputs that have been superseded by a later
/// `read_file`, `write_file`, `edit_file`, or `multi_edit` on the same path,
/// as well as earlier identical `search_code`, `glob_files`, `list_files`, `run_command`,
/// or `bash` outputs when the exact same call is re-run later.
/// Returns the number of evicted tool messages.
pub fn evict_stale_tool_results(messages: &mut [Value]) -> usize {
    const MIN_EVICT_CHARS: usize = 200;
    let mut prior_reads: HashMap<String, Vec<usize>> = HashMap::new();
    let mut prior_reruns: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut pending_evictions: Vec<(usize, String, String, usize)> = Vec::new();

    let mut i = 0;
    while i < messages.len() {
        let Some(calls) = messages[i].get("tool_calls").and_then(Value::as_array) else {
            i += 1;
            continue;
        };

        let mut call_meta: Vec<(Option<String>, String, Option<String>, String)> =
            Vec::with_capacity(calls.len());
        for call in calls {
            let call_id = call.get("id").and_then(Value::as_str).map(str::to_owned);
            let fn_obj = call.get("function").unwrap_or(&Value::Null);
            let name = fn_obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let path = parse_tool_call_path(fn_obj);
            let canonical_args = fn_obj
                .get("arguments")
                .map(|a| {
                    if let Some(s) = a.as_str() {
                        serde_json::from_str::<Value>(s)
                            .map(|v| v.to_string())
                            .unwrap_or_else(|_| s.trim().to_owned())
                    } else {
                        a.to_string()
                    }
                })
                .unwrap_or_default();
            call_meta.push((call_id, name, path, canonical_args));
        }

        let mut j = i + 1;
        let mut tool_indices: Vec<usize> = Vec::new();
        while j < messages.len() && messages[j].get("role").and_then(Value::as_str) == Some("tool")
        {
            tool_indices.push(j);
            j += 1;
        }

        for (pos, (call_id, name, path_opt, canonical_args)) in call_meta.iter().enumerate() {
            let matched_tool_idx = call_id
                .as_deref()
                .and_then(|cid| {
                    tool_indices.iter().copied().find(|&ti| {
                        messages[ti].get("tool_call_id").and_then(Value::as_str) == Some(cid)
                    })
                })
                .or_else(|| tool_indices.get(pos).copied());

            let is_rerun_evictable = matches!(
                name.as_str(),
                "search_code" | "glob_files" | "list_files" | "run_command" | "bash"
            );
            if is_rerun_evictable {
                let key = (name.clone(), canonical_args.clone());
                if let Some(prev_indices) = prior_reruns.get(&key) {
                    for &prev_idx in prev_indices {
                        pending_evictions.push((
                            prev_idx,
                            format!("{name} (identical re-run)"),
                            name.clone(),
                            i,
                        ));
                    }
                }
                if let Some(ti) = matched_tool_idx {
                    prior_reruns.entry(key).or_default().push(ti);
                }
                continue;
            }

            let Some(path) = path_opt else {
                continue;
            };
            let is_read = name == "read_file";
            let is_write = matches!(name.as_str(), "write_file" | "edit_file" | "multi_edit");
            if !is_read && !is_write {
                continue;
            }

            if let Some(prev_indices) = prior_reads.get(path) {
                for &prev_idx in prev_indices {
                    pending_evictions.push((
                        prev_idx,
                        format!("read_file for {path}"),
                        name.clone(),
                        i,
                    ));
                }
            }

            if is_read {
                if let Some(ti) = matched_tool_idx {
                    prior_reads.entry(path.clone()).or_default().push(ti);
                }
            } else if is_write {
                prior_reads.remove(path);
            }
        }

        i = j;
    }

    let mut evicted = 0usize;
    let mut seen_indices = std::collections::HashSet::new();
    for (msg_idx, label, later_tool, later_msg_idx) in pending_evictions {
        if !seen_indices.insert(msg_idx) {
            continue;
        }
        let Some(content) = messages[msg_idx].get("content").and_then(Value::as_str) else {
            continue;
        };
        if content.chars().count() <= MIN_EVICT_CHARS || content.starts_with("[evicted stale ") {
            continue;
        }
        messages[msg_idx]["content"] = json!(format!(
            "[evicted stale {label}: superseded by later {later_tool} at message #{later_msg_idx}]"
        ));
        evicted += 1;
    }
    evicted
}

pub const OVERSIZED_TOOL_OUTPUT_CHARS: usize = 12_000;
const OVERSIZED_HEAD_CHARS: usize = 4_500;
const OVERSIZED_TAIL_CHARS: usize = 4_500;

fn clip_oversized_text(text: &str, max_chars: usize) -> Option<String> {
    let total = text.chars().count();
    if total <= max_chars
        || text.contains("[truncated ") && text.contains("oversized-output guard]")
    {
        return None;
    }
    let head_keep = OVERSIZED_HEAD_CHARS.min(max_chars / 2);
    let tail_keep = OVERSIZED_TAIL_CHARS.min(max_chars / 2);
    let dropped = total.saturating_sub(head_keep + tail_keep);
    if dropped == 0 {
        return None;
    }
    let head: String = text.chars().take(head_keep).collect();
    let tail: String = text.chars().skip(total.saturating_sub(tail_keep)).collect();
    Some(format!(
        "{head}\n\n...[truncated {dropped} chars by Aria oversized-output guard]...\n\n{tail}"
    ))
}

/// Truncate individual oversized `role: "tool"` outputs (head + tail preserved)
/// so a single huge test log or file dump cannot blow out the context window.
pub fn truncate_oversized_tool_outputs(messages: &mut [Value], max_chars: usize) -> usize {
    let mut truncated = 0usize;
    for msg in messages {
        if msg.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(content) = msg.get("content").and_then(Value::as_str) else {
            continue;
        };
        if let Some(clipped) = clip_oversized_text(content, max_chars) {
            msg["content"] = json!(clipped);
            truncated += 1;
        }
    }
    truncated
}

fn truncate_oversized_anthropic_tool_outputs(messages: &mut [Value], max_chars: usize) -> usize {
    let mut truncated = 0usize;
    for msg in messages {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(content) = block.get("content").and_then(Value::as_str) else {
                continue;
            };
            if let Some(clipped) = clip_oversized_text(content, max_chars) {
                block["content"] = json!(clipped);
                truncated += 1;
            }
        }
    }
    truncated
}

/// Apply stale tool-result eviction, oversized single-output guard, and auto-compaction
/// in-place to an OpenAI `/v1/chat/completions` JSON request body.
/// Returns `(evicted_or_truncated_count, compacted)`.
pub fn compact_openai_request_body(
    body: &mut Value,
    max_tokens: usize,
    keep_recent: usize,
) -> (usize, bool) {
    let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return (0, false);
    };
    let evicted = evict_stale_tool_results(msgs);
    let truncated = truncate_oversized_tool_outputs(msgs, OVERSIZED_TOOL_OUTPUT_CHARS);
    let compacted = compact_messages_if_needed(msgs, max_tokens, keep_recent);
    (evicted + truncated, compacted)
}

/// Evict stale `function_call_output` items and clip oversized outputs in-place
/// for an OpenAI Responses API (`POST /v1/responses`) JSON request body.
/// Returns `(evicted_or_truncated_count, false)`.
pub fn compact_openai_responses_body(body: &mut Value) -> (usize, bool) {
    const MIN_EVICT_CHARS: usize = 200;
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return (0, false);
    };

    // Map call_id -> (item_idx, tool_name, kind, path_opt, canonical_args)
    let mut calls: HashMap<String, (usize, String, &'static str, Option<String>, String)> =
        HashMap::new();
    let mut prior_reads: HashMap<String, Vec<(usize, String)>> = HashMap::new();
    let mut prior_reruns: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut pending: Vec<(usize, String, String, usize)> = Vec::new();

    for (idx, item) in items.iter().enumerate() {
        let kind_str = item.get("type").and_then(Value::as_str).unwrap_or("");
        if kind_str == "function_call" {
            let Some(call_id) = item.get("call_id").and_then(Value::as_str) else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let Some(tool_kind) = normalize_anthropic_tool_kind(&name) else {
                continue;
            };
            let raw_args = item.get("arguments").cloned().unwrap_or(Value::Null);
            let parsed_args = if let Some(s) = raw_args.as_str() {
                serde_json::from_str::<Value>(s).unwrap_or(Value::Null)
            } else {
                raw_args
            };
            let path = extract_input_path(&parsed_args);
            let canonical = parsed_args.to_string();

            if tool_kind == "rerun" {
                let key = (name.clone(), canonical.clone());
                if let Some(prev) = prior_reruns.get(&key) {
                    for &prev_idx in prev {
                        pending.push((
                            prev_idx,
                            format!("{name} (identical re-run)"),
                            name.clone(),
                            idx,
                        ));
                    }
                }
            } else if let Some(ref p) = path {
                if let Some(prev) = prior_reads.get(p) {
                    for (prev_idx, prev_name) in prev {
                        pending.push((
                            *prev_idx,
                            format!("{prev_name} for {p}"),
                            name.clone(),
                            idx,
                        ));
                    }
                }
                if tool_kind == "write" {
                    prior_reads.remove(p);
                }
            }
            calls.insert(call_id.to_owned(), (idx, name, tool_kind, path, canonical));
        } else if kind_str == "function_call_output" {
            let Some(call_id) = item.get("call_id").and_then(Value::as_str) else {
                continue;
            };
            let Some((_, name, tool_kind, path_opt, canonical)) = calls.get(call_id) else {
                continue;
            };
            if *tool_kind == "read" {
                if let Some(p) = path_opt {
                    prior_reads
                        .entry(p.clone())
                        .or_default()
                        .push((idx, name.clone()));
                }
            } else if *tool_kind == "rerun" {
                prior_reruns
                    .entry((name.clone(), canonical.clone()))
                    .or_default()
                    .push(idx);
            }
        }
    }

    let mut count = 0usize;
    let mut seen = std::collections::HashSet::new();
    for (idx, label, later_tool, later_idx) in pending {
        if !seen.insert(idx) {
            continue;
        }
        let Some(output) = items[idx].get("output").and_then(Value::as_str) else {
            continue;
        };
        if output.chars().count() <= MIN_EVICT_CHARS || output.starts_with("[evicted stale ") {
            continue;
        }
        items[idx]["output"] = json!(format!(
            "[evicted stale {label}: superseded by later {later_tool} at item #{later_idx}]"
        ));
        count += 1;
    }

    for item in items {
        if item.get("type").and_then(Value::as_str) != Some("function_call_output") {
            continue;
        }
        let Some(output) = item.get("output").and_then(Value::as_str) else {
            continue;
        };
        if let Some(clipped) = clip_oversized_text(output, OVERSIZED_TOOL_OUTPUT_CHARS) {
            item["output"] = json!(clipped);
            count += 1;
        }
    }

    (count, false)
}

fn normalize_anthropic_tool_kind(name: &str) -> Option<&'static str> {
    match name {
        "read_file" | "Read" => Some("read"),
        "write_file" | "edit_file" | "multi_edit" | "Write" | "Edit" | "MultiEdit" => Some("write"),
        "search_code" | "glob_files" | "list_files" | "run_command" | "bash" | "Grep" | "Glob"
        | "Bash" => Some("rerun"),
        _ => None,
    }
}

fn extract_input_path(input: &Value) -> Option<String> {
    input
        .get("path")
        .or_else(|| input.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Evict stale `tool_result` blocks and compact older middle turns when estimated tokens
/// exceed `max_tokens` in an Anthropic `/v1/messages` JSON request body
/// (supporting both Claude Code tool names like `Read`/`Edit`/`Bash` and snake_case tools).
/// Returns `(evicted_stale_count, compacted)`.
pub fn compact_anthropic_request_body(
    body: &mut Value,
    max_tokens: usize,
    keep_recent: usize,
) -> (usize, bool) {
    const MIN_EVICT_CHARS: usize = 200;
    let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return (0, false);
    };

    // Map tool_use_id -> (msg_idx, tool_name, kind, path_opt, canonical_input)
    let mut uses: HashMap<String, (usize, String, &'static str, Option<String>, String)> =
        HashMap::new();
    // Track prior tool_result locations: (msg_idx, block_idx, tool_name)
    let mut prior_reads: HashMap<String, Vec<(usize, usize, String)>> = HashMap::new();
    let mut prior_reruns: HashMap<(String, String), Vec<(usize, usize)>> = HashMap::new();
    let mut pending: Vec<(usize, usize, String, String, usize)> = Vec::new();

    for (msg_idx, msg) in msgs.iter().enumerate() {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };

        if role == "assistant" {
            for block in blocks {
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    continue;
                }
                let Some(id) = block.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let Some(kind) = normalize_anthropic_tool_kind(&name) else {
                    continue;
                };
                let input = block.get("input").unwrap_or(&Value::Null);
                let path = extract_input_path(input);
                let canonical = input.to_string();

                if kind == "rerun" {
                    let key = (name.clone(), canonical.clone());
                    if let Some(prev) = prior_reruns.get(&key) {
                        for &(pm, pb) in prev {
                            pending.push((
                                pm,
                                pb,
                                format!("{name} (identical re-run)"),
                                name.clone(),
                                msg_idx,
                            ));
                        }
                    }
                } else if let Some(ref p) = path {
                    if let Some(prev) = prior_reads.get(p) {
                        for (pm, pb, prev_name) in prev {
                            pending.push((
                                *pm,
                                *pb,
                                format!("{prev_name} for {p}"),
                                name.clone(),
                                msg_idx,
                            ));
                        }
                    }
                    if kind == "write" {
                        prior_reads.remove(p);
                    }
                }

                uses.insert(id.to_owned(), (msg_idx, name, kind, path, canonical));
            }
        } else if role == "user" {
            for (block_idx, block) in blocks.iter().enumerate() {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let Some(use_id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                let Some((_, name, kind, path_opt, canonical)) = uses.get(use_id) else {
                    continue;
                };
                if *kind == "read" {
                    if let Some(p) = path_opt {
                        prior_reads.entry(p.clone()).or_default().push((
                            msg_idx,
                            block_idx,
                            name.clone(),
                        ));
                    }
                } else if *kind == "rerun" {
                    prior_reruns
                        .entry((name.clone(), canonical.clone()))
                        .or_default()
                        .push((msg_idx, block_idx));
                }
            }
        }
    }

    let mut evicted = 0usize;
    let mut seen = std::collections::HashSet::new();
    for (msg_idx, block_idx, label, later_tool, later_msg_idx) in pending {
        if !seen.insert((msg_idx, block_idx)) {
            continue;
        }
        let Some(block) = msgs
            .get_mut(msg_idx)
            .and_then(|m| m.get_mut("content"))
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.get_mut(block_idx))
        else {
            continue;
        };
        let char_len = match block.get("content") {
            Some(Value::String(s)) => {
                if s.starts_with("[evicted stale ") {
                    continue;
                }
                s.chars().count()
            }
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .map(|s| s.chars().count())
                .sum(),
            _ => 0,
        };
        if char_len <= MIN_EVICT_CHARS {
            continue;
        }
        block["content"] = json!(format!(
            "[evicted stale {label}: superseded by later {later_tool} at message #{later_msg_idx}]"
        ));
        evicted += 1;
    }

    let truncated = truncate_oversized_anthropic_tool_outputs(msgs, OVERSIZED_TOOL_OUTPUT_CHARS);
    let compacted = compact_anthropic_messages_if_needed(msgs, max_tokens, keep_recent);
    (evicted + truncated, compacted)
}

fn anthropic_message_tokens(msg: &Value) -> usize {
    match msg.get("content") {
        Some(Value::String(s)) => estimate_tokens(s) + 6,
        Some(Value::Array(arr)) => estimate_tokens(&Value::Array(arr.clone()).to_string()) + 6,
        _ => 6,
    }
}

fn anthropic_has_tool_result(msg: &Value) -> bool {
    msg.get("content")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        })
}

fn compact_anthropic_messages_if_needed(
    messages: &mut Vec<Value>,
    max_tokens: usize,
    keep_recent: usize,
) -> bool {
    let total: usize = messages.iter().map(anthropic_message_tokens).sum();
    if total <= max_tokens {
        return false;
    }
    let keep = keep_recent.max(2);
    if messages.len() <= keep + 1 {
        return false;
    }

    let mut split_at = messages.len().saturating_sub(keep);
    while split_at > 0
        && (messages[split_at].get("role").and_then(Value::as_str) != Some("user")
            || anthropic_has_tool_result(&messages[split_at]))
    {
        split_at -= 1;
    }
    if split_at == 0 {
        split_at = messages.len().saturating_sub(keep);
        while split_at < messages.len()
            && (messages[split_at].get("role").and_then(Value::as_str) != Some("user")
                || anthropic_has_tool_result(&messages[split_at]))
        {
            split_at += 1;
        }
    }
    if split_at == 0 || split_at >= messages.len() {
        return false;
    }

    let dropped = &messages[..split_at];
    let mut edited_files: Vec<String> = Vec::new();
    let mut bullets: Vec<String> = Vec::new();

    for msg in dropped {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("unknown");
        if let Some(s) = msg.get("content").and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let clip: String = trimmed.chars().take(160).collect();
                bullets.push(format!("- [{role}] {clip}"));
            }
        } else if let Some(arr) = msg.get("content").and_then(Value::as_array) {
            for b in arr {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                        if !t.is_empty() {
                            let clip: String = t.chars().take(160).collect();
                            bullets.push(format!("- [{role}] {clip}"));
                        }
                    }
                    Some("tool_use") => {
                        let name = b.get("name").and_then(Value::as_str).unwrap_or("");
                        if normalize_anthropic_tool_kind(name) == Some("write") {
                            if let Some(p) = b.get("input").and_then(extract_input_path) {
                                if !edited_files.contains(&p) {
                                    edited_files.push(p);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    bullets.truncate(16);
    let working_set = if edited_files.is_empty() {
        String::new()
    } else {
        format!("\n[Working Set] Edited files: {}", edited_files.join(", "))
    };
    let summary = format!(
        "[Auto-compacted earlier context: {} message(s) collapsed to stay within token budget]{working_set}\n{}",
        dropped.len(),
        bullets.join("\n")
    );

    let mut next = Vec::with_capacity(messages.len() - split_at + 2);
    next.push(json!({ "role": "user", "content": summary }));
    next.push(json!({
        "role": "assistant",
        "content": "Acknowledged. Continuing from the compacted context and working set."
    }));
    next.extend_from_slice(&messages[split_at..]);
    *messages = next;
    true
}

fn run_git_capture(workspace: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(workspace)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn collect_live_workspace_state(workspace: &Path) -> Value {
    let git_branch = run_git_capture(workspace, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let git_status_short = run_git_capture(workspace, &["status", "--short"]);
    let git_diff_stat = run_git_capture(workspace, &["diff", "--stat"]);
    let proof_path = workspace.join(".aria").join("proofs").join("latest.json");
    let proof_valid = if proof_path.is_file() {
        super::proof::verify_proof_file(workspace, &proof_path)
            .map(|r| r.valid)
            .ok()
    } else {
        None
    };
    json!({
        "git_branch": git_branch,
        "git_status_short": git_status_short,
        "git_diff_stat": git_diff_stat,
        "proof_valid": proof_valid,
    })
}

fn string_list_field(input: &Value, key: &str) -> Vec<String> {
    input
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn sanitize_handoff_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "latest".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Persist a cross-platform clean-slate handoff anchor under `.aria/handoffs/`
/// enriched with live git/workspace state.
pub fn save_context_handoff(workspace: &Path, input: &Value) -> Result<Value, String> {
    let goal = input
        .get("goal")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    if goal.is_empty() {
        return Err("goal is required".to_owned());
    }
    let handoff_id = input
        .get("handoff_id")
        .and_then(Value::as_str)
        .map(sanitize_handoff_id)
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("handoff-{secs}")
        });
    let source_platform = input
        .get("source_platform")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_owned();

    let live = collect_live_workspace_state(workspace);
    let saved_at_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let bundle = json!({
        "handoff_id": handoff_id,
        "saved_at_unix": saved_at_unix,
        "source_platform": source_platform,
        "goal": goal,
        "decisions": string_list_field(input, "decisions"),
        "verified_facts": string_list_field(input, "verified_facts"),
        "modified_files": string_list_field(input, "modified_files"),
        "open_issues": string_list_field(input, "open_issues"),
        "next_steps": string_list_field(input, "next_steps"),
        "workspace_snapshot": live,
    });

    let dir = workspace.join(".aria").join("handoffs");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create .aria/handoffs failed: {e}"))?;
    let serialized =
        serde_json::to_string_pretty(&bundle).map_err(|e| format!("serialize handoff: {e}"))?;
    let named_path = dir.join(format!("{handoff_id}.json"));
    let latest_path = dir.join("latest.json");
    std::fs::write(&named_path, &serialized).map_err(|e| format!("write handoff failed: {e}"))?;
    std::fs::write(&latest_path, &serialized).map_err(|e| format!("write latest handoff: {e}"))?;

    Ok(json!({
        "ok": true,
        "handoff_id": handoff_id,
        "path": format!(".aria/handoffs/{handoff_id}.json"),
        "latest_path": ".aria/handoffs/latest.json",
        "bundle": bundle,
    }))
}

fn format_handoff_markdown(bundle: &Value, live: &Value) -> String {
    let mut lines = vec![
        "# Clean-Slate Context Handoff".to_owned(),
        format!(
            "- **Handoff ID**: `{}` (from `{}`)",
            bundle
                .get("handoff_id")
                .and_then(Value::as_str)
                .unwrap_or("latest"),
            bundle
                .get("source_platform")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ),
        format!(
            "- **Goal**: {}",
            bundle.get("goal").and_then(Value::as_str).unwrap_or("")
        ),
    ];

    for (label, key) in [
        ("Key Decisions", "decisions"),
        ("Verified Facts", "verified_facts"),
        ("Modified Files", "modified_files"),
        ("Open Issues / Errors", "open_issues"),
        ("Next Steps", "next_steps"),
    ] {
        let items = string_list_field(bundle, key);
        if !items.is_empty() {
            lines.push(format!("\n## {label}"));
            for item in items {
                lines.push(format!("- {item}"));
            }
        }
    }

    let branch = live.get("git_branch").and_then(Value::as_str).unwrap_or("");
    let status = live
        .get("git_status_short")
        .and_then(Value::as_str)
        .unwrap_or("");
    let diff_stat = live
        .get("git_diff_stat")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !branch.is_empty() || !status.is_empty() || !diff_stat.is_empty() {
        lines.push("\n## Live Workspace State".to_owned());
        if !branch.is_empty() {
            lines.push(format!("- **Branch**: `{branch}`"));
        }
        if !status.is_empty() {
            lines.push(format!("```text\n{status}\n```"));
        }
        if !diff_stat.is_empty() {
            lines.push(format!("```text\n{diff_stat}\n```"));
        }
    }
    lines.join("\n")
}

/// Load a saved clean-slate handoff anchor and merge it with live workspace state
/// so a fresh chat session on any platform can resume without context rot.
pub fn load_context_handoff(workspace: &Path, handoff_id: Option<&str>) -> Result<Value, String> {
    let id = handoff_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_handoff_id)
        .unwrap_or_else(|| "latest".to_owned());
    let path = workspace
        .join(".aria")
        .join("handoffs")
        .join(format!("{id}.json"));
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read handoff {}: {e}", path.display()))?;
    let bundle: Value =
        serde_json::from_str(&raw).map_err(|e| format!("invalid handoff json: {e}"))?;
    let live = collect_live_workspace_state(workspace);
    let handoff_prompt = format_handoff_markdown(&bundle, &live);
    Ok(json!({
        "ok": true,
        "handoff": bundle,
        "live_workspace": live,
        "handoff_prompt": handoff_prompt,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_middle_messages_when_over_budget() {
        let mut msgs = vec![json!({"role": "system", "content": "sys"})];
        for i in 0..10 {
            msgs.push(json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("turn {i}: {}", "x".repeat(400))
            }));
        }
        let changed = compact_messages_if_needed(&mut msgs, 300, 4);
        assert!(changed);
        assert_eq!(msgs.len(), 6); // 1 system + 1 compacted summary + 4 recent
        assert_eq!(msgs[0]["content"], "sys");
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("Auto-compacted earlier context: 6 message(s)"));
        assert!(msgs[5]["content"].as_str().unwrap().starts_with("turn 9:"));
    }

    #[test]
    fn preserves_working_set_files_and_errors_across_compaction() {
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "function": {
                        "name": "edit_file",
                        "arguments": {"path": "src/lib.rs", "old_string": "a", "new_string": "b"}
                    }
                }]
            }),
            json!({"role": "tool", "content": "{\"ok\":false,\"error\":\"test failed in lib.rs\"}"}),
        ];
        for i in 0..8 {
            msgs.push(json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("msg {i}: {}", "y".repeat(300))
            }));
        }
        assert!(compact_messages_if_needed(&mut msgs, 250, 3));
        let summary = msgs[1]["content"].as_str().unwrap();
        assert!(summary.contains("[Working Set]"));
        assert!(summary.contains("Edited files: src/lib.rs"));
        assert!(summary.contains("Latest failure:"));
    }

    #[test]
    fn leaves_short_conversations_untouched() {
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hello"}),
        ];
        assert!(!compact_messages_if_needed(&mut msgs, 4000, 4));
        assert_eq!(msgs.len(), 2);
    }

    #[test]
    fn never_orphans_tool_result_messages_and_summarizes_dropped_tool_calls() {
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": format!("inspect {}", "a".repeat(300))}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"function": {"name": "read_file", "arguments": {"path": "a.rs"}}}]
            }),
            json!({"role": "tool", "content": format!("file a {}", "b".repeat(300))}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"function": {"name": "edit_file", "arguments": {"path": "a.rs"}}}]
            }),
            json!({"role": "tool", "content": "edited ok"}),
            json!({"role": "assistant", "content": "done"}),
        ];
        // keep_recent=2 would naively land on index 5 (`role: "tool"`), orphaning it from index 4.
        assert!(compact_messages_if_needed(&mut msgs, 80, 2));
        // After system + summary, the first kept message must be index 4 (`assistant` with tool_calls),
        // never an orphaned `tool` message.
        assert_eq!(msgs[2]["role"], "assistant");
        assert!(msgs[2].get("tool_calls").is_some());
        assert_eq!(msgs[3]["role"], "tool");
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("called tools: read_file"));
    }

    #[test]
    fn evicts_stale_read_file_results_after_edit_or_reread() {
        let long_old = format!("fn old() {{\n{}\n}}", "let x = 1;\n".repeat(40));
        let long_new = format!("fn new() {{\n{}\n}}", "let y = 2;\n".repeat(40));
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": {"path": "src/app.rs"}}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": long_old}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c2", "function": {"name": "edit_file", "arguments": {"path": "src/app.rs"}}}]
            }),
            json!({"role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}"}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c3", "function": {"name": "read_file", "arguments": {"path": "src/app.rs"}}}]
            }),
            json!({"role": "tool", "tool_call_id": "c3", "content": long_new.clone()}),
        ];

        let evicted = evict_stale_tool_results(&mut msgs);
        assert_eq!(evicted, 1);
        assert!(msgs[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("[evicted stale read_file for src/app.rs: superseded by later edit_file"));
        assert_eq!(msgs[6]["content"].as_str().unwrap(), long_new);
    }

    #[test]
    fn saves_and_loads_clean_slate_handoff_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let saved = save_context_handoff(
            ws,
            &json!({
                "handoff_id": "auth-refactor",
                "source_platform": "cursor",
                "goal": "Finish OAuth2 PKCE token refresh",
                "decisions": ["Use short-lived access tokens with refresh rotation"],
                "verified_facts": ["cargo test engine::auth passes"],
                "modified_files": ["src/auth.rs"],
                "open_issues": ["Need integration test for expired refresh token"],
                "next_steps": ["Add test_expired_refresh_token in tests/auth_test.rs"]
            }),
        )
        .unwrap();
        assert_eq!(saved["ok"], true);
        assert!(ws.join(".aria/handoffs/auth-refactor.json").is_file());
        assert!(ws.join(".aria/handoffs/latest.json").is_file());

        let loaded = load_context_handoff(ws, None).unwrap();
        assert_eq!(loaded["ok"], true);
        assert_eq!(loaded["handoff"]["source_platform"], "cursor");
        let prompt = loaded["handoff_prompt"].as_str().unwrap();
        assert!(prompt.contains("Finish OAuth2 PKCE token refresh"));
        assert!(prompt.contains("Use short-lived access tokens"));
        assert!(prompt.contains("src/auth.rs"));
    }

    #[test]
    fn evicts_duplicate_reruns_and_compacts_openai_payload() {
        let log1 = format!("FAIL test_a\n{}", "trace line\n".repeat(40));
        let log2 = "PASS test_a (0.12s)".to_owned();
        let mut body = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "system", "content": "sys"},
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "r1", "function": {"name": "run_command", "arguments": "{\"command\":\"pytest -q\"}"}}]
                },
                {"role": "tool", "tool_call_id": "r1", "content": log1},
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "r2", "function": {"name": "run_command", "arguments": {"command": "pytest -q"}}}]
                },
                {"role": "tool", "tool_call_id": "r2", "content": log2}
            ]
        });

        let (evicted, compacted) = compact_openai_request_body(&mut body, 24_000, 8);
        assert_eq!(evicted, 1);
        assert!(!compacted);
        let first_tool = body["messages"][2]["content"].as_str().unwrap();
        assert!(first_tool.starts_with("[evicted stale run_command (identical re-run)"));
        assert_eq!(body["messages"][4]["content"], "PASS test_a (0.12s)");
    }

    #[test]
    fn evicts_stale_anthropic_tool_results_for_claude_code() {
        let old_file = format!("fn main() {{\n{}\n}}", "println!(\"old\");\n".repeat(30));
        let mut body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {
                    "role": "assistant",
                    "content": [{"type": "tool_use", "id": "tu_1", "name": "Read", "input": {"file_path": "src/main.rs"}}]
                },
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "tu_1", "content": old_file}]
                },
                {
                    "role": "assistant",
                    "content": [{"type": "tool_use", "id": "tu_2", "name": "Edit", "input": {"file_path": "src/main.rs", "old_string": "old", "new_string": "new"}}]
                },
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "tu_2", "content": "ok"}]
                }
            ]
        });

        let (evicted, _) = compact_anthropic_request_body(&mut body, 24_000, 8);
        assert_eq!(evicted, 1);
        let replaced = body["messages"][1]["content"][0]["content"]
            .as_str()
            .unwrap();
        assert!(
            replaced.starts_with("[evicted stale Read for src/main.rs: superseded by later Edit")
        );
    }

    #[test]
    fn compacts_anthropic_messages_when_over_budget_preserving_tool_pairs() {
        let mut body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "user", "content": format!("task {}", "a".repeat(300))},
                {
                    "role": "assistant",
                    "content": [{"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "src/auth.rs"}}]
                },
                {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "t1", "content": format!("ok {}", "b".repeat(300))}]
                },
                {"role": "assistant", "content": "updated auth.rs"},
                {"role": "user", "content": "now check tests"},
                {"role": "assistant", "content": "running tests"}
            ]
        });
        let (_evicted, compacted) = compact_anthropic_request_body(&mut body, 100, 2);
        assert!(compacted);
        let out = body["messages"].as_array().unwrap();
        assert_eq!(out[0]["role"], "user");
        assert!(out[0]["content"]
            .as_str()
            .unwrap()
            .contains("[Working Set] Edited files: src/auth.rs"));
        assert_eq!(out[1]["role"], "assistant");
        assert_eq!(out[2]["role"], "user");
        assert!(!anthropic_has_tool_result(&out[2]));
    }

    #[test]
    fn truncates_oversized_single_tool_output_preserving_head_and_tail() {
        let huge = format!("HEAD_START\n{}\nTAIL_END", "log line\n".repeat(2000));
        let mut body = json!({
            "model": "gpt-4o",
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "run_command", "arguments": {"command": "cargo test"}}}]},
                {"role": "tool", "tool_call_id": "c1", "content": huge}
            ]
        });

        let (evicted_or_clipped, _) = compact_openai_request_body(&mut body, 24_000, 8);
        assert_eq!(evicted_or_clipped, 1);
        let clipped = body["messages"][2]["content"].as_str().unwrap();
        assert!(clipped.starts_with("HEAD_START\n"));
        assert!(clipped.ends_with("\nTAIL_END"));
        assert!(clipped.contains("Aria oversized-output guard"));
    }

    #[test]
    fn contract_matches_shared_stale_eviction_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/stale_eviction_contract.json"
        ))
        .unwrap();
        let path = fixture["stale_read_path"].as_str().unwrap();
        let stale_read = fixture["stale_read_content"].as_str().unwrap();
        let cmd = fixture["repeat_command"].as_str().unwrap();
        let old_out = fixture["repeat_command_old_output"].as_str().unwrap();
        let new_out = fixture["repeat_command_new_output"].as_str().unwrap();
        let expected_count = fixture["expected_evicted_count"].as_u64().unwrap() as usize;
        let expected_prefix = fixture["expected_evicted_prefix"].as_str().unwrap();

        let mut msgs = vec![
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": {"path": path}}}]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": stale_read}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c2", "function": {"name": "edit_file", "arguments": {"path": path}}}]}),
            json!({"role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c3", "function": {"name": "run_command", "arguments": {"command": cmd}}}]}),
            json!({"role": "tool", "tool_call_id": "c3", "content": old_out}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c4", "function": {"name": "run_command", "arguments": {"command": cmd}}}]}),
            json!({"role": "tool", "tool_call_id": "c4", "content": new_out}),
        ];

        let evicted = evict_stale_tool_results(&mut msgs);
        assert_eq!(evicted, expected_count);
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .starts_with(expected_prefix));
        assert!(msgs[5]["content"]
            .as_str()
            .unwrap()
            .starts_with(expected_prefix));
        assert_eq!(msgs[7]["content"].as_str().unwrap(), new_out);
    }

    #[test]
    fn working_set_captures_edited_inspected_and_verification_state() {
        let dropped = vec![
            json!({"role": "assistant", "content": "", "tool_calls": [
                {"id": "c1", "function": {"name": "read_file", "arguments": {"path": "src/lib.rs"}}},
                {"id": "c2", "function": {"name": "multi_edit", "arguments": {"path": "src/main.rs"}}},
                {"id": "c3", "function": {"name": "verify_workspace", "arguments": {}}}
            ]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "{\"ok\":true}"}),
            json!({"role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}"}),
            json!({"role": "tool", "tool_call_id": "c3", "content": "{\"ok\":true,\"data\":{\"exit_code\":0}}"}),
        ];
        let summary = extract_working_set(&dropped);
        assert!(summary.contains("Edited files: src/main.rs"));
        assert!(summary.contains("Inspected files: src/lib.rs"));
        assert!(summary.contains("Latest verification: passed"));
    }

    #[test]
    fn compaction_anchor_restores_plan_todos_handoff_skills_and_verbatim_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::create_dir_all(ws.join(".aria/handoffs")).unwrap();

        // Save open & done plan steps.
        crate::engine::plan::save_plan(
            ws,
            &[
                crate::engine::plan::PlanStep {
                    command: "cargo test".into(),
                    status: "done".into(),
                    last_exit: Some(0),
                    updated_at: 1,
                },
                crate::engine::plan::PlanStep {
                    command: "cargo clippy --workspace".into(),
                    status: "pending".into(),
                    last_exit: None,
                    updated_at: 2,
                },
            ],
        )
        .unwrap();

        // Save open & done todos.
        crate::engine::memory::save_todos(
            ws,
            &[
                crate::engine::memory::TodoItem {
                    text: "Fix auth test".into(),
                    done: false,
                },
                crate::engine::memory::TodoItem {
                    text: "Already done".into(),
                    done: true,
                },
            ],
        )
        .unwrap();

        // Save handoff latest.json.
        std::fs::write(
            ws.join(".aria/handoffs/latest.json"),
            json!({
                "decisions": ["Keep SQLite schema v2"],
                "next_steps": ["Add integration tests"]
            })
            .to_string(),
        )
        .unwrap();

        let big = "x".repeat(400);
        let mut msgs = vec![
            json!({"role": "system", "content": "System prompt"}),
            json!({"role": "user", "content": "Do not edit src/secrets.rs
不要修改数据库迁移"}),
            json!({"role": "assistant", "content": big}),
            json!({"role": "user", "content": format!("More context {big}")}),
            json!({"role": "assistant", "content": big}),
            json!({"role": "user", "content": "Final question"}),
        ];

        let report =
            compact_messages_with_anchor(ws, &mut msgs, 120, 2, &["rust-safety".to_owned()])
                .expect("should compact");

        assert!(report.collapsed_messages >= 2);
        assert!(report.anchor.contains("[Session Anchor]"));
        assert!(report.anchor.contains("cargo clippy --workspace"));
        assert!(!report.anchor.contains("cargo test"));
        assert!(report.anchor.contains("Fix auth test"));
        assert!(!report.anchor.contains("Already done"));
        assert!(report.anchor.contains("Keep SQLite schema v2"));
        assert!(report.anchor.contains("rust-safety"));
        assert!(report.anchor.contains("read_skill"));
        assert!(report.anchor.contains("[User constraints]"));
        assert!(report.anchor.contains("Do not edit src/secrets.rs"));
        assert!(report.anchor.contains("不要修改数据库迁移"));
        assert!(report.anchor.chars().count() <= ANCHOR_TOTAL_MAX_CHARS + 20);

        // Inserted right after the compaction summary system message.
        assert_eq!(msgs[1]["role"], "system");
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("[Auto-compacted"));
        assert_eq!(msgs[2]["role"], "system");
        assert!(msgs[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("[Session Anchor]"));

        // No orphan tool messages right after system messages.
        assert_ne!(msgs[3]["role"], "tool");
    }
}
