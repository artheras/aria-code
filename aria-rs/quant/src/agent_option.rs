//! Option-pricing tool contract shared by the two agent runtimes.
use aria_quant::{calculate_greeks, implied_volatility, price_american_crr, OptionSpec};
use serde_json::{json, Value};

pub(crate) const DEFAULT_AMERICAN_STEPS: usize = 500;

pub(crate) fn run(raw: &str) -> Result<Value, String> {
    let params: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid option tool JSON: {e}"))?;
    let number = |key: &str| params.get(key).and_then(Value::as_f64);
    let s = number("s").unwrap_or_default();
    let k = number("k").unwrap_or_default();
    let t = number("t").unwrap_or_default();
    if s <= 0.0 || k <= 0.0 || t <= 0.0 {
        return Err(
            "parameters s (spot), k (strike), and t (time to maturity > 0) are required positive numbers"
                .into(),
        );
    }
    let is_call = match params.get("is_call") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err("is_call must be a boolean".into()),
    };
    let spec = OptionSpec {
        s,
        k,
        t,
        r: number("r").unwrap_or_default(),
        q: number("q").unwrap_or_default(),
        sigma: number("sigma").filter(|v| *v > 0.0).unwrap_or(0.20),
        is_call,
    };
    let greeks = calculate_greeks(&spec);
    let mut result = json!({
        "spec": spec,
        "greeks": greeks,
        "source": "aria-quant",
    });
    if params.get("american").and_then(Value::as_bool) == Some(true) {
        result["american_price"] = json!(price_american_crr(&spec, DEFAULT_AMERICAN_STEPS));
    }
    if let Some(price) = number("market_price").filter(|v| *v > 0.0) {
        match implied_volatility(price, s, k, t, spec.r, spec.q, is_call) {
            Ok(iv) => result["implied_volatility"] = json!(iv),
            Err(error) => result["implied_volatility_error"] = json!(error),
        }
    }
    Ok(result)
}
