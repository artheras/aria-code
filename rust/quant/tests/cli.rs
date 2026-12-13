use std::io::Write;
use std::process::{Command, Stdio};

fn invoke(command: &str, payload: serde_json::Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_aria-quant"))
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn batch_matches_scalar_prices_and_greeks() {
    let spec = serde_json::json!({"s":100.0,"k":105.0,"t":0.5,"r":0.03,"sigma":0.2,"q":0.01,"is_call":true});
    let scalar = invoke("price", spec.clone());
    let batch = invoke(
        "price-batch",
        serde_json::json!({"specs":[spec.clone(),spec]}),
    );
    assert!(scalar.status.success() && batch.status.success());
    let scalar: serde_json::Value = serde_json::from_slice(&scalar.stdout).unwrap();
    let batch: serde_json::Value = serde_json::from_slice(&batch.stdout).unwrap();
    assert_eq!(batch["results"].as_array().unwrap().len(), 2);
    assert_eq!(batch["results"][0], scalar);
    assert_eq!(batch["results"][1], scalar);
}

#[test]
fn invalid_batch_fails_without_success_output() {
    for payload in [
        serde_json::json!({"specs":[]}),
        serde_json::json!({"specs":[{"s":0,"k":100,"t":1,"r":0,"sigma":0.2,"is_call":true}]}),
    ] {
        let result = invoke("price-batch", payload);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn cli_rejects_cross_timezone_future_information() {
    let result = invoke(
        "check-pit",
        serde_json::json!({"kind":"quote","success":true,"price":100,
        "available_at":"2026-12-03T09:00:00-05:00","as_of":"2026-12-03T13:00:00Z"}),
    );
    let body: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["passed"], false);
    assert_eq!(body["quality_status"], "rejected");
}

#[test]
fn agent_valuation_errors_are_returned_without_a_success_body() {
    use serde_json::json;
    for (name, input, expected) in [
        (
            "agent-dcf",
            json!({"base_fcf": 100, "wacc": 0.10}),
            "growth_rates must be a non-empty array of decimals",
        ),
        (
            "agent-dcf",
            json!({"base_fcf": 100, "wacc": 0.10, "growth_rates": [0.05], "diluted_shares": 0}),
            "DCF error: diluted_shares must be positive",
        ),
        (
            "agent-wacc",
            json!({"beta": 1.1}),
            "risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers",
        ),
        (
            "agent-peer-comps",
            json!({"peers": []}),
            "peers must be a non-empty array of objects",
        ),
    ] {
        let out = invoke(name, input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), expected);
    }
    let out = invoke("agent-peer-comps", json!({"peers": [{"ev_ebitda": 9}]}));
    assert!(!out.status.success());
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.starts_with("Invalid PeerCompsInput JSON:"));
    assert!(error.contains("symbol"));
}

#[test]
fn agent_risk_prefers_equity_and_preserves_explicit_assumptions() {
    use serde_json::{json, Value};
    let equity = json!([100, 102, 99, 104, 106]);
    let agent = invoke(
        "agent-risk-metrics",
        json!({"equity_curve": equity, "returns": ["ignored"], "periods_per_year": 52, "risk_free_rate": 0.035}),
    );
    let direct = invoke(
        "risk-metrics",
        json!({"series": equity, "is_returns": false, "periods_per_year": 52, "risk_free_rate": 0.035}),
    );
    assert!(agent.status.success() && direct.status.success());
    let mut want: Value = serde_json::from_slice(&direct.stdout).unwrap();
    want["source"] = json!("aria-quant");
    assert_eq!(
        serde_json::from_slice::<Value>(&agent.stdout).unwrap(),
        want
    );
}

#[test]
fn agent_portfolio_rejects_malformed_financial_inputs() {
    use serde_json::json;
    for (input, expected) in [
        (
            json!({"assets": ["A"], "returns": ["0.08"], "cov_matrix": [[0.04]]}),
            "returns[0] must be numeric",
        ),
        (
            json!({"assets": ["A"], "returns": [0.08], "cov_matrix": [["0.04"]]}),
            "cov_matrix[0][0] must be numeric",
        ),
        (
            json!({"assets": [null], "returns": [0.08], "cov_matrix": [[0.04]]}),
            "assets[0] must be a non-empty string",
        ),
        (
            json!({"assets": ["A"], "returns": [0.08], "cov_matrix": [[]]}),
            "cov_matrix row 0 has invalid length, expected 1",
        ),
    ] {
        let out = invoke("agent-portfolio", input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), expected);
    }
}

#[test]
fn agent_backtest_retains_only_the_last_50_trades() {
    use serde_json::{json, Value};
    let bars: Vec<_> = (0..120)
        .map(|i| {
            json!({
                "date": format!("bar-{i}"), "open": 100, "high": 100, "low": 100, "close": 100,
                "signal": if i % 2 == 0 { 1 } else { 0 },
            })
        })
        .collect();
    let direct = invoke("backtest", json!({"bars": bars}));
    let agent = invoke("agent-backtest", json!({"bars": bars}));
    assert!(direct.status.success() && agent.status.success());
    let mut want: Value = serde_json::from_slice(&direct.stdout).unwrap();
    let fields = want.as_object_mut().unwrap();
    let trades = fields.remove("trades").unwrap();
    let trades = trades.as_array().unwrap();
    assert!(trades.len() > 50);
    fields.insert("recent_trades".into(), json!(&trades[trades.len() - 50..]));
    fields.insert("source".into(), json!("aria-quant"));
    assert_eq!(
        serde_json::from_slice::<Value>(&agent.stdout).unwrap(),
        want
    );
}

#[test]
fn agent_backtest_rejects_invalid_required_bars() {
    use serde_json::json;
    for (input, expected) in [
        (
            json!({"bars": []}),
            "parameter 'bars' must be a non-empty array of bar objects {date, close, signal, ...}",
        ),
        (json!({"bars": [false]}), "bar at index 0 must be an object"),
        (
            json!({"bars": [{"close": "100"}]}),
            "bar at index 0 missing positive 'close' price",
        ),
    ] {
        let out = invoke("agent-backtest", input);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(String::from_utf8(out.stderr).unwrap().trim(), expected);
    }
}

#[test]
fn walk_forward_cli_runs_purged_folds() {
    use serde_json::{json, Value};
    let bars: Vec<_> = (0..120)
        .map(|i| {
            let base = 100.0 + (i as f64) * 0.4;
            json!({
                "date": format!("2026-01-{:02}", (i % 28) + 1),
                "open": base,
                "high": base + 0.5,
                "low": base - 0.5,
                "close": base + 0.3,
                "volume": 10000.0,
                "signal": 1.0,
            })
        })
        .collect();
    let out = invoke(
        "walk-forward",
        json!({"bars": bars, "n_splits": 3, "purge_gap": 2, "embargo_bars": 2}),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["total_folds"], 3);
    assert_eq!(parsed["folds"].as_array().unwrap().len(), 3);
}
