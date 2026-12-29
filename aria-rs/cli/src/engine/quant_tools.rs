//! Native quant tool adapters delegating to the `aria-quant` binary.
//!
//! Migrated from `go/runtime/quant_tools.go`.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn quant_bin_name() -> &'static str {
    if cfg!(windows) {
        "aria-quant.exe"
    } else {
        "aria-quant"
    }
}

pub fn find_quant_binary() -> Option<PathBuf> {
    if let Ok(configured) = std::env::var("ARIA_QUANT_BINARY") {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let bin_name = quant_bin_name();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Wheels install alongside the frontend, while a root launcher
            // in a frozen release finds its version-matched helper in _internal.
            for candidate in [dir.join(bin_name), dir.join("_internal").join(bin_name)] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Some(target_dir) = dir.parent() {
                let sibling = target_dir.join(bin_name);
                if sibling.is_file() {
                    return Some(sibling);
                }
            }
        }
    }
    for rel in [
        format!("rust/target/release/{bin_name}"),
        format!("rust/target/debug/{bin_name}"),
        format!("target/release/{bin_name}"),
        format!("target/debug/{bin_name}"),
    ] {
        let p = Path::new(&rel);
        if p.is_file() {
            return Some(p.canonicalize().unwrap_or_else(|_| p.to_path_buf()));
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
pub(super) fn run_native_quant_tool(subcommand: &str, payload: &Value) -> Result<Value, String> {
    run_quant_tool_with_method(subcommand, subcommand, payload)
}

fn run_quant_tool_with_method(
    subcommand: &str,
    method: &str,
    payload: &Value,
) -> Result<Value, String> {
    let bin = find_quant_binary().ok_or_else(|| {
        "aria-quant binary not found; set ARIA_QUANT_BINARY or install aria-quant in PATH"
            .to_string()
    })?;
    let raw = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let mut child = Command::new(&bin)
        .arg(subcommand)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("aria-quant {subcommand} failed to spawn: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&raw)
            .map_err(|e| format!("aria-quant {subcommand} stdin write failed: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("aria-quant {subcommand} wait failed: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("aria-quant {subcommand} exited with {}", output.status)
        } else {
            stderr
        });
    }
    let mut parsed: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| format!("aria-quant {subcommand} returned invalid JSON"))?;
    if let Some(obj) = parsed.as_object_mut() {
        obj.entry("provenance".to_string()).or_insert_with(|| {
            json!({
                "source": "caller-supplied inputs",
                "method": method,
                "as_of": Value::Null,
                "stale": false,
                "verified": true,
                "market_quote": false,
            })
        });
    } else {
        return Err(format!("aria-quant {subcommand} returned non-object JSON"));
    }
    Ok(parsed)
}

pub fn execute_price_option(params: &Value) -> Result<Value, String> {
    let mut result = run_quant_tool_with_method("agent-price", "price", params)?;
    // Before the migration only the nested Greeks response had provenance.
    let provenance = result
        .as_object_mut()
        .and_then(|object| object.remove("provenance"));
    let greeks = result
        .get_mut("greeks")
        .and_then(Value::as_object_mut)
        .ok_or("aria-quant agent-price returned invalid Greeks")?;
    if let Some(provenance) = provenance {
        greeks.entry("provenance").or_insert(provenance);
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn migrated_option_contract_has_nested_provenance() {
    if find_quant_binary().is_none() {
        return;
    }
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "../../../quant/tests/fixtures/agent-option.json"
    ))
    .unwrap();
    for case in cases {
        let result = execute_price_option(&case["input"]);
        if let Some(error) = case["error"].as_str() {
            assert_eq!(result.unwrap_err(), error);
            continue;
        }
        let result = result.unwrap();
        assert_eq!(result["source"], "aria-quant");
        assert_eq!(result["spec"]["is_call"], case["is_call"]);
        assert_eq!(result["spec"]["sigma"], case["sigma"]);
        assert!(result.get("provenance").is_none());
        assert_eq!(
            result["greeks"]["provenance"],
            json!({
                "source": "caller-supplied inputs",
                "method": "price",
                "as_of": null,
                "stale": false,
                "verified": true,
                "market_quote": false,
            })
        );
        if let Some(iv) = case["iv"].as_f64() {
            assert!((result["implied_volatility"].as_f64().unwrap() - iv).abs() < 0.001);
        }
        if let Some(error) = case["iv_error"].as_str() {
            assert_eq!(result["implied_volatility_error"], error);
        }
    }
}

pub fn execute_optimize_portfolio(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-portfolio", "portfolio", params)
}

pub fn execute_run_backtest(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-backtest", "backtest", params)
}

pub fn execute_dcf_valuation(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-dcf", "dcf", params)
}

pub fn execute_risk_metrics(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-risk-metrics", "risk-metrics", params)
}

pub fn execute_wacc_valuation(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-wacc", "wacc", params)
}

pub fn execute_peer_comps(params: &Value) -> Result<Value, String> {
    run_quant_tool_with_method("agent-peer-comps", "peer-comps", params)
}

pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "price_option",
                "description": "Price European/American options, Greeks, and implied volatility via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "s": { "type": "number" },
                        "k": { "type": "number" },
                        "t": { "type": "number" },
                        "r": { "type": "number" },
                        "q": { "type": "number" },
                        "sigma": { "type": "number" },
                        "is_call": { "type": "boolean" },
                        "american": { "type": "boolean" },
                        "market_price": { "type": "number" }
                    },
                    "required": ["s", "k", "t"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "optimize_portfolio",
                "description": "Compute risk-parity and minimum-variance portfolio allocations via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "assets": { "type": "array", "items": { "type": "string" } },
                        "returns": { "type": "array", "items": { "type": "number" } },
                        "cov_matrix": { "type": "array" }
                    },
                    "required": ["assets", "returns", "cov_matrix"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "run_backtest",
                "description": "Run an event-driven strategy backtest over OHLCV+signal bars via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "bars": { "type": "array" }
                    },
                    "required": ["bars"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "dcf_valuation",
                "description": "Run Discounted Cash Flow (DCF) equity valuation via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "base_fcf": { "type": "number" },
                        "growth_rates": { "type": "array", "items": { "type": "number" } },
                        "wacc": { "type": "number" }
                    },
                    "required": ["base_fcf", "growth_rates", "wacc"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "risk_metrics",
                "description": "Compute Sharpe, Sortino, drawdown, and VaR risk metrics via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "equity_curve": { "type": "array", "items": { "type": "number" } },
                        "returns": { "type": "array", "items": { "type": "number" } }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "wacc_valuation",
                "description": "Compute Weighted Average Cost of Capital (WACC) via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "risk_free_rate": { "type": "number" },
                        "beta": { "type": "number" },
                        "equity_risk_premium": { "type": "number" },
                        "cost_of_debt": { "type": "number" },
                        "tax_rate": { "type": "number" },
                        "equity_value": { "type": "number" },
                        "debt_value": { "type": "number" }
                    },
                    "required": ["risk_free_rate", "beta", "equity_risk_premium", "cost_of_debt", "tax_rate", "equity_value"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "peer_comps",
                "description": "Run comparable company multiples (EV/EBITDA, P/E, EV/Revenue) valuation via aria-quant.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "peers": { "type": "array" }
                    },
                    "required": ["peers"]
                }
            }
        }),
    ]
}
