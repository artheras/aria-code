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
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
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

pub fn run_native_quant_tool(subcommand: &str, payload: &Value) -> Result<Value, String> {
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
                "method": subcommand,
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

fn num(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

pub fn execute_price_option(params: &Value) -> Result<Value, String> {
    let s = num(params, "s").unwrap_or(0.0);
    let k = num(params, "k").unwrap_or(0.0);
    let t = num(params, "t").unwrap_or(0.0);
    if s <= 0.0 || k <= 0.0 || t <= 0.0 {
        return Err(
            "parameters s (spot), k (strike), and t (time to maturity > 0) are required positive numbers"
                .into(),
        );
    }
    let r = num(params, "r").unwrap_or(0.0);
    let q = num(params, "q").unwrap_or(0.0);
    let sigma = num(params, "sigma").filter(|v| *v > 0.0).unwrap_or(0.20);
    let is_call = params
        .get("is_call")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let spec = json!({
        "s": s,
        "k": k,
        "t": t,
        "r": r,
        "q": q,
        "sigma": sigma,
        "is_call": is_call,
    });
    let greeks = run_native_quant_tool("price", &spec)?;
    let mut data = json!({
        "spec": spec,
        "greeks": greeks,
        "source": "aria-quant",
    });
    if params
        .get("american")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let amer = run_native_quant_tool("american", &spec)?;
        if let Some(ap) = amer.get("american_price") {
            data["american_price"] = ap.clone();
        }
    }
    if let Some(mkt_price) = num(params, "market_price").filter(|v| *v > 0.0) {
        let iv_req = json!({
            "market_price": mkt_price,
            "s": s,
            "k": k,
            "t": t,
            "r": r,
            "q": q,
            "is_call": is_call,
        });
        match run_native_quant_tool("implied-vol", &iv_req) {
            Ok(iv_map) => {
                if let Some(iv) = iv_map.get("implied_volatility") {
                    data["implied_volatility"] = iv.clone();
                }
            }
            Err(err) => {
                data["implied_volatility_error"] = json!(err);
            }
        }
    }
    Ok(data)
}

pub fn execute_optimize_portfolio(params: &Value) -> Result<Value, String> {
    let assets_raw = params
        .get("assets")
        .and_then(Value::as_array)
        .ok_or("assets, returns, and cov_matrix must be provided with matching dimensions")?;
    let returns_raw = params
        .get("returns")
        .and_then(Value::as_array)
        .ok_or("assets, returns, and cov_matrix must be provided with matching dimensions")?;
    let cov_raw = params
        .get("cov_matrix")
        .and_then(Value::as_array)
        .ok_or("assets, returns, and cov_matrix must be provided with matching dimensions")?;

    let n = assets_raw.len();
    if n == 0 || returns_raw.len() != n || cov_raw.len() != n {
        return Err(
            "assets, returns, and cov_matrix must be provided with matching dimensions".into(),
        );
    }

    let assets: Vec<String> = assets_raw
        .iter()
        .map(|a| {
            a.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| a.to_string())
        })
        .collect();
    let returns: Vec<f64> = returns_raw
        .iter()
        .map(|v| v.as_f64().unwrap_or(0.0))
        .collect();
    let mut cov = Vec::with_capacity(n);
    for (i, row) in cov_raw.iter().enumerate() {
        let row_arr = row
            .as_array()
            .filter(|r| r.len() == n)
            .ok_or_else(|| format!("cov_matrix row {i} has invalid length, expected {n}"))?;
        cov.push(
            row_arr
                .iter()
                .map(|v| v.as_f64().unwrap_or(0.0))
                .collect::<Vec<f64>>(),
        );
    }

    let mut res = run_native_quant_tool(
        "portfolio",
        &json!({
            "assets": assets,
            "returns": returns,
            "cov_matrix": cov,
        }),
    )?;
    res["source"] = json!("aria-quant");
    Ok(res)
}

pub fn execute_run_backtest(params: &Value) -> Result<Value, String> {
    let bars_raw = params
        .get("bars")
        .and_then(Value::as_array)
        .filter(|b| !b.is_empty())
        .ok_or(
            "parameter 'bars' must be a non-empty array of bar objects {date, close, signal, ...}",
        )?;
    let mut bars = Vec::with_capacity(bars_raw.len());
    for (i, item) in bars_raw.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("bar at index {i} must be an object"))?;
        let close = obj
            .get("close")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .ok_or_else(|| format!("bar at index {i} missing positive 'close' price"))?;
        let date = obj
            .get("date")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("bar-{i}"));
        let open = obj
            .get("open")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(close);
        let high = obj
            .get("high")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(close);
        let low = obj
            .get("low")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(close);
        let volume = obj.get("volume").and_then(Value::as_f64).unwrap_or(0.0);
        let signal = obj.get("signal").and_then(Value::as_f64).unwrap_or(0.0);
        bars.push(json!({
            "date": date,
            "open": open,
            "high": high,
            "low": low,
            "close": close,
            "volume": volume,
            "signal": signal,
        }));
    }

    let cfg = json!({
        "initial_capital": num(params, "initial_capital").filter(|v| *v > 0.0).unwrap_or(100_000.0),
        "commission_bps": num(params, "commission_bps").filter(|v| *v >= 0.0).unwrap_or(5.0),
        "slippage_bps": num(params, "slippage_bps").filter(|v| *v >= 0.0).unwrap_or(5.0),
        "allow_short": params.get("allow_short").and_then(Value::as_bool).unwrap_or(false),
        "risk_free_rate": num(params, "risk_free_rate").unwrap_or(0.02),
        "periods_per_year": num(params, "periods_per_year").filter(|v| *v > 0.0).unwrap_or(252.0),
    });

    let mut res = run_native_quant_tool("backtest", &json!({ "bars": bars, "config": cfg }))?;
    if let Some(trades) = res.get("trades").and_then(Value::as_array).cloned() {
        let start = trades.len().saturating_sub(50);
        res["recent_trades"] = json!(trades[start..]);
        if let Some(obj) = res.as_object_mut() {
            obj.remove("trades");
        }
    }
    res["source"] = json!("aria-quant");
    Ok(res)
}

pub fn execute_dcf_valuation(params: &Value) -> Result<Value, String> {
    let base_fcf = num(params, "base_fcf").ok_or("base_fcf and wacc are required numbers")?;
    let wacc = num(params, "wacc").ok_or("base_fcf and wacc are required numbers")?;
    let raw_rates = params
        .get("growth_rates")
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty())
        .ok_or("growth_rates must be a non-empty array of decimals")?;
    let mut rates = Vec::with_capacity(raw_rates.len());
    for (i, item) in raw_rates.iter().enumerate() {
        let v = item
            .as_f64()
            .ok_or_else(|| format!("growth_rates[{i}] must be numeric"))?;
        rates.push(v);
    }
    let mut payload = json!({
        "base_fcf": base_fcf,
        "growth_rates": rates,
        "wacc": wacc,
        "terminal_growth": num(params, "terminal_growth").unwrap_or(0.025),
        "net_debt": num(params, "net_debt").unwrap_or(0.0),
        "diluted_shares": num(params, "diluted_shares").unwrap_or(1.0),
    });
    if let Some(price) = num(params, "current_price").filter(|v| *v > 0.0) {
        payload["current_price"] = json!(price);
    }
    let mut data = run_native_quant_tool("dcf", &payload)?;
    data["source"] = json!("aria-quant");
    Ok(data)
}

pub fn execute_risk_metrics(params: &Value) -> Result<Value, String> {
    let (raw_series, is_returns) = match params
        .get("equity_curve")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
    {
        Some(s) => (s, false),
        None => {
            let r = params
                .get("returns")
                .and_then(Value::as_array)
                .filter(|s| !s.is_empty())
                .ok_or("provide 'equity_curve' or 'returns' array")?;
            (r, true)
        }
    };
    let mut series = Vec::with_capacity(raw_series.len());
    for (i, item) in raw_series.iter().enumerate() {
        let v = item
            .as_f64()
            .ok_or_else(|| format!("series[{i}] must be numeric"))?;
        series.push(v);
    }
    let mut out = run_native_quant_tool(
        "risk-metrics",
        &json!({
            "series": series,
            "is_returns": is_returns,
            "periods_per_year": num(params, "periods_per_year").filter(|v| *v > 0.0).unwrap_or(252.0),
            "risk_free_rate": num(params, "risk_free_rate").unwrap_or(0.02),
        }),
    )?;
    out["source"] = json!("aria-quant");
    Ok(out)
}

pub fn execute_wacc_valuation(params: &Value) -> Result<Value, String> {
    let rf = num(params, "risk_free_rate")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let beta = num(params, "beta")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let erp = num(params, "equity_risk_premium")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let kd = num(params, "cost_of_debt")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let tax = num(params, "tax_rate")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let eq = num(params, "equity_value")
        .ok_or("risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers")?;
    let debt = num(params, "debt_value").unwrap_or(0.0);

    let mut data = run_native_quant_tool(
        "wacc",
        &json!({
            "risk_free_rate": rf,
            "beta": beta,
            "equity_risk_premium": erp,
            "cost_of_debt": kd,
            "tax_rate": tax,
            "equity_value": eq,
            "debt_value": debt,
        }),
    )?;
    data["source"] = json!("aria-quant");
    Ok(data)
}

pub fn execute_peer_comps(params: &Value) -> Result<Value, String> {
    let peers = params
        .get("peers")
        .and_then(Value::as_array)
        .filter(|p| !p.is_empty())
        .ok_or("peers must be a non-empty array of objects")?;
    let mut payload = json!({
        "peers": peers,
        "net_debt": num(params, "net_debt").unwrap_or(0.0),
        "diluted_shares": num(params, "diluted_shares").filter(|v| *v > 0.0).unwrap_or(1.0),
    });
    if let Some(v) = num(params, "target_ebitda") {
        payload["target_ebitda"] = json!(v);
    }
    if let Some(v) = num(params, "target_net_income") {
        payload["target_net_income"] = json!(v);
    }
    if let Some(v) = num(params, "target_revenue") {
        payload["target_revenue"] = json!(v);
    }
    let mut data = run_native_quant_tool("peer-comps", &payload)?;
    data["source"] = json!("aria-quant");
    Ok(data)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_quant_inputs_deterministically() {
        assert!(execute_price_option(&json!({"s": 0.0, "k": 100.0, "t": 1.0})).is_err());
        assert!(execute_optimize_portfolio(&json!({"assets": ["A"], "returns": []})).is_err());
        assert!(execute_run_backtest(&json!({"bars": []})).is_err());
        assert!(execute_dcf_valuation(&json!({"base_fcf": 100.0, "wacc": 0.1})).is_err());
        assert!(execute_risk_metrics(&json!({})).is_err());
        assert!(execute_wacc_valuation(&json!({"beta": 1.1})).is_err());
        assert!(execute_peer_comps(&json!({"peers": []})).is_err());
    }
}
