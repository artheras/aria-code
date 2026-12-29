//! Saved messages and cached provider content. Pure conversion: no tools are
//! dispatched and missing results remain explicitly interrupted/unknown.
use base64::{engine::general_purpose, Engine};
use serde_json::{json, Value};

pub const MAX_REQUEST_BYTES: usize = 32 << 20;
pub const MAX_RESPONSE_BYTES: usize = 64 << 20;
const INTERRUPTED: &str = "operation was not executed or was interrupted";

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

// Go's standard decoder ignores CR/LF and permits nonzero trailing pad bits.
// Canonicalize encoded bytes when returning the SDK's JSON representation.
fn decode(value: &str) -> Result<String, String> {
    let engine = general_purpose::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        general_purpose::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    let clean: Vec<u8> = value
        .bytes()
        .filter(|b| !matches!(b, b'\r' | b'\n'))
        .collect();
    let bytes = engine.decode(clean).map_err(|_| "invalid base64 data")?;
    if bytes.len() > 8 << 20 {
        return Err("attachment exceeds 8 MiB".into());
    }
    Ok(general_purpose::STANDARD.encode(bytes))
}

fn inline_part(mime: &str, data: &str) -> Result<Value, String> {
    if mime.is_empty() || data.len() > 12 << 20 {
        return Err("attachment MIME type missing or data exceeds limit".into());
    }
    let encoded =
        decode(data).map_err(|_| "invalid attachment base64 data or attachment exceeds 8 MiB")?;
    Ok(json!({"inlineData":{"mimeType":mime,"data":encoded}}))
}

fn attachment_parts(value: &Value) -> Result<Vec<Value>, String> {
    if value.is_null() {
        return Ok(vec![]);
    }
    if let Some(value) = value.as_str() {
        return Ok(if value.is_empty() {
            vec![]
        } else {
            vec![json!({"text":value})]
        });
    }
    let blocks = value
        .as_array()
        .ok_or("saved message content must be text or attachment blocks")?;
    let mut parts = Vec::new();
    for block in blocks {
        if !block.is_object() {
            return Err("invalid saved attachment block".into());
        }
        match text(&block["type"]) {
            "text" | "input_text" => {
                let value = block["text"]
                    .as_str()
                    .ok_or("saved text block is invalid")?;
                parts.push(json!({"text":value}));
            }
            "image_url" | "input_image" => {
                let uri = if block["image_url"].is_object() {
                    text(&block["image_url"]["url"])
                } else {
                    text(&block["image_url"])
                };
                if uri.is_empty() {
                    return Err("saved image has no URL".into());
                }
                if let Some(data) = uri.strip_prefix("data:") {
                    let (mime, encoded) = data
                        .split_once(";base64,")
                        .ok_or("image data URL must use base64")?;
                    parts.push(inline_part(mime, encoded)?);
                } else if uri.starts_with("https://") || uri.starts_with("gs://") {
                    parts.push(json!({"fileData":{"fileUri":uri,"mimeType":"image/jpeg"}}));
                } else {
                    return Err("unsupported saved image URL".into());
                }
            }
            "image" | "document" => {
                let source = &block["source"];
                if !source.is_object() || source["type"] != "base64" {
                    return Err("unsupported saved attachment source".into());
                }
                parts.push(inline_part(
                    text(&source["media_type"]),
                    text(&source["data"]),
                )?);
            }
            other => return Err(format!("unsupported saved attachment block: {other}")),
        }
    }
    Ok(parts)
}

fn interrupted(call: &Value) -> Value {
    let mut response = json!({"response":{"success":false,"error":INTERRUPTED}});
    for key in ["id", "name"] {
        if !text(&call[key]).is_empty() {
            response[key] = call[key].clone();
        }
    }
    json!({"functionResponse":response})
}

fn identity(call: &Value) -> Value {
    json!({"id":text(&call["id"]),"name":text(&call["name"])})
}

/// Match the retained SDK's final pending-call settlement, including duplicate
/// IDs/names in old snapshots. This produces failed results, never tool effects.
fn settle(contents: &mut Vec<Value>) {
    let mut pending: Vec<Value> = Vec::new();
    for content in contents.iter() {
        for part in content["parts"].as_array().into_iter().flatten() {
            if part["functionCall"].is_object() {
                pending.push(identity(&part["functionCall"]));
            }
            let response = &part["functionResponse"];
            if response.is_object() {
                if let Some(index) = pending.iter().position(|call| {
                    text(&call["name"]) == text(&response["name"])
                        && (text(&call["id"]).is_empty()
                            || text(&call["id"]) == text(&response["id"]))
                }) {
                    pending.remove(index);
                }
            }
        }
    }
    if !pending.is_empty() {
        contents.push(
            json!({"role":"user","parts":pending.iter().map(interrupted).collect::<Vec<_>>()}),
        );
    }
}

/// Restore canonical provider content after the host's SDK decoder. Preserve
/// opaque fields, validate saved-role/part invariants and settle interrupted
/// function calls. This never generates new IDs for native cached calls.
pub fn provider_contents(contents: &[Value]) -> Result<Vec<Value>, String> {
    for content in contents {
        if !content.is_object() || !matches!(text(&content["role"]), "user" | "model") {
            return Err("invalid provider content role".into());
        }
        if !content["parts"].is_null() {
            let parts = content["parts"]
                .as_array()
                .ok_or("invalid native provider history")?;
            if parts.iter().any(|part| !part.is_object()) {
                return Err("invalid nil provider part".into());
            }
        }
    }
    let mut restored = contents.to_vec();
    settle(&mut restored);
    Ok(restored)
}

// JSON objects parsed from tool-result strings used float64 numbers in Go.
fn go_numbers(value: &mut Value) {
    match value {
        Value::Number(n) => {
            if let Some(n) = n.as_f64().and_then(serde_json::Number::from_f64) {
                *value = Value::Number(n);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(go_numbers),
        Value::Object(o) => o.values_mut().for_each(go_numbers),
        _ => {}
    }
}

pub fn legacy_contents(
    messages: &[Value],
    mut next_id: impl FnMut() -> Result<String, String>,
) -> Result<Vec<Value>, String> {
    let mut contents = Vec::new();
    let mut pending: Vec<Value> = Vec::new();
    for message in messages {
        if !message.is_null() && !message.is_object() {
            return Err("invalid saved message".into());
        }
        let role = text(&message["role"]);
        if matches!(role, "tool" | "function") {
            let id = text(&message["tool_call_id"]);
            let name = text(&message["name"]);
            let matched = pending.iter().position(|call| {
                (!id.is_empty() && text(&call["id"]) == id)
                    || (id.is_empty() && (name.is_empty() || text(&call["name"]) == name))
            });
            let response = if let Some(value) = message["content"].as_str() {
                match serde_json::from_str::<Value>(value) {
                    Ok(mut object) if object.is_object() => {
                        go_numbers(&mut object);
                        object
                    }
                    _ => json!({"output":value}),
                }
            } else if message["content"].is_object() {
                message["content"].clone()
            } else {
                return Err("invalid legacy tool result".into());
            };
            if let Some(index) = matched {
                let call = pending.remove(index);
                contents.push(json!({"role":"user","parts":[{"functionResponse":{"id":call["id"],"name":call["name"],"response":response}}]}));
            } else {
                let body = super::compact_legacy_json(&response);
                contents.push(
                    json!({"role":"user","parts":[{"text":format!("Result of {name}:\n{body}")}]}),
                );
            }
            continue;
        }
        if !pending.is_empty() {
            contents.push(
                json!({"role":"user","parts":pending.iter().map(interrupted).collect::<Vec<_>>()}),
            );
            pending.clear();
        }
        let mut parts = attachment_parts(&message["content"])?;
        let calls = if message["tool_calls"].is_null() {
            &[][..]
        } else {
            message["tool_calls"]
                .as_array()
                .ok_or("invalid saved tool calls")?
                .as_slice()
        };
        for call in calls {
            if !call.is_object() {
                return Err("invalid saved tool call".into());
            }
            let function = &call["function"];
            if !function.is_object() {
                return Err("invalid saved tool function".into());
            }
            let name = text(&function["name"]);
            if name.is_empty() {
                return Err("saved tool call has no name".into());
            }
            let id = if text(&call["id"]).is_empty() {
                next_id()?
            } else {
                text(&call["id"]).to_owned()
            };
            let args = if let Some(body) = function["arguments"].as_str() {
                let args: Value =
                    serde_json::from_str(body).map_err(|_| "invalid saved tool arguments")?;
                if !args.is_object() {
                    return Err("invalid saved tool arguments".into());
                }
                args
            } else if function["arguments"].is_object() {
                function["arguments"].clone()
            } else {
                return Err("invalid saved tool arguments".into());
            };
            let function = json!({"id":id,"name":name,"args":args});
            let mut part = json!({"functionCall":function});
            if let Some(signature) = call
                .pointer("/extra_content/google/thought_signature")
                .and_then(Value::as_str)
            {
                // Signatures are opaque; preserve their decoded bytes. They do
                // not use the smaller per-attachment payload limit.
                let clean: Vec<u8> = signature
                    .bytes()
                    .filter(|b| !matches!(b, b'\r' | b'\n'))
                    .collect();
                let decoder = general_purpose::GeneralPurpose::new(
                    &base64::alphabet::STANDARD,
                    general_purpose::GeneralPurposeConfig::new()
                        .with_decode_allow_trailing_bits(true),
                );
                part["thoughtSignature"] = json!(general_purpose::STANDARD.encode(
                    decoder
                        .decode(clean)
                        .map_err(|_| "invalid saved tool signature")?
                ));
            }
            parts.push(part);
            pending.push(identity(&function));
        }
        if !parts.is_empty() {
            if role == "system" {
                parts.insert(0, json!({"text":"Saved session instruction:\n"}));
            }
            contents
                .push(json!({"role":if role=="assistant" {"model"} else {"user"},"parts":parts}));
        }
    }
    settle(&mut contents);
    Ok(contents)
}

/// Bounded process bridge for the retained Go SDK adapter. The host supplies a
/// fresh ID prefix; existing saved IDs and snapshots are never rewritten.
pub fn handle_request(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_REQUEST_BYTES {
        return Err("Session history request exceeds 32 MiB".into());
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| "Invalid session history JSON")?;
    let schema = value["schema_version"]
        .as_u64()
        .ok_or("Unsupported session history protocol")?;
    if schema == 3 {
        let body = value["external_body"]
            .as_str()
            .ok_or("invalid external session body")?;
        return bounded_reply(
            json!({"schema_version":3,"external":super::import::external_session(body)?}),
        );
    }
    if schema == 4 {
        let prefix = text(&value["id_prefix"]);
        let mut sequence = 0u64;
        let plan = super::edit::plan(
            text(&value["operation"]),
            &value["snapshot"],
            &value["provider_contents"],
            text(&value["title"]),
            || {
                super::validate_id(prefix)?;
                sequence += 1;
                Ok(format!("{prefix}_{sequence}"))
            },
        )?;
        return bounded_reply(json!({"schema_version":4,"plan":plan}));
    }
    if schema == 5 {
        // Startup restore validates the saved envelope before planning any
        // provider history. The caller has already authorized/read the file.
        let id = text(&value["session_id"]);
        if !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric) {
            return Err("invalid session ID".into());
        }
        let snapshot = crate::SessionSnapshot::from_value(value["snapshot"].clone(), id)
            .map_err(|_| "invalid session snapshot")?;
        let snapshot = snapshot.into_value();
        let messages = snapshot["messages"]
            .as_array()
            .ok_or("invalid session snapshot")?;
        for message in messages {
            if !matches!(
                message.get("role").and_then(Value::as_str),
                Some("user" | "assistant" | "system" | "tool" | "function")
            ) {
                return Err("invalid message role".into());
            }
        }
        let contents = if let Some(cached) = value.get("provider_contents") {
            // SDK normalization still happens in the caller. JSON null is how
            // Go represents the existing empty nil cache.
            if cached.is_null() {
                Vec::new()
            } else {
                provider_contents(cached.as_array().ok_or("invalid native provider history")?)?
            }
        } else {
            let prefix = text(&value["id_prefix"]);
            let mut sequence = 0u64;
            legacy_contents(messages, || {
                super::validate_id(prefix)?;
                sequence += 1;
                Ok(format!("{prefix}_{sequence}"))
            })?
        };
        return bounded_reply(json!({"schema_version":5,"contents":contents}));
    }
    let contents = match schema {
        1 => {
            let messages = value["messages"]
                .as_array()
                .ok_or("Session history messages must be an array")?;
            let prefix = text(&value["id_prefix"]);
            let mut sequence = 0u64;
            legacy_contents(messages, || {
                super::validate_id(prefix)?;
                sequence += 1;
                Ok(format!("{prefix}_{sequence}"))
            })?
        }
        2 => provider_contents(
            value["provider_contents"]
                .as_array()
                .ok_or("invalid native provider history")?,
        )?,
        _ => return Err("Unsupported session history protocol".into()),
    };
    bounded_reply(json!({"schema_version":schema,"contents":contents}))
}

fn bounded_reply(reply: Value) -> Result<String, String> {
    let output = serde_json::to_string(&reply).map_err(|e| e.to_string())?;
    if output.len() > MAX_RESPONSE_BYTES {
        return Err("Session history response exceeds 64 MiB".into());
    }
    Ok(output)
}
