use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PitCheckRequest {
    pub kind: String,
    pub success: bool,
    pub price: Option<f64>,
    pub available_at: Option<String>,
    pub as_of: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub missing_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PitCheckResult {
    pub passed: bool,
    pub quality_status: String,
    pub reasons: Vec<String>,
}

/// Require an explicit UTC offset; date-only/naive values cannot establish availability.
fn parse_timestamp(raw: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(raw.trim(), &time::format_description::well_known::Rfc3339).ok()
}

/// Point-in-Time & data quality gate for research/backtest consumers.
pub fn validate_point_in_time(req: &PitCheckRequest) -> PitCheckResult {
    let mut reasons = Vec::new();
    if !req.success {
        reasons.push("data_unavailable".to_string());
    }
    if req.kind == "quote" {
        match req.price {
            Some(p) if p > 0.0 && p.is_finite() => {}
            _ => reasons.push("invalid_price".to_string()),
        }
    }

    let parse_required = |value: &Option<String>, name: &str, reasons: &mut Vec<String>| match value
    {
        None => {
            reasons.push(format!("missing_{}", name));
            None
        }
        Some(raw) => match parse_timestamp(raw) {
            Some(timestamp) => Some(timestamp),
            None => {
                reasons.push(format!("invalid_{}", name));
                None
            }
        },
    };
    let available = parse_required(&req.available_at, "available_at", &mut reasons);
    let as_of = parse_required(&req.as_of, "as_of", &mut reasons);
    if let (Some(available), Some(as_of)) = (available, as_of) {
        if available > as_of {
            reasons.push("lookahead_leakage: available_at > as_of".to_string());
        }
    }

    let quality_status = if !reasons.is_empty() {
        "rejected"
    } else if req.stale || !req.missing_fields.is_empty() {
        "degraded"
    } else {
        "verified"
    };

    PitCheckResult {
        passed: reasons.is_empty(),
        quality_status: quality_status.to_string(),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(available: Option<&str>, as_of: Option<&str>) -> PitCheckResult {
        validate_point_in_time(&PitCheckRequest {
            kind: "quote".into(),
            success: true,
            price: Some(100.0),
            available_at: available.map(str::to_owned),
            as_of: as_of.map(str::to_owned),
            stale: false,
            missing_fields: vec![],
        })
    }
    #[test]
    fn offsets_compare_actual_instants() {
        assert!(
            !check(
                Some("2026-12-03T09:00:00-05:00"),
                Some("2026-12-03T13:00:00Z")
            )
            .passed
        );
        assert!(
            check(
                Some("2026-12-03T09:00:00-05:00"),
                Some("2026-12-03T14:00:00Z")
            )
            .passed
        );
        assert!(
            check(
                Some("2026-12-04T01:00:00+08:00"),
                Some("2026-12-03T18:00:00Z")
            )
            .passed
        );
    }
    #[test]
    fn subsecond_precision_is_not_discarded() {
        assert!(
            !check(
                Some("2026-12-03T13:00:00.001Z"),
                Some("2026-12-03T13:00:00Z")
            )
            .passed
        );
    }
    #[test]
    fn missing_or_invalid_times_never_verify() {
        for bad in [
            None,
            Some(""),
            Some("2026-12-03"),
            Some("2026-12-03T13:00:00"),
            Some("2026-02-30T13:00:00Z"),
            Some("时间无效"),
        ] {
            let result = check(bad, Some("2026-12-03T14:00:00Z"));
            assert!(!result.passed);
            assert_eq!(result.quality_status, "rejected");
            assert!(!check(Some("2026-12-03T13:00:00Z"), bad).passed);
        }
    }
}
