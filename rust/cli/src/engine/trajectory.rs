//! Secret masking and bounded event/trajectory serialization.
//!
//! Migrated from `go/runtime/trajectory.go`.

use regex::{Captures, Regex};
use serde_json::{Map, Value};
use std::sync::OnceLock;

pub const FULL_RESULT_CHARS: usize = 20_000;

fn secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(api[_-]?key|token|password|passwd|secret)(\s*[=:]\s*)[^\s'"]+|\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]+|\b(?:sk|pk|rk)-[A-Za-z0-9_-]{8,}|\bgh[pousr]_[A-Za-z0-9]{12,}|\bAIza[0-9A-Za-z_-]{20,}|\bya29\.[0-9A-Za-z_-]+"#,
        )
        .expect("valid secret regex")
    })
}

#[allow(dead_code)]
pub fn full_events_enabled() -> bool {
    matches!(
        std::env::var("ARIA_EVENTS_FULL")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

pub fn mask_text(text: &str) -> String {
    secret_regex()
        .replace_all(text, |caps: &Captures<'_>| {
            if let (Some(k), Some(sep)) = (caps.get(1), caps.get(2)) {
                format!("{}{}***", k.as_str(), sep.as_str())
            } else if let (Some(scheme), Some(ws)) = (caps.get(3), caps.get(4)) {
                format!("{}{}***", scheme.as_str(), ws.as_str())
            } else {
                "***".to_owned()
            }
        })
        .into_owned()
}

pub fn mask_value(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(mask_text(s)),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if !k.starts_with('_') {
                    out.insert(k.clone(), mask_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(mask_value).collect()),
        other => other.clone(),
    }
}

pub fn full_params(params: &Value) -> Value {
    mask_value(params)
}

#[allow(dead_code)]
pub fn full_result(result: &Value) -> Value {
    let masked = mask_value(result);
    let serialized = masked.to_string();
    if serialized.chars().count() > FULL_RESULT_CHARS {
        let prefix: String = serialized.chars().take(FULL_RESULT_CHARS).collect();
        Value::String(format!("{prefix}…"))
    } else {
        masked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn masks_secrets_and_drops_internal_keys() {
        let masked = mask_text("Authorization: Bearer abcDEF123456 and api_key=supersecret");
        assert!(masked.contains("Bearer ***"));
        assert!(masked.contains("api_key=***"));
        assert!(!masked.contains("supersecret"));

        let val = full_params(&json!({
            "token": "ghp_1234567890abcdef",
            "_internal": "hidden",
            "nested": ["sk-1234567890"]
        }));
        assert_eq!(val["token"], "***");
        assert!(val.get("_internal").is_none());
        assert_eq!(val["nested"][0], "***");
    }

    #[test]
    fn caps_oversized_full_result() {
        let big = "a".repeat(FULL_RESULT_CHARS + 100);
        let res = full_result(&json!({ "text": big }));
        let s = res.as_str().unwrap();
        assert!(s.ends_with('…'));
        assert_eq!(s.chars().count(), FULL_RESULT_CHARS + 1);
    }
}
