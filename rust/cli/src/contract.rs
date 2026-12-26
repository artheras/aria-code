//! Change contract path/capability/risk enforcement for `aria-native contract-check`.

use crate::risk::{assess_tool, expand_user, resolve_loose, tool_paths, LEVEL_NAMES};
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn contract_glob(pattern: &str) -> Result<Regex, String> {
    let mut pat = pattern.trim();
    while let Some(rest) = pat.strip_prefix("./") {
        pat = rest;
    }
    let owned: String;
    let pat = if pat.is_empty() || pat == "." {
        "**"
    } else if pat.ends_with('/') {
        owned = format!("{pat}**");
        &owned
    } else {
        pat
    };
    let mut out = String::from("^");
    let bytes = pat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if pat[i..].starts_with("**/") {
            out.push_str("(?:.*/)?");
            i += 3;
        } else if pat[i..].starts_with("**") {
            out.push_str(".*");
            i += 2;
        } else if bytes[i] == b'*' {
            out.push_str("[^/]*");
            i += 1;
        } else if bytes[i] == b'?' {
            out.push_str("[^/]");
            i += 1;
        } else {
            let ch = pat[i..].chars().next().unwrap();
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            out.push_str(&regex::escape(s));
            i += ch.len_utf8();
        }
    }
    out.push_str("(?:/.*)?$");
    Regex::new(&out).map_err(|e| format!("Invalid contract glob {pattern}: {e}"))
}

fn relative_to_root(root: &str, path: &str) -> Option<String> {
    let expanded = expand_user(path);
    let candidate = if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        Path::new(root).join(&expanded)
    };
    let res_root = resolve_loose(root);
    let res_cand = resolve_loose(&candidate.to_string_lossy());
    let rel = res_cand.strip_prefix(&res_root).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str.is_empty() {
        Some(".".to_string())
    } else {
        Some(rel_str)
    }
}

fn check_path(
    root: &str,
    allow: &[String],
    restrict: &[String],
    path: &str,
) -> Result<Option<(&'static str, String)>, String> {
    let Some(relative) = relative_to_root(root, path) else {
        return Ok(Some((
            "outside-workspace",
            format!("{path} is outside the workspace"),
        )));
    };
    for pat in restrict {
        let re = contract_glob(pat)?;
        if re.is_match(&relative) {
            return Ok(Some((
                "restrict",
                format!("{relative} is restricted ({pat})"),
            )));
        }
    }
    if !allow.is_empty() {
        for pat in allow {
            let re = contract_glob(pat)?;
            if re.is_match(&relative) {
                return Ok(None);
            }
        }
        return Ok(Some((
            "allow",
            format!(
                "{relative} is outside the allowed paths ({})",
                allow.join(", ")
            ),
        )));
    }
    Ok(None)
}

fn str_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn is_mutating_cap(cap: &str) -> bool {
    matches!(
        cap,
        "filesystem.write" | "filesystem.delete" | "git.stage" | "git.commit" | "git.history"
    )
}

fn render_contract(req: &Value) -> Value {
    let policy_file = req
        .get("policy_file")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("ARIA_CONTRACT.yaml");
    let load_error = req.get("load_error").and_then(|v| v.as_str()).unwrap_or("");
    let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");
    let allow = str_list(req.get("allow"));
    let restrict = str_list(req.get("restrict"));
    let forbid = str_list(req.get("forbid"));
    let success = str_list(req.get("success"));
    let max_level = req.get("max_level").and_then(|v| v.as_u64()).unwrap_or(4) as usize;

    let mut lines = vec!["CHANGE CONTRACT".to_string()];
    if !load_error.is_empty() {
        lines.push(String::new());
        lines.push(format!("⚠ {policy_file} could not be read: {load_error}"));
        lines.push(
            "  Nothing may be changed until it is fixed; reading and verifying still work."
                .to_string(),
        );
    }
    if !goal.is_empty() {
        lines.push(String::new());
        lines.push("Goal".to_string());
        lines.push(format!("  {goal}"));
    }
    lines.push(String::new());
    lines.push("Allowed".to_string());
    if allow.is_empty() {
        lines.push("  ✓ modify files in the workspace".to_string());
    } else {
        for p in &allow {
            lines.push(format!("  ✓ modify {p}"));
        }
    }
    let mut restricted = Vec::new();
    for p in &restrict {
        restricted.push(format!("  × modify {p}"));
    }
    for name in &forbid {
        restricted.push(format!("  × {name}"));
    }
    if max_level < 4 {
        let level_name = LEVEL_NAMES[max_level.min(4)];
        restricted.push(format!(
            "  × actions above L{max_level} ({level_name} risk)"
        ));
    }
    if !restricted.is_empty() {
        lines.push(String::new());
        lines.push("Restricted".to_string());
        lines.extend(restricted);
    }
    if !success.is_empty() {
        lines.push(String::new());
        lines.push("Success criteria".to_string());
        for item in &success {
            lines.push(format!("  ✓ {item}"));
        }
    }
    let rendered = lines.join("\n");
    let prompt_block = format!(
        "[Change contract]\n\
         This task runs under the contract below. The runtime refuses any tool call \
         that breaks it, so plan inside it; if the task cannot be done within it, \
         stop and say which rule is in the way.\n\n{rendered}"
    );
    json!({
        "render": rendered,
        "prompt_block": prompt_block,
    })
}

pub fn handle_contract_check_cli(raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid contract-check JSON: {e}"))?;
    if req.get("op").and_then(|v| v.as_str()) == Some("render") {
        return serde_json::to_string(&render_contract(&req)).map_err(|e| e.to_string());
    }
    let root = req.get("root").and_then(|v| v.as_str()).unwrap_or("");
    let allow = str_list(req.get("allow"));
    let restrict = str_list(req.get("restrict"));
    let forbid = str_list(req.get("forbid"));
    let max_level = req.get("max_level").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
    let tool = req.get("tool").and_then(|v| v.as_str()).unwrap_or("");
    let empty = serde_json::Map::new();
    let params = req
        .get("params")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty);

    let assessment = assess_tool(tool, Some(params), root);
    let caps = str_list(assessment.get("capabilities"));

    let used: Vec<String> = forbid
        .iter()
        .filter(|name| caps.contains(name))
        .cloned()
        .collect();
    if !used.is_empty() {
        let out = json!({
            "allowed": false,
            "reason": format!("uses {}", used.join(", ")),
            "rule": "forbid",
            "assessment": assessment,
        });
        return serde_json::to_string(&out).map_err(|e| e.to_string());
    }

    let level = assessment
        .get("level")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    if level > max_level {
        let summary = assessment
            .get("summary")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(tool);
        let level_name = assessment
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(LEVEL_NAMES[level.min(4)]);
        let max_name = LEVEL_NAMES[max_level.min(4)];
        let out = json!({
            "allowed": false,
            "reason": format!("{summary} is L{level} ({level_name}); this task allows up to L{max_level} ({max_name})"),
            "rule": "max_level",
            "assessment": assessment,
        });
        return serde_json::to_string(&out).map_err(|e| e.to_string());
    }

    if caps.iter().any(|c| is_mutating_cap(c)) {
        let paths = if tool != "run_command" {
            tool_paths(params)
        } else {
            str_list(assessment.get("files"))
        };
        for p in paths {
            if let Some((rule, reason)) = check_path(root, &allow, &restrict, &p)? {
                let out = json!({
                    "allowed": false,
                    "reason": reason,
                    "rule": rule,
                    "assessment": assessment,
                });
                return serde_json::to_string(&out).map_err(|e| e.to_string());
            }
        }
    }

    let out = json!({
        "allowed": true,
        "reason": "",
        "rule": "",
        "assessment": assessment,
    });
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

/// Parsed native change contract loaded from `.aria/policy.yaml` (P0-2).
#[derive(Debug, Clone, Default)]
pub struct ChangeContract {
    pub policy_file: String,
    pub load_error: Option<String>,
    pub goal: String,
    pub allow: Vec<String>,
    pub restrict: Vec<String>,
    pub forbid: Vec<String>,
    pub max_level: usize,
    pub max_files: Option<usize>,
    pub max_changed_lines: Option<usize>,
    pub success: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractRefusal {
    pub rule: String,
    pub reason: String,
    pub parked: bool,
}

/// Stateful per-turn contract enforcer tracking diff budget (`max_files` / `max_changed_lines`).
#[derive(Debug, Clone)]
pub struct ContractRuntime {
    pub contract: Option<ChangeContract>,
    touched_files: std::collections::HashSet<String>,
    changed_lines: usize,
}

impl ContractRuntime {
    pub fn load_workspace(workspace: &Path) -> Self {
        Self {
            contract: load_workspace_contract(workspace),
            touched_files: std::collections::HashSet::new(),
            changed_lines: 0,
        }
    }

    pub fn prompt_block(&self) -> Option<String> {
        let c = self.contract.as_ref()?;
        let req = json!({
            "op": "render",
            "policy_file": c.policy_file,
            "load_error": c.load_error.as_deref().unwrap_or(""),
            "goal": c.goal,
            "allow": c.allow,
            "restrict": c.restrict,
            "forbid": c.forbid,
            "max_level": c.max_level,
            "success": c.success,
        });
        let rendered = render_contract(&req);
        let mut block = rendered["prompt_block"].as_str()?.to_owned();
        if c.max_files.is_some() || c.max_changed_lines.is_some() {
            block.push_str("\nDiff budget:");
            if let Some(mf) = c.max_files {
                block.push_str(&format!(" max_files={mf}"));
            }
            if let Some(ml) = c.max_changed_lines {
                block.push_str(&format!(" max_changed_lines={ml}"));
            }
        }
        Some(block)
    }

    /// Check a native tool call against the workspace contract before execution.
    pub fn check_tool_call(
        &self,
        workspace: &Path,
        tool: &str,
        args: &Value,
        read_only: bool,
        estimated_changed_lines: usize,
    ) -> Option<ContractRefusal> {
        let c = self.contract.as_ref()?;
        if let Some(ref err) = c.load_error {
            if read_only {
                return None;
            }
            return Some(ContractRefusal {
                rule: "policy-load-error".to_owned(),
                reason: format!(
                    "Fail-closed: {} could not be read ({err}); writes and mutating commands are denied until fixed",
                    c.policy_file
                ),
                parked: false,
            });
        }

        let empty = serde_json::Map::new();
        let params = args.as_object().unwrap_or(&empty);
        let root_str = workspace.to_string_lossy();
        let assessment = assess_tool(tool, Some(params), &root_str);
        let caps = str_list(assessment.get("capabilities"));

        let used: Vec<String> = c
            .forbid
            .iter()
            .filter(|name| caps.contains(name))
            .cloned()
            .collect();
        if !used.is_empty() {
            return Some(ContractRefusal {
                rule: "forbid".to_owned(),
                reason: format!("Contract forbids capability: {}", used.join(", ")),
                parked: false,
            });
        }

        let level = assessment
            .get("level")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        if level > c.max_level {
            let level_name = assessment
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(LEVEL_NAMES[level.min(4)]);
            let max_name = LEVEL_NAMES[c.max_level.min(4)];
            return Some(ContractRefusal {
                rule: "max_level".to_owned(),
                reason: format!(
                    "{tool} is L{level} ({level_name}); contract allows up to L{} ({max_name})",
                    c.max_level
                ),
                parked: false,
            });
        }

        let is_file_write = matches!(
            tool,
            "write_file" | "edit_file" | "multi_edit" | "restore_checkpoint"
        ) || caps.iter().any(|cap| is_mutating_cap(cap));

        if is_file_write && !read_only {
            let paths = if tool != "run_command" {
                let mut p = tool_paths(params);
                if p.is_empty() {
                    if let Some(one) = params.get("path").and_then(Value::as_str) {
                        p.push(one.to_owned());
                    }
                }
                p
            } else {
                str_list(assessment.get("files"))
            };
            for p in &paths {
                match check_path(&root_str, &c.allow, &c.restrict, p) {
                    Ok(Some((rule, reason))) => {
                        return Some(ContractRefusal {
                            rule: rule.to_owned(),
                            reason,
                            parked: false,
                        });
                    }
                    Err(err) => {
                        return Some(ContractRefusal {
                            rule: "policy-glob-error".to_owned(),
                            reason: err,
                            parked: false,
                        });
                    }
                    Ok(None) => {}
                }
            }

            if let Some(max_files) = c.max_files {
                let mut projected = self.touched_files.len();
                for p in &paths {
                    if let Some(rel) = relative_to_root(&root_str, p) {
                        if !self.touched_files.contains(&rel) {
                            projected += 1;
                        }
                    }
                }
                if projected > max_files {
                    return Some(ContractRefusal {
                        rule: "max_files".to_owned(),
                        reason: format!(
                            "Diff budget exceeded: touching {projected} file(s) exceeds contract.max_files={max_files} (parked as follow-up)"
                        ),
                        parked: true,
                    });
                }
            }

            if let Some(max_lines) = c.max_changed_lines {
                let projected = self.changed_lines.saturating_add(estimated_changed_lines);
                if projected > max_lines {
                    return Some(ContractRefusal {
                        rule: "max_changed_lines".to_owned(),
                        reason: format!(
                            "Diff budget exceeded: {projected} changed line(s) exceeds contract.max_changed_lines={max_lines} (parked as follow-up)"
                        ),
                        parked: true,
                    });
                }
            }
        }

        None
    }

    pub fn record_file_change(&mut self, workspace: &Path, path: &str, changed_lines: usize) {
        let root_str = workspace.to_string_lossy();
        if let Some(rel) = relative_to_root(&root_str, path) {
            self.touched_files.insert(rel);
        } else {
            self.touched_files.insert(path.to_owned());
        }
        self.changed_lines = self.changed_lines.saturating_add(changed_lines);
    }
}

/// Load `.aria/policy.yaml` if present. Returns `None` if the file does not exist.
/// Returns `Some(ChangeContract { load_error: Some(...), .. })` on any parse/read error (fail-closed).
pub fn load_workspace_contract(workspace: &Path) -> Option<ChangeContract> {
    let path = workspace.join(".aria").join("policy.yaml");
    if !path.exists() {
        return None;
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            return Some(ChangeContract {
                policy_file: ".aria/policy.yaml".to_owned(),
                load_error: Some(format!("unreadable file: {e}")),
                max_level: 0,
                ..ChangeContract::default()
            });
        }
    };
    match parse_policy_yaml(&raw) {
        Ok(contract) => Some(contract),
        Err(err) => Some(ChangeContract {
            policy_file: ".aria/policy.yaml".to_owned(),
            load_error: Some(err),
            max_level: 0,
            ..ChangeContract::default()
        }),
    }
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                return line[..i].trim_end();
            }
            _ => {}
        }
    }
    line.trim_end()
}

fn unquote_yaml_scalar(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_owned()
    } else {
        t.to_owned()
    }
}

fn parse_inline_yaml_list(raw: &str) -> Result<Vec<String>, String> {
    let t = raw.trim();
    if !t.starts_with('[') || !t.ends_with(']') {
        return Err(format!("malformed inline list: {raw}"));
    }
    let inner = t[1..t.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    for ch in inner.chars() {
        match ch {
            '\'' if !in_double => {
                in_single = !in_single;
                cur.push(ch);
            }
            '"' if !in_single => {
                in_double = !in_double;
                cur.push(ch);
            }
            ',' if !in_single && !in_double => {
                let item = unquote_yaml_scalar(&cur);
                if !item.is_empty() {
                    items.push(item);
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if in_single || in_double {
        return Err(format!("unclosed quote in list: {raw}"));
    }
    let last = unquote_yaml_scalar(&cur);
    if !last.is_empty() {
        items.push(last);
    }
    Ok(items)
}

/// Strict parser for `.aria/policy.yaml` supporting `contract:` block or top-level contract keys.
/// Fails closed on syntax errors, tabs, unclosed lists, or invalid `max_level` / integer budgets.
pub fn parse_policy_yaml(raw: &str) -> Result<ChangeContract, String> {
    let mut contract = ChangeContract {
        policy_file: ".aria/policy.yaml".to_owned(),
        max_level: 4,
        ..ChangeContract::default()
    };
    let mut section: Option<String> = None;
    let mut active_list_key: Option<String> = None;
    let mut list_indent: usize = 0;

    for (line_idx, raw_line) in raw.lines().enumerate() {
        let line_no = line_idx + 1;
        if raw_line.starts_with('\t') {
            return Err(format!(
                "line {line_no}: tabs are not allowed in YAML indentation"
            ));
        }
        let cleaned = strip_yaml_comment(raw_line);
        if cleaned.trim().is_empty() {
            continue;
        }
        let indent = cleaned.chars().take_while(|c| *c == ' ').count();
        let trimmed = cleaned.trim();

        if let Some(item_rest) = trimmed.strip_prefix("- ") {
            let Some(ref key) = active_list_key else {
                return Err(format!(
                    "line {line_no}: unexpected list item outside a list key"
                ));
            };
            if indent < list_indent {
                return Err(format!("line {line_no}: invalid indentation for list item"));
            }
            let val = unquote_yaml_scalar(item_rest);
            match key.as_str() {
                "allow" => contract.allow.push(val),
                "restrict" => contract.restrict.push(val),
                "forbid" => contract.forbid.push(val),
                "success" => contract.success.push(val),
                _ => {}
            }
            continue;
        }

        let Some((k_raw, v_raw)) = trimmed.split_once(':') else {
            return Err(format!(
                "line {line_no}: expected `key: value`, got `{trimmed}`"
            ));
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        if key.is_empty() {
            return Err(format!("line {line_no}: empty YAML key"));
        }

        if indent == 0 && val.is_empty() {
            section = Some(key.to_owned());
            active_list_key = None;
            continue;
        }
        if indent == 0 {
            section = None;
        }
        active_list_key = None;

        // Only interpret keys at top-level or under `contract:`.
        if let Some(ref sec) = section {
            if sec != "contract" {
                continue;
            }
        }

        match key {
            "allow" | "restrict" | "forbid" | "success" => {
                if val.is_empty() {
                    active_list_key = Some(key.to_owned());
                    list_indent = indent;
                } else if val.starts_with('[') {
                    let items =
                        parse_inline_yaml_list(val).map_err(|e| format!("line {line_no}: {e}"))?;
                    match key {
                        "allow" => contract.allow = items,
                        "restrict" => contract.restrict = items,
                        "forbid" => contract.forbid = items,
                        "success" => contract.success = items,
                        _ => {}
                    }
                } else {
                    return Err(format!(
                        "line {line_no}: `{key}` must be a YAML list (inline `[...]` or indented `- item`)"
                    ));
                }
            }
            "goal" => {
                contract.goal = unquote_yaml_scalar(val);
            }
            "max_level" => {
                let parsed: usize = val.parse().map_err(|_| {
                    format!("line {line_no}: invalid max_level `{val}` (expected 0..4)")
                })?;
                if parsed > 4 {
                    return Err(format!(
                        "line {line_no}: max_level {parsed} is outside valid range 0..4"
                    ));
                }
                contract.max_level = parsed;
            }
            "max_files" => {
                let parsed: usize = val.parse().map_err(|_| {
                    format!("line {line_no}: invalid max_files `{val}` (expected positive integer)")
                })?;
                contract.max_files = Some(parsed);
            }
            "max_changed_lines" => {
                let parsed: usize = val.parse().map_err(|_| {
                    format!(
                        "line {line_no}: invalid max_changed_lines `{val}` (expected positive integer)"
                    )
                })?;
                contract.max_changed_lines = Some(parsed);
            }
            _ => {
                // Unknown key inside contract block fails closed so typos are caught.
                if section.as_deref() == Some("contract") {
                    return Err(format!("line {line_no}: unknown contract key `{key}`"));
                }
            }
        }
    }

    // Validate glob patterns up front so malformed globs also fail closed.
    for pat in contract.allow.iter().chain(contract.restrict.iter()) {
        contract_glob(pat)?;
    }

    Ok(contract)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_contract_check_allow_and_restrict() {
        let tmp = std::env::temp_dir().join(format!("aria_contract_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let req = json!({
            "root": tmp.to_string_lossy(),
            "allow": ["src/**"],
            "restrict": ["src/secret/**"],
            "forbid": [],
            "max_level": 4,
            "tool": "write_file",
            "params": {"path": "docs/readme.md"},
        });
        let out: Value =
            serde_json::from_str(&handle_contract_check_cli(&req.to_string()).unwrap()).unwrap();
        assert_eq!(out["allowed"], false);
        assert_eq!(out["rule"], "allow");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_render_contract_and_prompt_block() {
        let req = json!({
            "op": "render",
            "goal": "Fix auth",
            "allow": ["src/**"],
            "restrict": ["src/secret/**"],
            "forbid": ["git push"],
            "max_level": 2,
            "success": ["pytest passes"],
        });
        let out: Value =
            serde_json::from_str(&handle_contract_check_cli(&req.to_string()).unwrap()).unwrap();
        let rendered = out["render"].as_str().unwrap();
        assert!(rendered.starts_with("CHANGE CONTRACT\n\nGoal\n  Fix auth"));
        assert!(rendered.contains("  ✓ modify src/**"));
        assert!(rendered.contains("  × actions above L2 (medium risk)"));
        assert!(rendered.contains("Success criteria\n  ✓ pytest passes"));
        assert!(out["prompt_block"]
            .as_str()
            .unwrap()
            .starts_with("[Change contract]\n"));
    }

    #[test]
    fn native_contract_enforces_allow_restrict_forbid_fail_closed_and_budget() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria/policy.yaml"),
            r#"
contract:
  allow: [src/**, tests/**]
  restrict: [src/secrets.rs]
  forbid: [git.push]
  max_level: 3
  max_files: 1
  max_changed_lines: 5
"#,
        )
        .unwrap();

        let mut rt = ContractRuntime::load_workspace(dir.path());
        // Path outside allow refused.
        let r1 = rt
            .check_tool_call(
                dir.path(),
                "write_file",
                &json!({"path": "docs/notes.md", "content": "hi"}),
                false,
                1,
            )
            .unwrap();
        assert_eq!(r1.rule, "allow");

        // Restrict wins inside allow.
        let r2 = rt
            .check_tool_call(
                dir.path(),
                "write_file",
                &json!({"path": "src/secrets.rs", "content": "hi"}),
                false,
                1,
            )
            .unwrap();
        assert_eq!(r2.rule, "restrict");

        // Forbidden capability refused.
        let r3 = rt
            .check_tool_call(
                dir.path(),
                "run_command",
                &json!({"command": "git push origin main"}),
                false,
                0,
            )
            .unwrap();
        assert_eq!(r3.rule, "forbid");

        // Allowed write within budget succeeds.
        assert!(rt
            .check_tool_call(
                dir.path(),
                "write_file",
                &json!({"path": "src/lib.rs", "content": "fn a() {}"}),
                false,
                3,
            )
            .is_none());
        rt.record_file_change(dir.path(), "src/lib.rs", 3);

        // Exceeding max_files is refused and marked parked.
        let r4 = rt
            .check_tool_call(
                dir.path(),
                "write_file",
                &json!({"path": "src/other.rs", "content": "fn b() {}"}),
                false,
                1,
            )
            .unwrap();
        assert_eq!(r4.rule, "max_files");
        assert!(r4.parked);

        // Exceeding max_changed_lines on the same file is refused and marked parked.
        let r5 = rt
            .check_tool_call(
                dir.path(),
                "edit_file",
                &json!({"path": "src/lib.rs", "old_string": "a", "new_string": "b"}),
                false,
                4,
            )
            .unwrap();
        assert_eq!(r5.rule, "max_changed_lines");
        assert!(r5.parked);

        // Malformed YAML fails closed for writes, allows reads.
        std::fs::write(
            dir.path().join(".aria/policy.yaml"),
            "contract:
  max_level: 99
",
        )
        .unwrap();
        let bad = ContractRuntime::load_workspace(dir.path());
        assert!(bad
            .check_tool_call(
                dir.path(),
                "read_file",
                &json!({"path": "src/lib.rs"}),
                true,
                0,
            )
            .is_none());
        let r6 = bad
            .check_tool_call(
                dir.path(),
                "write_file",
                &json!({"path": "src/lib.rs", "content": "x"}),
                false,
                1,
            )
            .unwrap();
        assert_eq!(r6.rule, "policy-load-error");
    }
}
