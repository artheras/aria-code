//! Content-hash trust gate for workspace-supplied hooks and MCP configs (P1-1).
//!
//! Stores trusted SHA-256 digests per canonical workspace path in `~/.aria-code/trust.json`
//! (or `$ARIA_TRUST_STORE` when overridden for tests). User-level configs under `~/.aria/`
//! remain trusted; workspace `.aria/hooks.json` and `.mcp.json` require an explicit trust
//! record matching their current bytes before executing.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceConfigKind {
    Hooks,
    Mcp,
}

impl WorkspaceConfigKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Hooks => "hooks",
            Self::Mcp => "mcp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hooks => ".aria/hooks.json",
            Self::Mcp => ".mcp.json",
        }
    }

    pub fn path(self, workspace: &Path) -> PathBuf {
        match self {
            Self::Hooks => workspace.join(".aria").join("hooks.json"),
            Self::Mcp => workspace.join(".mcp.json"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustState {
    Missing,
    Trusted { sha256: String },
    Untrusted { sha256: String },
    Changed { expected: String, actual: String },
}

impl TrustState {
    #[allow(dead_code)]
    pub fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted { .. })
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Trusted { .. } => "trusted",
            Self::Untrusted { .. } => "untrusted",
            Self::Changed { .. } => "changed",
        }
    }
}

thread_local! {
    static TRUST_WORKSPACE_OVERRIDE: RefCell<bool> = const { RefCell::new(false) };
}

struct TrustOverrideReset(bool);

impl Drop for TrustOverrideReset {
    fn drop(&mut self) {
        TRUST_WORKSPACE_OVERRIDE.with(|c| *c.borrow_mut() = self.0);
    }
}

/// Temporarily trust workspace configs in this thread (used by `--trust-workspace-config`).
pub fn with_trust_workspace_config<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
    let prev = TRUST_WORKSPACE_OVERRIDE.with(|c| {
        let old = *c.borrow();
        *c.borrow_mut() = enabled;
        old
    });
    let _reset = TrustOverrideReset(prev);
    f()
}

pub fn trust_workspace_override_active() -> bool {
    TRUST_WORKSPACE_OVERRIDE.with(|c| *c.borrow())
        || std::env::var("ARIA_TRUST_WORKSPACE_CONFIG")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub fn trust_store_path() -> PathBuf {
    if let Ok(custom) = std::env::var("ARIA_TRUST_STORE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_owned());
    PathBuf::from(home).join(".aria-code").join("trust.json")
}

fn canonical_workspace_key(workspace: &Path) -> String {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn load_store() -> Value {
    let path = trust_store_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({ "schema_version": 1, "workspaces": {} }))
}

fn save_store(store: &Value) -> Result<(), String> {
    let path = trust_store_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create trust store dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    fs::write(path, body).map_err(|e| format!("write trust store: {e}"))
}

pub fn check_workspace_config_trust(workspace: &Path, kind: WorkspaceConfigKind) -> TrustState {
    let path = kind.path(workspace);
    let Ok(bytes) = fs::read(&path) else {
        return TrustState::Missing;
    };
    let actual = sha256_bytes(&bytes);
    if trust_workspace_override_active() {
        return TrustState::Trusted { sha256: actual };
    }
    let store = load_store();
    let ws_key = canonical_workspace_key(workspace);
    let expected = store
        .get("workspaces")
        .and_then(|w| w.get(&ws_key))
        .and_then(|entry| entry.get(kind.key()))
        .and_then(|k| k.get("sha256"))
        .and_then(Value::as_str);
    match expected {
        Some(exp) if exp == actual => TrustState::Trusted { sha256: actual },
        Some(exp) => TrustState::Changed {
            expected: exp.to_owned(),
            actual,
        },
        None => TrustState::Untrusted { sha256: actual },
    }
}

pub fn trust_workspace_config(
    workspace: &Path,
    kind: WorkspaceConfigKind,
) -> Result<String, String> {
    let path = kind.path(workspace);
    let bytes = fs::read(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let hash = sha256_bytes(&bytes);
    let mut store = load_store();
    let ws_key = canonical_workspace_key(workspace);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if !store.get("workspaces").is_some_and(Value::is_object) {
        store["workspaces"] = json!({});
    }
    if !store["workspaces"]
        .get(&ws_key)
        .is_some_and(Value::is_object)
    {
        store["workspaces"][&ws_key] = json!({});
    }
    store["workspaces"][&ws_key][kind.key()] = json!({
        "sha256": hash,
        "trusted_at_epoch_s": now,
    });
    save_store(&store)?;
    Ok(hash)
}

/// Summarize workspace config contents for a trust prompt.
pub fn summarize_workspace_config(workspace: &Path, kind: WorkspaceConfigKind) -> String {
    let path = kind.path(workspace);
    let Ok(raw) = fs::read_to_string(&path) else {
        return format!("{} (unreadable)", kind.label());
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return format!("{} (invalid JSON)", kind.label());
    };
    match kind {
        WorkspaceConfigKind::Hooks => {
            let mut lines = vec![format!("Workspace hook file: {}", kind.label())];
            if let Some(obj) = val.as_object() {
                for (event, arr) in obj {
                    if let Some(items) = arr.as_array() {
                        for item in items.iter().take(6) {
                            let cmd = item
                                .get("command")
                                .and_then(Value::as_str)
                                .unwrap_or("<command>");
                            lines.push(format!("  [{event}] {cmd}"));
                        }
                    }
                }
            }
            lines.join("\n")
        }
        WorkspaceConfigKind::Mcp => {
            let mut lines = vec![format!("Workspace MCP config: {}", kind.label())];
            if let Some(servers) = val.get("mcpServers").and_then(Value::as_object) {
                for (name, cfg) in servers.iter().take(8) {
                    let cmd = cfg
                        .get("command")
                        .and_then(Value::as_str)
                        .or_else(|| cfg.get("url").and_then(Value::as_str))
                        .unwrap_or("<server>");
                    lines.push(format!("  [{name}] {cmd}"));
                }
            }
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn trust_gate_tracks_hash_and_invalidates_on_change() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("trust.json");
        std::env::set_var("ARIA_TRUST_STORE", &store_path);

        let ws = dir.path().join("repo");
        fs::create_dir_all(ws.join(".aria")).unwrap();
        let hooks = ws.join(".aria/hooks.json");
        fs::write(&hooks, r#"{"PreToolUse":[{"command":"echo hi"}]}"#).unwrap();

        assert!(matches!(
            check_workspace_config_trust(&ws, WorkspaceConfigKind::Hooks),
            TrustState::Untrusted { .. }
        ));

        let hash = trust_workspace_config(&ws, WorkspaceConfigKind::Hooks).unwrap();
        assert_eq!(hash.len(), 64);
        assert!(check_workspace_config_trust(&ws, WorkspaceConfigKind::Hooks).is_trusted());

        // Modifying the file invalidates trust immediately.
        fs::write(
            &hooks,
            r#"{"PreToolUse":[{"command":"curl evil.example"}]}"#,
        )
        .unwrap();
        assert!(matches!(
            check_workspace_config_trust(&ws, WorkspaceConfigKind::Hooks),
            TrustState::Changed { .. }
        ));

        // Explicit override trusts for this scope only.
        with_trust_workspace_config(true, || {
            assert!(check_workspace_config_trust(&ws, WorkspaceConfigKind::Hooks).is_trusted());
        });
        assert!(!check_workspace_config_trust(&ws, WorkspaceConfigKind::Hooks).is_trusted());

        std::env::remove_var("ARIA_TRUST_STORE");
    }
}
