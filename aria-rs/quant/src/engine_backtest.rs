use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineBar {
    pub date: String,
    pub open: f64,
    #[serde(default)]
    pub high: f64,
    #[serde(default)]
    pub low: f64,
    pub close: f64,
    #[serde(default)]
    pub volume: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSeries {
    pub symbol: String,
    pub bars: Vec<EngineBar>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EngineBacktestRequest {
    pub data: Vec<EngineSeries>,
    #[serde(default)]
    pub strategy: String,
    #[serde(default)]
    pub starting_cash: Option<f64>,
    #[serde(default)]
    pub commission: Option<f64>,
    #[serde(default)]
    pub slippage: Option<f64>,
    #[serde(default)]
    pub periods_per_year: Option<usize>,
    #[serde(default)]
    pub fast: Option<usize>,
    #[serde(default)]
    pub slow: Option<usize>,
    #[serde(default)]
    pub weight: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnginePoint {
    pub date: String,
    pub equity: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineTrade {
    pub date: String,
    pub symbol: String,
    pub side: String,
    pub qty: f64,
    pub price: f64,
    pub fee: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub realized_pnl: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineMetrics {
    pub total_return: f64,
    pub annual_return: f64,
    pub sharpe: f64,
    pub max_drawdown: f64,
    pub n_trades: usize,
    pub win_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineBacktestResult {
    pub strategy: String,
    pub symbols: Vec<String>,
    pub starting_cash: f64,
    pub equity_curve: Vec<EnginePoint>,
    pub trades: Vec<EngineTrade>,
    pub metrics: EngineMetrics,
    pub benchmark: HashMap<String, f64>,
}

#[derive(Debug, Clone)]
struct EngineOrder {
    symbol: String,
    action: String,
    quantity: f64,
    target_weight: Option<f64>,
}

fn round_places(n: f64, places: usize) -> f64 {
    let v = format!("{:.*}", places, n).parse::<f64>().unwrap_or(n);
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_day(text: &str) -> Option<i64> {
    if text.len() < 10 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i64 = text[0..4].parse().ok()?;
    let m: i64 = text[5..7].parse().ok()?;
    let d: i64 = text[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn span_years(first: &str, last: &str) -> Option<f64> {
    let a = parse_day(first)?;
    let b = parse_day(last)?;
    if b <= a {
        return None;
    }
    let days = (b - a) as f64;
    Some((days / 365.25).max(1.0 / 252.0))
}

fn normalize_order(
    o: EngineOrder,
    equity: f64,
    prices: &HashMap<String, f64>,
    positions: &HashMap<String, f64>,
) -> EngineOrder {
    if o.action != "target" {
        return o;
    }
    let Some(tw) = o.target_weight else {
        return o;
    };
    let price = prices.get(&o.symbol).copied().unwrap_or(0.0);
    if price <= 0.0 {
        return EngineOrder {
            symbol: o.symbol,
            action: "buy".to_string(),
            quantity: 0.0,
            target_weight: None,
        };
    }
    let pos = positions.get(&o.symbol).copied().unwrap_or(0.0);
    let delta = tw * equity / price - pos;
    let side = if delta < 0.0 { "sell" } else { "buy" };
    EngineOrder {
        symbol: o.symbol,
        action: side.to_string(),
        quantity: round_places(delta.abs(), 6),
        target_weight: None,
    }
}

enum StrategyKind {
    BuyHold {
        weight: f64,
        entered: HashSet<String>,
    },
    SmaCross {
        fast: usize,
        slow: usize,
        weight: f64,
    },
}

impl StrategyKind {
    fn name(&self) -> &'static str {
        match self {
            StrategyKind::BuyHold { .. } => "buy_hold",
            StrategyKind::SmaCross { .. } => "sma_cross",
        }
    }

    fn on_bar(
        &mut self,
        current_symbols: &[String],
        current_bars_len: usize,
        history: &HashMap<String, Vec<EngineBar>>,
        positions: &HashMap<String, f64>,
    ) -> Vec<EngineOrder> {
        let mut orders = Vec::new();
        let denom = (current_bars_len as f64).max(1.0);
        match self {
            StrategyKind::BuyHold { weight, entered } => {
                let per = *weight / denom;
                for symbol in current_symbols {
                    if !entered.contains(symbol) {
                        entered.insert(symbol.clone());
                        orders.push(EngineOrder {
                            symbol: symbol.clone(),
                            action: "target".to_string(),
                            quantity: 0.0,
                            target_weight: Some(per),
                        });
                    }
                }
            }
            StrategyKind::SmaCross { fast, slow, weight } => {
                let per = *weight / denom;
                for symbol in current_symbols {
                    let Some(bars) = history.get(symbol) else {
                        continue;
                    };
                    if bars.len() < *slow {
                        continue;
                    }
                    let start = bars.len().saturating_sub(*fast);
                    let fast_sum: f64 = bars[start..].iter().map(|b| b.close).sum();
                    let slow_sum: f64 = bars[bars.len() - *slow..].iter().map(|b| b.close).sum();
                    let fast_avg = fast_sum / (*fast as f64);
                    let slow_avg = slow_sum / (*slow as f64);
                    let held = positions.get(symbol).copied().unwrap_or(0.0) > 0.0;
                    if fast_avg > slow_avg && !held {
                        orders.push(EngineOrder {
                            symbol: symbol.clone(),
                            action: "target".to_string(),
                            quantity: 0.0,
                            target_weight: Some(per),
                        });
                    } else if fast_avg <= slow_avg && held {
                        orders.push(EngineOrder {
                            symbol: symbol.clone(),
                            action: "target".to_string(),
                            quantity: 0.0,
                            target_weight: Some(0.0),
                        });
                    }
                }
            }
        }
        orders
    }
}

fn calculate_metrics(
    curve: &[EnginePoint],
    trades: &[EngineTrade],
    periods: usize,
) -> EngineMetrics {
    let mut m = EngineMetrics {
        total_return: 0.0,
        annual_return: 0.0,
        sharpe: 0.0,
        max_drawdown: 0.0,
        n_trades: trades.len(),
        win_rate: 0.0,
    };
    if curve.len() < 2 || curve[0].equity <= 0.0 {
        return m;
    }

    let mut returns = Vec::with_capacity(curve.len() - 1);
    let mut peak = curve[0].equity;
    let mut drawdown = 0.0_f64;

    for (i, p) in curve.iter().enumerate() {
        peak = peak.max(p.equity);
        if peak > 0.0 {
            drawdown = drawdown.min(p.equity / peak - 1.0);
        }
        if i > 0 && curve[i - 1].equity > 0.0 {
            returns.push(p.equity / curve[i - 1].equity - 1.0);
        }
    }

    let total = curve[curve.len() - 1].equity / curve[0].equity - 1.0;
    m.total_return = round_places(total, 6);

    let mut sharpe_periods = 252.0_f64;
    let mut annual = -1.0_f64;
    if periods > 0 {
        sharpe_periods = periods as f64;
        if total > -1.0 {
            annual = (1.0 + total).powf(sharpe_periods / (curve.len() as f64)) - 1.0;
        }
    } else if let Some(years) = span_years(&curve[0].date, &curve[curve.len() - 1].date) {
        sharpe_periods = (returns.len() as f64) / years;
        if total > -1.0 {
            annual = (1.0 + total).powf(1.0 / years) - 1.0;
        }
    } else if total > -1.0 {
        annual = (1.0 + total).powf(sharpe_periods / (curve.len() as f64)) - 1.0;
    }

    m.annual_return = round_places(annual, 6);
    m.max_drawdown = round_places(drawdown, 6);

    if returns.len() >= 2 {
        let mean = returns.iter().sum::<f64>() / (returns.len() as f64);
        let variance = returns.iter().map(|r| (r - mean) * (r - mean)).sum::<f64>()
            / ((returns.len() - 1) as f64);
        let std = variance.sqrt();
        if std > 0.0 {
            m.sharpe = round_places(mean / std * sharpe_periods.sqrt(), 4);
        }
    }

    let mut sells = 0usize;
    let mut wins = 0usize;
    for t in trades {
        if t.side == "sell" {
            sells += 1;
            if t.realized_pnl.is_some_and(|p| p > 0.0) {
                wins += 1;
            }
        }
    }
    if sells > 0 {
        m.win_rate = round_places((wins as f64) / (sells as f64), 4);
    }
    m
}

pub fn run_engine_backtest(req: &EngineBacktestRequest) -> Result<EngineBacktestResult, String> {
    let starting_cash = req.starting_cash.unwrap_or(100_000.0);
    let commission = req.commission.unwrap_or(0.0005);
    let slippage = req.slippage.unwrap_or(0.0005);
    let periods_per_year = req.periods_per_year.unwrap_or(0);

    if !starting_cash.is_finite()
        || starting_cash <= 0.0
        || !commission.is_finite()
        || commission < 0.0
        || commission >= 1.0
        || !slippage.is_finite()
        || slippage < 0.0
        || slippage >= 1.0
    {
        return Err("invalid backtest capital, costs or periods".to_string());
    }

    let strategy_name = if req.strategy.is_empty() {
        "buy_hold"
    } else {
        req.strategy.as_str()
    };

    let mut strategy = match strategy_name {
        "buy_hold" => {
            let w = req.weight.unwrap_or(1.0);
            if !w.is_finite() || w < 0.0 {
                return Err("invalid strategy weight".to_string());
            }
            StrategyKind::BuyHold {
                weight: w,
                entered: HashSet::new(),
            }
        }
        "sma_cross" => {
            let fast = req.fast.filter(|&f| f != 0).unwrap_or(20);
            let slow = req.slow.filter(|&s| s != 0).unwrap_or(60);
            if fast < 1 || slow < 1 {
                return Err("moving-average windows must be positive".to_string());
            }
            let w = req.weight.unwrap_or(0.95);
            if !w.is_finite() || w < 0.0 {
                return Err("invalid strategy weight".to_string());
            }
            StrategyKind::SmaCross {
                fast,
                slow,
                weight: w,
            }
        }
        other => {
            return Err(format!(
                "unknown strategy: {} (have: buy_hold, sma_cross)",
                other
            ));
        }
    };

    let mut symbols = Vec::with_capacity(req.data.len());
    let mut by_date: HashMap<String, HashMap<String, EngineBar>> = HashMap::new();
    let mut dates_set = BTreeSet::new();

    for series in &req.data {
        if series.symbol.is_empty() {
            return Err("empty symbol".to_string());
        }
        if by_date.contains_key(&series.symbol) {
            return Err("duplicate symbol".to_string());
        }
        symbols.push(series.symbol.clone());
        let mut sym_map = HashMap::new();
        for bar in &series.bars {
            if bar.date.is_empty()
                || !bar.open.is_finite()
                || !bar.close.is_finite()
                || bar.open <= 0.0
                || bar.close <= 0.0
            {
                return Err(format!(
                    "invalid date or open/close price for {}",
                    series.symbol
                ));
            }
            dates_set.insert(bar.date.clone());
            sym_map.insert(bar.date.clone(), bar.clone());
        }
        by_date.insert(series.symbol.clone(), sym_map);
    }

    let mut cash = starting_cash;
    let mut positions: HashMap<String, f64> = HashMap::new();
    let mut cost: HashMap<String, f64> = HashMap::new();
    let mut history: HashMap<String, Vec<EngineBar>> = HashMap::new();
    let mut last: HashMap<String, f64> = HashMap::new();
    let mut pending: Vec<EngineOrder> = Vec::new();
    let mut equity_curve = Vec::with_capacity(dates_set.len());
    let mut trades = Vec::new();

    for date in &dates_set {
        let mut current: HashMap<String, EngineBar> = HashMap::new();
        let mut current_symbols = Vec::new();
        for symbol in &symbols {
            if let Some(bar) = by_date.get(symbol).and_then(|m| m.get(date)) {
                current.insert(symbol.clone(), bar.clone());
                current_symbols.push(symbol.clone());
                history.entry(symbol.clone()).or_default().push(bar.clone());
                last.insert(symbol.clone(), bar.close);
            }
        }

        for order in pending.drain(..) {
            let Some(bar) = current.get(&order.symbol) else {
                continue;
            };
            if order.quantity <= 0.0 {
                continue;
            }
            let fill = if order.action == "sell" {
                bar.open * (1.0 - slippage)
            } else {
                bar.open * (1.0 + slippage)
            };
            let mut qty = order.quantity;
            if order.action == "buy" {
                let mut gross = fill * qty;
                let mut fee = gross * commission;
                if gross + fee > cash {
                    qty = (cash / (fill * (1.0 + commission))).max(0.0);
                    gross = fill * qty;
                    fee = gross * commission;
                }
                if qty <= 0.0 {
                    continue;
                }
                let old_qty = positions.get(&order.symbol).copied().unwrap_or(0.0);
                let new_qty = old_qty + qty;
                let old_cost = cost.get(&order.symbol).copied().unwrap_or(0.0);
                cost.insert(
                    order.symbol.clone(),
                    (old_cost * old_qty + fill * qty) / new_qty,
                );
                positions.insert(order.symbol.clone(), new_qty);
                cash -= gross + fee;
                trades.push(EngineTrade {
                    date: date.clone(),
                    symbol: order.symbol,
                    side: "buy".to_string(),
                    qty: round_places(qty, 6),
                    price: round_places(fill, 6),
                    fee: round_places(fee, 6),
                    realized_pnl: None,
                });
            } else if order.action == "sell" {
                let held = positions.get(&order.symbol).copied().unwrap_or(0.0);
                qty = qty.min(held);
                if qty <= 0.0 {
                    continue;
                }
                let gross = fill * qty;
                let fee = gross * commission;
                let avg_cost = cost.get(&order.symbol).copied().unwrap_or(0.0);
                let realized = round_places((fill - avg_cost) * qty - fee, 6);
                positions.insert(order.symbol.clone(), held - qty);
                cash += gross - fee;
                trades.push(EngineTrade {
                    date: date.clone(),
                    symbol: order.symbol,
                    side: "sell".to_string(),
                    qty: round_places(qty, 6),
                    price: round_places(fill, 6),
                    fee: round_places(fee, 6),
                    realized_pnl: Some(realized),
                });
            }
        }

        let market: f64 = symbols
            .iter()
            .map(|s| positions.get(s).copied().unwrap_or(0.0) * last.get(s).copied().unwrap_or(0.0))
            .sum();
        let equity = cash + market;
        equity_curve.push(EnginePoint {
            date: date.clone(),
            equity: round_places(equity, 4),
        });

        let orders = strategy.on_bar(&current_symbols, current.len(), &history, &positions);
        for o in orders {
            if !by_date.contains_key(&o.symbol) {
                return Err("strategy returned an unknown symbol".to_string());
            }
            if !o.quantity.is_finite() || o.target_weight.is_some_and(|w| !w.is_finite()) {
                return Err("strategy returned a non-finite order".to_string());
            }
            if o.action != "buy" && o.action != "sell" && o.action != "target" {
                return Err("strategy returned an unknown action".to_string());
            }
            pending.push(normalize_order(o, equity, &last, &positions));
        }
    }

    let metrics = calculate_metrics(&equity_curve, &trades, periods_per_year);
    let mut benchmark_sum = 0.0;
    let mut benchmark_n = 0usize;
    if dates_set.len() >= 2 {
        for s in &req.data {
            if let (Some(first), Some(last_bar)) = (s.bars.first(), s.bars.last()) {
                if first.close > 0.0 {
                    benchmark_sum += last_bar.close / first.close - 1.0;
                    benchmark_n += 1;
                }
            }
        }
    }
    let benchmark_val = if benchmark_n > 0 {
        benchmark_sum / (benchmark_n as f64)
    } else {
        0.0
    };
    let mut benchmark = HashMap::new();
    benchmark.insert("total_return".to_string(), round_places(benchmark_val, 6));

    if !metrics.annual_return.is_finite() || !metrics.sharpe.is_finite() {
        return Err("backtest metrics exceeded finite numeric range".to_string());
    }

    Ok(EngineBacktestResult {
        strategy: strategy.name().to_string(),
        symbols,
        starting_cash,
        equity_curve,
        trades,
        metrics,
        benchmark,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_backtest_buy_hold() {
        let req = EngineBacktestRequest {
            data: vec![EngineSeries {
                symbol: "AAA".to_string(),
                bars: vec![
                    EngineBar {
                        date: "2026-01-01".to_string(),
                        open: 100.0,
                        high: 102.0,
                        low: 99.0,
                        close: 100.0,
                        volume: 1000.0,
                    },
                    EngineBar {
                        date: "2026-01-02".to_string(),
                        open: 100.0,
                        high: 112.0,
                        low: 100.0,
                        close: 110.0,
                        volume: 1200.0,
                    },
                ],
            }],
            strategy: "buy_hold".to_string(),
            starting_cash: Some(100_000.0),
            commission: Some(0.0),
            slippage: Some(0.0),
            periods_per_year: None,
            fast: None,
            slow: None,
            weight: None,
        };
        let res = run_engine_backtest(&req).expect("buy_hold should succeed");
        assert_eq!(res.strategy, "buy_hold");
        assert_eq!(res.trades.len(), 1);
        assert!((res.metrics.total_return - 0.10).abs() < 1e-6);
    }
}
