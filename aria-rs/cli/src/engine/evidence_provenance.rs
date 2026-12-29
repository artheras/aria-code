#![allow(dead_code)]

//! Provenance envelope tracking and "Sources you can check" footer formatting.
//!
//! Ported from `go/runtime/evidence_provenance.go`.

use serde_json::{Map, Value};

pub const PROVENANCE_HEADER_EN: &str = "Sources you can check (from this turn's tool results):";
pub const PROVENANCE_HEADER_ZH: &str = "可核对的来源（来自本轮工具结果）：";
pub const PROVENANCE_NOTE_CAP: usize = 6;
pub const QUANT_SOURCE: &str = "aria-quant";

/// The part of a provenance envelope worth showing to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvenanceStamp {
    pub tool: String,
    pub source: String,
    pub method: String,
    pub as_of: String,
    pub verified: Option<bool>,
    pub stale: Option<bool>,
    pub market_quote: Option<bool>,
}

impl ProvenanceStamp {
    /// Format this stamp as a single human-readable line in English or Chinese.
    pub fn line(&self, zh: bool) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut head = if self.source.is_empty() {
            self.tool.clone()
        } else {
            self.source.clone()
        };
        if !self.tool.is_empty() && self.tool != head {
            if zh {
                head.push_str(&format!("（{}）", self.tool));
            } else {
                head.push_str(&format!(" ({})", self.tool));
            }
        }
        parts.push(head);

        if !self.method.is_empty() && self.method != self.tool {
            if zh {
                parts.push(format!("方法 {}", self.method));
            } else {
                parts.push(format!("method {}", self.method));
            }
        }
        if !self.as_of.is_empty() {
            if zh {
                parts.push(format!("截至 {}", self.as_of));
            } else {
                parts.push(format!("as of {}", self.as_of));
            }
        }
        if let Some(verified) = self.verified {
            match (verified, zh) {
                (true, true) => parts.push("已核实".to_string()),
                (true, false) => parts.push("verified".to_string()),
                (false, true) => parts.push("未核实".to_string()),
                (false, false) => parts.push("not verified".to_string()),
            }
        }
        if self.stale == Some(true) {
            parts.push(if zh {
                "数据可能过期".to_string()
            } else {
                "stale".to_string()
            });
        }
        if let Some(quote) = self.market_quote {
            match (quote, zh) {
                (true, true) => parts.push("市场报价".to_string()),
                (true, false) => parts.push("market quote".to_string()),
                (false, true) => parts.push("不是市场报价".to_string()),
                (false, false) => parts.push("not a market quote".to_string()),
            }
        }
        // "|" rather than "·": the answer sanitizer drops spaces around
        // punctuation between CJK text or other punctuation.
        parts.join(" | ")
    }
}

/// Returns the top-level `provenance` object of a JSON tool result, if any.
pub fn provenance_in_json(content: &str) -> Option<Map<String, Value>> {
    let text = content.trim();
    if !text.starts_with('{') {
        return None;
    }
    let body: Value = serde_json::from_str(text).ok()?;
    body.get("provenance").and_then(Value::as_object).cloned()
}

/// Returns the tool name as the user knows it: the MCP tool name without the
/// `mcp__server__` prefix, or the recorded `data["tool"]` field.
pub fn provenance_tool_label(tool: &str, data: &Value) -> String {
    if let Some(name) = data.get("tool").and_then(Value::as_str) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Some(rest_after_prefix) = tool.strip_prefix("mcp__") {
        if let Some((_, rest)) = rest_after_prefix.split_once("__") {
            if !rest.is_empty() {
                return rest.to_string();
            }
        }
    }
    tool.to_string()
}

/// Returns true when `answer` is predominantly Chinese (CJK > Latin letters).
pub fn provenance_locale_zh(answer: &str) -> bool {
    let mut latin = 0usize;
    let mut cjk = 0usize;
    for ch in answer.chars() {
        if ch.is_ascii_alphabetic() {
            latin += 1;
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        }
    }
    cjk > latin
}

/// Extract provenance stamps from a successful tool result.
pub fn extract_provenance_stamps(tool: &str, success: bool, data: &Value) -> Vec<ProvenanceStamp> {
    let label = provenance_tool_label(tool, data);
    let mut found: Vec<Map<String, Value>> = Vec::new();
    if let Some(prov) = data.get("provenance").and_then(Value::as_object) {
        found.push(prov.clone());
    }
    if let Some(content) = data.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            if let Some(prov) = provenance_in_json(content) {
                found.push(prov);
            }
        }
    }

    let mut out = Vec::new();
    if found.is_empty() && success {
        if data.get("source").and_then(Value::as_str) == Some(QUANT_SOURCE) {
            out.push(ProvenanceStamp {
                tool: label,
                source: QUANT_SOURCE.to_string(),
                method: String::new(),
                as_of: String::new(),
                verified: Some(true),
                stale: None,
                market_quote: Some(false),
            });
        }
        return out;
    }

    for prov in found {
        let source = prov
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let method = prov
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let as_of = prov
            .get("as_of")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let verified = prov.get("verified").and_then(Value::as_bool);
        let stale = prov.get("stale").and_then(Value::as_bool);
        let market_quote = prov.get("market_quote").and_then(Value::as_bool);

        if source.is_empty() && method.is_empty() && verified.is_none() {
            continue;
        }
        out.push(ProvenanceStamp {
            tool: label.clone(),
            source,
            method,
            as_of,
            verified,
            stale,
            market_quote,
        });
    }
    out
}

/// Append the sources note to a closing answer when provenance envelopes were received.
pub fn annotate_provenance_stamps(answer: &str, stamps: &[ProvenanceStamp]) -> String {
    if stamps.is_empty() || answer.trim().is_empty() {
        return answer.to_string();
    }
    if answer.contains(PROVENANCE_HEADER_EN) || answer.contains(PROVENANCE_HEADER_ZH) {
        return answer.to_string();
    }
    let zh = provenance_locale_zh(answer);
    let mut out = answer.trim_end_matches('\n').to_string();
    out.push_str("\n\n");
    out.push_str(if zh {
        PROVENANCE_HEADER_ZH
    } else {
        PROVENANCE_HEADER_EN
    });
    let shown_len = stamps.len().min(PROVENANCE_NOTE_CAP);
    for (idx, stamp) in stamps[..shown_len].iter().enumerate() {
        out.push_str(&format!("\n{}. {}", idx + 1, stamp.line(zh)));
    }
    let extra = stamps.len() - shown_len;
    if extra > 0 {
        if zh {
            out.push_str(&format!("\n另有 {extra} 个来源未列出"));
        } else {
            out.push_str(&format!("\nAnd {extra} more source(s) not listed"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provenance_envelope_formats_english_note_and_is_idempotent() {
        let data = json!({
            "server": "arthera-finance",
            "tool": "financial_quote",
            "content": r#"{"success":true,"data":{"price":210.5},"provenance":{"source":"yfinance","as_of":"2026-12-08T01:00:00Z","stale":false,"verified":true,"market_quote":true,"trading":false}}"#
        });
        let stamps =
            extract_provenance_stamps("mcp__arthera_finance__financial_quote", true, &data);
        let answer = annotate_provenance_stamps("AAPL last traded at $210.50.", &stamps);
        let want = "AAPL last traded at $210.50.\n\nSources you can check (from this turn's tool results):\n1. yfinance (financial_quote) | as of 2026-12-08T01:00:00Z | verified | market quote";
        assert_eq!(answer, want);
        assert_eq!(annotate_provenance_stamps(&answer, &stamps), answer);
    }

    #[test]
    fn chinese_answer_gets_chinese_sources_note() {
        let data = json!({
            "server": "arthera-finance",
            "tool": "financial_quote",
            "content": r#"{"success":true,"provenance":{"source":"yfinance","verified":true,"market_quote":true}}"#
        });
        let stamps =
            extract_provenance_stamps("mcp__arthera_finance__financial_quote", true, &data);
        let answer = annotate_provenance_stamps("苹果公司股价为 210.5 美元。", &stamps);
        assert!(answer.contains(PROVENANCE_HEADER_ZH));
        assert!(!answer.contains(PROVENANCE_HEADER_EN));
        assert!(answer.contains("1. yfinance（financial_quote） | 已核实 | 市场报价"));
    }

    #[test]
    fn english_answer_never_gets_chinese_sources_note() {
        let data = json!({
            "server": "arthera-finance",
            "content": r#"{"success":true,"provenance":{"source":"caller-supplied equity","market_quote":false,"verified":false,"stale":true}}"#
        });
        let stamps =
            extract_provenance_stamps("mcp__arthera_finance__financial_risk_metrics", true, &data);
        let answer = annotate_provenance_stamps("Total return was 3%.", &stamps);
        assert!(!answer
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
        assert!(answer.contains("not verified | stale | not a market quote"));
    }

    #[test]
    fn sources_note_is_capped() {
        let stamps: Vec<ProvenanceStamp> = (0..PROVENANCE_NOTE_CAP + 2)
            .map(|i| ProvenanceStamp {
                tool: String::new(),
                source: format!("src{}", (b'a' + i as u8) as char),
                method: String::new(),
                as_of: String::new(),
                verified: None,
                stale: None,
                market_quote: None,
            })
            .collect();
        let answer = annotate_provenance_stamps("Summary.", &stamps);
        assert!(answer.contains("And 2 more source(s) not listed"));
        assert_eq!(answer.matches('\n').count(), 2 + PROVENANCE_NOTE_CAP + 1);
    }

    #[test]
    fn builtin_quant_source_is_listed_without_envelope() {
        let data = json!({"source": "aria-quant", "enterprise_value": 1200.0});
        let stamps = extract_provenance_stamps("dcf_valuation", true, &data);
        let answer =
            annotate_provenance_stamps("The DCF gives an enterprise value of 1,200.", &stamps);
        assert!(answer.contains("aria-quant (dcf_valuation) | verified | not a market quote"));
    }
}
