#![allow(dead_code)]

//! Institutional risk policy merging and pre-trade order compliance checks.
//!
//! Ported from `go/runtime/risk_policy.go`. Merges layered policies using
//! strictest-wins semantics and evaluates proposed positions/orders against
//! the effective policy.

#[derive(Debug, Clone, PartialEq)]
pub struct RiskPolicy {
    pub name: String,
    pub max_position_weight: f64,
    pub max_leverage: f64,
    pub max_drawdown_pct: f64,
    pub approval_required_above_weight: f64,
    pub min_cash_reserve_pct: f64,
    pub allow_short: bool,
}

impl RiskPolicy {
    pub fn default_policy(name: &str) -> Self {
        let resolved_name = if name.is_empty() { "default" } else { name };
        Self {
            name: resolved_name.to_string(),
            max_position_weight: 0.50,
            max_leverage: 1.0,
            max_drawdown_pct: 0.20,
            approval_required_above_weight: 0.15,
            min_cash_reserve_pct: 0.05,
            allow_short: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RiskCheckOutcome {
    pub allowed: bool,
    pub requires_approval: bool,
    pub violations: Vec<String>,
    pub warnings: Vec<String>,
    pub effective_policy: RiskPolicy,
}

/// Merges layered policies using strictest-wins semantics.
pub fn resolve_risk_policy(name: &str, policies: &[RiskPolicy]) -> RiskPolicy {
    if policies.is_empty() {
        return RiskPolicy::default_policy(name);
    }
    let mut eff = policies[0].clone();
    eff.name = if name.is_empty() {
        "effective".to_string()
    } else {
        name.to_string()
    };

    for p in &policies[1..] {
        if p.max_position_weight < eff.max_position_weight {
            eff.max_position_weight = p.max_position_weight;
        }
        if p.max_leverage < eff.max_leverage {
            eff.max_leverage = p.max_leverage;
        }
        if p.max_drawdown_pct < eff.max_drawdown_pct {
            eff.max_drawdown_pct = p.max_drawdown_pct;
        }
        if p.approval_required_above_weight < eff.approval_required_above_weight {
            eff.approval_required_above_weight = p.approval_required_above_weight;
        }
        if p.min_cash_reserve_pct > eff.min_cash_reserve_pct {
            eff.min_cash_reserve_pct = p.min_cash_reserve_pct;
        }
        eff.allow_short = eff.allow_short && p.allow_short;
    }
    eff
}

/// Evaluates a proposed position/order against the resolved `RiskPolicy`.
pub fn check_order_compliance(
    policy: &RiskPolicy,
    target_weight: f64,
    gross_leverage: f64,
    current_drawdown_pct: f64,
    cash_reserve_pct: f64,
    is_short: bool,
) -> RiskCheckOutcome {
    let mut violations = Vec::new();
    let mut warnings = Vec::new();

    if is_short && !policy.allow_short {
        violations.push("Short selling is disabled by effective risk policy.".to_string());
    }
    if target_weight > policy.max_position_weight {
        violations.push(format!(
            "Target weight {:.2}% exceeds max_position_weight {:.2}%.",
            target_weight * 100.0,
            policy.max_position_weight * 100.0
        ));
    }
    if gross_leverage > policy.max_leverage {
        violations.push(format!(
            "Gross leverage {:.2}x exceeds max_leverage {:.2}x.",
            gross_leverage, policy.max_leverage
        ));
    }
    if current_drawdown_pct >= policy.max_drawdown_pct {
        violations.push(format!(
            "Current drawdown {:.2}% reached circuit-breaker {:.2}%.",
            current_drawdown_pct * 100.0,
            policy.max_drawdown_pct * 100.0
        ));
    }
    if cash_reserve_pct < policy.min_cash_reserve_pct {
        violations.push(format!(
            "Cash reserve {:.2}% is below min_cash_reserve_pct {:.2}%.",
            cash_reserve_pct * 100.0,
            policy.min_cash_reserve_pct * 100.0
        ));
    }

    let requires_approval =
        violations.is_empty() && target_weight > policy.approval_required_above_weight;
    if requires_approval {
        warnings.push(format!(
            "Target weight {:.2}% exceeds approval threshold {:.2}%.",
            target_weight * 100.0,
            policy.approval_required_above_weight * 100.0
        ));
    }

    RiskCheckOutcome {
        allowed: violations.is_empty(),
        requires_approval,
        violations,
        warnings,
        effective_policy: policy.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_risk_policy_strictest_wins() {
        let account = RiskPolicy {
            name: "account".to_string(),
            max_position_weight: 0.40,
            max_leverage: 1.5,
            max_drawdown_pct: 0.25,
            approval_required_above_weight: 0.20,
            min_cash_reserve_pct: 0.05,
            allow_short: true,
        };
        let execution = RiskPolicy {
            name: "execution".to_string(),
            max_position_weight: 0.15,
            max_leverage: 1.0,
            max_drawdown_pct: 0.15,
            approval_required_above_weight: 0.10,
            min_cash_reserve_pct: 0.10,
            allow_short: false,
        };
        let eff = resolve_risk_policy("effective", &[account, execution]);
        assert!((eff.max_position_weight - 0.15).abs() < 1e-12);
        assert!((eff.min_cash_reserve_pct - 0.10).abs() < 1e-12);
        assert!(!eff.allow_short);

        let blocked = check_order_compliance(&eff, 0.20, 1.2, 0.16, 0.05, true);
        assert!(!blocked.allowed);
        assert_eq!(blocked.violations.len(), 5);

        let approval = check_order_compliance(&eff, 0.12, 1.0, 0.02, 0.20, false);
        assert!(approval.allowed);
        assert!(approval.requires_approval);
    }
}
