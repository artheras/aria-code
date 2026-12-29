//! Terminal brief extraction for tool & service JSON payloads.
//!
//! Migrated from `go/runtime/brief.go`.
#![allow(dead_code)]

use serde_json::{json, Map, Value};

fn short_tool_name(tool: &str) -> &str {
    match tool.rsplit_once("__") {
        Some((_, suffix)) => suffix,
        None => tool,
    }
}

fn brief_bodies(data: &Value) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    let Some(root) = data.as_object() else {
        return out;
    };
    out.push(root.clone());
    if let Some(nested) = root.get("data").and_then(Value::as_object) {
        out.push(nested.clone());
    }
    if let Some(metrics) = root.get("metrics").and_then(Value::as_object) {
        out.push(metrics.clone());
    }
    if let Some(text) = root.get("content").and_then(Value::as_str).map(str::trim) {
        if text.starts_with('{') {
            if let Ok(Value::Object(inner)) = serde_json::from_str::<Value>(text) {
                if let Some(nested) = inner.get("data").and_then(Value::as_object) {
                    out.push(nested.clone());
                }
                if let Some(metrics) = inner.get("metrics").and_then(Value::as_object) {
                    out.push(metrics.clone());
                }
                out.push(inner);
            }
        }
    }
    out
}

fn brief_num(body: &Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(val) = body.get(*key).and_then(Value::as_f64) {
            if val.is_finite() {
                return Some(val);
            }
        }
    }
    None
}

fn brief_text(body: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        let Some(raw) = body.get(*key).and_then(Value::as_str) else {
            continue;
        };
        let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if normalized.is_empty() {
            continue;
        }
        let capped: String = normalized.chars().take(24).collect();
        return Some(capped);
    }
    None
}

fn brief_percent(body: &Map<String, Value>, fraction_key: &str, pct_key: &str) -> Option<f64> {
    if let Some(val) = brief_num(body, &[pct_key]) {
        return Some((val * 100.0).round() / 100.0);
    }
    if let Some(val) = brief_num(body, &[fraction_key]) {
        return Some((val * 10_000.0).round() / 100.0);
    }
    None
}

fn quote_brief(bodies: &[Map<String, Value>]) -> Option<Value> {
    for body in bodies {
        let Some(price) = brief_num(body, &["price", "latest_close", "current_price"]) else {
            continue;
        };
        let mut obj = Map::new();
        obj.insert("kind".into(), json!("quote"));
        obj.insert("price".into(), json!(price));
        if let Some(name) = brief_text(body, &["name", "symbol"]) {
            obj.insert("name".into(), json!(name));
        }
        if let Some(change) = brief_num(body, &["change_pct", "change_pct_24h", "changePercent"]) {
            obj.insert("change_pct".into(), json!(change));
        }
        if let Some(stale) = body.get("stale").and_then(Value::as_bool) {
            obj.insert("stale".into(), json!(stale));
        }
        return Some(Value::Object(obj));
    }
    None
}

fn backtest_brief(bodies: &[Map<String, Value>]) -> Option<Value> {
    for body in bodies {
        let Some(ret) = brief_percent(body, "total_return", "total_return_pct") else {
            continue;
        };
        let mut obj = Map::new();
        obj.insert("kind".into(), json!("backtest"));
        obj.insert("return_pct".into(), json!(ret));
        if let Some(dd) = brief_percent(body, "max_drawdown", "max_drawdown_pct") {
            obj.insert("drawdown_pct".into(), json!(dd.abs()));
        }
        return Some(Value::Object(obj));
    }
    None
}

fn diff_line_counts(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    (added, removed)
}

/// Extract a compact one-line terminal brief from a tool or MCP service result.
pub fn service_brief(tool: &str, data: &Value) -> Option<Value> {
    let bodies = brief_bodies(data);
    if bodies.is_empty() {
        return None;
    }
    match short_tool_name(tool) {
        "get_market_data" | "get_crypto_data" | "get_forex_data" | "financial_quote" => {
            quote_brief(&bodies)
        }
        "backtest_strategy"
        | "cloud_backtest"
        | "run_portfolio_backtest"
        | "financial_backtest"
        | "run_backtest" => backtest_brief(&bodies),
        _ => {
            for body in &bodies {
                if let Some(diff) = body
                    .get("diff")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let (added, removed) = diff_line_counts(diff);
                    return Some(json!({
                        "kind": "edit",
                        "added": added,
                        "removed": removed,
                    }));
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_quote_backtest_and_edit_briefs() {
        let q = service_brief(
            "mcp__finance__get_market_data",
            &json!({"content": "{\"symbol\":\"AAPL\",\"price\":212.5,\"change_pct\":1.25}"}),
        )
        .unwrap();
        assert_eq!(q["kind"], "quote");
        assert_eq!(q["name"], "AAPL");
        assert_eq!(q["price"], 212.5);

        let bt = service_brief(
            "run_backtest",
            &json!({"metrics": {"total_return": 0.185, "max_drawdown": -0.042}}),
        )
        .unwrap();
        assert_eq!(bt["kind"], "backtest");
        assert_eq!(bt["return_pct"], 18.5);
        assert_eq!(bt["drawdown_pct"], 4.2);

        let ed = service_brief("edit_file", &json!({"diff": "+new\n-old\n"})).unwrap();
        assert_eq!(ed, json!({"kind": "edit", "added": 1, "removed": 1}));
    }
}
