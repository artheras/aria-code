//! Per-turn execution receipts and `aria receipt` verification (P1-2).
//!
//! Writes `.aria/receipts/<turn_id>.json` (and updates `.aria/receipts/latest.json`)
//! capturing files changed, redacted commands & exit codes, approval provenance,
//! contract refusals, blocked calls, checks run, compaction status, and proof hashes.

use crate::engine::proof;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct FileChangeReceipt {
    pub path: String,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub approver: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct CommandReceipt {
    pub command: String,
    pub exit_code: i32,
    pub approver: String,
}

#[derive(Debug, Clone)]
pub struct ApprovalReceiptEntry {
    pub tool: String,
    pub target: String,
    pub decision: String,
    pub approver: String,
    pub risk: String,
}

#[derive(Debug, Clone)]
pub struct ContractRefusalEntry {
    pub tool: String,
    pub target: String,
    pub rule: String,
    pub reason: String,
    pub parked: bool,
}

#[derive(Debug, Clone)]
pub struct BlockedCallEntry {
    pub tool: String,
    pub target: String,
    pub source: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct CheckReceiptEntry {
    pub name: String,
    pub passed: bool,
    pub exit_code: i32,
}

#[derive(Debug, Clone, Default)]
pub struct TurnReceiptCollector {
    pub turn_id: String,
    pub approval_policy_mode: String,
    pub approval_policy_source: String,
    pub files_changed: Vec<FileChangeReceipt>,
    pub commands_run: Vec<CommandReceipt>,
    pub approvals: Vec<ApprovalReceiptEntry>,
    pub contract_refusals: Vec<ContractRefusalEntry>,
    pub blocked_calls: Vec<BlockedCallEntry>,
    pub checks_run: Vec<CheckReceiptEntry>,
    pub compacted: bool,
    pub proof_path: Option<String>,
    pub proof_sha256: Option<String>,
}

impl TurnReceiptCollector {
    pub fn new(turn_id: impl Into<String>, policy_mode: &str, policy_source: &str) -> Self {
        Self {
            turn_id: turn_id.into(),
            approval_policy_mode: policy_mode.to_owned(),
            approval_policy_source: policy_source.to_owned(),
            ..Self::default()
        }
    }

    pub fn has_activity(&self) -> bool {
        !self.files_changed.is_empty()
            || !self.commands_run.is_empty()
            || !self.approvals.is_empty()
            || !self.contract_refusals.is_empty()
            || !self.blocked_calls.is_empty()
            || !self.checks_run.is_empty()
            || self.compacted
    }

    pub fn record_approval(
        &mut self,
        tool: &str,
        target: &str,
        decision: &str,
        approver: &str,
        risk: &str,
    ) {
        self.approvals.push(ApprovalReceiptEntry {
            tool: tool.to_owned(),
            target: redact_command_secrets(target),
            decision: decision.to_owned(),
            approver: approver.to_owned(),
            risk: risk.to_owned(),
        });
    }

    pub fn record_contract_refusal(
        &mut self,
        tool: &str,
        target: &str,
        rule: &str,
        reason: &str,
        parked: bool,
    ) {
        self.contract_refusals.push(ContractRefusalEntry {
            tool: tool.to_owned(),
            target: redact_command_secrets(target),
            rule: rule.to_owned(),
            reason: reason.to_owned(),
            parked,
        });
    }

    pub fn record_blocked(&mut self, tool: &str, target: &str, source: &str, reason: &str) {
        self.blocked_calls.push(BlockedCallEntry {
            tool: tool.to_owned(),
            target: redact_command_secrets(target),
            source: source.to_owned(),
            reason: reason.to_owned(),
        });
    }

    pub fn record_file_change(
        &mut self,
        workspace: &Path,
        path: &str,
        lines_added: usize,
        lines_removed: usize,
        approver: &str,
    ) {
        let full = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            workspace.join(path)
        };
        let sha256 = fs::read(&full).map(|b| sha256_hex(&b)).unwrap_or_default();
        self.files_changed.push(FileChangeReceipt {
            path: path.to_owned(),
            lines_added,
            lines_removed,
            approver: approver.to_owned(),
            sha256,
        });
    }

    pub fn record_command(&mut self, cmd: &str, exit_code: i32, approver: &str) {
        self.commands_run.push(CommandReceipt {
            command: redact_command_secrets(cmd),
            exit_code,
            approver: approver.to_owned(),
        });
    }

    pub fn record_check(&mut self, name: &str, passed: bool, exit_code: i32) {
        self.checks_run.push(CheckReceiptEntry {
            name: redact_command_secrets(name),
            passed,
            exit_code,
        });
    }

    pub fn to_json(&self, workspace: &Path) -> Value {
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let turn_id = if self.turn_id.trim().is_empty() {
            format!("turn-{ts_ms}")
        } else {
            self.turn_id.clone()
        };
        json!({
            "schema_version": 1,
            "turn_id": turn_id,
            "timestamp_ms": ts_ms,
            "workspace": workspace.display().to_string(),
            "approval_policy": {
                "mode": self.approval_policy_mode,
                "source": self.approval_policy_source,
            },
            "files_changed": self.files_changed.iter().map(|f| json!({
                "path": f.path,
                "lines_added": f.lines_added,
                "lines_removed": f.lines_removed,
                "approver": f.approver,
                "sha256": f.sha256,
            })).collect::<Vec<_>>(),
            "commands_run": self.commands_run.iter().map(|c| json!({
                "command": c.command,
                "exit_code": c.exit_code,
                "approver": c.approver,
            })).collect::<Vec<_>>(),
            "approvals": self.approvals.iter().map(|a| json!({
                "tool": a.tool,
                "target": a.target,
                "decision": a.decision,
                "approver": a.approver,
                "risk": a.risk,
            })).collect::<Vec<_>>(),
            "contract_refusals": self.contract_refusals.iter().map(|r| json!({
                "tool": r.tool,
                "target": r.target,
                "rule": r.rule,
                "reason": r.reason,
                "parked": r.parked,
            })).collect::<Vec<_>>(),
            "blocked_calls": self.blocked_calls.iter().map(|b| json!({
                "tool": b.tool,
                "target": b.target,
                "source": b.source,
                "reason": b.reason,
            })).collect::<Vec<_>>(),
            "checks_run": self.checks_run.iter().map(|c| json!({
                "name": c.name,
                "passed": c.passed,
                "exit_code": c.exit_code,
            })).collect::<Vec<_>>(),
            "compacted": self.compacted,
            "proof_path": self.proof_path,
            "proof_sha256": self.proof_sha256,
        })
    }

    pub fn save(&self, workspace: &Path) -> Result<(PathBuf, Value), String> {
        let dir = workspace.join(".aria").join("receipts");
        fs::create_dir_all(&dir).map_err(|e| format!("create .aria/receipts: {e}"))?;
        let doc = self.to_json(workspace);
        let id = doc["turn_id"].as_str().unwrap_or("turn");
        let safe_id: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = dir.join(format!("{safe_id}.json"));
        let latest = dir.join("latest.json");
        let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        fs::write(&path, &bytes).map_err(|e| format!("write receipt: {e}"))?;
        fs::write(&latest, &bytes).map_err(|e| format!("write latest receipt: {e}"))?;
        Ok((path, doc))
    }

    #[allow(dead_code)]
    pub fn format_compact(&self) -> String {
        let mut parts = Vec::new();
        if !self.files_changed.is_empty() {
            let added: usize = self.files_changed.iter().map(|f| f.lines_added).sum();
            let removed: usize = self.files_changed.iter().map(|f| f.lines_removed).sum();
            parts.push(format!(
                "{} file(s) (+{added}/-{removed})",
                self.files_changed.len()
            ));
        }
        if !self.commands_run.is_empty() {
            let ok = self
                .commands_run
                .iter()
                .filter(|c| c.exit_code == 0)
                .count();
            parts.push(format!("{} cmd ({ok} ok)", self.commands_run.len()));
        }
        if !self.checks_run.is_empty() {
            let ok = self.checks_run.iter().filter(|c| c.passed).count();
            parts.push(format!("checks {ok}/{}", self.checks_run.len()));
        }
        if !self.contract_refusals.is_empty() {
            parts.push(format!("{} contract refused", self.contract_refusals.len()));
        }
        if !self.blocked_calls.is_empty() {
            parts.push(format!("{} blocked", self.blocked_calls.len()));
        }
        if self.compacted {
            parts.push("compacted".to_owned());
        }
        if parts.is_empty() {
            return String::new();
        }
        format!("[Receipt {}] {}", self.turn_id, parts.join(" · "))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Redact tokens, API keys, passwords, and bearer credentials before storing commands in receipts.
pub fn redact_command_secrets(input: &str) -> String {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r#"(?i)(authorization:\s*bearer\s+)[^\s'"]+"#).unwrap(),
                "$1[REDACTED]",
            ),
            (
                Regex::new(r#"(?i)\b([A-Z0-9_]*(?:API_KEY|TOKEN|SECRET|PASSWORD|PASSWD|AUTH)[A-Z0-9_]*=)[^\s'"]+"#).unwrap(),
                "$1[REDACTED]",
            ),
            (
                Regex::new(r"\b(sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{12,}|gho_[A-Za-z0-9]{12,}|xox[baprs]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{20,})\b").unwrap(),
                "[REDACTED]",
            ),
        ]
    });
    let mut out = input.to_owned();
    for (re, repl) in patterns {
        out = re.replace_all(&out, *repl).into_owned();
    }
    out
}

/// Returns false only when `.aria/settings.json` explicitly sets `"receipt": false`.
pub fn receipts_enabled_in_config(workspace: &Path) -> bool {
    let path = workspace.join(".aria").join("settings.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return true;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return true;
    };
    val.get("receipt").and_then(Value::as_bool).unwrap_or(true)
}

pub fn resolve_receipt_path(workspace: &Path, id_or_latest: Option<&str>) -> PathBuf {
    let dir = workspace.join(".aria").join("receipts");
    match id_or_latest
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "latest")
    {
        None => dir.join("latest.json"),
        Some(id) => {
            let direct = PathBuf::from(id);
            if direct.is_file() {
                direct
            } else if id.ends_with(".json") {
                dir.join(id)
            } else {
                dir.join(format!("{id}.json"))
            }
        }
    }
}

pub fn load_receipt(
    workspace: &Path,
    id_or_latest: Option<&str>,
) -> Result<(PathBuf, Value), String> {
    let path = resolve_receipt_path(workspace, id_or_latest);
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("Cannot read receipt {}: {e}", path.display()))?;
    let doc: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid receipt JSON {}: {e}", path.display()))?;
    Ok((path, doc))
}

pub fn verify_receipt(workspace: &Path, id_or_latest: Option<&str>) -> Result<Value, String> {
    let (path, doc) = load_receipt(workspace, id_or_latest)?;
    let mut mismatches = Vec::new();
    if let Some(files) = doc.get("files_changed").and_then(Value::as_array) {
        for f in files {
            let rel = f.get("path").and_then(Value::as_str).unwrap_or("");
            let expected = f.get("sha256").and_then(Value::as_str).unwrap_or("");
            if rel.is_empty() || expected.is_empty() {
                continue;
            }
            let full = if Path::new(rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                workspace.join(rel)
            };
            match fs::read(&full) {
                Ok(bytes) => {
                    let actual = sha256_hex(&bytes);
                    if actual != expected {
                        mismatches.push(format!(
                            "{rel}: sha256 mismatch (recorded {}, current {})",
                            &expected[..12.min(expected.len())],
                            &actual[..12.min(actual.len())]
                        ));
                    }
                }
                Err(e) => mismatches.push(format!("{rel}: unreadable ({e})")),
            }
        }
    }
    let mut proof_verified: Option<bool> = None;
    if let Some(proof_rel) = doc.get("proof_path").and_then(Value::as_str) {
        let proof_full = if Path::new(proof_rel).is_absolute() {
            PathBuf::from(proof_rel)
        } else {
            workspace.join(proof_rel)
        };
        match proof::verify_proof_file(workspace, &proof_full) {
            Ok(report) => {
                let ok = report.valid;
                proof_verified = Some(ok);
                if !ok {
                    mismatches.push(format!(
                        "linked proof {} failed verification",
                        proof_full.display()
                    ));
                }
            }
            Err(e) => {
                proof_verified = Some(false);
                mismatches.push(format!("linked proof error: {e}"));
            }
        }
    }
    Ok(json!({
        "ok": mismatches.is_empty(),
        "receipt_path": path.display().to_string(),
        "turn_id": doc["turn_id"],
        "proof_verified": proof_verified,
        "mismatches": mismatches,
    }))
}

pub fn format_receipt_human(doc: &Value) -> String {
    let mut lines = Vec::new();
    let turn_id = doc["turn_id"].as_str().unwrap_or("unknown");
    let mode = doc["approval_policy"]["mode"].as_str().unwrap_or("unknown");
    let source = doc["approval_policy"]["source"]
        .as_str()
        .unwrap_or("default");
    lines.push(format!("Turn Receipt: {turn_id}"));
    lines.push(format!("Approval policy: {mode} (source: {source})"));
    if let Some(files) = doc["files_changed"].as_array() {
        lines.push(format!("Files changed ({}):", files.len()));
        for f in files {
            lines.push(format!(
                "  - {} (+{}/-{}) [approved by: {}]",
                f["path"].as_str().unwrap_or(""),
                f["lines_added"].as_u64().unwrap_or(0),
                f["lines_removed"].as_u64().unwrap_or(0),
                f["approver"].as_str().unwrap_or("unknown"),
            ));
        }
    }
    if let Some(cmds) = doc["commands_run"].as_array() {
        if !cmds.is_empty() {
            lines.push(format!("Commands run ({}):", cmds.len()));
            for c in cmds {
                lines.push(format!(
                    "  - `{}` (exit {}) [approved by: {}]",
                    c["command"].as_str().unwrap_or(""),
                    c["exit_code"].as_i64().unwrap_or(-1),
                    c["approver"].as_str().unwrap_or("unknown"),
                ));
            }
        }
    }
    if let Some(refusals) = doc["contract_refusals"].as_array() {
        if !refusals.is_empty() {
            lines.push(format!("Contract refusals ({}):", refusals.len()));
            for r in refusals {
                let parked = if r["parked"].as_bool().unwrap_or(false) {
                    " [parked follow-up]"
                } else {
                    ""
                };
                lines.push(format!(
                    "  - {} ({}): {} — {}{}",
                    r["tool"].as_str().unwrap_or(""),
                    r["target"].as_str().unwrap_or(""),
                    r["rule"].as_str().unwrap_or(""),
                    r["reason"].as_str().unwrap_or(""),
                    parked,
                ));
            }
        }
    }
    if let Some(blocked) = doc["blocked_calls"].as_array() {
        if !blocked.is_empty() {
            lines.push(format!("Blocked calls ({}):", blocked.len()));
            for b in blocked {
                lines.push(format!(
                    "  - {} ({}) [{}]: {}",
                    b["tool"].as_str().unwrap_or(""),
                    b["target"].as_str().unwrap_or(""),
                    b["source"].as_str().unwrap_or(""),
                    b["reason"].as_str().unwrap_or(""),
                ));
            }
        }
    }
    if doc["compacted"].as_bool().unwrap_or(false) {
        lines.push("Context compaction: yes".to_owned());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_command_secrets_masks_tokens_and_env_secrets() {
        let cmd = "OPENAI_API_KEY=sk-1234567890abcdef curl -H 'Authorization: Bearer my-secret-token' https://example.com";
        let clean = redact_command_secrets(cmd);
        assert!(!clean.contains("sk-1234567890abcdef"));
        assert!(!clean.contains("my-secret-token"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn receipt_save_load_and_verify_detects_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        fs::write(&file, "hello world\n").unwrap();

        let mut rec = TurnReceiptCollector::new("turn-42", "ask", "default");
        rec.record_file_change(dir.path(), "hello.txt", 1, 0, "user:allow-once");
        rec.record_contract_refusal("write_file", "secret.env", "restrict", "restricted", false);
        rec.record_command("API_TOKEN=secret123 cargo test", 0, "user:session-grant");

        let (_path, doc) = rec.save(dir.path()).unwrap();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["files_changed"][0]["approver"], "user:allow-once");
        assert_eq!(doc["contract_refusals"][0]["rule"], "restrict");
        assert!(!doc["commands_run"][0]["command"]
            .as_str()
            .unwrap()
            .contains("secret123"));

        let verified = verify_receipt(dir.path(), Some("latest")).unwrap();
        assert_eq!(verified["ok"], true);

        // Tampering with file breaks verification.
        fs::write(&file, "tampered\n").unwrap();
        let failed = verify_receipt(dir.path(), Some("turn-42")).unwrap();
        assert_eq!(failed["ok"], false);
        assert!(!failed["mismatches"].as_array().unwrap().is_empty());
    }

    #[test]
    fn documented_developer_trial_receipt_verifies() {
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("examples/developer-trial");
        let verified = verify_receipt(&workspace, Some("turn-20270102-demo")).unwrap();
        assert_eq!(verified["ok"], true, "{verified}");
        assert_eq!(verified["turn_id"], "turn-20270102-demo");
        let (_, doc) = load_receipt(&workspace, Some("turn-20270102-demo")).unwrap();
        assert_eq!(doc["schema_version"], 1);
        assert_eq!(doc["timestamp_ms"], 1798876800000u64);
        assert_eq!(doc["files_changed"][0]["path"], "hello.py");
        assert_eq!(doc["approval_policy"]["mode"], "ask");
    }
}
