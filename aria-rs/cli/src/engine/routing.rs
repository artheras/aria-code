//! Role-based provider/model routing and resilient failover classification.
//!
//! Migrated from `go/runtime/role_router.go` and `go/runtime/provider_resilient.go`.
#![allow(dead_code)]

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRole {
    Planner,
    Coder,
    Reviewer,
    Researcher,
}

impl AgentRole {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Coder => "coder",
            Self::Reviewer => "reviewer",
            Self::Researcher => "researcher",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleTarget {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// Resolve optional `<role>_provider` / `<role>_model` overrides from config,
/// falling back to `(default_provider, default_model)`.
pub fn resolve_role_target(
    cfg: &Value,
    role: AgentRole,
    default_provider: Option<&str>,
    default_model: Option<&str>,
) -> RoleTarget {
    let prefix = role.prefix();
    let role_provider = cfg
        .get(format!("{prefix}_provider"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let role_model = cfg
        .get(format!("{prefix}_model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    RoleTarget {
        provider: role_provider.or_else(|| default_provider.map(str::to_owned)),
        model: role_model.or_else(|| default_model.map(str::to_owned)),
    }
}

/// Returns true when a provider error indicates transient capacity, rate limit,
/// timeout, or upstream 5xx failure suitable for fallback routing.
pub fn is_failover_error(err: &str) -> bool {
    let s = err.to_ascii_lowercase();
    [
        "429",
        "rate limit",
        "quota",
        "overloaded",
        "500",
        "502",
        "503",
        "504",
        "connection refused",
        "timeout",
        "temporarily unavailable",
        "capacity",
    ]
    .iter()
    .any(|needle| s.contains(needle))
}

/// Deterministic escalation decision based on repeated failure signals and blast radius.
/// Advisory only — never spawns extra model calls or burns tokens automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EscalationAction {
    Stay,
    EscalateModel,
    SuggestTournament,
}

impl EscalationAction {
    pub fn hint(self) -> Option<&'static str> {
        match self {
            Self::Stay => None,
            Self::EscalateModel => Some(
                "Escalation hint: switch to a stronger BYO model tier (e.g. `/model`) before retrying.",
            ),
            Self::SuggestTournament => Some(
                "Escalation hint: repeated multi-file failure — consider explicit `aria tournament judge` across isolated worktrees (opt-in, not run automatically).",
            ),
        }
    }
}

/// Choose an advisory escalation action from failure streak and touched-file count.
pub fn recommend_escalation(
    failure_streak: usize,
    modified_files: usize,
    has_stronger_model: bool,
) -> EscalationAction {
    if failure_streak >= 3 && modified_files >= 2 {
        return EscalationAction::SuggestTournament;
    }
    if failure_streak >= 2 && (has_stronger_model || modified_files >= 4) {
        return EscalationAction::EscalateModel;
    }
    if failure_streak >= 2 && modified_files >= 2 {
        return EscalationAction::SuggestTournament;
    }
    EscalationAction::Stay
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_role_overrides_and_defaults() {
        let cfg = json!({
            "planner_model": "grok-4",
            "planner_provider": "xai",
            "coder_model": "qwen2.5-coder:7b"
        });
        let planner = resolve_role_target(&cfg, AgentRole::Planner, Some("openai"), Some("gpt-4o"));
        assert_eq!(planner.provider.as_deref(), Some("xai"));
        assert_eq!(planner.model.as_deref(), Some("grok-4"));

        let coder = resolve_role_target(&cfg, AgentRole::Coder, Some("openai"), Some("gpt-4o"));
        assert_eq!(coder.provider.as_deref(), Some("openai"));
        assert_eq!(coder.model.as_deref(), Some("qwen2.5-coder:7b"));

        let reviewer =
            resolve_role_target(&cfg, AgentRole::Reviewer, Some("openai"), Some("gpt-4o"));
        assert_eq!(reviewer.provider.as_deref(), Some("openai"));
        assert_eq!(reviewer.model.as_deref(), Some("gpt-4o"));
    }

    #[test]
    fn classifies_transient_failover_errors() {
        assert!(is_failover_error("HTTP 429 rate limit exceeded"));
        assert!(is_failover_error("upstream 503 temporarily unavailable"));
        assert!(is_failover_error("request timeout waiting for model"));
        assert!(!is_failover_error(
            "invalid_request: missing required field"
        ));
    }

    #[test]
    fn recommends_escalation_from_failure_streak_and_blast_radius() {
        assert_eq!(recommend_escalation(1, 0, true), EscalationAction::Stay);
        assert_eq!(
            recommend_escalation(2, 1, true),
            EscalationAction::EscalateModel
        );
        assert_eq!(
            recommend_escalation(2, 2, false),
            EscalationAction::SuggestTournament
        );
        assert_eq!(
            recommend_escalation(3, 2, true),
            EscalationAction::SuggestTournament
        );
        assert!(EscalationAction::SuggestTournament
            .hint()
            .unwrap()
            .contains("aria tournament judge"));
    }
}
