#![allow(dead_code)]

//! Privacy-preserving runtime diagnostic trace recorder.
//!
//! Ported from `go/runtime/diagnostic_trace.go`. Keeps only typed, allowlisted
//! lifecycle metadata (`turn.*`, `tool.*`, `approval.requested`, `input.requested`,
//! `dialog.closed`, `protocol.error`, `session.closed`). No prompts, errors,
//! command arguments, provider URLs, image bytes, or user-assigned turn IDs
//! ever reach this trace file.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

pub const TRACE_CAPACITY: usize = 512;
pub const TRACE_MAX_FILE_BYTES: u64 = 256 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticEvent {
    pub status: String,
    pub time: String,
    pub kind: String,
    pub tool: String,
    pub success: Option<bool>,
}

impl DiagnosticEvent {
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        if !self.status.is_empty() {
            map.insert("status".to_string(), json!(self.status));
        }
        map.insert("time".to_string(), json!(self.time));
        map.insert("kind".to_string(), json!(self.kind));
        if !self.tool.is_empty() {
            map.insert("tool".to_string(), json!(self.tool));
        }
        if let Some(success) = self.success {
            map.insert("success".to_string(), json!(success));
        }
        Value::Object(map)
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let kind = obj.get("kind")?.as_str()?.to_string();
        let time = obj.get("time")?.as_str()?.to_string();
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tool = obj
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let success = obj.get("success").and_then(Value::as_bool);
        Some(Self {
            status,
            time,
            kind,
            tool,
            success,
        })
    }
}

fn is_allowed_kind(kind: &str) -> bool {
    matches!(
        kind,
        "turn.started"
            | "turn.completed"
            | "tool.started"
            | "tool.completed"
            | "approval.requested"
            | "input.requested"
            | "dialog.closed"
            | "protocol.error"
            | "session.closed"
    )
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn now_rfc3339_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("unix:{secs}")
}

/// Validates and sanitizes an event against the allowlist and known tool names.
pub fn safe_diagnostic_event(
    kind: &str,
    fields: &Value,
    allowed_tools: &HashSet<String>,
) -> Option<DiagnosticEvent> {
    if !is_allowed_kind(kind) {
        return None;
    }
    let status = match fields.get("status").and_then(Value::as_str) {
        Some(s @ ("ok" | "failed" | "cancelled")) => s.to_string(),
        _ => String::new(),
    };
    let success = fields.get("success").and_then(Value::as_bool);
    let tool = fields
        .get("tool")
        .and_then(Value::as_str)
        .filter(|t| allowed_tools.contains(*t))
        .unwrap_or("")
        .to_string();
    let time = fields
        .get("time")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or_else(now_rfc3339_utc);

    Some(DiagnosticEvent {
        status,
        time,
        kind: kind.to_string(),
        tool,
        success,
    })
}

#[derive(Debug, Default)]
pub struct DiagnosticTraceStore {
    pub root: PathBuf,
    pub session_id: String,
    pub allowed_tools: HashSet<String>,
    pub trace_path: Option<PathBuf>,
    pub trace: Vec<DiagnosticEvent>,
    pub trace_dropped: usize,
    pub trace_write_failed: bool,
}

impl DiagnosticTraceStore {
    pub fn new(
        root: impl Into<PathBuf>,
        session_id: impl Into<String>,
        allowed_tools: HashSet<String>,
    ) -> Self {
        Self {
            root: root.into(),
            session_id: session_id.into(),
            allowed_tools,
            ..Default::default()
        }
    }

    pub fn trace_file_path(&self) -> Option<PathBuf> {
        if !is_valid_id(&self.session_id) || self.root.as_os_str().is_empty() {
            return None;
        }
        Some(
            self.root
                .join("diagnostics")
                .join(format!("{}.json", self.session_id)),
        )
    }

    pub fn record(&mut self, kind: &str, fields: &Value) {
        let Some(event) = safe_diagnostic_event(kind, fields, &self.allowed_tools) else {
            return;
        };
        let path = self.trace_file_path();
        if self.trace_path != path {
            self.trace_path = path.clone();
            self.trace.clear();
            self.trace_dropped = 0;
            self.trace_write_failed = false;
            if let Some(ref p) = path {
                self.load_existing(p);
            }
        }

        self.trace.push(event);
        if self.trace.len() > TRACE_CAPACITY {
            let drop_count = self.trace.len() - TRACE_CAPACITY;
            self.trace.drain(0..drop_count);
            self.trace_dropped += drop_count;
        }

        if let Some(ref p) = path {
            self.trace_write_failed = persist_json_atomic(p, &self.trace).is_err();
        }
    }

    fn load_existing(&mut self, path: &Path) {
        let Ok(meta) = fs::metadata(path) else {
            return;
        };
        if meta.len() > TRACE_MAX_FILE_BYTES {
            return;
        }
        let Ok(data) = fs::read_to_string(path) else {
            return;
        };
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&data) else {
            return;
        };
        if items.len() > TRACE_CAPACITY {
            return;
        }
        for item in items {
            let Some(raw) = DiagnosticEvent::from_json(&item) else {
                continue;
            };
            let mut fields = serde_json::Map::new();
            fields.insert("tool".to_string(), json!(raw.tool));
            fields.insert("status".to_string(), json!(raw.status));
            fields.insert("time".to_string(), json!(raw.time));
            if let Some(s) = raw.success {
                fields.insert("success".to_string(), json!(s));
            }
            if let Some(clean) =
                safe_diagnostic_event(&raw.kind, &Value::Object(fields), &self.allowed_tools)
            {
                self.trace.push(clean);
            }
        }
    }

    pub fn bundle_json(&self) -> Value {
        json!({
            "runtime_trace": self.trace.iter().map(DiagnosticEvent::to_json).collect::<Vec<_>>(),
            "trace_status": {
                "capacity": TRACE_CAPACITY,
                "dropped_this_process": self.trace_dropped,
                "persist_failed": self.trace_write_failed,
                "content": "allowlisted lifecycle metadata only",
            },
            "not_collected": [
                "provider_health_probe",
                "mcp_health_probe",
                "raw_model_reasoning",
                "raw_tool_output"
            ]
        })
    }

    /// Export redacted regression-eval cases in JSONL format compatible with
    /// `artheras/evals` (only failed/error lifecycle metadata, never raw secrets).
    pub fn export_eval_cases_jsonl(&self) -> String {
        let mut lines = Vec::new();
        for (idx, ev) in self.trace.iter().enumerate() {
            let is_failure = matches!(
                ev.status.as_str(),
                "failed" | "error" | "timeout" | "cancelled"
            ) || ev.kind == "turn.failed";
            if !is_failure {
                continue;
            }
            let case = json!({
                "id": format!("trace-{:04}", idx + 1),
                "source": "diagnostic_trace",
                "kind": ev.kind,
                "tool": ev.tool,
                "status": ev.status,
                "category": if ev.kind.starts_with("tool.") { "tool_reliability" } else { "turn_completion" },
                "expected_behavior": "Complete cleanly or report an actionable recovery step without looping.",
                "redacted": true
            });
            if let Ok(encoded) = serde_json::to_string(&case) {
                lines.push(encoded);
            }
        }
        lines.join("\n")
    }
}

/// Load redacted diagnostic trace files (`*.json`) under `diagnostics_dir` and
/// export failed/cancelled lifecycle events as JSONL eval cases.
pub fn export_eval_cases_from_diagnostics_dir(diagnostics_dir: &Path) -> (String, usize) {
    let Ok(entries) = fs::read_dir(diagnostics_dir) else {
        return (String::new(), 0);
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    paths.sort();

    let mut store = DiagnosticTraceStore::default();
    for path in paths {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > TRACE_MAX_FILE_BYTES {
            continue;
        }
        let Ok(data) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if items.len() > TRACE_CAPACITY {
            continue;
        }
        for item in items {
            let Some(raw) = DiagnosticEvent::from_json(&item) else {
                continue;
            };
            if !is_allowed_kind(&raw.kind) {
                continue;
            }
            let status = match raw.status.as_str() {
                s @ ("ok" | "failed" | "cancelled") => s.to_string(),
                _ => String::new(),
            };
            let tool = if raw.kind.starts_with("tool.")
                && !raw.tool.is_empty()
                && raw.tool.len() <= 64
                && raw
                    .tool
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
            {
                raw.tool
            } else {
                String::new()
            };
            store.trace.push(DiagnosticEvent {
                status,
                time: raw.time,
                kind: raw.kind,
                tool,
                success: raw.success,
            });
            if store.trace.len() >= TRACE_CAPACITY {
                break;
            }
        }
        if store.trace.len() >= TRACE_CAPACITY {
            break;
        }
    }

    let jsonl = store.export_eval_cases_jsonl();
    let count = if jsonl.is_empty() {
        0
    } else {
        jsonl.lines().count()
    };
    (jsonl, count)
}

fn persist_json_atomic(path: &Path, trace: &[DiagnosticEvent]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let payload = Value::Array(trace.iter().map(DiagnosticEvent::to_json).collect());
    let encoded = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, encoded)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn diagnostic_trace_privacy_persistence_and_bounds() {
        let dir = tempdir().expect("tempdir");
        let tools: HashSet<String> = ["read_file".to_string()].into_iter().collect();
        let mut store = DiagnosticTraceStore::new(dir.path(), "sess_01", tools.clone());
        let secret = "PRIVATE_SECRET_CANARY";

        for _ in 0..515 {
            store.record(
                "tool.completed",
                &json!({
                    "tool": "read_file",
                    "success": false,
                    "path": secret,
                    "error": secret,
                    "params": secret
                }),
            );
        }
        store.record("answer.delta", &json!({"text": secret}));

        let bundle = store.bundle_json();
        let bundle_str = serde_json::to_string(&bundle).expect("serialize bundle");
        assert!(!bundle_str.contains(secret));
        assert!(bundle_str.contains("runtime_trace"));
        assert_eq!(store.trace.len(), TRACE_CAPACITY);
        assert_eq!(store.trace_dropped, 3);

        let persisted = fs::read_to_string(store.trace_file_path().expect("path")).expect("read");
        assert!(!persisted.contains(secret));

        let mut restored = DiagnosticTraceStore::new(dir.path(), "sess_01", tools.clone());
        restored.record("turn.completed", &json!({"status": "failed"}));
        assert_eq!(restored.trace.len(), TRACE_CAPACITY);
        assert_eq!(restored.trace[TRACE_CAPACITY - 1].status, "failed");

        assert!(safe_diagnostic_event(secret, &json!({}), &tools).is_none());

        let eval_jsonl = restored.export_eval_cases_jsonl();
        assert!(!eval_jsonl.is_empty());
        assert!(!eval_jsonl.contains(secret));
        assert!(eval_jsonl.contains("\"category\":\"turn_completion\""));
        assert!(eval_jsonl.contains("\"redacted\":true"));
    }
}
