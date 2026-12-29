//! Lossless stored-session contracts. File access and clocks stay with the host.
use serde_json::{json, Map, Value};

pub fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(
            "Session ID must be 1..128 ASCII letters, digits, underscores or hyphens".into(),
        );
    }
    Ok(())
}

/// The envelope is validated without narrowing provider-specific message shapes.
/// Content blocks, tool calls, metadata, and unknown fields round-trip unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSnapshot {
    object: Map<String, Value>,
}

impl SessionSnapshot {
    pub fn from_value(value: Value, id: &str) -> Result<Self, String> {
        validate_id(id)?;
        let Value::Object(object) = value else {
            return Err("Session must be a JSON object".into());
        };
        if object.get("id").and_then(Value::as_str) != Some(id) {
            return Err("Session ID does not match its filename".into());
        }
        if !object.get("messages").is_some_and(Value::is_array) {
            return Err("Session messages must be an array".into());
        }
        Ok(Self { object })
    }

    pub fn from_json(raw: &str, id: &str) -> Result<Self, String> {
        Self::from_value(serde_json::from_str(raw).map_err(|e| e.to_string())?, id)
    }

    /// Keep valid legacy records even when a crash leaves a partial JSONL line.
    /// Missing role/content get legacy defaults; all other message fields survive.
    pub fn from_jsonl(raw: &str, id: &str) -> Result<Self, String> {
        validate_id(id)?;
        let mut meta = Map::new();
        let mut messages = Vec::new();
        for line in raw.lines().filter(|line| !line.trim().is_empty()) {
            let Ok(Value::Object(mut entry)) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            match entry
                .remove("type")
                .and_then(|v| v.as_str().map(str::to_owned))
                .as_deref()
            {
                Some("meta") => meta.extend(entry),
                Some("message") => {
                    entry.entry("role").or_insert_with(|| json!("user"));
                    entry.entry("content").or_insert_with(|| json!(""));
                    messages.push(Value::Object(entry));
                }
                _ => (),
            }
        }
        if meta.is_empty() && messages.is_empty() {
            return Err("No valid session records".into());
        }
        if meta.get("id").is_some_and(|v| v.as_str() != Some(id)) {
            return Err("Session ID does not match its filename".into());
        }
        Self::from_value(
            json!({"id":id,"messages":messages,
            "updated_at":meta.get("updated_at").unwrap_or(&json!("")),"metadata":meta}),
            id,
        )
    }

    pub fn append_turn(&mut self, user: &str, assistant: &str, updated_at: &str) {
        // Construction validates this invariant; callers cannot mutate the envelope.
        let messages = self
            .object
            .get_mut("messages")
            .unwrap()
            .as_array_mut()
            .unwrap();
        messages.push(json!({"role":"user","content":user}));
        messages.push(json!({"role":"assistant","content":assistant}));
        self.object.insert("updated_at".into(), json!(updated_at));
    }

    pub fn into_value(self) -> Value {
        Value::Object(self.object)
    }
}
