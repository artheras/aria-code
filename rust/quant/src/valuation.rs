use serde::{Deserialize, Serialize};

fn round_to(val: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    (val * factor).round() / factor
}

fn default_terminal_growth() -> f64 {
    0.025
}

fn default_diluted_shares() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct DCFInput {
    pub base_fcf: f64,
    pub growth_rates: Vec<f64>,
    pub wacc: f64,
    #[serde(default = "default_terminal_growth")]
    pub terminal_growth: f64,
    #[serde(default)]
    pub net_debt: f64,
    #[serde(default = "default_diluted_shares")]
    pub diluted_shares: f64,
    #[serde(default)]
    pub current_price: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DCFProjection {
    pub year: usize,
    pub fcf: f64,
    pub discount_factor: f64,
    pub pv_fcf: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DCFSensitivityCell {
    pub wacc: f64,
    pub terminal_growth: f64,
    pub implied_share_price: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DCFResult {
    pub projections: Vec<DCFProjection>,
    pub pv_explicit_fcf: f64,
    pub terminal_value: f64,
    pub pv_terminal_value: f64,
    pub terminal_value_share_of_ev: f64,
    pub enterprise_value: f64,
    pub equity_value: f64,
    pub implied_share_price: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upside_vs_current_price: Option<f64>,
    pub sensitivity_matrix: Vec<DCFSensitivityCell>,
}

fn compute_dcf_price(
    base_fcf: f64,
    growth_rates: &[f64],
    wacc: f64,
    terminal_growth: f64,
    net_debt: f64,
    diluted_shares: f64,
) -> (Vec<DCFProjection>, f64, f64, f64, f64, f64, f64) {
    let mut fcf = base_fcf;
    let mut pv_explicit = 0.0;
    let mut projections = Vec::with_capacity(growth_rates.len());

    for (idx, &g) in growth_rates.iter().enumerate() {
        let year = idx + 1;
        fcf *= 1.0 + g;
        let df = 1.0 / (1.0 + wacc).powi(year as i32);
        let pv = fcf * df;
        pv_explicit += pv;
        projections.push(DCFProjection {
            year,
            fcf: round_to(fcf, 2),
            discount_factor: round_to(df, 4),
            pv_fcf: round_to(pv, 2),
        });
    }

    let terminal_value = fcf * (1.0 + terminal_growth) / (wacc - terminal_growth);
    let terminal_df = 1.0 / (1.0 + wacc).powi(growth_rates.len() as i32);
    let pv_terminal = terminal_value * terminal_df;
    let enterprise_value = pv_explicit + pv_terminal;
    let equity_value = enterprise_value - net_debt;
    let implied_price = equity_value / diluted_shares;

    (
        projections,
        pv_explicit,
        terminal_value,
        pv_terminal,
        enterprise_value,
        equity_value,
        implied_price,
    )
}

pub fn dcf_valuation(input: &DCFInput) -> Result<DCFResult, String> {
    if input.base_fcf <= 0.0 || !input.base_fcf.is_finite() {
        return Err("base_fcf must be positive".to_string());
    }
    if input.growth_rates.is_empty() || input.growth_rates.len() > 10 {
        return Err("growth_rates must contain between 1 and 10 yearly rates".to_string());
    }
    if input.wacc <= 0.01 || input.wacc > 0.50 || !input.wacc.is_finite() {
        return Err("wacc must be in (0.01, 0.50]".to_string());
    }
    if input.terminal_growth < -0.05
        || input.terminal_growth > 0.15
        || !input.terminal_growth.is_finite()
    {
        return Err("terminal_growth must be in [-0.05, 0.15]".to_string());
    }
    if input.wacc <= input.terminal_growth {
        return Err("wacc must be strictly greater than terminal_growth".to_string());
    }
    let shares = if input.diluted_shares <= 0.0 {
        return Err("diluted_shares must be positive".to_string());
    } else {
        input.diluted_shares
    };

    let (
        projections,
        pv_explicit,
        terminal_value,
        pv_terminal,
        enterprise_value,
        equity_value,
        implied_price,
    ) = compute_dcf_price(
        input.base_fcf,
        &input.growth_rates,
        input.wacc,
        input.terminal_growth,
        input.net_debt,
        shares,
    );

    let tv_share = if enterprise_value > 0.0 {
        pv_terminal / enterprise_value
    } else {
        0.0
    };

    let upside_vs_current_price = input.current_price.and_then(|cp| {
        if cp > 0.0 {
            Some(round_to((implied_price - cp) / cp, 4))
        } else {
            None
        }
    });

    let wacc_offsets = [-0.01, 0.0, 0.01];
    let tg_offsets = [-0.005, 0.0, 0.005];
    let mut sensitivity_matrix = Vec::new();
    for &dw in &wacc_offsets {
        let w = round_to(input.wacc + dw, 4);
        if w <= 0.01 {
            continue;
        }
        for &dtg in &tg_offsets {
            let tg = round_to(input.terminal_growth + dtg, 4);
            if w <= tg {
                continue;
            }
            let (_, _, _, _, _, _, price) = compute_dcf_price(
                input.base_fcf,
                &input.growth_rates,
                w,
                tg,
                input.net_debt,
                shares,
            );
            sensitivity_matrix.push(DCFSensitivityCell {
                wacc: w,
                terminal_growth: tg,
                implied_share_price: round_to(price, 2),
            });
        }
    }

    Ok(DCFResult {
        projections,
        pv_explicit_fcf: round_to(pv_explicit, 2),
        terminal_value: round_to(terminal_value, 2),
        pv_terminal_value: round_to(pv_terminal, 2),
        terminal_value_share_of_ev: round_to(tv_share, 4),
        enterprise_value: round_to(enterprise_value, 2),
        equity_value: round_to(equity_value, 2),
        implied_share_price: round_to(implied_price, 2),
        upside_vs_current_price,
        sensitivity_matrix,
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct WACCInput {
    pub risk_free_rate: f64,
    pub beta: f64,
    pub equity_risk_premium: f64,
    pub cost_of_debt: f64,
    pub tax_rate: f64,
    pub equity_value: f64,
    pub debt_value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WACCResult {
    pub cost_of_equity: f64,
    pub after_tax_cost_of_debt: f64,
    pub equity_weight: f64,
    pub debt_weight: f64,
    pub wacc: f64,
}

pub fn compute_wacc(input: &WACCInput) -> Result<WACCResult, String> {
    let total_capital = input.equity_value + input.debt_value;
    if total_capital <= 0.0 || !total_capital.is_finite() {
        return Err("equity_value + debt_value must be positive".to_string());
    }
    if input.tax_rate < 0.0 || input.tax_rate > 1.0 || !input.tax_rate.is_finite() {
        return Err("tax_rate must be in [0, 1]".to_string());
    }

    let cost_of_equity = input.risk_free_rate + input.beta * input.equity_risk_premium;
    let after_tax_cost_of_debt = input.cost_of_debt * (1.0 - input.tax_rate);
    let equity_weight = input.equity_value / total_capital;
    let debt_weight = input.debt_value / total_capital;
    let wacc = equity_weight * cost_of_equity + debt_weight * after_tax_cost_of_debt;

    Ok(WACCResult {
        cost_of_equity: round_to(cost_of_equity, 6),
        after_tax_cost_of_debt: round_to(after_tax_cost_of_debt, 6),
        equity_weight: round_to(equity_weight, 6),
        debt_weight: round_to(debt_weight, 6),
        wacc: round_to(wacc, 6),
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct PeerEntry {
    pub symbol: String,
    #[serde(default)]
    pub ev_ebitda: Option<f64>,
    #[serde(default)]
    pub pe: Option<f64>,
    #[serde(default)]
    pub ev_revenue: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PeerCompsInput {
    pub peers: Vec<PeerEntry>,
    #[serde(default)]
    pub target_ebitda: Option<f64>,
    #[serde(default)]
    pub target_net_income: Option<f64>,
    #[serde(default)]
    pub target_revenue: Option<f64>,
    #[serde(default)]
    pub net_debt: f64,
    #[serde(default = "default_diluted_shares")]
    pub diluted_shares: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultipleValuation {
    pub multiple_name: String,
    pub count: usize,
    pub min: f64,
    pub p25: f64,
    pub median: f64,
    pub p75: f64,
    pub max: f64,
    pub mean: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implied_ev: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implied_equity_value: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implied_share_price: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerCompsResult {
    pub peer_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ev_ebitda: Option<MultipleValuation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pe: Option<MultipleValuation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ev_revenue: Option<MultipleValuation>,
}

fn percentile_linear(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        let frac = pos - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    }
}

fn summarize_multiple(
    name: &str,
    mut values: Vec<f64>,
    target_metric: Option<f64>,
    is_equity_multiple: bool,
    net_debt: f64,
    diluted_shares: f64,
) -> Option<MultipleValuation> {
    values.retain(|v| v.is_finite() && *v > 0.0);
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let count = values.len();
    let min = values[0];
    let max = values[count - 1];
    let p25 = percentile_linear(&values, 0.25);
    let median = percentile_linear(&values, 0.50);
    let p75 = percentile_linear(&values, 0.75);
    let mean = values.iter().sum::<f64>() / count as f64;

    let (implied_ev, implied_equity_value, implied_share_price) = match target_metric {
        Some(metric) if metric.is_finite() => {
            if is_equity_multiple {
                let eq = median * metric;
                let ev = eq + net_debt;
                let price = eq / diluted_shares;
                (
                    Some(round_to(ev, 2)),
                    Some(round_to(eq, 2)),
                    Some(round_to(price, 2)),
                )
            } else {
                let ev = median * metric;
                let eq = ev - net_debt;
                let price = eq / diluted_shares;
                (
                    Some(round_to(ev, 2)),
                    Some(round_to(eq, 2)),
                    Some(round_to(price, 2)),
                )
            }
        }
        _ => (None, None, None),
    };

    Some(MultipleValuation {
        multiple_name: name.to_string(),
        count,
        min: round_to(min, 2),
        p25: round_to(p25, 2),
        median: round_to(median, 2),
        p75: round_to(p75, 2),
        max: round_to(max, 2),
        mean: round_to(mean, 2),
        implied_ev,
        implied_equity_value,
        implied_share_price,
    })
}

pub fn peer_comps_valuation(input: &PeerCompsInput) -> Result<PeerCompsResult, String> {
    if input.peers.is_empty() {
        return Err("at least one peer is required".to_string());
    }
    if input.diluted_shares <= 0.0 || !input.diluted_shares.is_finite() {
        return Err("diluted_shares must be positive".to_string());
    }

    let ev_ebitda_vals: Vec<f64> = input.peers.iter().filter_map(|p| p.ev_ebitda).collect();
    let pe_vals: Vec<f64> = input.peers.iter().filter_map(|p| p.pe).collect();
    let ev_rev_vals: Vec<f64> = input.peers.iter().filter_map(|p| p.ev_revenue).collect();

    Ok(PeerCompsResult {
        peer_count: input.peers.len(),
        ev_ebitda: summarize_multiple(
            "EV/EBITDA",
            ev_ebitda_vals,
            input.target_ebitda,
            false,
            input.net_debt,
            input.diluted_shares,
        ),
        pe: summarize_multiple(
            "P/E",
            pe_vals,
            input.target_net_income,
            true,
            input.net_debt,
            input.diluted_shares,
        ),
        ev_revenue: summarize_multiple(
            "EV/Revenue",
            ev_rev_vals,
            input.target_revenue,
            false,
            input.net_debt,
            input.diluted_shares,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dcf_valuation_basic() {
        let input = DCFInput {
            base_fcf: 100.0,
            growth_rates: vec![0.10, 0.08, 0.06],
            wacc: 0.10,
            terminal_growth: 0.025,
            net_debt: 200.0,
            diluted_shares: 50.0,
            current_price: Some(25.0),
        };
        let res = dcf_valuation(&input).expect("dcf should succeed");
        assert_eq!(res.projections.len(), 3);
        assert!(res.enterprise_value > res.pv_explicit_fcf);
        assert!((res.equity_value - (res.enterprise_value - 200.0)).abs() < 0.02);
        assert!(res.implied_share_price > 0.0);
        assert!(res.upside_vs_current_price.is_some());
        assert_eq!(res.sensitivity_matrix.len(), 9);
    }

    #[test]
    fn test_dcf_validation_errors() {
        let bad_fcf = DCFInput {
            base_fcf: 0.0,
            growth_rates: vec![0.05],
            wacc: 0.10,
            terminal_growth: 0.02,
            net_debt: 0.0,
            diluted_shares: 1.0,
            current_price: None,
        };
        assert!(dcf_valuation(&bad_fcf).is_err());

        let bad_wacc = DCFInput {
            base_fcf: 10.0,
            growth_rates: vec![0.05],
            wacc: 0.02,
            terminal_growth: 0.03,
            net_debt: 0.0,
            diluted_shares: 1.0,
            current_price: None,
        };
        assert!(dcf_valuation(&bad_wacc).is_err());
    }

    #[test]
    fn test_compute_wacc() {
        let input = WACCInput {
            risk_free_rate: 0.04,
            beta: 1.2,
            equity_risk_premium: 0.05,
            cost_of_debt: 0.06,
            tax_rate: 0.25,
            equity_value: 800.0,
            debt_value: 200.0,
        };
        let res = compute_wacc(&input).expect("wacc should succeed");
        assert!((res.cost_of_equity - 0.10).abs() < 1e-6);
        assert!((res.after_tax_cost_of_debt - 0.045).abs() < 1e-6);
        assert!((res.equity_weight - 0.80).abs() < 1e-6);
        assert!((res.debt_weight - 0.20).abs() < 1e-6);
        assert!((res.wacc - 0.089).abs() < 1e-6);
    }

    #[test]
    fn test_peer_comps_valuation() {
        let input = PeerCompsInput {
            peers: vec![
                PeerEntry {
                    symbol: "A".to_string(),
                    ev_ebitda: Some(10.0),
                    pe: Some(18.0),
                    ev_revenue: Some(2.0),
                },
                PeerEntry {
                    symbol: "B".to_string(),
                    ev_ebitda: Some(14.0),
                    pe: Some(22.0),
                    ev_revenue: Some(3.0),
                },
                PeerEntry {
                    symbol: "C".to_string(),
                    ev_ebitda: Some(12.0),
                    pe: Some(20.0),
                    ev_revenue: Some(2.5),
                },
            ],
            target_ebitda: Some(50.0),
            target_net_income: Some(30.0),
            target_revenue: Some(200.0),
            net_debt: 100.0,
            diluted_shares: 10.0,
        };
        let res = peer_comps_valuation(&input).expect("peer comps should succeed");
        assert_eq!(res.peer_count, 3);
        let ev_ebitda = res.ev_ebitda.unwrap();
        assert_eq!(ev_ebitda.median, 12.0);
        assert_eq!(ev_ebitda.implied_ev, Some(600.0));
        assert_eq!(ev_ebitda.implied_equity_value, Some(500.0));
        assert_eq!(ev_ebitda.implied_share_price, Some(50.0));
        let pe = res.pe.unwrap();
        assert_eq!(pe.median, 20.0);
        assert_eq!(pe.implied_equity_value, Some(600.0));
        assert_eq!(pe.implied_share_price, Some(60.0));
    }
}
