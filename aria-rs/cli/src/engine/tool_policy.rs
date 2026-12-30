//! Persistent `tool_policy.json` rule evaluation with parameterized glob matching.
//!
//! Migrated from `go/runtime/tool_policy.go`.
#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allow,
    Ask,
    Deny,
    Default,
}

impl PolicyVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
            Self::Default => "default",
        }
    }
}

pub fn persistent_tool_policy(root: &Path, name: &str) -> Result<PolicyVerdict, String> {
    persistent_tool_policy_with_params(root, name, None)
}

pub fn persistent_tool_policy_with_params(
    root: &Path,
    name: &str,
    params: Option<&Value>,
) -> Result<PolicyVerdict, String> {
    let path = root.join("tool_policy.json");
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PolicyVerdict::Default),
        Err(e) => return Err(format!("tool policy: {e}")),
    };
    let doc: Value = serde_json::from_str(&raw).map_err(|e| format!("tool policy: {e}"))?;
    crate::engine::permission_control::validate_tool_policy_document(&doc)
        .map_err(|e| format!("tool policy: {e}"))?;
    let read_list = |key: &str| -> Vec<String> {
        doc.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let denied = read_list("denied");
    let ask_always = read_list("ask_always");
    let allowed = read_list("allowed");
    let groups = [
        (&denied, PolicyVerdict::Deny),
        (&ask_always, PolicyVerdict::Ask),
        (&allowed, PolicyVerdict::Allow),
    ];

    if let Some(p) = params.filter(|v| v.as_object().is_some_and(|m| !m.is_empty())) {
        for (rules, verdict) in &groups {
            for rule in *rules {
                if rule.contains('(') && matches_policy_rule(rule, name, p) {
                    return Ok(*verdict);
                }
            }
        }
    }

    for (rules, verdict) in &groups {
        for rule in *rules {
            if !rule.contains('(') && rule.trim() == name {
                return Ok(*verdict);
            }
        }
    }

    Ok(PolicyVerdict::Default)
}

pub fn policy_rule_target(tool_name: &str, params: &Value) -> String {
    let unified = crate::engine::permission_control::tool_specifier(tool_name, params);
    if !unified.is_empty() {
        return unified;
    }
    let Some(map) = params.as_object() else {
        return String::new();
    };
    if tool_name == "run_command" {
        return map
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
    }
    for key in ["path", "file_path", "filename", "url", "query", "pattern"] {
        if let Some(v) = map
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return v.to_owned();
        }
    }
    String::new()
}

pub fn matches_policy_rule(rule: &str, tool_name: &str, params: &Value) -> bool {
    let rule = rule.trim();
    if rule.is_empty() {
        return false;
    }
    if let Some(idx) = rule.find('(') {
        if rule.ends_with(')') {
            let rule_tool = rule[..idx].trim();
            if rule_tool != tool_name
                && !crate::engine::permissions::tool_pattern_matches(rule_tool, tool_name, params)
            {
                return false;
            }
            let pattern = rule[idx + 1..rule.len() - 1].trim();
            let target = policy_rule_target(tool_name, params);
            if target.is_empty() {
                return false;
            }
            return match_glob(pattern, &target)
                || crate::engine::permissions::rule_matches_call(rule, tool_name, params);
        }
    }
    rule == tool_name || crate::engine::permissions::tool_pattern_matches(rule, tool_name, params)
}

/// Fnmatch-style `*` (matching `/`) and `?` glob matcher.
pub fn match_glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parameterized_rules_and_deny_precedence_hold() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tool_policy.json"),
            json!({
                "allowed": ["run_command", "run_command(pytest *)"],
                "ask_always": ["run_command(git push *)"],
                "denied": ["run_command(rm -rf *)"]
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "run_command",
                Some(&json!({"command": "rm -rf /tmp/x"})),
            )
            .unwrap(),
            PolicyVerdict::Deny
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "run_command",
                Some(&json!({"command": "git push origin main"})),
            )
            .unwrap(),
            PolicyVerdict::Ask
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "run_command",
                Some(&json!({"command": "pytest -q"})),
            )
            .unwrap(),
            PolicyVerdict::Allow
        );
        assert_eq!(
            persistent_tool_policy(dir.path(), "read_file").unwrap(),
            PolicyVerdict::Default
        );
    }

    #[test]
    fn aliases_and_network_query_targets_share_command_policy_matching() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tool_policy.json"),
            json!({
                "allowed": ["Bash(pytest *)", "WebFetch(https://docs.example/*)"],
                "ask_always": ["WebSearch(confidential*)"],
                "denied": ["Bash(rm -rf *)", "web_fetch(http://evil*)"]
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "run_command",
                Some(&json!({"command": "rm -rf /tmp/x"})),
            )
            .unwrap(),
            PolicyVerdict::Deny
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "web_fetch",
                Some(&json!({"url": "http://evil.test"})),
            )
            .unwrap(),
            PolicyVerdict::Deny
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "web_search",
                Some(&json!({"query": "confidential roadmap"})),
            )
            .unwrap(),
            PolicyVerdict::Ask
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "web_fetch",
                Some(&json!({"url": "https://docs.example/a"})),
            )
            .unwrap(),
            PolicyVerdict::Allow
        );
        assert_eq!(
            persistent_tool_policy_with_params(
                dir.path(),
                "process",
                Some(&json!({"action": "start", "command": "pytest -q"})),
            )
            .unwrap(),
            PolicyVerdict::Allow
        );
    }

    #[test]
    fn invalid_tool_policy_schema_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("tool_policy.json"),
            json!({ "denied": "run_command" }).to_string(),
        )
        .unwrap();
        let err = persistent_tool_policy(dir.path(), "run_command").unwrap_err();
        assert!(err.contains("must be an array"));
    }
}
