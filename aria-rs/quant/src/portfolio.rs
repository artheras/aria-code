use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortfolioInput {
    pub assets: Vec<String>,
    pub returns: Vec<f64>,         // Expected annualized returns per asset
    pub cov_matrix: Vec<Vec<f64>>, // N x N covariance matrix
    pub risk_free_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortfolioAllocation {
    pub method: String,
    pub weights: Vec<f64>,
    pub expected_return: f64,
    pub expected_volatility: f64,
    pub sharpe_ratio: f64,
}

// Portfolio variance = w^T * Sigma * w
pub fn portfolio_volatility(weights: &[f64], cov: &[Vec<f64>]) -> f64 {
    let n = weights.len();
    let mut var = 0.0;
    for i in 0..n {
        for j in 0..n {
            var += weights[i] * weights[j] * cov[i][j];
        }
    }
    var.max(1e-12).sqrt()
}

pub fn portfolio_return(weights: &[f64], returns: &[f64]) -> f64 {
    weights.iter().zip(returns.iter()).map(|(w, r)| w * r).sum()
}

// Exact Euclidean projection onto probability simplex: {w >= 0, sum(w) = 1}
#[allow(clippy::needless_range_loop)]
pub fn project_simplex(v: &[f64]) -> Vec<f64> {
    let n = v.len();
    let mut u = v.to_vec();
    u.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));

    let mut cssv = 0.0;
    let mut rho = 0;
    for i in 0..n {
        cssv += u[i];
        let cond = u[i] - (cssv - 1.0) / ((i + 1) as f64);
        if cond > 0.0 {
            rho = i;
        }
    }
    let sum_rho: f64 = u[0..=rho].iter().sum();
    let theta = (sum_rho - 1.0) / ((rho + 1) as f64);
    v.iter().map(|&x| (x - theta).max(0.0)).collect()
}

// Inverse Variance / Equal Risk Contribution (Risk Parity)
pub fn optimize_risk_parity(cov: &[Vec<f64>]) -> Vec<f64> {
    let n = cov.len();
    if n == 0 {
        return vec![];
    }
    let mut w = vec![1.0 / (n as f64); n];
    let target_rc = 1.0 / (n as f64);
    let max_iter = 500;
    let lr = 0.05;

    for _ in 0..max_iter {
        let vol = portfolio_volatility(&w, cov);
        let mut sigma_w = vec![0.0; n];
        for i in 0..n {
            for j in 0..n {
                sigma_w[i] += cov[i][j] * w[j];
            }
        }
        let mut diff_sum = 0.0;
        for i in 0..n {
            let rc = w[i] * sigma_w[i] / (vol * vol);
            let diff = rc - target_rc;
            diff_sum += diff.abs();
            w[i] -= lr * diff * w[i];
            if w[i] < 1e-4 {
                w[i] = 1e-4;
            }
        }
        let sum_w: f64 = w.iter().sum();
        for x in w.iter_mut() {
            *x /= sum_w;
        }
        if diff_sum < 1e-5 {
            break;
        }
    }
    w
}

// Ledoit-Wolf-style shrinkage toward scaled identity target: (1 - alpha) * Sigma + alpha * avg_var * I
#[allow(clippy::needless_range_loop)]
pub fn shrink_covariance(cov: &[Vec<f64>], alpha: f64) -> Vec<Vec<f64>> {
    let n = cov.len();
    if n == 0 {
        return vec![];
    }
    let a = alpha.clamp(0.0, 1.0);
    let avg_var: f64 = (0..n).map(|i| cov[i][i].max(0.0)).sum::<f64>() / (n as f64);
    let mut out = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..n {
            let target = if i == j { avg_var } else { 0.0 };
            out[i][j] = (1.0 - a) * cov[i][j] + a * target;
        }
    }
    out
}

// Minimum Variance Portfolio via projected gradient descent on simplex
#[allow(clippy::needless_range_loop)]
pub fn optimize_min_variance(cov: &[Vec<f64>]) -> Vec<f64> {
    let n = cov.len();
    if n == 0 {
        return vec![];
    }
    let mut w = vec![1.0 / (n as f64); n];
    let mut max_diag: f64 = 0.0;
    for i in 0..n {
        if cov[i][i] > max_diag {
            max_diag = cov[i][i];
        }
    }
    let step_size = 1.0 / (2.0 * max_diag.max(0.01) * (n as f64));

    for _ in 0..2000 {
        let mut grad = vec![0.0; n];
        for i in 0..n {
            for j in 0..n {
                grad[i] += 2.0 * cov[i][j] * w[j];
            }
        }
        let candidate: Vec<f64> = (0..n).map(|i| w[i] - step_size * grad[i]).collect();
        let new_w = project_simplex(&candidate);
        let diff: f64 = (0..n).map(|i| (new_w[i] - w[i]).abs()).sum();
        w = new_w;
        if diff < 1e-6 {
            break;
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_covariance_regularizes_singular_matrix() {
        let singular = vec![vec![0.04, 0.04], vec![0.04, 0.04]];
        let shrunk = shrink_covariance(&singular, 0.5);
        assert!((shrunk[0][0] - 0.04).abs() < 1e-12);
        assert!((shrunk[0][1] - 0.02).abs() < 1e-12);
        let w = optimize_min_variance(&shrunk);
        assert!((w.iter().sum::<f64>() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn contract_matches_shared_portfolio_fixture() {
        let fx: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/quant_portfolio_contract.json"
        ))
        .unwrap();
        let cov: Vec<Vec<f64>> = serde_json::from_value(fx["cov_matrix"].clone()).unwrap();
        let tol = fx["tolerance"].as_f64().unwrap();
        let rp = optimize_risk_parity(&cov);
        let mv = optimize_min_variance(&cov);
        let rp_exp: Vec<f64> = serde_json::from_value(fx["risk_parity_weights"].clone()).unwrap();
        let mv_exp: Vec<f64> = serde_json::from_value(fx["min_variance_weights"].clone()).unwrap();
        for (a, b) in rp.iter().zip(rp_exp.iter()) {
            assert!((a - b).abs() <= tol);
        }
        for (a, b) in mv.iter().zip(mv_exp.iter()) {
            assert!((a - b).abs() <= tol);
        }
        let mv_vol = portfolio_volatility(&mv, &cov);
        assert!((mv_vol - fx["min_variance_volatility"].as_f64().unwrap()).abs() <= tol);
    }
}
