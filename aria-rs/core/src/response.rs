//! Provider response/schema decoding; transport and credentials belong to the host.
use crate::ToolCall;
use serde_json::{json, Value};

/// Extract assistant text and native tool calls from an Ollama `/api/chat` response.
///
/// Some local models (notably qwen2.5-coder on Ollama) put tool calls as bare
/// JSON in `message.content` instead of structured `message.tool_calls`
/// (ollama/ollama#12174). When `tool_calls` is empty, well-shaped JSON in
/// content is promoted so a stock `ollama_url` works without a sidecar.
#[allow(dead_code)]
pub fn parse_ollama_turn(body: &str) -> Result<(String, Vec<ToolCall>), String> {
    let val: Value = serde_json::from_str(body).map_err(|e| format!("Invalid Ollama JSON: {e}"))?;
    let msg = val.get("message").ok_or("Missing message in response")?;
    let mut content = msg
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut calls = extract_ollama_tool_calls(msg);
    if calls.is_empty() {
        if let Some(promoted) = promote_tool_calls_from_content(&content) {
            calls = promoted;
            content.clear();
        }
    }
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
                    let arguments = match func.get("arguments") {
                        Some(Value::String(raw)) => {
                            serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
                        }
                        Some(other) => other.clone(),
                        None => json!({}),
                    };
                    Some(ToolCall { name, arguments })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Promote bare / XML / fenced tool-call JSON from assistant content.
pub fn promote_tool_calls_from_content(content: &str) -> Option<Vec<ToolCall>> {
    let text = content.trim();
    if text.is_empty() {
        return None;
    }
    let mut candidates: Vec<String> = Vec::new();
    let xml = regex_xml_tool_calls(text);
    if !xml.is_empty() {
        candidates = xml;
    } else {
        let fences = regex_fenced_blocks(text);
        if !fences.is_empty() {
            candidates = fences;
        } else {
            candidates.push(text.to_owned());
        }
    }
    let mut calls = Vec::new();
    for candidate in candidates {
        for value in json_values(&candidate) {
            push_tool_calls(&value, &mut calls);
        }
    }
    if calls.is_empty() {
        None
    } else {
        Some(calls)
    }
}

fn regex_xml_tool_calls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<tool_call>") {
        let after = &rest[start + "<tool_call>".len()..];
        let Some(end) = after.find("</tool_call>") else {
            break;
        };
        out.push(after[..end].trim().to_owned());
        rest = &after[end + "</tool_call>".len()..];
    }
    out
}

fn regex_fenced_blocks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let after = after
            .strip_prefix("json")
            .unwrap_or(after)
            .trim_start_matches('\r');
        let after = after.strip_prefix('\n').unwrap_or(after);
        let Some(end) = after.find("```") else {
            break;
        };
        let block = after[..end].trim();
        if !block.is_empty() {
            out.push(block.to_owned());
        }
        rest = &after[end + 3..];
    }
    out
}

fn json_values(text: &str) -> Vec<Value> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' || bytes[i] == b'[' {
            if let Some(end) = json_end(bytes, i) {
                if let Ok(value) = serde_json::from_slice::<Value>(&bytes[i..end]) {
                    out.push(value);
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn json_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut stack: Vec<u8> = Vec::new();
    let mut in_string = false;
    let mut escape = false;
    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'}' | b']' => {
                if stack.last().copied() != Some(b) {
                    return None;
                }
                stack.pop();
                if stack.is_empty() {
                    return Some(start + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn push_tool_calls(value: &Value, out: &mut Vec<ToolCall>) {
    match value {
        Value::Array(items) => {
            for item in items {
                push_tool_calls(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(call) = parse_tool_call_object(map) {
                out.push(call);
            }
        }
        _ => {}
    }
}

fn parse_tool_call_object(map: &serde_json::Map<String, Value>) -> Option<ToolCall> {
    if let Some(Value::Object(nested)) = map.get("function") {
        return parse_tool_call_object(nested);
    }
    let name = map
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| map.get("function").and_then(Value::as_str))?
        .trim();
    if name.is_empty() {
        return None;
    }
    let raw_args = map.get("arguments").or_else(|| map.get("parameters"))?;
    let arguments = match raw_args {
        Value::Null => json!({}),
        Value::Object(_) => raw_args.clone(),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed == "null" {
                json!({})
            } else {
                serde_json::from_str(trimmed).unwrap_or_else(|_| json!({ "_raw": raw }))
            }
        }
        _ => return None,
    };
    Some(ToolCall {
        name: name.to_owned(),
        arguments,
    })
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
        // Thought summaries (`"thought": true`) are not answer text.
        let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            if !t.is_empty() && !is_thought {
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
        .filter(|part| part.get("thought").and_then(Value::as_bool) != Some(true))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<String>();
    let done = candidate.get("finishReason").is_some_and(|r| !r.is_null());
    Some((text, done))
}

#[cfg(test)]
mod thought_summary_tests {
    use super::*;

    #[test]
    fn gemini_turn_skips_thought_summary_parts() {
        let raw = json!({"candidates": [{"content": {"parts": [
            {"text": "internal summary", "thought": true},
            {"text": "visible answer"},
            {"functionCall": {"name": "read_file", "args": {"path": "a.rs"}}}
        ]}}]})
        .to_string();
        let (content, calls) = parse_gemini_turn(&raw).unwrap();
        assert_eq!(content, "visible answer");
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn gemini_sse_skips_thought_summary_parts() {
        let data = json!({"candidates": [{"content": {"parts": [
            {"text": "internal summary", "thought": true},
            {"text": "visible"}
        ]}}]})
        .to_string();
        assert_eq!(
            parse_gemini_sse_data(&data),
            Some(("visible".into(), false))
        );
    }
}
