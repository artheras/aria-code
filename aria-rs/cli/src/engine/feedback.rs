//! Local-only, secret-redacted user feedback and correction constraint store.
//!
//! Appends JSONL entries to `<workspace>/.aria/feedback.jsonl` (never uploaded).
//! Active constraints can be injected into session anchors or exported locally as
//! private preference examples for future Aria model tuning.

#![allow(dead_code)]

use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_FEEDBACK_LINE_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedbackEntry {
    pub id: String,
    pub created_at_epoch_s: u64,
    pub kind: String,
    pub summary: String,
    pub constraint: String,
}

impl FeedbackEntry {
    pub fn to_json_value(&self) -> Value {
        json!({
            "id": self.id,
            "created_at_epoch_s": self.created_at_epoch_s,
            "kind": self.kind,
            "summary": self.summary,
            "constraint": self.constraint,
        })
    }

    pub fn from_json_value(v: &Value) -> Option<Self> {
        Some(Self {
            id: v.get("id")?.as_str()?.to_owned(),
            created_at_epoch_s: v.get("created_at_epoch_s")?.as_u64()?,
            kind: v.get("kind")?.as_str()?.to_owned(),
            summary: v.get("summary")?.as_str()?.to_owned(),
            constraint: v.get("constraint")?.as_str()?.to_owned(),
        })
    }
}

fn feedback_path(workspace: &Path) -> PathBuf {
    workspace.join(".aria").join("feedback.jsonl")
}

fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Record a local, secret-redacted correction or preference constraint.
pub fn record_feedback(
    workspace: &Path,
    kind: &str,
    summary: &str,
    constraint: &str,
) -> Result<FeedbackEntry, String> {
    let summary_clean = super::redact::redact_secrets(summary.trim());
    let constraint_clean = super::redact::redact_secrets(constraint.trim());
    if summary_clean.is_empty() && constraint_clean.is_empty() {
        return Err("Feedback summary and constraint cannot both be empty".into());
    }
    let kind_clean = match kind.trim().to_ascii_lowercase().as_str() {
        "style" | "correction" | "safety" | "test" | "constraint" => {
            kind.trim().to_ascii_lowercase()
        }
        _ => "correction".to_owned(),
    };
    let ts = now_epoch_s();
    let entry = FeedbackEntry {
        id: format!("fb-{ts}-{}", std::process::id()),
        created_at_epoch_s: ts,
        kind: kind_clean,
        summary: summary_clean,
        constraint: constraint_clean,
    };
    let mut line = serde_json::to_string(&entry.to_json_value()).map_err(|e| e.to_string())?;
    if line.len() > MAX_FEEDBACK_LINE_BYTES {
        return Err("Feedback entry exceeds 8 KiB limit".into());
    }
    line.push('\n');

    let path = feedback_path(workspace);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Creating {}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("Opening {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    file.write_all(line.as_bytes())
        .map_err(|e| format!("Writing {}: {e}", path.display()))?;
    Ok(entry)
}

/// Read up to `limit` most recent feedback entries (newest last).
pub fn list_feedback(workspace: &Path, limit: usize) -> Vec<FeedbackEntry> {
    let path = feedback_path(workspace);
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut entries: Vec<FeedbackEntry> = raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|v| FeedbackEntry::from_json_value(&v))
        .collect();
    if limit > 0 && entries.len() > limit {
        entries = entries.split_off(entries.len() - limit);
    }
    entries
}

/// Format recent non-empty constraints as a concise prompt section for session anchoring.
pub fn format_constraints_prompt(workspace: &Path, limit: usize) -> Option<String> {
    let constraints: Vec<String> = list_feedback(workspace, limit)
        .into_iter()
        .filter(|e| !e.constraint.is_empty())
        .map(|e| format!("- [{}] {}", e.kind, e.constraint))
        .collect();
    if constraints.is_empty() {
        return None;
    }
    Some(format!(
        "[Recorded User Constraints]\n{}",
        constraints.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_redacts_lists_and_formats_local_constraints() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let fake_key = format!("sk-proj-{}", "1234567890abcdefghij12345");
        let entry = record_feedback(
            ws,
            "test",
            &format!("User corrected runner with OPENAI_API_KEY={fake_key}"),
            "Always run pytest instead of unittest",
        )
        .unwrap();
        assert_eq!(entry.kind, "test");
        assert!(!entry.summary.contains("sk-proj-1234567890"));
        assert!(entry.summary.contains("[REDACTED_API_KEY]"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(feedback_path(ws))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = list_feedback(ws, 10);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].constraint,
            "Always run pytest instead of unittest"
        );

        let prompt = format_constraints_prompt(ws, 10).unwrap();
        assert!(prompt.contains("[Recorded User Constraints]"));
        assert!(prompt.contains("- [test] Always run pytest instead of unittest"));
    }
}
