//! Provider response/schema decoding; transport and credentials belong to the host.
use crate::ToolCall;
use serde_json::{json, Value};

/// Extract assistant text and native tool calls from an Ollama `/api/chat` response.
#[allow(dead_code)]
pub fn parse_ollama_turn(body: &str) -> Result<(String, Vec<ToolCall>), String> {
    let val: Value = serde_json::from_str(body).map_err(|e| format!("Invalid Ollama JSON: {e}"))?;
    let msg = val.get("message").ok_or("Missing message in response")?;
    let content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let calls = extract_ollama_tool_calls(msg);
    Ok((content, calls))
}

fn extract_ollama_tool_calls(msg: &Value) -> Vec<ToolCall> {
    msg.get("tool_calls")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let func = item.get("function")?;
                    let name = func.get("name")?.as_str()?.to_owned();
                    let arguments = func.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    Some(ToolCall { name, arguments })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse one NDJSON line from a streaming Ollama `/api/chat` response into `(delta, tool_calls, done)`.
pub fn parse_ollama_stream_line(line: &str) -> Option<(String, Vec<ToolCall>, bool)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let done = val.get("done").and_then(Value::as_bool).unwrap_or(false);
    let msg = val.get("message");
    let content = msg
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let calls = msg.map(extract_ollama_tool_calls).unwrap_or_default();
    Some((content, calls, done))
}

pub fn parse_openai_turn(body: &str) -> Result<(String, Vec<(String, ToolCall)>), String> {
    let val: Value = serde_json::from_str(body).map_err(|e| format!("Invalid cloud JSON: {e}"))?;
    let msg = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .ok_or("Missing choices[0].message in response")?;
    let content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let calls = msg
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    let id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("call_{idx}"));
                    let func = item.get("function")?;
                    let name = func.get("name")?.as_str()?.to_owned();
                    let arguments = match func.get("arguments") {
                        Some(Value::String(raw)) => {
                            serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
                        }
                        Some(other) => other.clone(),
                        None => json!({}),
                    };
                    Some((id, ToolCall { name, arguments }))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((content, calls))
}

pub fn parse_messages_turn(raw: &str) -> Result<(String, Vec<(String, ToolCall)>), String> {
    let val: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut text_parts = Vec::new();
    let mut calls = Vec::new();
    for block in val["content"].as_array().into_iter().flatten() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        text_parts.push(t.to_owned());
                    }
                }
            }
            Some("tool_use") => {
                if let (Some(id), Some(name)) = (
                    block.get("id").and_then(Value::as_str),
                    block.get("name").and_then(Value::as_str),
                ) {
                    calls.push((
                        id.to_owned(),
                        ToolCall {
                            name: name.to_owned(),
                            arguments: block.get("input").cloned().unwrap_or_else(|| json!({})),
                        },
                    ));
                }
            }
            _ => {}
        }
    }
    Ok((text_parts.join("\n"), calls))
}

pub fn parse_gemini_turn(raw: &str) -> Result<(String, Vec<ToolCall>), String> {
    let val: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid JSON: {e}"))?;
    let parts = val["candidates"]
        .get(0)
        .and_then(|c| c["content"]["parts"].as_array())
        .ok_or("Missing candidates[0].content.parts in response")?;
    let mut text_parts = Vec::new();
    let mut calls = Vec::new();
    for part in parts {
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            if !t.is_empty() {
                text_parts.push(t.to_owned());
            }
        }
        if let Some(fc) = part.get("functionCall") {
            if let Some(name) = fc.get("name").and_then(Value::as_str) {
                calls.push(ToolCall {
                    name: name.to_owned(),
                    arguments: fc.get("args").cloned().unwrap_or_else(|| json!({})),
                });
            }
        }
    }
    Ok((text_parts.join("\n"), calls))
}

pub fn messages_tool_schemas(all_schemas: &Value) -> Vec<Value> {
    all_schemas
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let func = item.get("function")?;
            Some(json!({
                "name": func.get("name")?.as_str()?,
                "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                "input_schema": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            }))
        })
        .collect()
}

pub fn gemini_tool_schemas(all_schemas: &Value) -> Vec<Value> {
    let decls: Vec<Value> = all_schemas
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let func = item.get("function")?;
            Some(json!({
                "name": func.get("name")?.as_str()?,
                "description": func.get("description").and_then(Value::as_str).unwrap_or(""),
                "parameters": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            }))
        })
        .collect();
    vec![json!({ "functionDeclarations": decls })]
}

/// Parse one SSE `data: ...` payload for OpenAI-compatible chat completions.
pub fn parse_openai_sse_data(data: &str) -> Option<(String, bool)> {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return Some((String::new(), true));
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let delta = val
        .get("choices")?
        .get(0)?
        .get("delta")?
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let done = val
        .get("choices")?
        .get(0)?
        .get("finish_reason")
        .is_some_and(|r| !r.is_null());
    Some((delta, done))
}

/// Parse one SSE `data: ...` payload for Anthropic Messages API.
pub fn parse_anthropic_sse_data(data: &str) -> Option<(String, bool)> {
    let val: Value = serde_json::from_str(data.trim()).ok()?;
    match val.get("type").and_then(Value::as_str)? {
        "content_block_delta" => {
            let text = val
                .get("delta")?
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            Some((text, false))
        }
        "message_stop" => Some((String::new(), true)),
        _ => None,
    }
}

/// Parse one SSE `data: ...` payload for Gemini `streamGenerateContent?alt=sse`.
pub fn parse_gemini_sse_data(data: &str) -> Option<(String, bool)> {
    let val: Value = serde_json::from_str(data.trim()).ok()?;
    let candidate = val.get("candidates")?.get(0)?;
    let text = candidate
        .get("content")?
        .get("parts")?
        .as_array()?
        .iter()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<String>();
    let done = candidate.get("finishReason").is_some_and(|r| !r.is_null());
    Some((text, done))
}
