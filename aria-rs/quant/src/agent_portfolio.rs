//! Agent input and output contracts shared by the Go and Rust runtimes.
use aria_quant::{
    calculate_risk_metrics, optimize_min_variance, optimize_risk_parity, portfolio_return,
    portfolio_volatility, PortfolioAllocation, PortfolioInput, RiskMetricsInput,
};
use serde_json::{json, Value};

pub(crate) fn run(command: &str, raw: &str) -> Result<Value, String> {
    let params: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid portfolio tool JSON: {e}"))?;
    let mut output = match command {
        "agent-portfolio" => portfolio_result(agent_portfolio_input(&params)?),
        "agent-risk-metrics" => {
            let input = risk_input(&params)?;
            let result =
                calculate_risk_metrics(&input).map_err(|e| format!("Risk metrics error: {e}"))?;
            serde_json::to_value(result)
                .map_err(|e| format!("Could not encode risk metrics: {e}"))?
        }
        _ => return Err(format!("Unknown portfolio tool: {command}")),
    };
    output["source"] = json!("aria-quant");
    Ok(output)
}

fn agent_portfolio_input(params: &Value) -> Result<PortfolioInput, String> {
    let array = |key: &str| params.get(key).and_then(Value::as_array);
    let dimensions = "assets, returns, and cov_matrix must be provided with matching dimensions";
    let assets = array("assets")
        .filter(|a| !a.is_empty())
        .ok_or(dimensions)?;
    let n = assets.len();
    let returns = array("returns")
        .filter(|r| r.len() == n)
        .ok_or(dimensions)?;
    let cov = array("cov_matrix")
        .filter(|r| r.len() == n)
        .ok_or(dimensions)?;
    let assets = assets
        .iter()
        .enumerate()
        .map(|(i, a)| {
            a.as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("assets[{i}] must be a non-empty string"))
        })
        .collect::<Result<_, _>>()?;
    let returns = numbers(returns, "returns")?;
    let cov_matrix =
        cov.iter()
            .enumerate()
            .map(|(i, row)| {
                let row = row.as_array().filter(|r| r.len() == n).ok_or_else(|| {
                    format!("cov_matrix row {i} has invalid length, expected {n}")
                })?;
                numbers(row, &format!("cov_matrix[{i}]"))
            })
            .collect::<Result<_, _>>()?;
    Ok(PortfolioInput {
        assets,
        returns,
        cov_matrix,
        // Both agent entry points previously used the typed engine default.
        risk_free_rate: None,
    })
}

fn risk_input(params: &Value) -> Result<RiskMetricsInput, String> {
    let array = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
    };
    let (series, is_returns) = match array("equity_curve") {
        Some(equity) => (equity, false),
        None => (
            array("returns").ok_or("provide 'equity_curve' or 'returns' array")?,
            true,
        ),
    };
    let number = |key: &str| params.get(key).and_then(Value::as_f64);
    Ok(RiskMetricsInput {
        series: numbers(series, "series")?,
        is_returns,
        periods_per_year: number("periods_per_year")
            .filter(|v| *v > 0.0)
            .unwrap_or(252.0),
        risk_free_rate: number("risk_free_rate").unwrap_or(0.02),
    })
}

fn numbers(values: &[Value], key: &str) -> Result<Vec<f64>, String> {
    values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            value
                .as_f64()
                .ok_or_else(|| format!("{key}[{i}] must be numeric"))
        })
        .collect()
}

// Both public and agent requests use the same optimizer and output fields.
pub(crate) fn portfolio_result(inp: PortfolioInput) -> Value {
    let rf = inp.risk_free_rate.unwrap_or(0.02);
    let rp_weights = optimize_risk_parity(&inp.cov_matrix);
    let rp_ret = portfolio_return(&rp_weights, &inp.returns);
    let rp_vol = portfolio_volatility(&rp_weights, &inp.cov_matrix);
    let rp_sharpe = if rp_vol > 1e-8 {
        (rp_ret - rf) / rp_vol
    } else {
        0.0
    };

    let mv_weights = optimize_min_variance(&inp.cov_matrix);
    let mv_ret = portfolio_return(&mv_weights, &inp.returns);
    let mv_vol = portfolio_volatility(&mv_weights, &inp.cov_matrix);
    let mv_sharpe = if mv_vol > 1e-8 {
        (mv_ret - rf) / mv_vol
    } else {
        0.0
    };

    serde_json::json!({
        "assets": inp.assets,
        "risk_parity": PortfolioAllocation {
            method: "risk_parity".to_string(),
            weights: rp_weights,
            expected_return: rp_ret,
            expected_volatility: rp_vol,
            sharpe_ratio: rp_sharpe,
        },
        "minimum_variance": PortfolioAllocation {
            method: "minimum_variance".to_string(),
            weights: mv_weights,
            expected_return: mv_ret,
            expected_volatility: mv_vol,
            sharpe_ratio: mv_sharpe,
        }
    })
}
