//! Session token usage metering, cost estimation, and thinking-level normalization.
//!
//! Migrated from `go/runtime/usage.go`.
#![allow(dead_code)]

use serde_json::{json, Value};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageMeter {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub model_calls: u64,
}

impl UsageMeter {
    pub fn record(&mut self, input: u64, output: u64, thinking: u64) {
        if input == 0 && output == 0 && thinking == 0 {
            return;
        }
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        self.thinking_tokens = self.thinking_tokens.saturating_add(thinking);
        self.model_calls = self.model_calls.saturating_add(1);
    }

    pub fn from_metadata(metadata: &Value) -> Self {
        let Some(usage) = metadata.get("usage").and_then(Value::as_object) else {
            return Self::default();
        };
        Self {
            input_tokens: usage
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: usage
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            thinking_tokens: usage
                .get("thinking_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            model_calls: usage
                .get("model_calls")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        }
    }

    pub fn to_metadata(&self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "thinking_tokens": self.thinking_tokens,
            "model_calls": self.model_calls,
        })
    }

    pub fn format_cost_summary(&self, token_price: Option<&str>) -> String {
        if self.model_calls == 0 {
            return "No model calls in this session yet (or the provider does not report usage)."
                .into();
        }
        let mut lines = vec![
            format!("Model calls: {}", self.model_calls),
            format!("Input tokens: {}", self.input_tokens),
            format!("Output tokens: {}", self.output_tokens),
        ];
        if self.thinking_tokens > 0 {
            lines.push(format!("Thinking tokens: {}", self.thinking_tokens));
        }
        if let Some(price_str) = token_price.map(str::trim).filter(|s| !s.is_empty()) {
            let cleaned = price_str.replace(' ', "");
            if let Some((in_s, out_s)) = cleaned.split_once(',') {
                if let (Ok(in_rate), Ok(out_rate)) = (in_s.parse::<f64>(), out_s.parse::<f64>()) {
                    let cost = (self.input_tokens as f64 * in_rate
                        + (self.output_tokens + self.thinking_tokens) as f64 * out_rate)
                        / 1e6;
                    lines.push(format!(
                        "Estimated cost: {cost:.4} (at {in_rate} / {out_rate} per million)"
                    ));
                }
            }
        } else {
            lines.push(
                "Cost: /config set token_price=<input>,<output> per million tokens to estimate"
                    .into(),
            );
        }
        lines.join("\n")
    }
}

pub fn normalize_thinking_level(arg: &str) -> Result<&'static str, String> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok("auto"),
        "minimal" | "off" => Ok("minimal"),
        "low" => Ok("low"),
        "medium" => Ok("medium"),
        "high" | "on" => Ok("high"),
        _ => Err("usage: /thinking auto|minimal|low|medium|high".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_restores_and_estimates_session_usage() {
        let mut meter = UsageMeter::default();
        meter.record(0, 0, 0);
        assert_eq!(meter.model_calls, 0);

        meter.record(100_000, 50_000, 10_000);
        let meta = json!({ "usage": meter.to_metadata() });
        let restored = UsageMeter::from_metadata(&meta);
        assert_eq!(restored, meter);

        let summary = restored.format_cost_summary(Some("1.0, 2.0"));
        assert!(summary.contains("Estimated cost: 0.2200"));
        assert_eq!(normalize_thinking_level("on").unwrap(), "high");
        assert_eq!(normalize_thinking_level("off").unwrap(), "minimal");
        assert!(normalize_thinking_level("bogus").is_err());
    }
}
