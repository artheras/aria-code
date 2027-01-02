#![allow(dead_code)]

//! Finance figure verification for turn evidence.
//!
//! Ported from `go/runtime/evidence_finance.go`. Finance figures in a closing
//! answer have to be numbers returned by `arthera-finance` on this turn. A
//! price, change, position or metric with no such number is marked unverified.
//! Ordinary amounts with no ticker and no finance wording are left alone.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

pub const FINANCE_SERVER: &str = "arthera-finance";

static FINANCE_VALUE_KEYS: &[&str] = &[
    "price",
    "last",
    "close",
    "open",
    "high",
    "low",
    "prev_close",
    "previous_close",
    "change",
    "change_pct",
    "change_percent",
    "percent_change",
    "quantity",
    "qty",
    "shares",
    "position",
    "market_cap",
    "market_value",
    "nav",
    "value",
    "amount",
    "volume",
    "pe",
    "pb",
    "eps",
    "revenue",
    "beta",
    "volatility",
    "var",
    "drawdown",
    "weight",
    "assets",
    "liabilities",
    "equity",
    "cash",
];

fn is_finance_value_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    FINANCE_VALUE_KEYS.contains(&lower.as_str())
}

fn currency_amount_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:\$|USD|CNY|¥|￥|€|£)\s*-?\d[\d,]*(?:\.\d+)?").expect("valid regex")
    })
}

fn percent_amount_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-?\d[\d,]*(?:\.\d+)?\s*%").expect("valid regex"))
}

fn labeled_amount_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:报价|现价|股价|涨跌幅|涨跌|持仓|仓位|市值|净值|收盘价|开盘价|成交量|price|quote|last price|position|shares|market cap|market value)\s*[:：为是]?\s*-?\d[\d,]*(?:\.\d+)?%?",
        )
        .expect("valid regex")
    })
}

fn ticker_price_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Require a colon or whitespace between the symbol and the figure so
        // hyphenated coding tokens such as UTF-8 / SHA-256 are not read as
        // "ticker + negative price".
        Regex::new(r"\b([A-Z]{2,5}|\d{6})\b(?:\s*[:：]\s*|\s+)(-?\d[\d,]*(?:\.\d+)?)")
            .expect("valid regex")
    })
}

fn ticker_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(?:[A-Z]{2,5}|\d{6})\b").expect("valid regex"))
}

fn number_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-?\d[\d,]*(?:\.\d+)?").expect("valid regex"))
}

fn finance_keyword_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"报价|现价|股价|涨跌幅|涨跌|持仓|仓位|市值|净值|收盘价|开盘价|成交量|(?i)(?:\bprice\b|\bquote\b|\bposition\b|\bshares\b|market cap|market value)",
        )
        .expect("valid regex")
    })
}

/// Returns true if the tool call belongs to the finance service.
pub fn is_finance_tool(tool: &str, data: &Value) -> bool {
    if tool.contains(FINANCE_SERVER) {
        return true;
    }
    data.get("server")
        .and_then(Value::as_str)
        .is_some_and(|s| s == FINANCE_SERVER)
}

/// Returns false when the payload says the numbers are not a market quote,
/// or when `provenance.verified` is not true. A missing `provenance` object
/// keeps the previous contract for servers that have not stamped one.
pub fn quote_authorizes_figures(content: &str) -> bool {
    let Ok(payload) = serde_json::from_str::<Value>(content) else {
        return true;
    };
    let Some(body) = payload.as_object() else {
        return true;
    };
    if body.get("success").and_then(Value::as_bool) == Some(false) {
        return false;
    }
    let Some(prov) = body.get("provenance").and_then(Value::as_object) else {
        return true;
    };
    let quote = prov.get("market_quote").and_then(Value::as_bool);
    let verified = prov.get("verified").and_then(Value::as_bool);
    quote == Some(true) && verified == Some(true)
}

/// Extracts canonical finance numbers from a tool response content string.
pub fn finance_numbers(content: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if let Ok(payload) = serde_json::from_str::<Value>(content) {
        if payload
            .as_object()
            .and_then(|body| body.get("success"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            return out;
        }
        walk_finance(&payload, "", &mut out);
        return out;
    }
    for m in labeled_amount_re().find_iter(content) {
        if let Some(raw) = number_token_re().find(m.as_str()) {
            if let Some(canon) = canonical_finance(raw.as_str()) {
                out.insert(canon);
            }
        }
    }
    out
}

/// Extracts authorized finance figures from a finance tool result, or empty if unauthorized.
pub fn extract_authorized_finance_numbers(tool: &str, data: &Value) -> BTreeSet<String> {
    if !is_finance_tool(tool, data) {
        return BTreeSet::new();
    }
    let content = data.get("content").and_then(Value::as_str).unwrap_or("");
    if !quote_authorizes_figures(content) {
        return BTreeSet::new();
    }
    finance_numbers(content)
}

fn walk_finance(v: &Value, key: &str, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(map) => {
            for (child_key, child) in map {
                walk_finance(child, child_key, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                walk_finance(child, key, out);
            }
        }
        _ => {
            if !is_finance_value_key(key) {
                return;
            }
            if let Some(f) = chart_number(v) {
                if let Some(canon) = canonical_number(f) {
                    out.insert(canon);
                }
            }
        }
    }
}

fn chart_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

pub fn canonical_number(f: f64) -> Option<String> {
    if f.is_nan() || f.is_infinite() {
        return None;
    }
    // Normalize -0.0 to 0
    let val = if f == 0.0 { 0.0 } else { f };
    Some(val.to_string())
}

pub fn canonical_finance(raw: &str) -> Option<String> {
    let f = parse_finance_number(raw)?;
    canonical_number(f)
}

pub fn parse_finance_number(raw: &str) -> Option<f64> {
    let mut text = raw.trim().trim_end_matches('%').trim().to_string();
    for prefix in ["$", "USD", "CNY", "¥", "￥", "€", "£"] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest.trim().to_string();
        }
    }
    let cleaned = text.replace(',', "");
    cleaned.parse::<f64>().ok()
}

pub fn finance_figure_known(figures: &BTreeSet<String>, raw: &str) -> bool {
    canonical_finance(raw).is_some_and(|canon| figures.contains(&canon))
}

/// Returns the market figures an answer asserts.
/// `have` is true when this turn already received financial-service numbers,
/// so a currency amount in that answer is also a claim.
pub fn finance_claim_numbers(answer: &str, have: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |raw: &str| {
        let Some(canon) = canonical_finance(raw) else {
            return;
        };
        if !seen.insert(canon) {
            return;
        }
        out.push(raw.trim().to_string());
    };

    for line in answer.split(['\n', '。']) {
        let ticker = line_has_ticker(line);
        for m in labeled_amount_re().find_iter(line) {
            if let Some(raw) = number_token_re().find(m.as_str()) {
                add(raw.as_str());
            }
        }
        if ticker || have {
            for m in currency_amount_re().find_iter(line) {
                if let Some(raw) = number_token_re().find(m.as_str()) {
                    add(raw.as_str());
                }
            }
        }
        if ticker || finance_keyword_re().is_match(line) {
            for m in percent_amount_re().find_iter(line) {
                add(m.as_str());
            }
        }
        // Bare "SYMBOL 123" is a finance claim only after this turn already
        // received finance-tool numbers, or when the same line uses finance
        // wording / a currency marker. Coding answers such as "RFC 9110" or
        // "PORT 8080" must not become unverified finance figures.
        let finance_context =
            have || finance_keyword_re().is_match(line) || currency_amount_re().is_match(line);
        if finance_context {
            for caps in ticker_price_re().captures_iter(line) {
                let sym = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                let num = caps.get(2).map(|m| m.as_str()).unwrap_or("");
                if ticker_allowed(sym) {
                    add(num);
                }
            }
        }
    }
    out
}

fn line_has_ticker(line: &str) -> bool {
    ticker_word_re()
        .find_iter(line)
        .any(|m| ticker_allowed(m.as_str()) && !token_is_hyphenated_identifier(line, m.end()))
}

fn token_is_hyphenated_identifier(line: &str, end: usize) -> bool {
    let rest = line.get(end..).unwrap_or("");
    let mut chars = rest.chars();
    matches!(chars.next(), Some('-')) && chars.next().is_some_and(|c| c.is_ascii_digit())
}

fn ticker_allowed(symbol: &str) -> bool {
    if symbol.is_empty() {
        return false;
    }
    !matches!(
        symbol.to_ascii_uppercase().as_str(),
        "USD"
            | "CNY"
            | "EUR"
            | "GBP"
            | "JPY"
            | "THE"
            | "AND"
            | "FOR"
            | "NOT"
            | "ALL"
            | "PCT"
            | "HTTP"
            | "HTTPS"
            | "HTML"
            | "JSON"
            | "YAML"
            | "TOML"
            | "XML"
            | "CSS"
            | "API"
            | "URL"
            | "URI"
            | "UUID"
            | "TRUE"
            | "FALSE"
            | "NULL"
            | "NONE"
            | "FILE"
            | "PATH"
            | "CODE"
            | "TEST"
            | "TODO"
            | "FIXME"
            | "NOTE"
            | "WARN"
            | "INFO"
            | "DEBUG"
            | "ERROR"
            | "FATAL"
            | "TRACE"
            | "TCP"
            | "UDP"
            | "SSH"
            | "TLS"
            | "SSL"
            | "CPU"
            | "GPU"
            | "RAM"
            | "SSD"
            | "HDD"
            | "CLI"
            | "GUI"
            | "IDE"
            | "SDK"
            | "RPC"
            | "SQL"
            | "ORM"
            | "PDF"
            | "PNG"
            | "JPG"
            | "JPEG"
            | "SVG"
            | "GIF"
            | "CSV"
            | "TSV"
            | "LOG"
            | "ENV"
            | "GIT"
            | "NPM"
            | "PIP"
            | "RUST"
            | "JAVA"
            | "NODE"
            | "NEXT"
            | "REACT"
            | "WASM"
            | "LLVM"
            | "MSVC"
            | "FROM"
            | "WITH"
            | "THIS"
            | "THAT"
            | "WHEN"
            | "WHERE"
            | "WHAT"
            | "INTO"
            | "OVER"
            | "UNDER"
            | "UTF"
            | "SHA"
            | "RFC"
            | "ISO"
            | "UTC"
            | "AES"
            | "RSA"
            | "PID"
            | "PORT"
            | "CORS"
            | "IEEE"
            | "ANSI"
            | "ASCII"
            | "CRC"
            | "HMAC"
            | "JWT"
            | "PR"
            | "OK"
            | "MAX"
            | "MIN"
            | "EOF"
            | "BOM"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finance_quote_extracts_numbers_and_rejects_unverified() {
        let data = json!({
            "server": "arthera-finance",
            "tool": "financial_quote",
            "content": r#"{"success":true,"source":"yfinance","data":{"price":210.5,"change_pct":-2.4,"currency":"USD"}}"#
        });
        let nums =
            extract_authorized_finance_numbers("mcp__arthera-finance__financial_quote", &data);
        assert!(nums.contains("210.5"));
        assert!(nums.contains("-2.4"));
        assert!(finance_figure_known(&nums, "$210.50"));
        assert!(finance_figure_known(&nums, "-2.4%"));
        assert!(!finance_figure_known(&nums, "199"));
    }

    #[test]
    fn calculation_is_not_a_market_quote() {
        let data = json!({
            "server": "arthera-finance",
            "content": r#"{"success":true,"metrics":{"total_return":0.03},"source":"caller-supplied equity","provenance":{"source":"caller-supplied equity","market_quote":false,"verified":true,"trading":false}}"#
        });
        let nums = extract_authorized_finance_numbers(
            "mcp__arthera-finance__financial_risk_metrics",
            &data,
        );
        assert!(nums.is_empty());
    }

    #[test]
    fn failed_finance_call_does_not_authorize_numbers() {
        let data = json!({
            "server": "arthera-finance",
            "content": r#"{"success":false,"error":"no quote","data":{"price":210.5}}"#
        });
        let nums =
            extract_authorized_finance_numbers("mcp__arthera-finance__financial_quote", &data);
        assert!(nums.is_empty());

        let non_finance = json!({"server": "aria", "content": r#"{"price":1}"#});
        assert!(
            extract_authorized_finance_numbers("mcp__aria__aria_report_chart", &non_finance)
                .is_empty()
        );
    }

    #[test]
    fn position_quantity_is_kept_from_service() {
        let nums = finance_numbers(
            r#"{"positions":[{"symbol":"AAPL","quantity":12,"market_value":2526}]}"#,
        );
        assert!(nums.contains("12"));
        assert!(nums.contains("2526"));
    }

    #[test]
    fn http_status_is_not_a_finance_claim() {
        let claims = finance_claim_numbers("HTTP 200 OK from API 404 fallback.", false);
        assert!(claims.is_empty(), "unexpected claims: {claims:?}");
        let lunch = finance_claim_numbers("Lunch is $12.", false);
        assert!(lunch.is_empty(), "unexpected lunch claim: {lunch:?}");
        let quote = finance_claim_numbers("AAPL is $210.50.", false);
        assert_eq!(quote, vec!["210.50"]);
    }

    #[test]
    fn coding_identifiers_are_not_finance_claims() {
        for answer in [
            "Fixed UTF-8 decoding in parser.rs.",
            "The SHA-256 digest is recorded in the receipt.",
            "See RFC 9110 for the status code.",
            "ISO 8601 timestamps are written as UTC.",
            "Set PORT 8080 in the example.",
            "Opened PR 12.",
            "修改了 parser.rs，UTF-8 解码已修复。",
            "已更新 receipt.rs 的 SHA-256 校验。",
        ] {
            let claims = finance_claim_numbers(answer, false);
            assert!(
                claims.is_empty(),
                "coding answer produced finance claims {claims:?}: {answer}"
            );
        }
        let bare_quote = finance_claim_numbers("AAPL 210.50", true);
        assert_eq!(bare_quote, vec!["210.50"]);
    }
}
