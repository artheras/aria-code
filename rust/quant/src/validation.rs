use serde::{Deserialize, Serialize};

use crate::backtest::{run_backtest, BacktestConfig, BarInput};
use crate::black_scholes::norm_cdf;
use crate::risk_policy::{check_order_compliance, RiskPolicy};

const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

/// Acklam's rational approximation for the standard normal inverse CDF.
#[allow(clippy::excessive_precision)]
pub fn norm_ppf(p: f64) -> f64 {
    if p <= 0.0 || p >= 1.0 {
        panic!("p must be in (0, 1)");
    }
    let a = [
        -3.969683028665376e+01,
        2.209460984245205e+02,
        -2.759285104469687e+02,
        1.383577518672690e+02,
        -3.066479806614716e+01,
        2.506628277459239e+00,
    ];
    let b = [
        -5.447609879822406e+01,
        1.615858368580409e+02,
        -1.556989798598866e+02,
        6.680131188771972e+01,
        -1.328068155288572e+01,
    ];
    let c = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e+00,
        -2.549732539343734e+00,
        4.374664141464968e+00,
        2.938163982698783e+00,
    ];
    let d = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e+00,
        3.754408661907416e+00,
    ];

    let p_low = 0.02425;
    let p_high = 1.0 - p_low;

    if p < p_low {
        let q = (-2.0 * p.ln()).sqrt();
        return (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
            / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0);
    }
    if p <= p_high {
        let q = p - 0.5;
        let r = q * q;
        return (((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q
            / (((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1.0);
    }
    let q = (-2.0 * (1.0 - p).ln()).sqrt();
    -(((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
        / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0)
}

/// Expected maximum Sharpe ratio under N independent random trials.
pub fn expected_max_sharpe(n_trials: usize, sharpe_std: f64) -> f64 {
    if n_trials <= 1 {
        return 0.0;
    }
    let n = n_trials as f64;
    let z1 = norm_ppf(1.0 - 1.0 / n);
    let z2 = norm_ppf(1.0 - 1.0 / (n * std::f64::consts::E));
    sharpe_std * ((1.0 - EULER_GAMMA) * z1 + EULER_GAMMA * z2)
}

/// Probability that observed annualized Sharpe exceeds the multiple-testing hurdle (DSR in [0, 1]).
pub fn deflated_sharpe_ratio(
    sharpe: f64,
    n_obs: usize,
    n_trials: usize,
    skew: f64,
    kurtosis: f64,
    sharpe_std: f64,
    periods_per_year: usize,
) -> f64 {
    if n_obs <= 1 {
        return 0.0;
    }
    let scale = (periods_per_year.max(1) as f64).sqrt();
    let sr_period = sharpe / scale;
    let sr0_period = expected_max_sharpe(n_trials.max(1), sharpe_std) / scale;
    let variance = (1.0 - skew * sr_period + ((kurtosis - 1.0) / 4.0) * sr_period * sr_period)
        / ((n_obs - 1) as f64);
    let z = (sr_period - sr0_period) / variance.max(1e-9).sqrt();
    (norm_cdf(z) * 1_000_000.0).round() / 1_000_000.0
}

/// Minimum backtest length (in years) needed to avoid false discovery at 95% confidence.
pub fn minimum_backtest_length_years(
    target_sharpe: f64,
    n_trials: usize,
    periods_per_year: usize,
) -> f64 {
    if target_sharpe <= 0.0 {
        return f64::INFINITY;
    }
    let sr0 = expected_max_sharpe(n_trials.max(1), 0.5);
    if target_sharpe <= sr0 {
        return f64::INFINITY;
    }
    let scale = (periods_per_year.max(1) as f64).sqrt();
    let sr_daily = target_sharpe / scale;
    let sr0_daily = sr0 / scale;
    let z_alpha = norm_ppf(0.95);
    let min_obs = 1.0 + (z_alpha / (sr_daily - sr0_daily).max(1e-9)).powi(2);
    ((min_obs / (periods_per_year.max(1) as f64)) * 100.0).round() / 100.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchValidationRequest {
    pub is_sharpe: f64,
    pub oos_sharpe: f64,
    pub n_obs: usize,
    pub n_trials: usize,
    pub max_drawdown_pct: f64,
    pub skew: f64,
    pub kurtosis: f64,
    pub pit_passed: bool,
    pub risk_policy: Option<RiskPolicy>,
    pub target_weight: f64,
    pub dsr_threshold: f64,
    pub min_oos_retention: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchValidationReport {
    pub passed: bool,
    pub verdict: String,
    pub dsr: f64,
    pub min_btl_years: f64,
    pub oos_retention: f64,
    pub reasons: Vec<String>,
    pub warnings: Vec<String>,
}

/// Audit a completed backtest independently of the strategy/engine that ran it.
pub fn validate_research_backtest(req: &ResearchValidationRequest) -> ResearchValidationReport {
    let mut reasons = Vec::new();
    let mut warnings = Vec::new();

    if !req.pit_passed {
        reasons.push("Data failed Point-in-Time / quality gate.".to_string());
    }
    if req.n_obs < 60 {
        reasons.push(format!(
            "Insufficient sample length ({} < 60 observations).",
            req.n_obs
        ));
    }
    if req.oos_sharpe <= 0.0 {
        reasons.push(format!(
            "Out-of-sample Sharpe must be positive (got {:.3}).",
            req.oos_sharpe
        ));
    }

    let oos_retention = if req.is_sharpe > 0.0 {
        ((req.oos_sharpe / req.is_sharpe) * 10_000.0).round() / 10_000.0
    } else {
        0.0
    };
    if req.is_sharpe > 0.0 && oos_retention < req.min_oos_retention {
        reasons.push(format!(
            "Severe IS->OOS degradation (retention {:.2} < {:.2}).",
            oos_retention, req.min_oos_retention
        ));
    }

    let dsr = deflated_sharpe_ratio(
        req.oos_sharpe,
        req.n_obs,
        req.n_trials,
        req.skew,
        req.kurtosis,
        0.5,
        252,
    );
    if dsr < req.dsr_threshold {
        reasons.push(format!(
            "Deflated Sharpe Ratio {:.3} below threshold {:.2} (n_trials={}).",
            dsr, req.dsr_threshold, req.n_trials
        ));
    }

    let min_btl = minimum_backtest_length_years(req.oos_sharpe, req.n_trials, 252);
    if let Some(policy) = &req.risk_policy {
        let compliance = check_order_compliance(
            policy,
            req.target_weight,
            1.0,
            req.max_drawdown_pct,
            1.0,
            false,
        );
        reasons.extend(compliance.violations);
        warnings.extend(compliance.warnings);
    }

    let verdict = if !reasons.is_empty() {
        "rejected"
    } else if !warnings.is_empty() {
        "conditional"
    } else {
        "approved"
    };

    ResearchValidationReport {
        passed: reasons.is_empty(),
        verdict: verdict.to_string(),
        dsr,
        min_btl_years: min_btl,
        oos_retention,
        reasons,
        warnings,
    }
}

/// One purged walk-forward fold: expanding/anchored IS prefix `[0..train_end)`
/// separated from `[test_start..test_end)` by `purge_gap` bars, with `embargo_bars`
/// reserved after the test window before any subsequent training window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgedWalkForwardFold {
    pub fold: usize,
    pub train_start: usize,
    pub train_end: usize,
    pub test_start: usize,
    pub test_end: usize,
    pub embargo_end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalkForwardFoldMetrics {
    pub fold: usize,
    pub train_bars: usize,
    pub test_bars: usize,
    pub is_sharpe: f64,
    pub oos_sharpe: f64,
    pub oos_total_return: f64,
    pub oos_max_drawdown: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalkForwardReport {
    pub total_folds: usize,
    pub positive_oos_folds: usize,
    pub mean_is_sharpe: f64,
    pub mean_oos_sharpe: f64,
    pub oos_retention: f64,
    pub dsr: f64,
    pub folds: Vec<WalkForwardFoldMetrics>,
}

/// Generate expanding walk-forward folds with purge gap and post-test embargo.
pub fn purged_walk_forward_splits(
    n_obs: usize,
    n_splits: usize,
    purge_gap: usize,
    embargo_bars: usize,
) -> Result<Vec<PurgedWalkForwardFold>, String> {
    if n_splits == 0 {
        return Err("n_splits must be at least 1".to_string());
    }
    let min_train = 2;
    let min_test = 2;
    let step_unit = n_splits + 1;
    let fold_size = n_obs / step_unit;
    if fold_size < min_test || fold_size <= purge_gap + min_train {
        return Err(format!(
            "insufficient observations ({n_obs}) for {n_splits} folds with purge_gap={purge_gap}"
        ));
    }
    let mut folds = Vec::with_capacity(n_splits);
    for i in 0..n_splits {
        let test_start = (i + 1) * fold_size;
        let test_end = if i + 1 == n_splits {
            n_obs
        } else {
            test_start + fold_size
        };
        let train_end = test_start.saturating_sub(purge_gap);
        if train_end < min_train || test_end - test_start < min_test {
            return Err(format!(
                "fold {i} violates minimum bar requirements (train_end={train_end}, test_len={})",
                test_end - test_start
            ));
        }
        let embargo_end = (test_end + embargo_bars).min(n_obs);
        folds.push(PurgedWalkForwardFold {
            fold: i,
            train_start: 0,
            train_end,
            test_start,
            test_end,
            embargo_end,
        });
    }
    Ok(folds)
}

/// Run purged walk-forward backtests over `bars` and aggregate IS vs OOS metrics.
pub fn run_walk_forward_validation(
    bars: &[BarInput],
    config: &BacktestConfig,
    n_splits: usize,
    purge_gap: usize,
    embargo_bars: usize,
) -> Result<WalkForwardReport, String> {
    let folds = purged_walk_forward_splits(bars.len(), n_splits, purge_gap, embargo_bars)?;
    let mut metrics = Vec::with_capacity(folds.len());
    let mut total_oos_bars = 0usize;

    for fold in &folds {
        let is_res = run_backtest(&bars[fold.train_start..fold.train_end], config);
        let oos_res = run_backtest(&bars[fold.test_start..fold.test_end], config);
        total_oos_bars += fold.test_end - fold.test_start;
        metrics.push(WalkForwardFoldMetrics {
            fold: fold.fold,
            train_bars: fold.train_end - fold.train_start,
            test_bars: fold.test_end - fold.test_start,
            is_sharpe: is_res.sharpe_ratio,
            oos_sharpe: oos_res.sharpe_ratio,
            oos_total_return: oos_res.total_return_pct,
            oos_max_drawdown: oos_res.max_drawdown_pct,
        });
    }

    let count = metrics.len() as f64;
    let mean_is_sharpe = metrics.iter().map(|m| m.is_sharpe).sum::<f64>() / count;
    let mean_oos_sharpe = metrics.iter().map(|m| m.oos_sharpe).sum::<f64>() / count;
    let positive_oos_folds = metrics.iter().filter(|m| m.oos_sharpe > 0.0).count();
    let oos_retention = if mean_is_sharpe > 0.0 {
        ((mean_oos_sharpe / mean_is_sharpe) * 10_000.0).round() / 10_000.0
    } else {
        0.0
    };
    let dsr = deflated_sharpe_ratio(
        mean_oos_sharpe,
        total_oos_bars,
        folds.len(),
        0.0,
        3.0,
        0.5,
        config.periods_per_year.max(1.0) as usize,
    );

    Ok(WalkForwardReport {
        total_folds: metrics.len(),
        positive_oos_folds,
        mean_is_sharpe: (mean_is_sharpe * 10_000.0).round() / 10_000.0,
        mean_oos_sharpe: (mean_oos_sharpe * 10_000.0).round() / 10_000.0,
        oos_retention,
        dsr,
        folds: metrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bars(n: usize) -> Vec<BarInput> {
        (0..n)
            .map(|i| {
                let base = 100.0 + (i as f64) * 0.4 + ((i % 3) as f64 - 1.0) * 0.2;
                BarInput {
                    date: format!("2026-01-{:02}", (i % 28) + 1),
                    open: base,
                    high: base + 0.5,
                    low: base - 0.5,
                    close: base + 0.3,
                    volume: 10_000.0,
                    signal: 1.0,
                }
            })
            .collect()
    }

    #[test]
    fn purged_walk_forward_enforces_gap_and_embargo() {
        let folds = purged_walk_forward_splits(100, 4, 5, 3).unwrap();
        assert_eq!(folds.len(), 4);
        for f in &folds {
            assert_eq!(f.train_end + 5, f.test_start);
            assert!(f.train_end < f.test_start);
            assert!(f.test_end <= f.embargo_end);
        }
        assert_eq!(folds[3].test_end, 100);
        assert!(purged_walk_forward_splits(10, 4, 5, 2).is_err());
        assert!(purged_walk_forward_splits(100, 0, 0, 0).is_err());
    }

    #[test]
    fn walk_forward_validation_aggregates_is_and_oos_folds() {
        let bars = sample_bars(120);
        let report =
            run_walk_forward_validation(&bars, &BacktestConfig::default(), 3, 2, 2).unwrap();
        assert_eq!(report.total_folds, 3);
        assert_eq!(report.folds.len(), 3);
        assert!(report.positive_oos_folds > 0);
        assert!(report.mean_oos_sharpe > 0.0);
        assert!(report.dsr >= 0.0 && report.dsr <= 1.0);
    }
}
