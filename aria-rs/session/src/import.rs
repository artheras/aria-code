//! Text-only external session recognition. No paths, IDs, tools or IO authority
//! cross this boundary. Hosts validate and save a new independent conversation.
use serde_json::{json, Value};
use std::collections::HashSet;

const MAX_BODY: usize = 16 << 20;
const MAX_LINE: usize = 4 << 20;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn role_ok(role: &str) -> bool {
    matches!(role, "user" | "assistant" | "system")
}

fn content_text(raw: &Value) -> String {
    if let Some(s) = raw.as_str() {
        return s.trim().into();
    }
    raw.as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            if let Some(s) = part.as_str() {
                return (!s.trim().is_empty()).then(|| s.trim().to_owned());
            }
            ["text", "input_text", "output_text"]
                .iter()
                .find_map(|key| {
                    let s = text(&part[key]).trim();
                    (!s.is_empty()).then(|| s.to_owned())
                })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn chatgpt(conv: &Value) -> Option<Value> {
    let mapping = conv.get("mapping")?.as_object()?;
    if mapping.is_empty() {
        return None;
    }
    let mut ids = Vec::new();
    let mut visited = HashSet::new();
    let mut current = text(&conv["current_node"]);
    while !current.is_empty() && visited.insert(current) {
        ids.push(current);
        current = mapping
            .get(current)
            .map(|node| text(&node["parent"]))
            .unwrap_or("");
    }
    ids.reverse();
    if ids.is_empty() {
        ids = mapping.keys().map(String::as_str).collect();
        ids.sort_unstable();
    }
    let mut messages = Vec::new();
    for id in ids {
        let Some(node) = mapping.get(id) else {
            continue;
        };
        let msg = &node["message"];
        let role = text(&msg["author"]["role"]);
        if !role_ok(role) {
            continue;
        }
        let mut body = content_text(&msg["content"]["parts"]);
        if body.is_empty() {
            body = content_text(&msg["content"]["text"]);
        }
        if !body.is_empty() {
            messages.push(json!({"role":role,"content":body}));
        }
    }
    if messages.is_empty() {
        return None;
    }
    let mut metadata = json!({"source":"chatgpt"});
    let title = text(&conv["title"]).trim();
    if !title.is_empty() {
        let mut capped: String = title.chars().take(200).collect();
        if title.chars().count() > 200 {
            capped.push_str("\n[display truncated]");
        }
        metadata["title"] = json!(capped);
    }
    Some(json!({"messages":messages,"metadata":metadata}))
}

/// Recognize ChatGPT trees and Claude Code/Codex JSONL; return None for native
/// snapshots or unrecognized data so the host can run its existing decoder.
/// Oversized JSONL records fail instead of silently importing a partial prefix.
pub fn external_session(body: &str) -> Result<Option<Value>, String> {
    let body = body.trim();
    if body.is_empty() || body.len() > MAX_BODY {
        return Err("session import must contain 1 byte to 16 MiB of JSON".into());
    }
    if let Ok(root) = serde_json::from_str::<Value>(body) {
        match &root {
            Value::Object(_) => {
                if let Some(found) = chatgpt(&root) {
                    return Ok(Some(found));
                }
            }
            Value::Array(conversations)
                if conversations.iter().all(|v| v.is_object() || v.is_null()) =>
            {
                if let Some(found) = conversations.iter().find_map(chatgpt) {
                    return Ok(Some(found));
                }
            }
            _ => {}
        }
    }
    let mut messages = Vec::new();
    let mut source = "";
    for raw in body.split('\n') {
        if raw.len() >= MAX_LINE {
            if !messages.is_empty() {
                return Err("external session JSONL record exceeds 4 MiB".into());
            }
            return Ok(None);
        }
        let line = raw.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = text(&row["type"]);
        let (message, origin) =
            if matches!(kind, "user" | "assistant") && row["message"].is_object() {
                (&row["message"], "claude_code")
            } else if kind == "response_item" && row["payload"].is_object() {
                (&row["payload"], "codex")
            } else {
                continue;
            };
        let mut role = text(&message["role"]);
        if role.is_empty() && origin == "claude_code" {
            role = kind;
        }
        let body = content_text(&message["content"]);
        if role_ok(role) && !body.is_empty() {
            messages.push(json!({"role":role,"content":body}));
            if source.is_empty() {
                source = origin;
            }
        }
    }
    Ok((!messages.is_empty()).then(|| json!({"messages":messages,"metadata":{"source":source}})))
}
