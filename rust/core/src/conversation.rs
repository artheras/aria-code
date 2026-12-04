//! Prompt-history construction and bounded Unicode tool-output presentation.
use serde_json::{json, Value};

/// Build the initial OpenAI/Ollama message list with optional prior `(role, content)` turns.
pub fn build_agent_messages(
    system_prompt: String,
    history: &[(String, String)],
    prompt: &str,
) -> Vec<Value> {
    let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
    for (role, content) in history {
        if (role == "user" || role == "assistant") && !content.trim().is_empty() {
            messages.push(json!({ "role": role, "content": content }));
        }
    }
    messages.push(json!({ "role": "user", "content": prompt }));
    messages
}

pub fn clip_tool_output(output: &Value, max_chars: usize) -> String {
    let raw = output.to_string();
    let count = raw.chars().count();
    if count <= max_chars {
        return raw;
    }
    let head_len = max_chars * 2 / 3;
    let tail_len = max_chars / 4;
    let head: String = raw.chars().take(head_len).collect();
    let tail: String = raw.chars().skip(count.saturating_sub(tail_len)).collect();
    format!(
        "{head}\n...[truncated {} chars]...\n{tail}",
        count - head_len - tail_len
    )
}
