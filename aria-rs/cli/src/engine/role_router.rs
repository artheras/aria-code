#![allow(dead_code)]

//! Role-based model & provider routing (`planner`, `coder`, `reviewer`, `researcher`).
//!
//! Ported from `go/runtime/role_router.go`. Resolves per-role `<role>_model`
//! and `<role>_provider` overrides from runtime config and falls back cleanly
//! to the base target when unset.

use std::collections::HashMap;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentRole {
    Planner,
    Coder,
    Reviewer,
    Researcher,
}

impl AgentRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planner => "planner",
            Self::Coder => "coder",
            Self::Reviewer => "reviewer",
            Self::Researcher => "researcher",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "planner" => Some(Self::Planner),
            "coder" => Some(Self::Coder),
            "reviewer" => Some(Self::Reviewer),
            "researcher" | "research" => Some(Self::Researcher),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleTarget {
    pub provider: String,
    pub model: String,
    pub is_override: bool,
}

#[derive(Debug, Clone)]
pub struct RoleRouter {
    base_provider: String,
    base_model: String,
    config: HashMap<String, String>,
    cache: HashMap<AgentRole, RoleTarget>,
}

impl RoleRouter {
    pub fn new(
        base_provider: impl Into<String>,
        base_model: impl Into<String>,
        config: &Value,
    ) -> Self {
        let mut flat = HashMap::new();
        if let Some(obj) = config.as_object() {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        flat.insert(k.clone(), trimmed.to_string());
                    }
                }
            }
        }
        Self {
            base_provider: base_provider.into(),
            base_model: base_model.into(),
            config: flat,
            cache: HashMap::new(),
        }
    }

    pub fn target_for_role(&mut self, role: AgentRole) -> RoleTarget {
        if let Some(cached) = self.cache.get(&role) {
            return cached.clone();
        }
        let prefix = role.as_str();
        let role_model = self
            .config
            .get(&format!("{prefix}_model"))
            .cloned()
            .unwrap_or_default();
        let role_provider = self
            .config
            .get(&format!("{prefix}_provider"))
            .cloned()
            .unwrap_or_default();

        let target = if role_model.is_empty() && role_provider.is_empty() {
            RoleTarget {
                provider: self.base_provider.clone(),
                model: self.base_model.clone(),
                is_override: false,
            }
        } else {
            RoleTarget {
                provider: if role_provider.is_empty() {
                    self.base_provider.clone()
                } else {
                    role_provider
                },
                model: if role_model.is_empty() {
                    self.base_model.clone()
                } else {
                    role_model
                },
                is_override: true,
            }
        };
        self.cache.insert(role, target.clone());
        target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn role_router_defaults_to_base_target() {
        let mut rr = RoleRouter::new("google", "gemini-2.5-pro", &json!({}));
        for role in [AgentRole::Coder, AgentRole::Reviewer, AgentRole::Planner] {
            let target = rr.target_for_role(role);
            assert_eq!(target.provider, "google");
            assert_eq!(target.model, "gemini-2.5-pro");
            assert!(!target.is_override);
        }
    }

    #[test]
    fn role_router_resolves_specialized_roles_and_caches() {
        let cfg = json!({
            "coder_provider": "openai",
            "coder_model": "gpt-4o",
            "reviewer_provider": "anthropic",
            "reviewer_model": "claude-3-7-sonnet"
        });
        let mut rr = RoleRouter::new("google", "gemini-2.5-pro", &cfg);

        let coder = rr.target_for_role(AgentRole::Coder);
        assert!(coder.is_override);
        assert_eq!(coder.provider, "openai");
        assert_eq!(coder.model, "gpt-4o");

        let reviewer = rr.target_for_role(AgentRole::Reviewer);
        assert!(reviewer.is_override);
        assert_eq!(reviewer.provider, "anthropic");
        assert_eq!(reviewer.model, "claude-3-7-sonnet");

        let planner = rr.target_for_role(AgentRole::Planner);
        assert!(!planner.is_override);
        assert_eq!(planner.provider, "google");

        assert_eq!(rr.target_for_role(AgentRole::Coder), coder);
        assert_eq!(AgentRole::parse("research"), Some(AgentRole::Researcher));
    }
}
