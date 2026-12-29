//! Shared request contract for the two agent runtimes. The public aria-quant
//! commands continue to accept their existing typed input without these defaults.
use aria_quant::{
    compute_wacc, dcf_valuation, peer_comps_valuation, DCFInput, PeerCompsInput, WACCInput,
};
use serde_json::{json, Value};

pub(crate) fn run(command: &str, raw: &str) -> Result<Value, String> {
    let params: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid valuation tool JSON: {e}"))?;
    let mut out = match command {
        "agent-dcf" => {
            let req = dcf_input(&params)?;
            let out = dcf_valuation(&req).map_err(|e| format!("DCF error: {e}"))?;
            serde_json::to_value(out)
        }
        "agent-wacc" => {
            let num = |key: &str| number(&params, key);
            let required = "risk_free_rate, beta, equity_risk_premium, cost_of_debt, tax_rate, and equity_value are required numbers";
            let req = WACCInput {
                risk_free_rate: num("risk_free_rate").ok_or(required)?,
                beta: num("beta").ok_or(required)?,
                equity_risk_premium: num("equity_risk_premium").ok_or(required)?,
                cost_of_debt: num("cost_of_debt").ok_or(required)?,
                tax_rate: num("tax_rate").ok_or(required)?,
                equity_value: num("equity_value").ok_or(required)?,
                debt_value: num("debt_value").unwrap_or_default(),
            };
            let out = compute_wacc(&req).map_err(|e| format!("WACC error: {e}"))?;
            serde_json::to_value(out)
        }
        "agent-peer-comps" => {
            let peers = params
                .get("peers")
                .and_then(Value::as_array)
                .filter(|p| !p.is_empty())
                .ok_or("peers must be a non-empty array of objects")?;
            let num = |key: &str| number(&params, key);
            let req = PeerCompsInput {
                peers: serde_json::from_value(Value::Array(peers.clone()))
                    .map_err(|e| format!("Invalid PeerCompsInput JSON: {e}"))?,
                net_debt: num("net_debt").unwrap_or_default(),
                diluted_shares: num("diluted_shares").filter(|v| *v > 0.0).unwrap_or(1.0),
                target_ebitda: num("target_ebitda"),
                target_net_income: num("target_net_income"),
                target_revenue: num("target_revenue"),
            };
            let out = peer_comps_valuation(&req).map_err(|e| format!("Peer comps error: {e}"))?;
            serde_json::to_value(out)
        }
        _ => return Err(format!("Unknown valuation tool: {command}")),
    }
    .map_err(|e| format!("Could not encode valuation result: {e}"))?;
    out["source"] = json!("aria-quant");
    Ok(out)
}

fn number(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn dcf_input(params: &Value) -> Result<DCFInput, String> {
    let num = |key: &str| number(params, key);
    let required = "base_fcf and wacc are required numbers";
    let base_fcf = num("base_fcf").ok_or(required)?;
    let wacc = num("wacc").ok_or(required)?;
    let rates = params
        .get("growth_rates")
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty())
        .ok_or("growth_rates must be a non-empty array of decimals")?;
    let growth_rates = rates
        .iter()
        .enumerate()
        .map(|(i, rate)| {
            rate.as_f64()
                .ok_or_else(|| format!("growth_rates[{i}] must be numeric"))
        })
        .collect::<Result<_, _>>()?;
    Ok(DCFInput {
        base_fcf,
        wacc,
        growth_rates,
        terminal_growth: num("terminal_growth").unwrap_or(0.025),
        net_debt: num("net_debt").unwrap_or_default(),
        diluted_shares: num("diluted_shares").unwrap_or(1.0),
        current_price: num("current_price").filter(|v| *v > 0.0),
    })
}
