//! Unified permission control for network-access and command-execution tools.
//!
//! Network tools (`web_fetch`, `web_search`, …) and command tools (`run_command`,
//! mutating `process` actions, …) share specifier extraction, alias matching,
//! allow/ask/deny evaluation, harness JSON validation, and audit labels.

use super::permissions::{PermissionDecision, PermissionPolicy};
use super::tool_policy::{self, PolicyVerdict};
use serde_json::Value;
use std::path::Path;

/// High-level tool surface used for shared policy semantics and fail-closed loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSurface {
    Command,
    Network,
    File,
    Mcp,
    Other,
}

/// Combined decision from `.aria/settings.json` and `.aria/tool_policy.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedPermissionDecision {
    pub decision: PermissionDecision,
    pub source: &'static str,
    pub rule: Option<String>,
    pub specifier: String,
    pub surface: ToolSurface,
}

const NETWORK_TOOLS: &[&str] = &[
    "web_fetch",
    "web_search",
    "WebFetch",
    "WebSearch",
    "get_market_data",
    "get_market_history",
    "browser_navigate",
    "browser_screenshot",
    "github",
];

const FILE_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "multi_edit",
    "list_files",
    "search_code",
    "Read",
    "Write",
    "Edit",
    "restore_checkpoint",
];

/// Classify a tool call onto a shared permission surface.
pub fn classify_tool(name: &str, args: &Value) -> ToolSurface {
    if is_network_access(name) {
        return ToolSurface::Network;
    }
    if is_command_execution(name, args) {
        return ToolSurface::Command;
    }
    if name.starts_with("mcp__") || name.starts_with("mcp:") {
        return ToolSurface::Mcp;
    }
    if FILE_TOOLS.contains(&name) {
        return ToolSurface::File;
    }
    ToolSurface::Other
}

pub fn is_network_access(name: &str) -> bool {
    NETWORK_TOOLS.contains(&name)
}

/// Command-execution calls: shell `run_command`/`Bash` and mutating `process` actions.
pub fn is_command_execution(name: &str, args: &Value) -> bool {
    if matches!(name, "run_command" | "Bash" | "Shell" | "Command") {
        return true;
    }
    if name == "process" {
        return matches!(
            args.get("action").and_then(Value::as_str).unwrap_or("list"),
            "start" | "write" | "stop"
        );
    }
    false
}

/// True when a load error must fail closed: network, command, or any mutating call.
pub fn requires_fail_closed_on_invalid_config(
    name: &str,
    args: &Value,
    is_read_only: bool,
) -> bool {
    is_network_access(name) || is_command_execution(name, args) || !is_read_only
}

/// Canonical specifier used by rule matching, session grants, receipts, and prompts.
pub fn tool_specifier(name: &str, args: &Value) -> String {
    match name {
        "run_command" | "Bash" | "Shell" | "Command" => string_arg(args, &["command"]),
        "process" => {
            let action = string_arg(args, &["action"]);
            let command = string_arg(args, &["command"]);
            if !command.is_empty() {
                command
            } else if !action.is_empty() {
                let id = string_arg(args, &["id"]);
                if id.is_empty() {
                    action
                } else {
                    format!("{action}:{id}")
                }
            } else {
                String::new()
            }
        }
        "web_fetch" | "WebFetch" | "browser_navigate" | "browser_screenshot" => {
            string_arg(args, &["url"])
        }
        "web_search" | "WebSearch" => string_arg(args, &["query", "q"]),
        "read_file" | "write_file" | "edit_file" | "multi_edit" | "Read" | "Write" | "Edit"
        | "restore_checkpoint" | "list_files" => string_arg(args, &["path", "file_path"]),
        "github" => string_arg(args, &["action", "command"]),
        "get_market_data" | "get_market_history" => {
            string_arg(args, &["symbol", "ticker", "url", "query"])
        }
        _ if name.starts_with("mcp__") || name.starts_with("mcp:") => mcp_specifier(name, args),
        _ => string_arg(
            args,
            &[
                "path",
                "file_path",
                "command",
                "url",
                "query",
                "q",
                "name",
                "pattern",
            ],
        ),
    }
}

fn string_arg(args: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(s) = args.get(*key).and_then(Value::as_str).map(str::trim) {
            if !s.is_empty() {
                return s.to_owned();
            }
        }
    }
    String::new()
}

fn mcp_specifier(tool: &str, args: &Value) -> String {
    if let Some(obj) = args.as_object() {
        let mut pairs: Vec<String> = obj
            .iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => {
                    let clipped: String = s.trim().chars().take(80).collect();
                    Some(format!("{k}={clipped}"))
                }
                Value::Number(n) => Some(format!("{k}={n}")),
                Value::Bool(b) => Some(format!("{k}={b}")),
                _ => None,
            })
            .collect();
        pairs.sort();
        if !pairs.is_empty() {
            return format!("{tool}({})", pairs.join(", "));
        }
    }
    tool.to_owned()
}

/// Workspace-relative permission documents validated after `write_file`.
pub fn is_permission_config_path(rel: &str) -> bool {
    let normalized = rel.trim().trim_start_matches("./").replace('\\', "/");
    matches!(
        normalized.as_str(),
        ".aria/settings.json"
            | ".aria/settings.local.json"
            | ".aria/tool_policy.json"
            | "tool_policy.json"
    )
}

/// Validate a written permission JSON document. Returns a harness-style warning.
pub fn validate_written_permission_json(rel: &str, content: &str) -> Option<String> {
    if !is_permission_config_path(rel) {
        return None;
    }
    let parsed: Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(e) => {
            return Some(format!(
                "Invalid JSON syntax: {e}. Fix the JSON before finishing."
            ));
        }
    };
    let normalized = rel.trim().trim_start_matches("./").replace('\\', "/");
    let schema = if normalized.ends_with("tool_policy.json") {
        validate_tool_policy_document(&parsed)
    } else {
        validate_settings_document(&parsed)
    };
    schema.err().map(|e| {
        format!(
            "Invalid permission JSON in `{normalized}`: {e}. Fix the document before finishing."
        )
    })
}

/// Schema-check `.aria/settings.json` permission objects. Unknown keys are ignored.
pub fn validate_settings_document(val: &Value) -> Result<(), String> {
    let Some(obj) = val.as_object() else {
        return Err("settings document must be a JSON object".into());
    };
    if let Some(perms) = obj.get("permissions") {
        validate_permissions_object(perms)?;
    } else if obj.contains_key("allow")
        || obj.contains_key("deny")
        || obj.contains_key("ask")
        || obj.contains_key("defaultMode")
        || obj.contains_key("mode")
    {
        validate_permissions_object(val)?;
    }
    Ok(())
}

fn validate_permissions_object(perms: &Value) -> Result<(), String> {
    let Some(obj) = perms.as_object() else {
        return Err("`permissions` must be a JSON object".into());
    };
    if let Some(mode) = obj.get("defaultMode").or_else(|| obj.get("mode")) {
        if !mode.is_string() {
            return Err("`permissions.defaultMode` must be a string".into());
        }
    }
    for key in ["allow", "deny", "ask", "requiresApproval"] {
        if let Some(arr) = obj.get(key) {
            let Some(items) = arr.as_array() else {
                return Err(format!("`permissions.{key}` must be an array"));
            };
            for (i, item) in items.iter().enumerate() {
                validate_rule_item(key, i, item)?;
            }
        }
    }
    if let Some(arr) = obj
        .get("allowCredentialPaths")
        .or_else(|| obj.get("allow_credential_paths"))
    {
        let Some(items) = arr.as_array() else {
            return Err("`permissions.allowCredentialPaths` must be an array".into());
        };
        for (i, item) in items.iter().enumerate() {
            if !item.is_string() {
                return Err(format!(
                    "`permissions.allowCredentialPaths[{i}]` must be a string"
                ));
            }
        }
    }
    Ok(())
}

fn validate_rule_item(key: &str, index: usize, item: &Value) -> Result<(), String> {
    if item.as_str().is_some_and(|s| !s.trim().is_empty()) {
        return Ok(());
    }
    if let Some(obj) = item.as_object() {
        match obj.get("tool").and_then(Value::as_str).map(str::trim) {
            Some(tool) if !tool.is_empty() => return Ok(()),
            _ => {
                return Err(format!(
                    "`permissions.{key}[{index}]` object rules require a non-empty `tool` string"
                ))
            }
        }
    }
    Err(format!(
        "`permissions.{key}[{index}]` must be a non-empty string or `{{\"tool\": ...}}` object"
    ))
}

/// Schema-check persistent `tool_policy.json`.
pub fn validate_tool_policy_document(val: &Value) -> Result<(), String> {
    let Some(obj) = val.as_object() else {
        return Err("tool_policy.json must be a JSON object".into());
    };
    for key in ["allowed", "denied", "ask_always"] {
        if let Some(arr) = obj.get(key) {
            let Some(items) = arr.as_array() else {
                return Err(format!("`{key}` must be an array"));
            };
            for (i, item) in items.iter().enumerate() {
                if item.as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Err(format!("`{key}[{i}]` must be a non-empty string"));
                }
            }
        }
    }
    Ok(())
}

/// Evaluate settings.json + tool_policy.json with shared deny > ask > allow precedence.
pub fn evaluate_unified(
    workspace: &Path,
    policy: &PermissionPolicy,
    tool_name: &str,
    args: &Value,
    is_read_only: bool,
) -> UnifiedPermissionDecision {
    let surface = classify_tool(tool_name, args);
    let specifier = tool_specifier(tool_name, args);

    if !policy.load_errors.is_empty()
        && requires_fail_closed_on_invalid_config(tool_name, args, is_read_only)
    {
        return UnifiedPermissionDecision {
            decision: PermissionDecision::Deny(format!(
                "Permission config is invalid; refusing `{tool_name}` ({})",
                policy.load_errors.join("; ")
            )),
            source: "settings-json",
            rule: None,
            specifier,
            surface,
        };
    }

    let settings = policy.evaluate(tool_name, args, is_read_only);
    if let PermissionDecision::Deny(reason) = &settings {
        return UnifiedPermissionDecision {
            decision: settings.clone(),
            source: "permissions",
            rule: extract_rule_from_reason(reason),
            specifier,
            surface,
        };
    }

    match tool_policy::persistent_tool_policy_with_params(
        &workspace.join(".aria"),
        tool_name,
        Some(args),
    ) {
        Err(err) => {
            if requires_fail_closed_on_invalid_config(tool_name, args, is_read_only) {
                return UnifiedPermissionDecision {
                    decision: PermissionDecision::Deny(err),
                    source: "tool_policy",
                    rule: None,
                    specifier,
                    surface,
                };
            }
        }
        Ok(PolicyVerdict::Deny) => {
            return UnifiedPermissionDecision {
                decision: PermissionDecision::Deny(format!(
                    "Tool `{tool_name}` denied by tool_policy.json"
                )),
                source: "tool_policy",
                rule: Some(tool_name.to_owned()),
                specifier,
                surface,
            };
        }
        Ok(PolicyVerdict::Ask) => {
            return UnifiedPermissionDecision {
                decision: PermissionDecision::Ask(format!(
                    "Approval required by tool_policy.json for `{tool_name}`"
                )),
                source: "tool_policy",
                rule: Some(tool_name.to_owned()),
                specifier,
                surface,
            };
        }
        Ok(PolicyVerdict::Allow) => {
            if matches!(settings, PermissionDecision::Ask(_)) {
                return ask_from_settings(settings, specifier, surface);
            }
            return UnifiedPermissionDecision {
                decision: PermissionDecision::Allow,
                source: "tool_policy",
                rule: Some(tool_name.to_owned()),
                specifier,
                surface,
            };
        }
        Ok(PolicyVerdict::Default) => {}
    }

    match settings {
        PermissionDecision::Ask(reason) => {
            ask_from_settings(PermissionDecision::Ask(reason), specifier, surface)
        }
        other => UnifiedPermissionDecision {
            decision: other,
            source: "permissions",
            rule: None,
            specifier,
            surface,
        },
    }
}

fn ask_from_settings(
    settings: PermissionDecision,
    specifier: String,
    surface: ToolSurface,
) -> UnifiedPermissionDecision {
    let rule = match &settings {
        PermissionDecision::Ask(reason) => extract_rule_from_reason(reason),
        _ => None,
    };
    UnifiedPermissionDecision {
        decision: settings,
        source: "permissions",
        rule,
        specifier,
        surface,
    }
}

fn extract_rule_from_reason(reason: &str) -> Option<String> {
    let start = reason.find('`')?;
    let rest = &reason[start + 1..];
    let end = rest.find('`')?;
    Some(rest[..end].to_owned())
}

/// Matching ask rule from either settings.json or tool_policy.json.
pub fn matching_ask_rule(
    workspace: &Path,
    policy: &PermissionPolicy,
    tool_name: &str,
    args: &Value,
) -> Option<String> {
    if let Some(rule) = policy.matches_explicit_ask(tool_name, args) {
        return Some(rule);
    }
    match tool_policy::persistent_tool_policy_with_params(
        &workspace.join(".aria"),
        tool_name,
        Some(args),
    ) {
        Ok(PolicyVerdict::Ask) => Some(format!("tool_policy.json:{tool_name}")),
        _ => None,
    }
}

pub fn matching_allow_rule(
    workspace: &Path,
    policy: &PermissionPolicy,
    tool_name: &str,
    args: &Value,
) -> bool {
    if policy.matches_explicit_allow(tool_name, args) {
        return true;
    }
    matches!(
        tool_policy::persistent_tool_policy_with_params(
            &workspace.join(".aria"),
            tool_name,
            Some(args)
        ),
        Ok(PolicyVerdict::Allow)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn classifies_network_and_command_surfaces() {
        assert_eq!(
            classify_tool("web_fetch", &json!({"url": "https://example.com"})),
            ToolSurface::Network
        );
        assert_eq!(
            classify_tool("web_search", &json!({"query": "aria"})),
            ToolSurface::Network
        );
        assert_eq!(
            classify_tool("run_command", &json!({"command": "ls"})),
            ToolSurface::Command
        );
        assert_eq!(
            classify_tool("process", &json!({"action": "start", "command": "sleep 1"})),
            ToolSurface::Command
        );
        assert_eq!(
            classify_tool("process", &json!({"action": "list"})),
            ToolSurface::Other
        );
        assert_eq!(
            classify_tool("read_file", &json!({"path": "a.rs"})),
            ToolSurface::File
        );
    }

    #[test]
    fn specifiers_cover_url_query_command_and_process() {
        assert_eq!(
            tool_specifier("web_fetch", &json!({"url": "https://docs.example/a"})),
            "https://docs.example/a"
        );
        assert_eq!(
            tool_specifier("web_search", &json!({"query": "rust permission"})),
            "rust permission"
        );
        assert_eq!(
            tool_specifier("WebSearch", &json!({"q": "alias query"})),
            "alias query"
        );
        assert_eq!(
            tool_specifier("run_command", &json!({"command": "cargo test"})),
            "cargo test"
        );
        assert_eq!(
            tool_specifier(
                "process",
                &json!({"action": "start", "command": "npm test"})
            ),
            "npm test"
        );
    }

    #[test]
    fn settings_schema_rejects_non_array_rules_and_empty_objects() {
        assert!(validate_settings_document(&json!({"permissions": {"deny": "Bash"}})).is_err());
        assert!(validate_settings_document(&json!({
            "permissions": {"allow": [{"pattern": "x"}]}
        }))
        .is_err());
        assert!(validate_settings_document(&json!({
            "permissions": {
                "defaultMode": "workspace-write",
                "allow": ["Bash(cargo test*)", {"tool": "web_fetch", "arg": "https://docs.*"}],
                "deny": ["WebFetch(http://evil*)"]
            }
        }))
        .is_ok());
    }

    #[test]
    fn written_permission_json_warns_on_syntax_and_schema() {
        let syntax = validate_written_permission_json(".aria/settings.json", "{bad").unwrap();
        assert!(syntax.contains("Invalid JSON syntax"));
        let schema = validate_written_permission_json(
            ".aria/settings.json",
            r#"{"permissions":{"deny":"nope"}}"#,
        )
        .unwrap();
        assert!(schema.contains("must be an array"));
        assert!(validate_written_permission_json(
            ".aria/settings.json",
            r#"{"permissions":{"deny":["Bash(rm -rf*)"]}}"#
        )
        .is_none());
        assert!(validate_written_permission_json("notes.json", "{bad").is_none());
    }

    #[test]
    fn unified_eval_shares_deny_ask_allow_across_network_and_command() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        let mut policy = PermissionPolicy::default();
        policy.merge_value(&json!({
            "permissions": {
                "defaultMode": "workspace-write",
                "allow": ["Bash(cargo test*)", "WebFetch(https://docs.example/*)"],
                "deny": ["Bash(rm -rf*)", "WebSearch(*secret*)", "WebFetch(http://evil*)"],
                "ask": ["Bash(git push*)", "WebFetch(https://api.example/*)"]
            }
        }));

        let deny_cmd = evaluate_unified(
            dir.path(),
            &policy,
            "run_command",
            &json!({"command": "rm -rf /tmp/x"}),
            false,
        );
        assert!(matches!(deny_cmd.decision, PermissionDecision::Deny(_)));
        assert_eq!(deny_cmd.surface, ToolSurface::Command);

        let allow_cmd = evaluate_unified(
            dir.path(),
            &policy,
            "run_command",
            &json!({"command": "cargo test -q"}),
            false,
        );
        assert_eq!(allow_cmd.decision, PermissionDecision::Allow);

        let ask_cmd = evaluate_unified(
            dir.path(),
            &policy,
            "run_command",
            &json!({"command": "git push origin main"}),
            false,
        );
        assert!(matches!(ask_cmd.decision, PermissionDecision::Ask(_)));

        let deny_fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "http://evil.test/x"}),
            true,
        );
        assert!(matches!(deny_fetch.decision, PermissionDecision::Deny(_)));
        assert_eq!(deny_fetch.surface, ToolSurface::Network);
        assert_eq!(deny_fetch.specifier, "http://evil.test/x");

        let allow_fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "https://docs.example/guide"}),
            true,
        );
        assert_eq!(allow_fetch.decision, PermissionDecision::Allow);

        let ask_fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "https://api.example/v1"}),
            true,
        );
        assert!(matches!(ask_fetch.decision, PermissionDecision::Ask(_)));

        let deny_search = evaluate_unified(
            dir.path(),
            &policy,
            "web_search",
            &json!({"query": "company secret plans"}),
            true,
        );
        assert!(matches!(deny_search.decision, PermissionDecision::Deny(_)));
        assert_eq!(deny_search.specifier, "company secret plans");
    }

    #[test]
    fn tool_policy_json_deny_and_ask_apply_to_network_and_command() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        fs::write(
            dir.path().join(".aria/tool_policy.json"),
            json!({
                "denied": ["run_command(curl *)", "web_fetch(http://evil*)"],
                "ask_always": ["web_search(confidential*)"],
                "allowed": ["web_fetch(https://docs.example/*)"]
            })
            .to_string(),
        )
        .unwrap();
        let policy = PermissionPolicy::default();

        let deny_cmd = evaluate_unified(
            dir.path(),
            &policy,
            "run_command",
            &json!({"command": "curl https://example.com"}),
            false,
        );
        assert!(matches!(deny_cmd.decision, PermissionDecision::Deny(_)));
        assert_eq!(deny_cmd.source, "tool_policy");

        let deny_fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "http://evil.test"}),
            true,
        );
        assert!(matches!(deny_fetch.decision, PermissionDecision::Deny(_)));

        let ask_search = evaluate_unified(
            dir.path(),
            &policy,
            "web_search",
            &json!({"query": "confidential roadmap"}),
            true,
        );
        assert!(matches!(ask_search.decision, PermissionDecision::Ask(_)));

        let allow_fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "https://docs.example/a"}),
            true,
        );
        assert_eq!(allow_fetch.decision, PermissionDecision::Allow);
    }

    #[test]
    fn invalid_settings_json_fail_closed_for_network_and_command_but_not_local_reads() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        fs::write(dir.path().join(".aria/settings.json"), "{not json").unwrap();
        let policy = PermissionPolicy::load(dir.path());
        assert!(!policy.load_errors.is_empty());

        let fetch = evaluate_unified(
            dir.path(),
            &policy,
            "web_fetch",
            &json!({"url": "https://example.com"}),
            true,
        );
        assert!(matches!(fetch.decision, PermissionDecision::Deny(_)));
        assert_eq!(fetch.source, "settings-json");

        let cmd = evaluate_unified(
            dir.path(),
            &policy,
            "run_command",
            &json!({"command": "ls"}),
            false,
        );
        assert!(matches!(cmd.decision, PermissionDecision::Deny(_)));

        let read = evaluate_unified(
            dir.path(),
            &policy,
            "read_file",
            &json!({"path": "README.md"}),
            true,
        );
        assert_eq!(read.decision, PermissionDecision::Allow);
    }

    #[test]
    fn bash_deny_covers_mutating_process_commands() {
        let dir = tempfile::tempdir().unwrap();
        let mut policy = PermissionPolicy::default();
        policy.merge_value(&json!({
            "permissions": { "deny": ["Bash(rm -rf*)"] }
        }));
        let denied = evaluate_unified(
            dir.path(),
            &policy,
            "process",
            &json!({"action": "start", "command": "rm -rf /tmp/x"}),
            false,
        );
        assert!(matches!(denied.decision, PermissionDecision::Deny(_)));
        assert_eq!(denied.surface, ToolSurface::Command);

        let listed = evaluate_unified(
            dir.path(),
            &policy,
            "process",
            &json!({"action": "list"}),
            true,
        );
        assert_eq!(listed.decision, PermissionDecision::Allow);
    }
}
