//! Session storage and export contracts shared by native callers and runtime adapters.
//! No filesystem, provider, clock or approval side effects belong in this crate.
pub mod edit;
pub mod history;
pub mod import;
mod snapshot;
pub use snapshot::{validate_id, SessionSnapshot};

use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

pub const MAX_EXPORT_BYTES: usize = 4 << 20;
pub const MAX_REQUEST_BYTES: usize = 10 << 20;

#[derive(Debug, PartialEq, Eq)]
pub struct Export {
    pub body: String,
    pub extension: String,
    pub prefix: String,
}

/// Human-readable exports replace attachment blocks with placeholders. JSON keeps
/// the original message objects, including unknown fields and attachment blocks.
pub fn content_text(content: &Value) -> (String, bool) {
    match content {
        Value::Null => (String::new(), false),
        Value::String(text) => (text.clone(), false),
        Value::Array(blocks) => {
            let mut attachments = false;
            let lines: Vec<String> = blocks
                .iter()
                .map(|block| {
                    let Some(object) = block.as_object() else {
                        attachments = true;
                        return "[Unsupported content block; preserved in JSON export]".into();
                    };
                    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(kind, "text" | "input_text" | "output_text") {
                        if let Some(text) = object.get("text").and_then(Value::as_str) {
                            return text.into();
                        }
                    }
                    attachments = true;
                    format!("[{kind} attachment; preserved in JSON export]")
                })
                .collect();
            (lines.join("\n"), attachments)
        }
        other => (compact_legacy_json(other), true),
    }
}

// encoding/json's compact fallback (distinct from the export's pretty JSON):
// HTML characters and JS separators are escaped, and integral floats omit .0.
fn compact_legacy_json(value: &Value) -> String {
    match value {
        Value::Object(object) => format!(
            "{{{}}}",
            object
                .iter()
                .map(|(key, value)| format!(
                    "{}:{}",
                    compact_legacy_json(&Value::String(key.clone())),
                    compact_legacy_json(value)
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(compact_legacy_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Number(number) if number.is_f64() => {
            let number = number.as_f64().unwrap();
            if number != 0.0 && (number.abs() < 1e-6 || number.abs() >= 1e21) {
                let scientific = format!("{number:e}");
                let (base, exponent) = scientific.split_once('e').unwrap();
                format!(
                    "{base}e{}{exponent}",
                    if exponent.starts_with('-') { "" } else { "+" }
                )
            } else {
                number.to_string()
            }
        }
        other => other
            .to_string()
            .replace('&', "\\u0026")
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029"),
    }
}

fn has_attachments(message: &Value) -> bool {
    match message.get("attachments") {
        None | Some(Value::Null) => false,
        Some(Value::Array(items)) => !items.is_empty(),
        _ => true,
    }
}

fn pretty(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map(|body| {
            body.replace('\u{2028}', "\\u2028")
                .replace('\u{2029}', "\\u2029")
        })
        .map_err(|error| error.to_string())
}

// Match Go encoding/csv's LF records, leading-whitespace quoting and literal
// PostgreSQL terminator escaping. Quotes and CR remain data; LF is flattened by
// the caller exactly as in the established export format.
fn csv_field(value: &str) -> String {
    if value == "\\."
        || value.contains([',', '"', '\r', '\n'])
        || value.chars().next().is_some_and(char::is_whitespace)
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.into()
    }
}

pub fn render(format: &str, messages: &[Value], timestamp: &str) -> Result<Export, String> {
    if messages
        .iter()
        .any(|value| !value.is_object() && !value.is_null())
    {
        return Err("Session messages must be JSON objects".into());
    }
    let now = OffsetDateTime::parse(timestamp, &Rfc3339)
        .map_err(|_| "Export timestamp must be RFC3339 with an explicit offset".to_owned())?;
    let date = format!(
        "{:04}-{:02}-{:02}",
        now.year(),
        now.month() as u8,
        now.day()
    );
    let minute = format!("{date} {:02}:{:02}", now.hour(), now.minute());
    let normalized = format.trim().to_ascii_lowercase();
    let format = if normalized.is_empty() {
        "json"
    } else {
        &normalized
    };
    let mut extension = format.to_owned();
    let mut prefix = "aria_code_chat".to_owned();
    let body = match format {
        "json" => pretty(&json!(messages))?,
        "csv" => {
            let mut lines = vec!["role,content".to_owned()];
            for message in messages {
                let role = message.get("role").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("user");
                let (text, _) = content_text(&message["content"]);
                lines.push(format!("{},{}", csv_field(role), csv_field(&text.replace('\n', " "))));
            }
            lines.join("\n")
        }
        "md" => {
            let mut lines = vec![format!("# Aria Code Chat Export — {minute}\n")];
            for message in messages {
                let label = if message["role"] == "user" { "**You:**" } else { "**Aria:**" };
                lines.push(format!("{label}\n{}\n", content_text(&message["content"]).0));
            }
            lines.join("\n")
        }
        "sft" => {
            extension = "json".into();
            prefix = "aria_sft".into();
            let mut pairs = Vec::new();
            let mut index = 0;
            while index + 1 < messages.len() {
                let (user, answer) = (&messages[index], &messages[index + 1]);
                if user["role"] != "user" || answer["role"] != "assistant" {
                    index += 1;
                    continue;
                }
                let (prompt, user_media) = content_text(&user["content"]);
                let (reply, answer_media) = content_text(&answer["content"]);
                let (prompt, reply) = (prompt.trim(), reply.trim());
                if !user_media && !answer_media && !has_attachments(user) && !has_attachments(answer)
                    && prompt.chars().count() > 10 && reply.chars().count() > 20
                    && !prompt.starts_with("Tool results:") {
                    pairs.push(json!({"instruction": prompt, "input": "", "output": reply,
                        "source": "aria_cli_export", "timestamp": date}));
                }
                index += 2;
            }
            if pairs.is_empty() {
                return Err("No user→assistant pairs to export".into());
            }
            pretty(&json!(pairs))?
        }
        "ipynb" => {
            let mut cells = vec![json!({"cell_type": "markdown", "metadata": {}, "source": [
                format!("# Aria Code Chat Export — {minute}\n\n"),
                "*(This notebook contains the conversation history. Math formulas and LaTeX will render natively here.)*"]})];
            for message in messages {
                let label = match message["role"].as_str() {
                    Some("user") => "**You:**\n\n",
                    Some("assistant") => "**Aria:**\n\n",
                    _ => continue,
                };
                cells.push(json!({"cell_type": "markdown", "metadata": {},
                    "source": [format!("{label}{}", content_text(&message["content"]).0)]}));
            }
            pretty(&json!({"cells": cells, "metadata": {"kernelspec": {"display_name": "Python 3",
                "language": "python", "name": "python3"}, "language_info": {"name": "python"}},
                "nbformat": 4, "nbformat_minor": 4}))?
        }
        _ => return Err("native export formats: json, csv, md, sft, ipynb; diagnostic bundle remains available in the Python interface".into()),
    };
    if body.len() > MAX_EXPORT_BYTES {
        return Err("export exceeds the native file tool's 4 MiB limit".into());
    }
    Ok(Export {
        body,
        extension,
        prefix,
    })
}

/// Bounded, stateless compatibility transport. Library users call render directly.
pub fn handle_request(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_REQUEST_BYTES {
        return Err("Session export request exceeds 10 MiB".into());
    }
    let request: Value =
        serde_json::from_str(raw).map_err(|e| format!("Session export request: {e}"))?;
    let object = request
        .as_object()
        .ok_or("Session export request must be an object")?;
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "format" | "messages" | "timestamp"))
    {
        return Err("Unknown session export request field".into());
    }
    let format = match object.get("format") {
        None => "json",
        Some(Value::String(value)) => value,
        _ => return Err("Export format must be a string".into()),
    };
    let messages = match object.get("messages") {
        Some(Value::Array(messages)) => messages.as_slice(),
        Some(Value::Null) => &[],
        _ => return Err("Export messages must be an array".into()),
    };
    let timestamp = object
        .get("timestamp")
        .and_then(Value::as_str)
        .ok_or("Export timestamp is required")?;
    let export = render(format, messages, timestamp)?;
    Ok(
        json!({"body": export.body, "extension": export.extension, "prefix": export.prefix})
            .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: &str = "2026-12-04T00:15:00+08:00";
    fn messages() -> Vec<Value> {
        vec![
            json!({"role":"user","content":"请核对所有库存和配送数据之后分析净利润"}),
            json!({"role":"assistant","content":"先检查成本和币种是否完整，再对库存、仓储和配送逐项核对，缺失数据保留为未知。"}),
        ]
    }
    #[test]
    fn all_formats_preserve_unicode_and_local_date() {
        for format in ["json", "csv", "md", "sft", "ipynb"] {
            let export = render(format, &messages(), NOW).unwrap();
            assert!(export.body.contains("库存"));
            if matches!(format, "json" | "sft" | "ipynb") {
                let _: Value = serde_json::from_str(&export.body).unwrap();
            }
            if matches!(format, "md" | "ipynb" | "sft") {
                assert!(export.body.contains("2026-12-04"));
            }
        }
    }
    #[test]
    fn json_preserves_unknown_data_but_readable_formats_hide_media() {
        let input = vec![
            json!({"role":"user","content":[{"type":"text","text":"Describe the image"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,PRIVATE"}}],"future":{"id":2}}),
        ];
        assert_eq!(
            serde_json::from_str::<Value>(&render("json", &input, NOW).unwrap().body).unwrap(),
            json!(input)
        );
        for format in ["md", "csv", "ipynb"] {
            let out = render(format, &input, NOW).unwrap();
            assert!(!out.body.contains("PRIVATE"));
            assert!(out.body.contains("preserved in JSON"));
        }
    }
    #[test]
    fn training_excludes_media_short_and_tool_pairs() {
        for content in [
            json!("短"),
            json!("Tool results: very long tool output"),
            json!([{"type":"image"}]),
        ] {
            let mut input = messages();
            input[0]["content"] = content;
            assert!(render("sft", &input, NOW).is_err());
        }
        for field in [json!([{"id":"file"}]), json!({}), json!(false)] {
            let mut input = messages();
            input[1]["attachments"] = field;
            assert!(render("sft", &input, NOW).is_err());
        }
    }
    #[test]
    fn csv_quotes_special_fields_and_keeps_carriage_returns() {
        assert_eq!(
            render(
                "csv",
                &[json!({"content":" leading,\"quoted\"\r\nnext"})],
                NOW
            )
            .unwrap()
            .body,
            "role,content\nuser,\" leading,\"\"quoted\"\"\r next\""
        );
        assert_eq!(csv_field("\\."), "\"\\.\"");
    }
    #[test]
    fn request_and_output_bounds_fail_explicitly() {
        assert!(handle_request(&" ".repeat(MAX_REQUEST_BYTES + 1)).is_err());
        assert!(render(
            "md",
            &[json!({"content":"x".repeat(MAX_EXPORT_BYTES)})],
            NOW
        )
        .is_err());
        for raw in [
            "{}",
            "[]",
            r#"{"messages":[],"timestamp":"yesterday"}"#,
            r#"{"messages":[1],"timestamp":"2026-12-04T00:15:00Z"}"#,
            r#"{"messages":[],"timestamp":"2026-12-04T00:15:00Z","path":"secret"}"#,
        ] {
            assert!(handle_request(raw).is_err());
        }
        assert!(render("pdf", &[], NOW).is_err());
    }
}
