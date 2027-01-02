#![allow(dead_code)]

//! Turn-level context packet, unchanged-read deduplication, and claim verification.
//!
//! Ported from `go/runtime/evidence_context.go` and the evidence ledger pieces
//! of `go/runtime/delivery.go`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::evidence_finance::{
    extract_authorized_finance_numbers, finance_claim_numbers, finance_figure_known,
};
use super::evidence_provenance::{
    annotate_provenance_stamps, extract_provenance_stamps, ProvenanceStamp,
};

pub const CONTEXT_BUDGET: usize = 32 << 10;
pub const CONTEXT_PATH_CAP: usize = 64;
pub const REVISION_MAX_BYTES: u64 = 1 << 20;
pub const CLAIM_NOTE_HEADER_ZH: &str = "未核实：以下说法没有对应的记录。";
pub const CLAIM_NOTE_HEADER_EN: &str = "Unverified: the following claims have no matching record.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextEntry {
    pub path: String,
    pub state: String,
    pub sha256: String,
    pub bytes: usize,
    pub reason: String,
}

impl ContextEntry {
    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("path".to_string(), json!(self.path));
        obj.insert("state".to_string(), json!(self.state));
        if !self.sha256.is_empty() {
            obj.insert("sha256".to_string(), json!(self.sha256));
        }
        if self.bytes > 0 {
            obj.insert("bytes".to_string(), json!(self.bytes));
        }
        if !self.reason.is_empty() {
            obj.insert("reason".to_string(), json!(self.reason));
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextPacket {
    pub budget_bytes: usize,
    pub included: Vec<ContextEntry>,
    pub omitted: Vec<ContextEntry>,
}

impl ContextPacket {
    pub fn to_json(&self) -> Value {
        json!({
            "budget_bytes": self.budget_bytes,
            "included": self.included.iter().map(ContextEntry::to_json).collect::<Vec<_>>(),
            "omitted": self.omitted.iter().map(ContextEntry::to_json).collect::<Vec<_>>(),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct EvidenceReport {
    pub verified: Option<bool>,
    pub checks: Vec<CheckRecord>,
    pub not_run: Vec<String>,
    pub changed_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRecord {
    pub command: String,
    pub passed: bool,
}

/// Turn-level evidence collector: tracks read files, unchanged-read digests,
/// modified files, executed checks, authorized finance numbers, and provenance
/// envelopes.
#[derive(Debug, Clone, Default)]
pub struct TurnEvidence {
    pub root: PathBuf,
    pub read_paths: Vec<String>,
    pub read_digest: HashMap<String, String>,
    pub changed_paths: Vec<String>,
    pub checks: Vec<CheckRecord>,
    pub not_run: Vec<String>,
    pub verified: Option<bool>,
    pub finance_figures: BTreeSet<String>,
    pub provenance: Vec<ProvenanceStamp>,
}

impl TurnEvidence {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            ..Default::default()
        }
    }

    pub fn context_packet(&self) -> ContextPacket {
        prepare_context(&self.root, &self.read_paths, CONTEXT_BUDGET)
    }

    /// Reports that this read's bytes were already sent in this turn.
    /// The first time through records the digest and returns `None`.
    pub fn collapse_unchanged_read(&mut self, params: &Value, data: &Value) -> Option<String> {
        let path = data.get("path").and_then(Value::as_str).unwrap_or("");
        if path.is_empty() {
            return None;
        }
        let content = data.get("content").and_then(Value::as_str).unwrap_or("");
        let digest = sha256_hex(content.as_bytes());
        let offset = params.get("offset").and_then(Value::as_i64).unwrap_or(0);
        let limit = params.get("limit").and_then(Value::as_i64).unwrap_or(0);
        let key = format!("{path}\0{offset}\0{limit}");
        if self
            .read_digest
            .get(&key)
            .is_some_and(|prev| prev == &digest)
        {
            return Some(format!(
                "unchanged since the earlier read in this turn; sha256={digest}; bytes={}",
                content.len()
            ));
        }
        self.read_digest.insert(key, digest);
        None
    }

    pub fn record_changed_file(&mut self, path: &str) {
        if !path.is_empty() && !self.changed_paths.iter().any(|p| p == path) {
            self.changed_paths.push(path.to_string());
        }
    }

    pub fn record_tool_result(&mut self, tool: &str, success: bool, data: &Value) {
        let exit_code = data.get("exit_code").and_then(Value::as_i64);
        let effective_success = success && exit_code.is_none_or(|c| c == 0);

        if tool == "read_file" && success {
            if let Some(path) = data.get("path").and_then(Value::as_str) {
                if !path.is_empty() && !self.read_paths.iter().any(|p| p == path) {
                    self.read_paths.push(path.to_string());
                }
            }
        }

        if effective_success {
            for num in extract_authorized_finance_numbers(tool, data) {
                self.finance_figures.insert(num);
            }
            self.note_verify(tool, data);
            for stamp in extract_provenance_stamps(tool, effective_success, data) {
                self.add_provenance(stamp);
            }
        }
    }

    fn note_verify(&mut self, tool: &str, data: &Value) {
        if !tool.ends_with("verify.change") {
            return;
        }
        let content_owned;
        let content = match data.get("content").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => s,
            _ => {
                let Ok(raw) = serde_json::to_string(data) else {
                    return;
                };
                content_owned = raw;
                &content_owned
            }
        };
        let Ok(body) = serde_json::from_str::<Value>(content) else {
            return;
        };
        if body.get("verified").and_then(Value::as_bool) != Some(true) {
            return;
        }
        let Some(checks) = body
            .get("acceptance")
            .and_then(|a| a.get("checks"))
            .and_then(Value::as_array)
        else {
            return;
        };
        if checks.is_empty() {
            return;
        }
        let mut parsed = Vec::with_capacity(checks.len());
        for item in checks {
            let passed = item.get("passed").and_then(Value::as_bool);
            let cmd = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if passed != Some(true) || cmd.is_empty() {
                return;
            }
            parsed.push(CheckRecord {
                command: cmd.to_string(),
                passed: true,
            });
        }
        self.verified = Some(true);
        self.checks.extend(parsed);
    }

    pub fn add_provenance(&mut self, stamp: ProvenanceStamp) {
        if !self.provenance.contains(&stamp) {
            self.provenance.push(stamp);
        }
    }

    pub fn report(&self) -> EvidenceReport {
        EvidenceReport {
            verified: self.verified,
            checks: self.checks.clone(),
            not_run: self.not_run.clone(),
            changed_paths: self.changed_paths.clone(),
        }
    }

    pub fn annotate_answer(&self, answer: &str) -> String {
        let with_claims = annotate_claims(answer, Some(self));
        annotate_provenance_stamps(&with_claims, &self.provenance)
    }

    /// Serializes turn evidence into the `contracts/delivery-report.v1.schema.json`
    /// machine-readable contract.
    pub fn to_delivery_report_v1(&self, status: &str, stop_reason: &str) -> serde_json::Value {
        let normalized_status = if status == "done" {
            "done"
        } else {
            "incomplete"
        };
        let changed: Vec<serde_json::Value> = self
            .changed_paths
            .iter()
            .map(|path| {
                serde_json::json!({
                    "path": path,
                    "added": 0,
                    "removed": 0,
                    "created": false,
                    "symbols": [],
                    "tested_by": [],
                })
            })
            .collect();
        let checks: Vec<serde_json::Value> = self
            .checks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "command": c.command,
                    "passed": c.passed,
                    "exit_code": if c.passed { serde_json::json!(0) } else { serde_json::json!(1) },
                })
            })
            .collect();
        let not_run: Vec<serde_json::Value> = self
            .not_run
            .iter()
            .map(|cmd| {
                serde_json::json!({
                    "command": cmd,
                    "reason": "not run",
                })
            })
            .collect();
        serde_json::json!({
            "status": normalized_status,
            "changed": changed,
            "checks": checks,
            "not_run": not_run,
            "verified": self.verified,
            "review": "",
            "review_lines": [],
            "behaviour": serde_json::Value::Null,
            "risk": serde_json::Value::Null,
            "checkpoints": [],
            "refused": [],
            "stop_reason": stop_reason,
            "next": "",
            "impact": "",
        })
    }
}

/// Lists the paths a caller may attach, in order, until the byte budget or the
/// path cap. A missing file stays in the packet as `absent`. A symlink, an
/// oversized file, or a path outside the workspace is omitted rather than read.
pub fn prepare_context(root: &Path, paths: &[String], budget_bytes: usize) -> ContextPacket {
    let budget = if budget_bytes == 0 {
        CONTEXT_BUDGET
    } else {
        budget_bytes
    };
    let mut packet = ContextPacket {
        budget_bytes: budget,
        included: Vec::new(),
        omitted: Vec::new(),
    };
    let Ok(resolved_root) = fs::canonicalize(root) else {
        for path in paths {
            packet.omitted.push(ContextEntry {
                path: path.clone(),
                state: "omitted".to_string(),
                sha256: String::new(),
                bytes: 0,
                reason: "unavailable".to_string(),
            });
        }
        return packet;
    };

    let mut seen = HashSet::new();
    let mut used = 0usize;
    for path in paths {
        if packet.included.len() + packet.omitted.len() >= CONTEXT_PATH_CAP {
            packet.omitted.push(ContextEntry {
                path: path.clone(),
                state: "omitted".to_string(),
                sha256: String::new(),
                bytes: 0,
                reason: "over the path cap".to_string(),
            });
            continue;
        }
        let Some(name) = workspace_relative(&resolved_root, path) else {
            packet.omitted.push(ContextEntry {
                path: path.clone(),
                state: "omitted".to_string(),
                sha256: String::new(),
                bytes: 0,
                reason: "outside the workspace".to_string(),
            });
            continue;
        };
        if !seen.insert(name.clone()) {
            continue;
        }
        match fingerprint_file(&resolved_root, &name) {
            None => {
                packet.omitted.push(ContextEntry {
                    path: name,
                    state: "omitted".to_string(),
                    sha256: String::new(),
                    bytes: 0,
                    reason: "unavailable".to_string(),
                });
            }
            Some(mut item) => {
                if item.state == "file" {
                    let Some(size) = regular_size(&resolved_root, &name) else {
                        packet.omitted.push(ContextEntry {
                            path: name,
                            state: "omitted".to_string(),
                            sha256: String::new(),
                            bytes: 0,
                            reason: "unavailable".to_string(),
                        });
                        continue;
                    };
                    if used + size > budget {
                        packet.omitted.push(ContextEntry {
                            path: name,
                            state: "omitted".to_string(),
                            sha256: item.sha256,
                            bytes: size,
                            reason: "over the byte budget".to_string(),
                        });
                        continue;
                    }
                    used += size;
                    item.bytes = size;
                }
                packet.included.push(item);
            }
        }
    }
    packet
}

fn workspace_relative(resolved_root: &Path, raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        resolved_root.join(p)
    };
    let normalized = lexical_normalize(&candidate);
    let rel = normalized.strip_prefix(resolved_root).ok()?;
    let rel_str = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => os.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if rel_str.is_empty() {
        None
    } else {
        Some(rel_str)
    }
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn fingerprint_file(resolved_root: &Path, name: &str) -> Option<ContextEntry> {
    let mut current = resolved_root.to_path_buf();
    let mut last_meta = None;
    for part in name.split('/') {
        current = current.join(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return None;
                }
                last_meta = Some(meta);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Some(ContextEntry {
                    path: name.to_string(),
                    state: "absent".to_string(),
                    sha256: String::new(),
                    bytes: 0,
                    reason: String::new(),
                });
            }
            Err(_) => return None,
        }
    }
    let meta = last_meta?;
    if !meta.file_type().is_file() || meta.len() > REVISION_MAX_BYTES {
        return None;
    }
    let bytes = fs::read(&current).ok()?;
    Some(ContextEntry {
        path: name.to_string(),
        state: "file".to_string(),
        sha256: sha256_hex(&bytes),
        bytes: 0,
        reason: String::new(),
    })
}

fn regular_size(resolved_root: &Path, name: &str) -> Option<usize> {
    let mut current = resolved_root.to_path_buf();
    let mut last_meta = None;
    for part in name.split('/') {
        current = current.join(part);
        let meta = fs::symlink_metadata(&current).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        last_meta = Some(meta);
    }
    let meta = last_meta?;
    if !meta.file_type().is_file() || meta.len() > REVISION_MAX_BYTES {
        return None;
    }
    usize::try_from(meta.len()).ok()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn pass_claim_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?im)(?:^|[.!?。]\s*)(?:all |the )?(?:tests|checks|test suite) (?:have |has )?passed\b|测试已经通过|测试已通过|验收已经通过|验收已通过",
        )
        .expect("valid regex")
    })
}

fn edit_claim_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:I(?:'ve| have)? (?:updated|modified|edited|wrote|created)|我(?:已经|已)?(?:修改了|更新了|写入了|写了|创建了))(?:[^.\n。]|\.[A-Za-z0-9]){0,80}",
        )
        .expect("valid regex")
    })
}

fn file_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:[\w.-]+/)*[\w.-]+\.[A-Za-z][A-Za-z0-9]{0,7}").expect("valid regex")
    })
}

pub fn claim_locale_zh(answer: &str) -> bool {
    let mut latin = 0usize;
    let mut cjk = 0usize;
    for ch in answer.chars() {
        if ch.is_ascii_alphabetic() {
            latin += 1;
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        }
    }
    cjk > latin
}

pub fn claim_note_header_for(answer: &str) -> &'static str {
    if claim_locale_zh(answer) {
        CLAIM_NOTE_HEADER_ZH
    } else {
        CLAIM_NOTE_HEADER_EN
    }
}

pub fn checks_support_pass(report: &EvidenceReport) -> bool {
    if report.verified != Some(true) || !report.not_run.is_empty() || report.checks.is_empty() {
        return false;
    }
    report.checks.iter().all(|c| c.passed)
}

pub fn wrote_path(report: &EvidenceReport, token: &str) -> bool {
    let token_slash = token.replace('\\', "/");
    for path in &report.changed_paths {
        let name = path.replace('\\', "/");
        if name == token_slash || name.ends_with(&format!("/{token_slash}")) {
            return true;
        }
        if !token_slash.contains('/')
            && Path::new(&name)
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|base| base == token_slash)
        {
            return true;
        }
    }
    false
}

/// Lists hard claims in `answer` that the evidence report does not support.
/// Ordinary prose without those claims produces none.
pub fn claim_findings(
    answer: &str,
    report: &EvidenceReport,
    figures: &BTreeSet<String>,
) -> Vec<String> {
    let zh = claim_locale_zh(answer);
    let mut out = Vec::new();
    if pass_claim_re().is_match(answer) && !checks_support_pass(report) {
        out.push(if zh {
            "回答说检查已通过，这次没有完整通过的验收。".to_string()
        } else {
            "The answer says checks passed, but this turn has no fully passing acceptance."
                .to_string()
        });
    }

    let mut seen = HashSet::new();
    for sentence in edit_claim_re().find_iter(answer) {
        for m in file_token_re().find_iter(sentence.as_str()) {
            let token = m.as_str();
            if !seen.insert(token.to_string()) || wrote_path(report, token) {
                continue;
            }
            out.push(if zh {
                format!("回答说写过 `{token}`，记录里没有这个文件的写入。")
            } else {
                format!(
                    "The answer says it wrote `{token}`, but there is no write record for that file."
                )
            });
            if out.len() >= 8 {
                return out;
            }
        }
    }

    for figure in finance_claim_numbers(answer, !figures.is_empty()) {
        if out.len() >= 8 {
            break;
        }
        if finance_figure_known(figures, &figure) {
            continue;
        }
        out.push(if zh {
            format!("回答里的 {figure} 不是这次金融工具返回的数字。")
        } else {
            format!(
                "The figure {figure} in the answer was not returned by a finance tool this turn."
            )
        });
    }
    out
}

/// Leaves the model's words in place and appends a note when a hard claim has
/// no record. A turn with no evidence is unchanged.
pub fn annotate_claims(answer: &str, evidence: Option<&TurnEvidence>) -> String {
    let Some(ev) = evidence else {
        return answer.to_string();
    };
    if answer.contains(CLAIM_NOTE_HEADER_ZH) || answer.contains(CLAIM_NOTE_HEADER_EN) {
        return answer.to_string();
    }
    let findings = claim_findings(answer, &ev.report(), &ev.finance_figures);
    if findings.is_empty() {
        return answer.to_string();
    }
    let header = claim_note_header_for(answer);
    let mut out = answer.trim_end_matches('\n').to_string();
    out.push_str("\n\n");
    out.push_str(header);
    for finding in findings {
        out.push_str("\n- ");
        out.push_str(&finding);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn prepare_context_keeps_budget_and_drops_unsafe_paths() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("a.txt"), b"0123456789").expect("write a");
        fs::write(root.join("b.txt"), b"abcdefghij").expect("write b");

        let outside_dir = tempdir().expect("outside dir");
        let outside = outside_dir.path().join("secret.txt");
        fs::write(&outside, b"secret").expect("write outside");

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link.txt")).expect("symlink");

        let mut paths = vec![
            "a.txt".to_string(),
            "b.txt".to_string(),
            "missing.txt".to_string(),
        ];
        #[cfg(unix)]
        paths.push("link.txt".to_string());
        paths.push(outside.to_string_lossy().into_owned());
        paths.push("a.txt".to_string());

        let packet = prepare_context(root, &paths, 15);
        assert_eq!(packet.included.len(), 2);
        assert_eq!(packet.included[0].path, "a.txt");
        assert_eq!(packet.included[0].state, "file");
        assert_eq!(packet.included[0].bytes, 10);
        assert_eq!(packet.included[0].sha256, sha256_hex(b"0123456789"));
        assert_eq!(packet.included[1].path, "missing.txt");
        assert_eq!(packet.included[1].state, "absent");

        let reasons: HashMap<String, String> = packet
            .omitted
            .into_iter()
            .map(|item| (item.path, item.reason))
            .collect();
        assert_eq!(
            reasons.get("b.txt").map(String::as_str),
            Some("over the byte budget")
        );
        #[cfg(unix)]
        assert_eq!(
            reasons.get("link.txt").map(String::as_str),
            Some("unavailable")
        );
        assert_eq!(
            reasons
                .get(outside.to_string_lossy().as_ref())
                .map(String::as_str),
            Some("outside the workspace")
        );
    }

    #[test]
    fn prepare_context_stops_at_path_cap() {
        let dir = tempdir().expect("tempdir");
        let paths: Vec<String> = (0..=CONTEXT_PATH_CAP)
            .map(|i| format!("f{i}.txt"))
            .collect();
        let packet = prepare_context(dir.path(), &paths, CONTEXT_BUDGET);
        assert_eq!(packet.included.len(), CONTEXT_PATH_CAP);
        assert_eq!(packet.omitted.len(), 1);
        assert_eq!(packet.omitted[0].reason, "over the path cap");
    }

    #[test]
    fn claims_need_a_record() {
        let supported = EvidenceReport {
            verified: Some(true),
            checks: vec![CheckRecord {
                command: "cargo test".to_string(),
                passed: true,
            }],
            not_run: Vec::new(),
            changed_paths: vec!["app.py".to_string()],
        };
        assert!(claim_findings(
            "All tests passed.\nI updated app.py.",
            &supported,
            &BTreeSet::new()
        )
        .is_empty());

        let unsupported = EvidenceReport::default();
        let findings = claim_findings(
            "All tests passed. I updated app.py.",
            &unsupported,
            &BTreeSet::new(),
        );
        assert_eq!(findings.len(), 2);
        assert!(findings[0].contains("checks passed"));
        assert!(findings[1].contains("app.py"));
        assert!(claim_findings("Done.", &unsupported, &BTreeSet::new()).is_empty());
        assert!(claim_findings(
            "If the suite is green, ship.",
            &unsupported,
            &BTreeSet::new()
        )
        .is_empty());
    }

    #[test]
    fn unchanged_read_collapses_identical_digest() {
        let dir = tempdir().expect("tempdir");
        let mut ev = TurnEvidence::new(dir.path());
        let params = json!({"path": "note.txt"});
        let data = json!({"path": "note.txt", "content": "same bytes"});
        assert!(ev.collapse_unchanged_read(&params, &data).is_none());
        let collapsed = ev
            .collapse_unchanged_read(&params, &data)
            .expect("second read should collapse");
        assert!(collapsed.contains("unchanged since the earlier read in this turn"));
        assert!(collapsed.contains("bytes=10"));
    }

    #[test]
    fn verify_null_does_not_support_pass_claim() {
        let dir = tempdir().expect("tempdir");
        let mut ev = TurnEvidence::new(dir.path());
        ev.record_tool_result(
            "aria.verify.change",
            true,
            &json!({"content": r#"{"success":true,"verified":null,"acceptance":{"verified":null,"checks":[]}}"#}),
        );
        assert!(!checks_support_pass(&ev.report()));

        ev.record_tool_result(
            "aria.verify.change",
            true,
            &json!({"content": r#"{"success":true,"verified":true,"acceptance":{"verified":true,"checks":[{"command":"go test","passed":true,"exit_code":0}]}}"#}),
        );
        assert!(checks_support_pass(&ev.report()));
    }

    #[test]
    fn annotate_answer_appends_claims_and_provenance_in_english() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("app.py"), b"print('hi')").expect("write app");
        let mut ev = TurnEvidence::new(dir.path());
        ev.record_changed_file("app.py");
        ev.record_tool_result("read_file", true, &json!({"path": "app.py"}));
        let packet_json = ev.context_packet().to_json();
        assert_eq!(packet_json["included"][0]["path"], "app.py");

        ev.record_tool_result(
            "mcp__arthera-finance__financial_quote",
            true,
            &json!({
                "server": "arthera-finance",
                "tool": "financial_quote",
                "content": r#"{"success":true,"data":{"price":210.5},"provenance":{"source":"yfinance","verified":true,"market_quote":true}}"#
            }),
        );
        let annotated = ev.annotate_answer("AAPL is $199.");
        assert!(annotated.contains(CLAIM_NOTE_HEADER_EN));
        assert!(annotated.contains("199"));
        assert!(annotated.contains("yfinance (financial_quote) | verified | market quote"));
        assert!(!annotated.contains(CLAIM_NOTE_HEADER_ZH));
    }

    #[test]
    fn non_finance_coding_turn_does_not_append_finance_warning() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("parser.rs"), b"fn main() {}\n").expect("write parser");
        let mut ev = TurnEvidence::new(dir.path());
        ev.record_changed_file("parser.rs");
        ev.record_tool_result(
            "edit_file",
            true,
            &json!({"path": "parser.rs", "content": "fn main() {}\n"}),
        );
        ev.record_tool_result(
            "run_command",
            true,
            &json!({"command": "cargo test", "exit_code": 0}),
        );

        for answer in [
            "Fixed UTF-8 decoding in parser.rs.",
            "I updated parser.rs and kept the SHA-256 receipt check.",
            "修改了 parser.rs，UTF-8 解码已修复。",
        ] {
            let annotated = ev.annotate_answer(answer);
            assert_eq!(annotated, answer, "coding turn was annotated: {annotated}");
            assert!(!annotated.contains(CLAIM_NOTE_HEADER_ZH));
            assert!(!annotated.contains(CLAIM_NOTE_HEADER_EN));
            assert!(!annotated.contains("不是这次金融工具返回的数字"));
            assert!(!annotated.contains("was not returned by a finance tool"));
        }
    }

    #[test]
    fn delivery_report_v1_matches_schema_contract() {
        let schema: Value = serde_json::from_str(include_str!(
            "../../../../contracts/delivery-report.v1.schema.json"
        ))
        .expect("valid delivery-report v1 schema");
        let dir = tempdir().expect("tempdir");
        let mut ev = TurnEvidence::new(dir.path());
        ev.record_changed_file("src/lib.rs");
        ev.verified = Some(true);
        ev.checks.push(CheckRecord {
            command: "cargo test".to_string(),
            passed: true,
        });

        let report = ev.to_delivery_report_v1("done", "completed");
        for req in schema["required"].as_array().expect("required array") {
            let key = req.as_str().expect("required key");
            assert!(
                report.get(key).is_some(),
                "missing required delivery-report v1 key: {key}"
            );
        }
        let change = &report["changed"][0];
        for req in schema["$defs"]["change"]["required"]
            .as_array()
            .expect("change required")
        {
            let key = req.as_str().expect("change key");
            assert!(change.get(key).is_some(), "missing change key: {key}");
        }
        let check = &report["checks"][0];
        for req in schema["$defs"]["check"]["required"]
            .as_array()
            .expect("check required")
        {
            let key = req.as_str().expect("check key");
            assert!(check.get(key).is_some(), "missing check key: {key}");
        }
    }
}
