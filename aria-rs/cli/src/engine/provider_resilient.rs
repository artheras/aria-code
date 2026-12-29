#![allow(dead_code)]

//! Resilient provider failover wrapper.
//!
//! Ported from `go/runtime/provider_resilient.go`. Detects transient capacity,
//! rate-limit, timeout, and 5xx transport failures and transparently falls back
//! to a secondary provider while tracking failover hit counts.

use std::sync::atomic::{AtomicU64, Ordering};

/// Returns true when an upstream provider error warrants automatic failover
/// to a secondary model/provider.
pub fn is_failover_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("quota")
        || lower.contains("overloaded")
        || lower.contains("500")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("connection refused")
        || lower.contains("timeout")
        || lower.contains("temporarily unavailable")
        || lower.contains("capacity")
}

#[derive(Debug)]
pub struct ResilientFailover {
    pub primary_name: String,
    pub fallback_name: Option<String>,
    failover_hits: AtomicU64,
}

impl ResilientFailover {
    pub fn new(primary_name: impl Into<String>, fallback_name: Option<String>) -> Self {
        Self {
            primary_name: primary_name.into(),
            fallback_name,
            failover_hits: AtomicU64::new(0),
        }
    }

    pub fn hits(&self) -> u64 {
        self.failover_hits.load(Ordering::Relaxed)
    }

    /// Executes `primary`; on a failover-eligible error (and when not cancelled),
    /// increments `failover_hits` and invokes `fallback`.
    pub fn execute<T, P, F>(&self, cancelled: bool, primary: P, fallback: F) -> Result<T, String>
    where
        P: FnOnce() -> Result<T, String>,
        F: FnOnce(&str) -> Result<T, String>,
    {
        match primary() {
            Ok(val) => Ok(val),
            Err(err) => {
                let Some(fb_name) = self.fallback_name.as_deref() else {
                    return Err(err);
                };
                if cancelled || !is_failover_error(&err) {
                    return Err(err);
                }
                self.failover_hits.fetch_add(1, Ordering::Relaxed);
                match fallback(fb_name) {
                    Ok(val) => Ok(val),
                    Err(fb_err) => Err(format!(
                        "primary model failed ({err}) and fallback {fb_name} also failed: {fb_err}"
                    )),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_transient_failover_errors() {
        assert!(is_failover_error("HTTP 429 Too Many Requests"));
        assert!(is_failover_error("upstream 503 Service Unavailable"));
        assert!(is_failover_error("request timeout after 30s"));
        assert!(!is_failover_error("invalid API key (401)"));
    }

    #[test]
    fn executes_fallback_on_rate_limit_and_tracks_hits() {
        let rf = ResilientFailover::new("primary", Some("backup-model".to_string()));
        let res = rf.execute(
            false,
            || Err("429 rate limit exceeded".to_string()),
            |fb| Ok(format!("served by {fb}")),
        );
        assert_eq!(res.expect("fallback succeeds"), "served by backup-model");
        assert_eq!(rf.hits(), 1);
    }

    #[test]
    fn does_not_failover_when_cancelled_or_non_transient() {
        let rf = ResilientFailover::new("primary", Some("backup".to_string()));
        let cancelled = rf.execute(
            true,
            || Err("503 overloaded".to_string()),
            |_| Ok("should not run"),
        );
        assert!(cancelled.is_err());
        assert_eq!(rf.hits(), 0);

        let auth_err = rf.execute(
            false,
            || Err("401 unauthorized".to_string()),
            |_| Ok("should not run"),
        );
        assert!(auth_err.is_err());
        assert_eq!(rf.hits(), 0);
    }
}
