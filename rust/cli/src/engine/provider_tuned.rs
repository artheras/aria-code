#![allow(dead_code)]

//! Vertex AI tuned model endpoint resolution.
//!
//! Ported from `go/runtime/provider_tuned.go`. Resolves either full Vertex AI
//! endpoint resource names (`projects/PROJECT/locations/REGION/endpoints/ID`)
//! or short names declared in `tuned_models`, and computes the endpoint host.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

fn tuned_endpoint_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^projects/([a-z0-9][a-z0-9-]{0,62})/locations/([a-z0-9-]{1,40})/endpoints/([0-9]{1,30})$")
            .expect("valid regex")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunedModel {
    pub name: String,
    pub resource: String,
    pub project: String,
    pub location: String,
}

impl TunedModel {
    /// Returns the regional Vertex AI API host for this tuned endpoint.
    pub fn vertex_host(&self) -> String {
        if self.location == "us" || self.location == "eu" {
            format!("https://aiplatform.{}.rep.googleapis.com/", self.location)
        } else {
            format!("https://{}-aiplatform.googleapis.com/", self.location)
        }
    }
}

/// Resolves the tuned endpoint named by `config["model"]` (directly or via
/// `config["tuned_models"]`). Returns `Ok(None)` when `model` is a base model.
pub fn resolve_tuned_model(config: &Value) -> Result<Option<TunedModel>, String> {
    let name = config
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut resource = name.clone();

    if let Some(aliases) = config.get("tuned_models").and_then(Value::as_object) {
        if let Some(target) = aliases.get(&name) {
            resource = target.as_str().unwrap_or("").trim().to_string();
            if !tuned_endpoint_re().is_match(&resource) {
                return Err(format!(
                    "tuned_models[{name:?}] must be a Vertex endpoint name: projects/PROJECT/locations/REGION/endpoints/ID"
                ));
            }
        }
    }

    let Some(caps) = tuned_endpoint_re().captures(&resource) else {
        if name.starts_with("projects/") {
            return Err(
                "a tuned model is named projects/PROJECT/locations/REGION/endpoints/ID".to_string(),
            );
        }
        return Ok(None);
    };

    let project = caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string();
    let location = caps.get(2).map(|m| m.as_str()).unwrap_or("").to_string();

    Ok(Some(TunedModel {
        name,
        resource,
        project,
        location,
    }))
}

/// Returns the sorted short names declared under `config["tuned_models"]`.
pub fn tuned_model_names(config: &Value) -> Vec<String> {
    let Some(aliases) = config.get("tuned_models").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut names: Vec<String> = aliases.keys().cloned().collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ARIA_ENDPOINT: &str = "projects/123456789012/locations/us-central1/endpoints/987654321";

    #[test]
    fn resolves_tuned_models_by_alias_or_resource_name() {
        let aliases = json!({"aria-v1": ARIA_ENDPOINT, "broken": "gemini-3.5-flash"});

        let aliased = resolve_tuned_model(&json!({"model": "aria-v1", "tuned_models": aliases}))
            .expect("valid alias")
            .expect("tuned");
        assert_eq!(aliased.resource, ARIA_ENDPOINT);
        assert_eq!(aliased.location, "us-central1");
        assert_eq!(
            aliased.vertex_host(),
            "https://us-central1-aiplatform.googleapis.com/"
        );

        let direct =
            resolve_tuned_model(&json!({"model": "projects/p-1/locations/us/endpoints/42"}))
                .expect("valid direct")
                .expect("tuned");
        assert_eq!(
            direct.vertex_host(),
            "https://aiplatform.us.rep.googleapis.com/"
        );

        assert!(resolve_tuned_model(&json!({"model": "gemini-3.5-flash"}))
            .expect("base ok")
            .is_none());

        assert!(
            resolve_tuned_model(&json!({"model": "broken", "tuned_models": aliases}))
                .expect_err("broken alias should error")
                .contains("must be a Vertex endpoint name")
        );

        assert!(
            resolve_tuned_model(&json!({"model": "projects/../locations/us/endpoints/1"})).is_err()
        );
    }

    #[test]
    fn lists_sorted_tuned_model_names() {
        let cfg = json!({"tuned_models": {"zeta": ARIA_ENDPOINT, "alpha": ARIA_ENDPOINT}});
        assert_eq!(tuned_model_names(&cfg), vec!["alpha", "zeta"]);
    }
}
