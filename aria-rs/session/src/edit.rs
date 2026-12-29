//! Pure conversation edit plans. Hosts commit state and persist forks only after
//! a complete successful response. This module never restores files or runs tools.
use serde_json::{json, Value};

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

pub fn plan(
    operation: &str,
    snapshot: &Value,
    contents: &Value,
    title: &str,
    next_id: impl FnMut() -> Result<String, String>,
) -> Result<Value, String> {
    let messages = match &snapshot["messages"] {
        Value::Null => &[][..],
        Value::Array(messages) => messages.as_slice(),
        _ => return Err("invalid conversation messages".into()),
    };
    if operation == "fork" {
        let mut metadata = snapshot["metadata"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        metadata.remove("created_at");
        let normalized = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let title = if normalized.is_empty() {
            let base = metadata.get("title").and_then(Value::as_str).unwrap_or("");
            format!("{} (fork)", if base.is_empty() { "session" } else { base })
        } else {
            normalized
        };
        metadata.insert(
            "title".into(),
            json!(title.chars().take(80).collect::<String>()),
        );
        metadata.insert("forked_from".into(), snapshot["id"].clone());
        return Ok(
            json!({"changed":true,"messages":messages,"metadata":metadata,"contents":contents}),
        );
    }
    if !matches!(operation, "undo" | "regen") {
        return Err("unsupported conversation edit".into());
    }
    let start = messages
        .iter()
        .rposition(|message| message["role"] == "user");
    let prompt = start.map(|i| text(&messages[i]["content"])).unwrap_or("");
    if operation == "regen" && prompt.trim().is_empty() {
        return Err("nothing to regenerate".into());
    }
    let Some(start) = start else {
        return Ok(json!({"changed":false}));
    };
    let cached = match contents {
        Value::Null => &[][..],
        Value::Array(contents) => contents.as_slice(),
        _ => return Err("invalid conversation provider history".into()),
    };
    let boundary = if prompt.is_empty() {
        None
    } else {
        cached.iter().rposition(|content| {
            let Some(parts) = content["parts"].as_array() else {
                return false;
            };
            content["role"] == "user"
                && parts.len() == 1
                && text(&parts[0]["text"]) == prompt
                && parts[0]["functionResponse"].is_null()
        })
    };
    let kept = if let Some(boundary) = boundary {
        super::history::provider_contents(&cached[..boundary])?
    } else {
        super::history::legacy_contents(&messages[..start], next_id)?
    };
    Ok(
        json!({"changed":true,"messages":&messages[..start],"contents":kept,
        "removed":messages.len()-start,"prompt":prompt}),
    )
}
