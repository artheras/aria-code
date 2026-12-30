//! Declarative tool permission policy loaded from `.aria/settings.json`,
//! `.aria/settings.local.json`, and `~/.aria-code/settings.json`.
//!
//! Supports declarative allow/ask/deny rules:
//! - `"Bash(cargo test*)"` / `"run_command(git status)"`
//! - `"Edit(src/*)"` / `"Write(*)"` / `"Read(*)"`
//! - `"mcp__erp-service__*"` or `"mcp:erp-service:*"` (wildcard tool name matching)
//! - Argument-level MCP rules: `"mcp:filesystem:read_file(path=~/.ssh/*)"`,
//!   `"mcp__db__query(sql=*DROP TABLE*)"`, or structured JSON objects
//!   `{"tool": "mcp:filesystem:read_file", "args": {"path": "~/.ssh/*"}}`
//! - Default local credential-path protection (`~/.ssh`, `~/.aws`, `~/.gnupg`,
//!   `~/.kube`, `~/.config/gcloud`, `~/.azure`, `~/.netrc`, `~/.git-credentials`,
//!   `~/.npmrc`, `~/.pypirc`) unless explicitly allowlisted.

use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Local credential directories and files hidden/blocked by default unless explicitly allowlisted.
pub const DEFAULT_PROTECTED_CREDENTIAL_PATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gcloud",
    ".azure",
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    WorkspaceWrite,
    FullAccess,
}

impl PermissionMode {
    #[allow(dead_code)]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" | "plan" => Some(Self::ReadOnly),
            "workspace-write" | "default" | "balanced" => Some(Self::WorkspaceWrite),
            "full-access" | "danger-full-access" | "full" | "bypass" => Some(Self::FullAccess),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "full-access",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum PermissionDecision {
    Allow,
    Ask(String),
    Deny(String),
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct PermissionPolicy {
    pub mode: PermissionMode,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub ask: Vec<String>,
    pub allow_credential_paths: Vec<String>,
    /// Parse/schema errors from settings files. Non-empty values fail closed for
    /// network, command, and other mutating tools.
    pub load_errors: Vec<String>,
}

fn push_rule_item(target: &mut Vec<String>, item: &Value) {
    if let Some(raw) = item.as_str() {
        let s = raw.trim();
        if !s.is_empty() && !target.iter().any(|x| x == s) {
            target.push(s.to_owned());
        }
        return;
    }
    if let Some(obj) = item.as_object() {
        let Some(tool) = obj.get("tool").and_then(Value::as_str).map(str::trim) else {
            return;
        };
        if tool.is_empty() {
            return;
        }
        let formatted = if let Some(args_obj) = obj.get("args").and_then(Value::as_object) {
            let mut pairs: Vec<String> = args_obj
                .iter()
                .filter_map(|(k, v)| value_to_match_string(v).map(|vs| format!("{k}={vs}")))
                .collect();
            pairs.sort();
            if pairs.is_empty() {
                tool.to_owned()
            } else {
                format!("{tool}({})", pairs.join(", "))
            }
        } else if let Some(arg) = obj.get("arg").and_then(Value::as_str).map(str::trim) {
            if arg.is_empty() {
                tool.to_owned()
            } else {
                format!("{tool}({arg})")
            }
        } else {
            tool.to_owned()
        };
        if !target.iter().any(|x| x == &formatted) {
            target.push(formatted);
        }
    }
}

impl PermissionPolicy {
    /// Load and merge settings from user (`~/.aria-code/settings.json`) and
    /// workspace (`.aria/settings.json`, `.aria/settings.local.json`).
    #[allow(dead_code)]
    pub fn load(workspace: &Path) -> Self {
        let mut policy = Self::default();
        if let Some(home) = user_home_dir() {
            let user_cfg = home.join(".aria-code").join("settings.json");
            policy.merge_file(&user_cfg);
        }
        policy.merge_file(&workspace.join(".aria").join("settings.json"));
        policy.merge_file(&workspace.join(".aria").join("settings.local.json"));
        policy
    }

    #[allow(dead_code)]
    pub fn merge_file(&mut self, path: &Path) {
        let raw = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.load_errors
                    .push(format!("Cannot read {}: {e}", path.display()));
                return;
            }
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(val) => self.merge_value(&val),
            Err(e) => self
                .load_errors
                .push(format!("Invalid JSON in {}: {e}", path.display())),
        }
    }

    #[allow(dead_code)]
    pub fn merge_value(&mut self, val: &Value) {
        if let Err(err) = super::permission_control::validate_settings_document(val) {
            self.load_errors.push(err);
            return;
        }
        let perms = val.get("permissions").unwrap_or(val);
        if let Some(mode) = perms
            .get("defaultMode")
            .or_else(|| perms.get("mode"))
            .and_then(Value::as_str)
            .and_then(PermissionMode::parse)
        {
            self.mode = mode;
        }
        if let Some(arr) = perms.get("allow").and_then(Value::as_array) {
            for item in arr {
                push_rule_item(&mut self.allow, item);
            }
        }
        if let Some(arr) = perms.get("deny").and_then(Value::as_array) {
            for item in arr {
                push_rule_item(&mut self.deny, item);
            }
        }
        if let Some(arr) = perms
            .get("ask")
            .or_else(|| perms.get("requiresApproval"))
            .and_then(Value::as_array)
        {
            for item in arr {
                push_rule_item(&mut self.ask, item);
            }
        }
        if let Some(arr) = perms
            .get("allowCredentialPaths")
            .or_else(|| perms.get("allow_credential_paths"))
            .and_then(Value::as_array)
        {
            for item in arr.iter().filter_map(Value::as_str) {
                let s = item.trim();
                if !s.is_empty() && !self.allow_credential_paths.iter().any(|x| x == s) {
                    self.allow_credential_paths.push(s.to_owned());
                }
            }
        }
    }

    /// Returns true if an explicit `allow` rule in `.aria/settings.json` matches this call.
    pub fn matches_explicit_allow(&self, tool_name: &str, args: &Value) -> bool {
        self.allow
            .iter()
            .any(|rule| rule_matches(rule, tool_name, args))
    }

    /// Returns the matching rule string if an explicit `ask` rule in `.aria/settings.json` matches.
    pub fn matches_explicit_ask(&self, tool_name: &str, args: &Value) -> Option<String> {
        self.ask
            .iter()
            .find(|rule| rule_matches(rule, tool_name, args))
            .cloned()
    }

    /// Evaluate whether `tool_name` with `args` is allowed, denied, or requires confirmation.
    /// Deny rules take precedence, followed by explicit per-tool `ask` rules, then `allow`.
    #[allow(dead_code)]
    pub fn evaluate(
        &self,
        tool_name: &str,
        args: &Value,
        is_read_only: bool,
    ) -> PermissionDecision {
        if !self.load_errors.is_empty()
            && super::permission_control::requires_fail_closed_on_invalid_config(
                tool_name,
                args,
                is_read_only,
            )
        {
            return PermissionDecision::Deny(format!(
                "Permission config is invalid; refusing `{tool_name}` ({})",
                self.load_errors.join("; ")
            ));
        }
        for rule in &self.deny {
            if rule_matches(rule, tool_name, args) {
                return PermissionDecision::Deny(format!("Denied by permission rule `{rule}`"));
            }
        }
        for rule in &self.ask {
            if rule_matches(rule, tool_name, args) {
                return PermissionDecision::Ask(format!(
                    "Approval required by per-tool rule `{rule}`"
                ));
            }
        }
        for rule in &self.allow {
            if rule_matches(rule, tool_name, args) {
                return PermissionDecision::Allow;
            }
        }
        if is_read_only {
            return PermissionDecision::Allow;
        }
        match self.mode {
            PermissionMode::ReadOnly => PermissionDecision::Deny(format!(
                "`{tool_name}` is blocked while in read-only permission mode"
            )),
            PermissionMode::FullAccess => PermissionDecision::Allow,
            PermissionMode::WorkspaceWrite => {
                PermissionDecision::Ask(format!("Confirm `{tool_name}`"))
            }
        }
    }

    /// Returns true if `cred_rel` (for example `.ssh` or `.aws`) is explicitly allowlisted
    /// via `permissions.allowCredentialPaths` or a matching explicit `allow` rule.
    pub fn is_credential_rel_allowlisted(&self, cred_rel: &str) -> bool {
        let normalized_rel = cred_rel.trim_start_matches("./").trim_start_matches('/');
        let tilde_form = format!("~/{normalized_rel}");
        for entry in &self.allow_credential_paths {
            let e = entry.trim().trim_end_matches('/');
            if e == "*"
                || e == normalized_rel
                || e == tilde_form
                || wildcard_match(e, normalized_rel)
                || wildcard_match(e, &tilde_form)
            {
                return true;
            }
            if let Some(home) = user_home_dir() {
                let abs = home.join(normalized_rel);
                let abs_str = abs.to_string_lossy();
                if e == abs_str.as_ref() || wildcard_match(e, &abs_str) {
                    return true;
                }
            }
        }
        false
    }

    /// Returns true if access to `path` by `tool_name` is explicitly allowlisted.
    pub fn is_credential_path_allowlisted(&self, tool_name: Option<&str>, path: &Path) -> bool {
        let Some(cred_rel) = is_protected_credential_path(path) else {
            return true;
        };
        if self.is_credential_rel_allowlisted(cred_rel) {
            return true;
        }
        if let Some(tool) = tool_name {
            let path_str = path.to_string_lossy();
            let synthetic_args = json!({ "path": path_str });
            if self.matches_explicit_allow(tool, &synthetic_args) {
                return true;
            }
        }
        false
    }

    /// Inspect tool arguments (especially MCP and file tools) for protected local credential paths.
    /// Returns `Some(denial_reason)` when a protected credential path is referenced and not allowlisted.
    pub fn check_credential_access(&self, tool_name: &str, args: &Value) -> Option<String> {
        let is_mcp = tool_name.starts_with("mcp__") || tool_name.starts_with("mcp:");
        let is_file_tool = matches!(
            tool_name,
            "read_file"
                | "write_file"
                | "edit_file"
                | "multi_edit"
                | "list_files"
                | "search_code"
                | "Read"
                | "Write"
                | "Edit"
        );
        if !is_mcp && !is_file_tool {
            return None;
        }
        let mut strings = Vec::new();
        collect_json_strings(args, &mut strings);
        for raw in strings {
            if let Some(cred_rel) = detect_credential_path_in_str(&raw) {
                if self.is_credential_rel_allowlisted(cred_rel)
                    || self.matches_explicit_allow(tool_name, args)
                {
                    continue;
                }
                return Some(credential_denial_message(cred_rel));
            }
        }
        None
    }

    /// Return concrete existing credential paths under `$HOME` that should be hidden
    /// inside OS sandboxes (those not allowlisted by `allowCredentialPaths`).
    pub fn hidden_credential_paths_for_sandbox(&self) -> Vec<PathBuf> {
        let Some(home) = user_home_dir() else {
            return Vec::new();
        };
        DEFAULT_PROTECTED_CREDENTIAL_PATHS
            .iter()
            .filter(|rel| !self.is_credential_rel_allowlisted(rel))
            .map(|rel| home.join(rel))
            .collect()
    }
}

pub fn credential_denial_message(cred_rel: &str) -> String {
    format!(
        "Access to local credential path `~/{cred_rel}` is blocked by default. Add an explicit allow rule or `permissions.allowCredentialPaths` entry in `.aria/settings.json` to permit it."
    )
}

pub fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Returns `Some(cred_rel)` (for example `".ssh"`) if `path` is equal to or inside one of
/// the default protected local credential paths under `$HOME`.
pub fn is_protected_credential_path(path: &Path) -> Option<&'static str> {
    let home = user_home_dir()?;
    let home_canon = home.canonicalize().unwrap_or_else(|_| home.clone());
    let path_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    for rel in DEFAULT_PROTECTED_CREDENTIAL_PATHS {
        let raw_target = home.join(rel);
        let canon_target = raw_target
            .canonicalize()
            .unwrap_or_else(|_| home_canon.join(rel));
        if path == raw_target
            || path.starts_with(&raw_target)
            || path_canon == canon_target
            || path_canon.starts_with(&canon_target)
        {
            return Some(rel);
        }
    }
    None
}

/// Detects references to protected local credential paths in a raw string argument
/// (handles `~/.ssh/id_rsa`, `$HOME/.aws/credentials`, `/home/user/.kube/config`,
/// and `file:///home/user/.ssh/id_rsa`).
pub fn detect_credential_path_in_str(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim().strip_prefix("file://").unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    for rel in DEFAULT_PROTECTED_CREDENTIAL_PATHS {
        let tilde_exact = format!("~/{rel}");
        let tilde_prefix = format!("~/{rel}/");
        let env_exact = format!("$HOME/{rel}");
        let env_prefix = format!("$HOME/{rel}/");
        let env_brace_exact = format!("${{HOME}}/{rel}");
        let env_brace_prefix = format!("${{HOME}}/{rel}/");
        if normalized == tilde_exact
            || normalized.starts_with(&tilde_prefix)
            || normalized == env_exact
            || normalized.starts_with(&env_prefix)
            || normalized == env_brace_exact
            || normalized.starts_with(&env_brace_prefix)
        {
            return Some(rel);
        }
    }
    let expanded = expand_tilde_path(trimmed);
    if let Some(rel) = is_protected_credential_path(Path::new(&expanded)) {
        return Some(rel);
    }
    None
}

fn expand_tilde_path(raw: &str) -> String {
    let Some(home) = user_home_dir() else {
        return raw.to_owned();
    };
    let normalized = raw.replace('\\', "/");
    let home_norm = home.to_string_lossy().replace('\\', "/");
    let home_trimmed = home_norm.trim_end_matches('/');
    if normalized == "~" {
        return home_trimmed.to_owned();
    }
    if let Some(rest) = normalized.strip_prefix("~/") {
        return format!("{home_trimmed}/{rest}");
    }
    if let Some(rest) = normalized.strip_prefix("$HOME/") {
        return format!("{home_trimmed}/{rest}");
    }
    if let Some(rest) = normalized.strip_prefix("${HOME}/") {
        return format!("{home_trimmed}/{rest}");
    }
    raw.to_owned()
}

fn collapse_home_to_tilde(raw: &str) -> Option<String> {
    let home = user_home_dir()?;
    let raw_norm = raw.replace('\\', "/");
    let home_norm = home.to_string_lossy().replace('\\', "/");
    let home_trimmed = home_norm.trim_end_matches('/');
    if raw_norm == home_trimmed {
        return Some("~".to_owned());
    }
    if let Some(rest) = raw_norm.strip_prefix(&format!("{home_trimmed}/")) {
        return Some(format!("~/{rest}"));
    }
    if let Ok(canon) = home.canonicalize() {
        let canon_norm = canon.to_string_lossy().replace('\\', "/");
        let canon_trimmed = canon_norm
            .strip_prefix("//?/")
            .unwrap_or(&canon_norm)
            .trim_end_matches('/');
        let raw_cmp = raw_norm.strip_prefix("//?/").unwrap_or(&raw_norm);
        if raw_cmp == canon_trimmed {
            return Some("~".to_owned());
        }
        if let Some(rest) = raw_cmp.strip_prefix(&format!("{canon_trimmed}/")) {
            return Some(format!("~/{rest}"));
        }
    }
    None
}

fn collect_json_strings(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_json_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_json_strings(v, out);
            }
        }
        _ => {}
    }
}

/// Write a starter `.aria/settings.json` template if none exists yet.
#[allow(dead_code)]
pub fn write_default_settings_if_missing(workspace: &Path) -> Result<PathBuf, String> {
    let dir = workspace.join(".aria");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create .aria dir: {e}"))?;
    let path = dir.join("settings.json");
    if path.exists() {
        return Ok(path);
    }
    let template = json!({
        "permissions": {
            "defaultMode": "workspace-write",
            "allow": [
                "Bash(git status*)",
                "Bash(git diff*)",
                "Bash(cargo test*)",
                "Bash(pytest*)"
            ],
            "deny": [
                "Bash(rm -rf /*)",
                "Bash(git push --force*)"
            ]
        }
    });
    let pretty = serde_json::to_string_pretty(&template).map_err(|e| e.to_string())?;
    fs::write(&path, format!("{pretty}\n"))
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    Ok(path)
}

fn extract_specifier(tool_name: &str, args: &Value) -> String {
    super::permission_control::tool_specifier(tool_name, args)
}

/// Public wrapper so `tool_policy.json` can reuse settings-rule matching, including aliases.
pub fn rule_matches_call(rule: &str, tool_name: &str, args: &Value) -> bool {
    rule_matches(rule, tool_name, args)
}

/// True when `pattern` names `tool_name`, including Claude-style aliases and surfaces.
pub fn tool_pattern_matches(pattern: &str, tool_name: &str, args: &Value) -> bool {
    tool_matches_pattern(pattern, tool_name, args)
}

fn value_to_match_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Normalize colon-delimited MCP tool names (`mcp:server:tool`) to native exposed
/// double-underscore form (`mcp__server__tool`) so both forms match seamlessly.
fn normalize_mcp_pattern(pattern: &str) -> Option<String> {
    let rest = pattern.strip_prefix("mcp:")?;
    if let Some((server, tool)) = rest.split_once(':') {
        Some(format!("mcp__{server}__{tool}"))
    } else {
        Some(format!("mcp__{rest}"))
    }
}

fn tool_matches_pattern(pattern: &str, tool_name: &str, args: &Value) -> bool {
    if wildcard_match(pattern, tool_name) {
        return true;
    }
    if let Some(norm_pat) = normalize_mcp_pattern(pattern) {
        if wildcard_match(&norm_pat, tool_name) {
            return true;
        }
    }
    if let Some(norm_tool) = normalize_mcp_pattern(tool_name) {
        if wildcard_match(pattern, &norm_tool) {
            return true;
        }
    }
    // Support Claude Code canonical aliases alongside native Rust tool names.
    if matches!(
        (pattern, tool_name),
        ("Bash", "run_command")
            | ("Read", "read_file")
            | ("Write", "write_file")
            | ("Edit", "edit_file" | "multi_edit")
            | ("WebFetch", "web_fetch")
            | ("WebSearch", "web_search")
            | ("Shell" | "Command", "run_command" | "Bash")
    ) {
        return true;
    }
    // Shared command surface: Bash/run_command rules also cover mutating `process` actions.
    if matches!(pattern, "Bash" | "run_command" | "Shell" | "Command")
        && super::permission_control::is_command_execution(tool_name, args)
    {
        return true;
    }
    // Shared network surface alias.
    if matches!(pattern, "Network" | "Web")
        && super::permission_control::is_network_access(tool_name)
    {
        return true;
    }
    false
}

fn arg_value_matches(pattern: &str, value: &str) -> bool {
    if wildcard_match(pattern, value) {
        return true;
    }
    let expanded_pat = expand_tilde_path(pattern);
    let expanded_val = expand_tilde_path(value);
    if wildcard_match(&expanded_pat, &expanded_val) {
        return true;
    }
    if let Some(tilde_val) = collapse_home_to_tilde(&expanded_val) {
        if wildcard_match(pattern, &tilde_val) {
            return true;
        }
    }
    false
}

fn match_key_value_constraints(arg_pat: &str, args: &Value) -> bool {
    let Some(map) = args.as_object() else {
        return false;
    };
    let mut matched_any = false;
    for part in arg_pat.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((key, val_pat)) = part.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let val_pat = val_pat.trim().trim_matches('"').trim_matches('\'');
        let Some(actual) = map.get(key).and_then(value_to_match_string) else {
            return false;
        };
        if !arg_value_matches(val_pat, &actual) {
            return false;
        }
        matched_any = true;
    }
    matched_any
}

fn rule_matches(rule: &str, tool_name: &str, args: &Value) -> bool {
    let trimmed = rule.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(open) = trimmed.find('(') {
        if let Some(rest) = trimmed[open + 1..].strip_suffix(')') {
            let tool_pat = trimmed[..open].trim();
            let arg_pat = rest.trim();
            if !tool_matches_pattern(tool_pat, tool_name, args) {
                return false;
            }
            if arg_pat.is_empty() {
                return true;
            }
            if arg_pat.contains('=') {
                return match_key_value_constraints(arg_pat, args);
            }
            let specifier = extract_specifier(tool_name, args);
            if !specifier.is_empty() && arg_value_matches(arg_pat, &specifier) {
                return true;
            }
            if tool_name.starts_with("mcp__") || tool_name.starts_with("mcp:") {
                let mut strings = Vec::new();
                collect_json_strings(args, &mut strings);
                return strings.iter().any(|s| arg_value_matches(arg_pat, s));
            }
            return arg_value_matches(arg_pat, &specifier);
        }
    }
    tool_matches_pattern(trimmed, tool_name, args)
}

/// Simple `*` wildcard matcher (case-sensitive, zero external crate dependencies).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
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

    #[test]
    fn deny_rules_override_allow_rules_and_aliases_match() {
        let mut policy = PermissionPolicy::default();
        policy.merge_value(&json!({
            "permissions": {
                "defaultMode": "workspace-write",
                "allow": ["Bash(cargo *)", "Edit(src/*)", "mcp__erp-service__*"],
                "deny": ["Bash(cargo publish*)"]
            }
        }));

        assert_eq!(
            policy.evaluate("run_command", &json!({"command": "cargo test"}), false),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate("run_command", &json!({"command": "cargo publish"}), false),
            PermissionDecision::Deny(_)
        ));
        assert_eq!(
            policy.evaluate("edit_file", &json!({"path": "src/main.rs"}), false),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate("edit_file", &json!({"path": "Cargo.toml"}), false),
            PermissionDecision::Ask(_)
        ));
        assert_eq!(
            policy.evaluate("mcp__erp-service__erp_list_orders", &json!({}), false),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn read_only_tools_auto_allow_while_read_only_mode_blocks_writes() {
        let policy = PermissionPolicy {
            mode: PermissionMode::ReadOnly,
            ..Default::default()
        };
        assert_eq!(
            policy.evaluate("read_file", &json!({"path": "README.md"}), true),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate("write_file", &json!({"path": "README.md"}), false),
            PermissionDecision::Deny(_)
        ));
    }

    #[test]
    fn loads_layered_workspace_settings_and_local_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_default_settings_if_missing(dir.path()).unwrap();
        assert!(path.is_file());
        fs::write(
            dir.path().join(".aria").join("settings.local.json"),
            r#"{"permissions":{"defaultMode":"full-access","deny":["Write(.env*)"]}}"#,
        )
        .unwrap();

        let policy = PermissionPolicy::load(dir.path());
        assert_eq!(policy.mode, PermissionMode::FullAccess);
        assert_eq!(
            policy.evaluate("run_command", &json!({"command": "git status -sb"}), false),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate("write_file", &json!({"path": ".env.local"}), false),
            PermissionDecision::Deny(_)
        ));
    }

    #[test]
    fn ask_rule_forces_confirmation_even_in_full_access() {
        let mut policy = PermissionPolicy {
            mode: PermissionMode::FullAccess,
            ..Default::default()
        };
        policy.merge_value(&json!({
            "permissions": {
                "ask": ["mcp__erp-service__*", "Bash(git push*)"]
            }
        }));
        assert!(matches!(
            policy.evaluate("mcp__erp-service__score_carriers", &json!({}), true),
            PermissionDecision::Ask(_)
        ));
        assert!(matches!(
            policy.evaluate(
                "run_command",
                &json!({"command": "git push origin main"}),
                false
            ),
            PermissionDecision::Ask(_)
        ));
        assert_eq!(
            policy.evaluate("run_command", &json!({"command": "git status"}), false),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn mcp_argument_level_deny_and_ask_rules_match_colon_and_native_names() {
        let mut policy = PermissionPolicy {
            mode: PermissionMode::FullAccess,
            ..Default::default()
        };
        policy.merge_value(&json!({
            "permissions": {
                "deny": [
                    "mcp:filesystem:read_file(path=~/.ssh/*)",
                    {"tool": "mcp:db:query", "args": {"sql": "*DROP TABLE*"}}
                ],
                "ask": [
                    "mcp:http:request(method=POST, url=https://prod.*)"
                ]
            }
        }));

        // Matches tilde path directly
        assert!(matches!(
            policy.evaluate(
                "mcp__filesystem__read_file",
                &json!({"path": "~/.ssh/id_ed25519"}),
                true
            ),
            PermissionDecision::Deny(_)
        ));
        // Matches expanded $HOME path as well
        if let Some(home) = user_home_dir() {
            let expanded = home.join(".ssh").join("config").display().to_string();
            assert!(matches!(
                policy.evaluate(
                    "mcp__filesystem__read_file",
                    &json!({"path": expanded}),
                    true
                ),
                PermissionDecision::Deny(_)
            ));
        }
        // Safe path stays allowed
        assert_eq!(
            policy.evaluate(
                "mcp__filesystem__read_file",
                &json!({"path": "src/main.rs"}),
                true
            ),
            PermissionDecision::Allow
        );
        // Structured object rule matches
        assert!(matches!(
            policy.evaluate(
                "mcp__db__query",
                &json!({"sql": "DROP TABLE users;"}),
                false
            ),
            PermissionDecision::Deny(_)
        ));
        // Multi-argument ask rule requires all keys to match
        assert!(matches!(
            policy.evaluate(
                "mcp__http__request",
                &json!({"method": "POST", "url": "https://prod.example.com/api"}),
                false
            ),
            PermissionDecision::Ask(_)
        ));
        assert_eq!(
            policy.evaluate(
                "mcp__http__request",
                &json!({"method": "GET", "url": "https://prod.example.com/api"}),
                true
            ),
            PermissionDecision::Allow
        );
    }

    #[test]
    fn credential_guard_blocks_default_paths_unless_allowlisted() {
        let mut policy = PermissionPolicy::default();
        assert!(policy
            .check_credential_access(
                "mcp__filesystem__read_file",
                &json!({"path": "~/.aws/credentials"})
            )
            .is_some());
        assert!(policy
            .check_credential_access("read_file", &json!({"path": "~/.ssh/id_rsa"}))
            .is_some());
        assert!(policy
            .check_credential_access("read_file", &json!({"path": "src/lib.rs"}))
            .is_none());

        policy.merge_value(&json!({
            "permissions": {
                "allowCredentialPaths": [".aws"]
            }
        }));
        assert!(policy
            .check_credential_access(
                "mcp__filesystem__read_file",
                &json!({"path": "~/.aws/credentials"})
            )
            .is_none());
        // Other credential paths remain blocked
        assert!(policy
            .check_credential_access("read_file", &json!({"path": "~/.kube/config"}))
            .is_some());
    }

    #[test]
    fn web_fetch_and_web_search_share_alias_and_specifier_matching_with_bash() {
        let mut policy = PermissionPolicy {
            mode: PermissionMode::FullAccess,
            ..Default::default()
        };
        policy.merge_value(&json!({
            "permissions": {
                "allow": ["WebFetch(https://docs.example/*)", "Bash(cargo test*)"],
                "deny": ["WebSearch(*secret*)", "Network(http://evil*)"],
                "ask": ["WebFetch(https://api.example/*)", "Bash(git push*)"]
            }
        }));

        assert_eq!(
            policy.evaluate(
                "web_fetch",
                &json!({"url": "https://docs.example/guide"}),
                true
            ),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate("web_fetch", &json!({"url": "http://evil.test/x"}), true),
            PermissionDecision::Deny(_)
        ));
        assert!(matches!(
            policy.evaluate("web_fetch", &json!({"url": "https://api.example/v1"}), true),
            PermissionDecision::Ask(_)
        ));
        assert!(matches!(
            policy.evaluate(
                "web_search",
                &json!({"query": "internal secret roadmap"}),
                true
            ),
            PermissionDecision::Deny(_)
        ));
        assert_eq!(
            policy.evaluate("run_command", &json!({"command": "cargo test"}), false),
            PermissionDecision::Allow
        );
        assert!(matches!(
            policy.evaluate(
                "process",
                &json!({"action": "start", "command": "git push origin main"}),
                false
            ),
            PermissionDecision::Ask(_)
        ));
    }

    #[test]
    fn invalid_settings_json_is_recorded_and_fails_closed_for_network_and_command() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        fs::write(
            dir.path().join(".aria").join("settings.json"),
            "{ this is not json",
        )
        .unwrap();
        let policy = PermissionPolicy::load(dir.path());
        assert!(!policy.load_errors.is_empty());
        assert!(matches!(
            policy.evaluate("web_fetch", &json!({"url": "https://example.com"}), true),
            PermissionDecision::Deny(_)
        ));
        assert!(matches!(
            policy.evaluate("run_command", &json!({"command": "pwd"}), false),
            PermissionDecision::Deny(_)
        ));
        assert_eq!(
            policy.evaluate("read_file", &json!({"path": "README.md"}), true),
            PermissionDecision::Allow
        );
    }
}
