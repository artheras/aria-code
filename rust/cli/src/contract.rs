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
}
