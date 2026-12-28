//! Per-action approval policy, session grants, and prompt formatting (P0-1, P1-3).
//!
//! Keeps human approval as the interactive default (`ask`), supports scoped session grants
//! keyed by `(tool, exact_specifier)`, and provides a stable headless/CI policy model
//! (`ask | deny | allow-listed`, defaulting to `deny` when no TTY is attached).

use crate::engine::change_preview;
use crate::risk::assess_tool;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicyMode {
    Ask,
    Deny,
    AllowListed,
    AllowAll,
}

impl ApprovalPolicyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Deny => "deny",
            Self::AllowListed => "allow-listed",
            Self::AllowAll => "allow-all",
        }
    }

    pub fn parse_cli(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask" => Ok(Self::Ask),
            "deny" => Ok(Self::Deny),
            "allow-listed" | "allow_listed" => Ok(Self::AllowListed),
            other => Err(format!(
                "Invalid --approval value `{other}`: expected one of ask, deny, allow-listed"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPolicySource {
    Flag,
    Env,
    Config,
    Default,
}

impl ApprovalPolicySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Env => "env",
            Self::Config => "config",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveApprovalPolicy {
    pub mode: ApprovalPolicyMode,
    pub source: ApprovalPolicySource,
    pub tty: bool,
    pub allow_tools: Vec<String>,
}

impl EffectiveApprovalPolicy {
    pub fn to_json(&self) -> Value {
        json!({
            "mode": self.mode.as_str(),
            "source": self.source.as_str(),
            "tty": self.tty,
            "allow_tools": self.allow_tools,
        })
    }

    pub fn to_jsonl_event(&self) -> Value {
        json!({
            "protocol": 1,
            "type": "policy.effective",
            "approval_policy": self.mode.as_str(),
            "source": self.source.as_str(),
            "tty": self.tty,
            "allow_tools": self.allow_tools,
        })
    }
}

/// Resolve the effective approval policy with deterministic precedence:
/// flag > env > workspace `.aria/settings.json` > default (`ask` on TTY, `deny` headless).
pub fn resolve_effective_approval_policy(
    flag: Option<&str>,
    dangerously_skip_permissions: bool,
    allow_tools: &[String],
    tty: bool,
    workspace: &Path,
) -> Result<EffectiveApprovalPolicy, String> {
    let allow_tools_vec = allow_tools.to_vec();
    if let Some(raw) = flag {
        let mode = ApprovalPolicyMode::parse_cli(raw)?;
        return Ok(EffectiveApprovalPolicy {
            mode,
            source: ApprovalPolicySource::Flag,
            tty,
            allow_tools: allow_tools_vec,
        });
    }
    if dangerously_skip_permissions {
        return Ok(EffectiveApprovalPolicy {
            mode: ApprovalPolicyMode::AllowAll,
            source: ApprovalPolicySource::Flag,
            tty,
            allow_tools: allow_tools_vec,
        });
    }
    if let Ok(env_val) = std::env::var("ARIA_APPROVAL") {
        let trimmed = env_val.trim();
        if !trimmed.is_empty() {
            let mode = ApprovalPolicyMode::parse_cli(trimmed)?;
            return Ok(EffectiveApprovalPolicy {
                mode,
                source: ApprovalPolicySource::Env,
                tty,
                allow_tools: allow_tools_vec,
            });
        }
    }
    if std::env::var("ARIA_ALLOW_WRITE")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    {
        return Ok(EffectiveApprovalPolicy {
            mode: ApprovalPolicyMode::AllowAll,
            source: ApprovalPolicySource::Env,
            tty,
            allow_tools: allow_tools_vec,
        });
    }
    if let Some(cfg_mode) = read_config_approval_mode(workspace) {
        return Ok(EffectiveApprovalPolicy {
            mode: cfg_mode,
            source: ApprovalPolicySource::Config,
            tty,
            allow_tools: allow_tools_vec,
        });
    }
    let default_mode = if tty {
        ApprovalPolicyMode::Ask
    } else if !allow_tools_vec.is_empty() {
        ApprovalPolicyMode::AllowListed
    } else {
        ApprovalPolicyMode::Deny
    };
    Ok(EffectiveApprovalPolicy {
        mode: default_mode,
        source: ApprovalPolicySource::Default,
        tty,
        allow_tools: allow_tools_vec,
    })
}

fn read_config_approval_mode(workspace: &Path) -> Option<ApprovalPolicyMode> {
    let path = workspace.join(".aria").join("settings.json");
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let s = val
        .get("approval")
        .or_else(|| val.get("approvalMode"))
        .and_then(Value::as_str)?;
    ApprovalPolicyMode::parse_cli(s).ok()
}

/// Scoped in-memory session grant keyed by tool name + exact specifier (command or path).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionGrantKey {
    #[allow(dead_code)]
    pub tool: String,
    pub specifier: String,
}

#[derive(Debug, Default, Clone)]
pub struct SessionGrants {
    inner: Arc<Mutex<HashSet<SessionGrantKey>>>,
}

impl SessionGrants {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, tool: &str, specifier: &str) -> bool {
        self.inner
            .lock()
            .map(|g| {
                g.contains(&SessionGrantKey {
                    tool: tool.to_owned(),
                    specifier: specifier.to_owned(),
                })
            })
            .unwrap_or(false)
    }

    pub fn insert(&self, tool: &str, specifier: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.insert(SessionGrantKey {
                tool: tool.to_owned(),
                specifier: specifier.to_owned(),
            });
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalOutcome {
    AllowOnce,
    AllowSession,
    Deny,
}

#[derive(Debug, Clone)]
pub struct ApprovalPromptRequest {
    pub title: String,
    #[allow(dead_code)]
    pub tool: String,
    pub target: String,
    pub context: String,
    pub risk: Value,
    pub allow_session_scope: bool,
}

pub type ApprovalPromptFn = Arc<dyn Fn(ApprovalPromptRequest) -> ApprovalOutcome + Send + Sync>;

#[derive(Clone)]
pub struct ApprovalContext {
    pub policy: EffectiveApprovalPolicy,
    pub session_grants: SessionGrants,
    pub prompt: Option<ApprovalPromptFn>,
}

thread_local! {
    static CURRENT_APPROVAL: RefCell<Option<ApprovalContext>> = const { RefCell::new(None) };
}

struct ApprovalScopeReset(Option<ApprovalContext>);

impl Drop for ApprovalScopeReset {
    fn drop(&mut self) {
        CURRENT_APPROVAL.with(|c| *c.borrow_mut() = self.0.take());
    }
}

pub fn with_approval_scope<R>(ctx: ApprovalContext, f: impl FnOnce() -> R) -> R {
    let prev = CURRENT_APPROVAL.with(|c| c.borrow_mut().replace(ctx));
    let _reset = ApprovalScopeReset(prev);
    f()
}

pub fn current_approval_context() -> Option<ApprovalContext> {
    CURRENT_APPROVAL.with(|c| c.borrow().clone())
}

/// Extract the exact specifier for scoped session grants and display.
pub fn tool_approval_specifier(tool: &str, args: &Value) -> String {
    match tool {
        "run_command" => args
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned(),
        "write_file" | "edit_file" | "multi_edit" | "restore_checkpoint" => args
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned(),
        _ if tool.starts_with("mcp__") || tool.starts_with("mcp:") => {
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
        _ => args
            .get("path")
            .or_else(|| args.get("command"))
            .or_else(|| args.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(tool)
            .trim()
            .to_owned(),
    }
}

/// Build an `ApprovalPromptRequest` with a real bounded diff (for file edits) or exact command text.
pub fn build_approval_prompt(
    workspace: &Path,
    tool: &str,
    args: &Value,
    reason: Option<&str>,
    allow_session_scope: bool,
) -> ApprovalPromptRequest {
    let target = tool_approval_specifier(tool, args);
    let risk = assess_tool(tool, args.as_object(), &workspace.to_string_lossy());
    let level = risk["level"].as_u64().unwrap_or(0);
    let risk_name = risk["name"].as_str().unwrap_or("low");
    let mut lines = Vec::new();
    if let Some(why) = reason.filter(|s| !s.is_empty()) {
        lines.push(format!("Reason: {why}"));
    }
    lines.push(format!("Tool: {tool} · Risk: L{level} ({risk_name})"));
    match tool {
        "run_command" => {
            lines.push(format!("Command: {target}"));
        }
        "write_file" => {
            lines.push(format!("File: {target}"));
            let before = fs::read(workspace.join(&target)).unwrap_or_default();
            let after = args
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .as_bytes();
            lines.push(change_preview::change_preview(&before, after));
        }
        "edit_file" => {
            lines.push(format!("File: {target}"));
            let before = fs::read_to_string(workspace.join(&target)).unwrap_or_default();
            let old_s = args.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new_s = args.get("new_string").and_then(Value::as_str).unwrap_or("");
            let after = if !old_s.is_empty() && before.contains(old_s) {
                before.replacen(old_s, new_s, 1)
            } else {
                format!("{before}\n{new_s}")
            };
            lines.push(change_preview::change_preview(
                before.as_bytes(),
                after.as_bytes(),
            ));
        }
        "multi_edit" => {
            lines.push(format!("File: {target}"));
            let before = fs::read_to_string(workspace.join(&target)).unwrap_or_default();
            let mut after = before.clone();
            if let Some(edits) = args.get("edits").and_then(Value::as_array) {
                for e in edits {
                    let old_s = e.get("old_string").and_then(Value::as_str).unwrap_or("");
                    let new_s = e.get("new_string").and_then(Value::as_str).unwrap_or("");
                    if !old_s.is_empty() && after.contains(old_s) {
                        after = after.replacen(old_s, new_s, 1);
                    }
                }
            }
            lines.push(change_preview::change_preview(
                before.as_bytes(),
                after.as_bytes(),
            ));
        }
        _ => {
            lines.push(format!("Target: {target}"));
        }
    }
    ApprovalPromptRequest {
        title: format!("Approve {tool}"),
        tool: tool.to_owned(),
        target,
        context: lines.join("\n"),
        risk,
        allow_session_scope,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn policy_precedence_and_headless_default_deny() {
        let _g = ENV_LOCK.lock().unwrap();
        std::env::remove_var("ARIA_APPROVAL");
        std::env::remove_var("ARIA_ALLOW_WRITE");
        let dir = tempfile::tempdir().unwrap();

        // Default headless without TTY -> deny.
        let p = resolve_effective_approval_policy(None, false, &[], false, dir.path()).unwrap();
        assert_eq!(p.mode, ApprovalPolicyMode::Deny);
        assert_eq!(p.source, ApprovalPolicySource::Default);

        // Default interactive with TTY -> ask.
        let p_tty = resolve_effective_approval_policy(None, false, &[], true, dir.path()).unwrap();
        assert_eq!(p_tty.mode, ApprovalPolicyMode::Ask);
        assert_eq!(p_tty.source, ApprovalPolicySource::Default);

        // Config overrides default.
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        fs::write(
            dir.path().join(".aria/settings.json"),
            r#"{"approval": "allow-listed"}"#,
        )
        .unwrap();
        let p_cfg = resolve_effective_approval_policy(None, false, &[], false, dir.path()).unwrap();
        assert_eq!(p_cfg.mode, ApprovalPolicyMode::AllowListed);
        assert_eq!(p_cfg.source, ApprovalPolicySource::Config);

        // Flag overrides config.
        let p_flag =
            resolve_effective_approval_policy(Some("deny"), false, &[], true, dir.path()).unwrap();
        assert_eq!(p_flag.mode, ApprovalPolicyMode::Deny);
        assert_eq!(p_flag.source, ApprovalPolicySource::Flag);

        let ev = p_flag.to_jsonl_event();
        assert_eq!(ev["type"], "policy.effective");
        assert_eq!(ev["approval_policy"], "deny");
        assert_eq!(ev["source"], "flag");
    }

    #[test]
    fn session_grants_are_exact_and_clearable() {
        let grants = SessionGrants::new();
        grants.insert("run_command", "cargo test");
        assert!(grants.contains("run_command", "cargo test"));
        assert!(!grants.contains("run_command", "cargo test --release"));
        assert!(!grants.contains("write_file", "cargo test"));
        grants.clear();
        assert!(grants.is_empty());
    }
}
