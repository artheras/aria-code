//! Shared agent request and result for the Go and Rust frontends.
//! The typed backtest command and file-based strategy command are separate.
use aria_quant::{run_backtest, BacktestConfig, BacktestRequest, BarInput};
use serde_json::{json, Value};

const RECENT_TRADES_LIMIT: usize = 50;

pub(crate) fn run(raw: &str) -> Result<Value, String> {
    let params =
        serde_json::from_str(raw).map_err(|e| format!("Invalid backtest tool JSON: {e}"))?;
    let request = normalize(&params)?;
    let mut result = run_backtest(&request.bars, &request.config);
    let trades = std::mem::take(&mut result.trades);
    let recent_trades = &trades[trades.len().saturating_sub(RECENT_TRADES_LIMIT)..];
    let mut output = serde_json::to_value(result).map_err(|e| e.to_string())?;
    let fields = output
        .as_object_mut()
        .ok_or("Backtest result must be an object")?;
    fields.remove("trades");
    fields.insert("recent_trades".into(), json!(recent_trades));
    fields.insert("source".into(), json!("aria-quant"));
    Ok(output)
}

fn normalize(params: &Value) -> Result<BacktestRequest, String> {
    let bars = params
        .get("bars")
        .and_then(Value::as_array)
        .filter(|bars| !bars.is_empty())
        .ok_or(
            "parameter 'bars' must be a non-empty array of bar objects {date, close, signal, ...}",
        )?;
    let bars = bars
        .iter()
        .enumerate()
        .map(|(i, bar)| {
            if !bar.is_object() {
                return Err(format!("bar at index {i} must be an object"));
            }
            let close = positive(bar, "close")
                .ok_or_else(|| format!("bar at index {i} missing positive 'close' price"))?;
            let date = bar
                .get("date")
                .and_then(Value::as_str)
                .filter(|date| !date.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("bar-{i}"));
            Ok(BarInput {
                date,
                open: positive(bar, "open").unwrap_or(close),
                high: positive(bar, "high").unwrap_or(close),
                low: positive(bar, "low").unwrap_or(close),
                close,
                volume: number(bar, "volume").unwrap_or_default(),
                signal: number(bar, "signal").unwrap_or_default(),
            })
        })
        .collect::<Result<_, _>>()?;
    let defaults = BacktestConfig::default();
    Ok(BacktestRequest {
        bars,
        config: BacktestConfig {
            initial_capital: positive(params, "initial_capital")
                .unwrap_or(defaults.initial_capital),
            commission_bps: number(params, "commission_bps")
                .filter(|v| *v >= 0.0)
                .unwrap_or(defaults.commission_bps),
            slippage_bps: number(params, "slippage_bps")
                .filter(|v| *v >= 0.0)
                .unwrap_or(defaults.slippage_bps),
            allow_short: params
                .get("allow_short")
                .and_then(Value::as_bool)
                .unwrap_or(defaults.allow_short),
            risk_free_rate: number(params, "risk_free_rate").unwrap_or(defaults.risk_free_rate),
            periods_per_year: positive(params, "periods_per_year")
                .unwrap_or(defaults.periods_per_year),
        },
    })
}

fn number(params: &Value, key: &str) -> Option<f64> {
    params.get(key).and_then(Value::as_f64)
}

fn positive(params: &Value, key: &str) -> Option<f64> {
    number(params, key).filter(|v| *v > 0.0)
}
