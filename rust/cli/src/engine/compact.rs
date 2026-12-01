//! Native context auto-compaction for long multi-turn coding sessions.
//!
//! Keeps the system prompt and the most recent turns intact while collapsing older
//! middle turns into a bounded structured summary when estimated token usage exceeds
//! the configured context budget.

use serde_json::{json, Value};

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
                    let priority = if names
                        .iter()
                        .any(|n| matches!(*n, "write_file" | "edit_file" | "bash" | "run_command"))
                    {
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

/// Extract a compact `[Working Set]` preserving edited file paths and the latest error snippet.
fn extract_working_set(dropped: &[Value]) -> String {
    let mut edited_files: Vec<String> = Vec::new();
    let mut latest_error: Option<String> = None;

    for msg in dropped {
        if let Some(calls) = msg.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let fn_obj = call.get("function");
                let name = fn_obj
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if matches!(name, "write_file" | "edit_file" | "multi_edit") {
                    if let Some(args) = fn_obj.and_then(|f| f.get("arguments")) {
                        let parsed: Option<Value> = if let Some(s) = args.as_str() {
                            serde_json::from_str(s).ok()
                        } else {
                            Some(args.clone())
                        };
                        if let Some(p) = parsed
                            .as_ref()
                            .and_then(|v| v.get("path"))
                            .and_then(Value::as_str)
                        {
                            let p_str = p.to_owned();
                            if !edited_files.contains(&p_str) {
                                edited_files.push(p_str);
                            }
                        }
                    }
                }
            }
        }
        if msg.get("role").and_then(Value::as_str) == Some("tool") {
            let txt = msg.get("content").and_then(Value::as_str).unwrap_or("");
            let lc = txt.to_ascii_lowercase();
            if lc.contains("\"ok\":false") || lc.contains("failed") || lc.contains("error") {
                let clip: String = txt.chars().take(160).collect();
                latest_error = Some(clip);
            }
        }
    }

    let mut parts = Vec::new();
    if !edited_files.is_empty() {
        parts.push(format!("Edited files: {}", edited_files.join(", ")));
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
}
