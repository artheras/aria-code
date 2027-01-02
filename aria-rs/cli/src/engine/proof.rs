//! Proof-Carrying Execution (`ExecutionProof` bundle + offline verification).
//!
//! Records SHA-256 hashes of modified files, executed commands/tests, generated
//! deliverables, and MCP tool invocations into `.aria/proofs/<run_id>.json` and
//! a human-readable `.aria/proofs/<run_id>.html` audit report.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChangeProof {
    pub path: String,
    pub op: String,
    pub sha256_after: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandProof {
    pub command: String,
    pub exit_code: i64,
    pub ok: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliverableProof {
    pub path: String,
    pub tool: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionProof {
    pub schema_version: String,
    pub run_id: String,
    pub created_at_epoch_s: u64,
    pub provider: String,
    pub model: String,
    pub workspace: String,
    pub files_changed: Vec<FileChangeProof>,
    pub commands_run: Vec<CommandProof>,
    pub deliverables: Vec<DeliverableProof>,
    pub mcp_tools_used: Vec<String>,
    pub verified: bool,
    pub proof_sha256: String,
}

impl ExecutionProof {
    pub fn to_json_value(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "run_id": self.run_id,
            "created_at_epoch_s": self.created_at_epoch_s,
            "provider": self.provider,
            "model": self.model,
            "workspace": self.workspace,
            "files_changed": self.files_changed.iter().map(|f| json!({
                "path": f.path,
                "op": f.op,
                "sha256_after": f.sha256_after,
                "bytes": f.bytes,
            })).collect::<Vec<_>>(),
            "commands_run": self.commands_run.iter().map(|c| json!({
                "command": c.command,
                "exit_code": c.exit_code,
                "ok": c.ok,
            })).collect::<Vec<_>>(),
            "deliverables": self.deliverables.iter().map(|d| json!({
                "path": d.path,
                "tool": d.tool,
                "sha256": d.sha256,
                "bytes": d.bytes,
            })).collect::<Vec<_>>(),
            "mcp_tools_used": self.mcp_tools_used,
            "verified": self.verified,
            "proof_sha256": self.proof_sha256,
        })
    }

    pub fn from_json_value(v: &Value) -> Result<Self, String> {
        let files_changed = v
            .get("files_changed")
            .and_then(Value::as_array)
            .ok_or("Missing files_changed array")?
            .iter()
            .map(|f| FileChangeProof {
                path: f
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                op: f.get("op").and_then(Value::as_str).unwrap_or("").to_owned(),
                sha256_after: f
                    .get("sha256_after")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                bytes: f.get("bytes").and_then(Value::as_u64).unwrap_or(0),
            })
            .collect();
        let commands_run = v
            .get("commands_run")
            .and_then(Value::as_array)
            .ok_or("Missing commands_run array")?
            .iter()
            .map(|c| CommandProof {
                command: c
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                exit_code: c.get("exit_code").and_then(Value::as_i64).unwrap_or(1),
                ok: c.get("ok").and_then(Value::as_bool).unwrap_or(false),
            })
            .collect();
        let deliverables = v
            .get("deliverables")
            .and_then(Value::as_array)
            .ok_or("Missing deliverables array")?
            .iter()
            .map(|d| DeliverableProof {
                path: d
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                tool: d
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                sha256: d
                    .get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                bytes: d.get("bytes").and_then(Value::as_u64).unwrap_or(0),
            })
            .collect();
        let mcp_tools_used = v
            .get("mcp_tools_used")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        Ok(Self {
            schema_version: v
                .get("schema_version")
                .and_then(Value::as_str)
                .unwrap_or("1.0")
                .to_owned(),
            run_id: v
                .get("run_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            created_at_epoch_s: v
                .get("created_at_epoch_s")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            provider: v
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            model: v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            workspace: v
                .get("workspace")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            files_changed,
            commands_run,
            deliverables,
            mcp_tools_used,
            verified: v.get("verified").and_then(Value::as_bool).unwrap_or(false),
            proof_sha256: v
                .get("proof_sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofVerificationReport {
    pub valid: bool,
    pub proof_path: String,
    pub proof_hash_ok: bool,
    pub checked_files: usize,
    pub mismatches: Vec<String>,
}

fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn hash_workspace_file(workspace: &Path, rel_or_abs: &str) -> Option<(String, String, u64)> {
    let candidate = Path::new(rel_or_abs);
    let abs = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        workspace.join(candidate)
    };
    let data = fs::read(&abs).ok()?;
    let rel = abs
        .strip_prefix(workspace)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| rel_or_abs.replace('\\', "/"));
    Some((rel, sha256_hex(&data), data.len() as u64))
}

fn compute_canonical_proof_hash(proof: &ExecutionProof) -> Result<String, String> {
    let mut clone = proof.clone();
    clone.proof_sha256.clear();
    let raw = serde_json::to_vec(&clone.to_json_value())
        .map_err(|e| format!("Serializing proof: {e}"))?;
    Ok(sha256_hex(&raw))
}

#[derive(Default, Debug)]
pub struct ProofCollector {
    files_changed: Vec<FileChangeProof>,
    commands_run: Vec<CommandProof>,
    deliverables: Vec<DeliverableProof>,
    mcp_tools_used: Vec<String>,
    verified: bool,
}

impl ProofCollector {
    pub fn has_evidence(&self) -> bool {
        !self.files_changed.is_empty()
            || !self.commands_run.is_empty()
            || !self.deliverables.is_empty()
    }

    pub fn record_tool_event(
        &mut self,
        workspace: &Path,
        tool_name: &str,
        args: &Value,
        output: &Value,
    ) {
        let (_, ok) = aria_core::tool_loop::command_outcome(output);
        if aria_core::tool_loop::tool_mutates(tool_name, args) {
            self.verified = false;
        }

        if tool_name.starts_with("mcp__") {
            let name = tool_name.to_owned();
            if !self.mcp_tools_used.contains(&name) {
                self.mcp_tools_used.push(name);
            }
        }

        if matches!(
            tool_name,
            "write_file" | "edit_file" | "multi_edit" | "restore_checkpoint"
        ) && ok
        {
            if let Some(p) = args
                .get("path")
                .and_then(Value::as_str)
                .or_else(|| output.get("path").and_then(Value::as_str))
            {
                if let Some((rel, digest, bytes)) = hash_workspace_file(workspace, p) {
                    if let Some(existing) = self.files_changed.iter_mut().find(|f| f.path == rel) {
                        existing.op = tool_name.to_owned();
                        existing.sha256_after = digest;
                        existing.bytes = bytes;
                    } else {
                        self.files_changed.push(FileChangeProof {
                            path: rel,
                            op: tool_name.to_owned(),
                            sha256_after: digest,
                            bytes,
                        });
                    }
                }
            }
        }

        if matches!(tool_name, "run_command" | "verify_workspace") {
            let cmd = args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or(tool_name)
                .to_owned();
            let (exit_code, ok) = aria_core::tool_loop::command_outcome(output);
            self.commands_run.push(CommandProof {
                command: cmd,
                exit_code,
                ok,
            });
            if tool_name == "verify_workspace" {
                self.verified = aria_core::tool_loop::verification_succeeded(output);
            }
        }

        if tool_name.contains("export")
            || tool_name.contains("doc_build")
            || tool_name.contains("career_prepare")
            || tool_name == "report"
        {
            if let Some(p) = output
                .get("output_path")
                .and_then(Value::as_str)
                .or_else(|| output.get("path").and_then(Value::as_str))
                .or_else(|| args.get("output_path").and_then(Value::as_str))
                .or_else(|| args.get("path").and_then(Value::as_str))
            {
                if let Some((rel, digest, bytes)) = hash_workspace_file(workspace, p) {
                    if !self.deliverables.iter().any(|d| d.path == rel) {
                        self.deliverables.push(DeliverableProof {
                            path: rel,
                            tool: tool_name.to_owned(),
                            sha256: digest,
                            bytes,
                        });
                    }
                }
            }
        }
    }

    pub fn finalize_and_save(
        &self,
        workspace: &Path,
        provider: &str,
        model: &str,
    ) -> Result<(PathBuf, PathBuf, ExecutionProof), String> {
        let ts = now_epoch_s();
        let run_id = format!("proof-{ts}-{}", std::process::id());
        let mut proof = ExecutionProof {
            schema_version: "1.0".into(),
            run_id: run_id.clone(),
            created_at_epoch_s: ts,
            provider: provider.to_owned(),
            model: model.to_owned(),
            workspace: workspace.display().to_string(),
            files_changed: self.files_changed.clone(),
            commands_run: self.commands_run.clone(),
            deliverables: self.deliverables.clone(),
            mcp_tools_used: self.mcp_tools_used.clone(),
            verified: self.verified,
            proof_sha256: String::new(),
        };
        proof.proof_sha256 = compute_canonical_proof_hash(&proof)?;

        let dir = workspace.join(".aria").join("proofs");
        fs::create_dir_all(&dir).map_err(|e| format!("Creating proofs dir: {e}"))?;
        let json_path = dir.join(format!("{run_id}.json"));
        let html_path = dir.join(format!("{run_id}.html"));
        let latest_path = dir.join("latest.json");

        let json_bytes = serde_json::to_vec_pretty(&proof.to_json_value())
            .map_err(|e| format!("Serializing ExecutionProof: {e}"))?;
        fs::write(&json_path, &json_bytes).map_err(|e| format!("Writing proof JSON: {e}"))?;
        fs::write(&latest_path, &json_bytes).map_err(|e| format!("Writing latest proof: {e}"))?;
        fs::write(&html_path, render_proof_html(&proof))
            .map_err(|e| format!("Writing proof HTML: {e}"))?;

        Ok((json_path, html_path, proof))
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_proof_html(proof: &ExecutionProof) -> String {
    let files_rows: String = proof
        .files_changed
        .iter()
        .map(|f| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
                escape_html(&f.path),
                escape_html(&f.op),
                f.bytes,
                escape_html(&f.sha256_after[..16.min(f.sha256_after.len())])
            )
        })
        .collect();
    let cmd_rows: String = proof
        .commands_run
        .iter()
        .map(|c| {
            format!(
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                escape_html(&c.command),
                c.exit_code,
                if c.ok { "PASS" } else { "FAIL" }
            )
        })
        .collect();
    let deliv_rows: String = proof
        .deliverables
        .iter()
        .map(|d| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
                escape_html(&d.path),
                escape_html(&d.tool),
                d.bytes,
                escape_html(&d.sha256[..16.min(d.sha256.len())])
            )
        })
        .collect();
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Aria Execution Proof {}</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:900px;margin:32px auto;padding:0 16px;color:#111827}}\
         table{{width:100%;border-collapse:collapse;margin:12px 0 24px}}th,td{{border:1px solid #e5e7eb;padding:8px 10px;text-align:left}}\
         th{{background:#f8fafc}}code{{background:#f1f5f9;padding:2px 6px;border-radius:4px}}</style></head>\
         <body><h1>Aria Code Execution Proof</h1>\
         <p><strong>Run ID:</strong> <code>{}</code> · <strong>Provider:</strong> {} / {} · <strong>Proof SHA-256:</strong> <code>{}</code></p>\
         <h2>Modified Files ({})</h2><table><tr><th>Path</th><th>Op</th><th>Bytes</th><th>SHA-256 (prefix)</th></tr>{}</table>\
         <h2>Commands &amp; Tests ({})</h2><table><tr><th>Command</th><th>Exit</th><th>Status</th></tr>{}</table>\
         <h2>Deliverables ({})</h2><table><tr><th>Path</th><th>Tool</th><th>Bytes</th><th>SHA-256 (prefix)</th></tr>{}</table>\
         </body></html>",
        escape_html(&proof.run_id),
        escape_html(&proof.run_id),
        escape_html(&proof.provider),
        escape_html(&proof.model),
        escape_html(&proof.proof_sha256[..16.min(proof.proof_sha256.len())]),
        proof.files_changed.len(),
        files_rows,
        proof.commands_run.len(),
        cmd_rows,
        proof.deliverables.len(),
        deliv_rows
    )
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => {
            out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned()))
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (idx, k) in keys.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_owned()));
                out.push(':');
                write_canonical_json(&map[*k], out);
            }
            out.push('}');
        }
    }
}

fn verify_cross_repo_receipt(
    proof_path: &Path,
    val: &Value,
    kind: &str,
) -> ProofVerificationReport {
    let mut unsigned = val.clone();
    if let Some(obj) = unsigned.as_object_mut() {
        obj.remove("receipt_sha256");
    }
    let mut canonical = String::new();
    write_canonical_json(&unsigned, &mut canonical);
    let computed_hash = sha256_hex(canonical.as_bytes());
    let recorded_hash = val["receipt_sha256"].as_str().unwrap_or("");
    let proof_hash_ok = !recorded_hash.is_empty() && recorded_hash == computed_hash;

    let mut mismatches = Vec::new();
    if !proof_hash_ok {
        mismatches.push(format!(
            "receipt_sha256 mismatch: recorded {recorded_hash}, computed {computed_hash}"
        ));
    }

    let mut checked_files = 0usize;
    if kind == "doc_proof" {
        if let (Some(out_path), Some(expected_sha)) = (
            val["output"]["path"].as_str(),
            val["output"]["sha256"].as_str(),
        ) {
            checked_files += 1;
            match fs::read(out_path) {
                Ok(bytes) => {
                    let actual_sha = sha256_hex(&bytes);
                    if actual_sha != expected_sha {
                        mismatches.push(format!(
                            "output {out_path} sha256 mismatch: expected {expected_sha}, got {actual_sha}"
                        ));
                    }
                }
                Err(_) => mismatches.push(format!("output file missing: {out_path}")),
            }
        } else {
            mismatches.push("doc_proof missing output.path or output.sha256".into());
        }
    } else if kind == "desktop_proof" && val["lease_released"].as_bool() != Some(true) {
        mismatches.push("desktop lease not released".into());
    }

    ProofVerificationReport {
        valid: proof_hash_ok && mismatches.is_empty(),
        proof_path: proof_path.display().to_string(),
        proof_hash_ok,
        checked_files,
        mismatches,
    }
}

/// Verify an existing `ExecutionProof`, `doc_proof`, or `desktop_proof` JSON file.
pub fn verify_proof_file(
    workspace: &Path,
    proof_path: &Path,
) -> Result<ProofVerificationReport, String> {
    let raw = fs::read_to_string(proof_path)
        .map_err(|e| format!("Reading proof {}: {e}", proof_path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Parsing proof {}: {e}", proof_path.display()))?;
    if let Some(kind @ ("doc_proof" | "desktop_proof")) = val.get("kind").and_then(Value::as_str) {
        return Ok(verify_cross_repo_receipt(proof_path, &val, kind));
    }
    let proof = ExecutionProof::from_json_value(&val)?;

    let expected_hash = compute_canonical_proof_hash(&proof)?;
    let proof_hash_ok = expected_hash == proof.proof_sha256;
    let mut mismatches = Vec::new();
    if !proof_hash_ok {
        mismatches.push(format!(
            "proof_sha256 mismatch: recorded {}, computed {}",
            proof.proof_sha256, expected_hash
        ));
    }

    let mut checked_files = 0usize;
    for f in &proof.files_changed {
        checked_files += 1;
        match hash_workspace_file(workspace, &f.path) {
            Some((_, actual_hash, _)) if actual_hash == f.sha256_after => {}
            Some((_, actual_hash, _)) => mismatches.push(format!(
                "file {} modified after proof: expected {}, got {}",
                f.path, f.sha256_after, actual_hash
            )),
            None => mismatches.push(format!("file {} missing from workspace", f.path)),
        }
    }
    for d in &proof.deliverables {
        checked_files += 1;
        match hash_workspace_file(workspace, &d.path) {
            Some((_, actual_hash, _)) if actual_hash == d.sha256 => {}
            Some((_, actual_hash, _)) => mismatches.push(format!(
                "deliverable {} modified after proof: expected {}, got {}",
                d.path, d.sha256, actual_hash
            )),
            None => mismatches.push(format!("deliverable {} missing from workspace", d.path)),
        }
    }

    Ok(ProofVerificationReport {
        valid: proof_hash_ok && mismatches.is_empty(),
        proof_path: proof_path.display().to_string(),
        proof_hash_ok,
        checked_files,
        mismatches,
    })
}

/// Render a concise, PR/delivery-ready Markdown Proof-of-Work summary from a saved proof JSON value.
pub fn render_proof_markdown_from_value(
    val: &Value,
    report: Option<&ProofVerificationReport>,
) -> String {
    let status = match report {
        Some(r) if r.valid => "verified",
        Some(_) => "INVALID",
        None if val["verified"].as_bool() == Some(true) => "verified",
        None => "unverified",
    };
    if let Some("doc_proof") = val.get("kind").and_then(Value::as_str) {
        let op = val["operation"].as_str().unwrap_or("unknown");
        let changed = val["changed"].as_bool().unwrap_or(false);
        let sha = val["receipt_sha256"].as_str().unwrap_or("");
        let mut out = format!(
            "## Document Proof of Work (`{op}`)\n\n\
- **Status**: `{status}`\n\
- **Changed**: `{changed}`\n\
- **Receipt SHA-256**: `{sha}`\n"
        );
        if let Some(r) = report {
            out.push_str(&format!(
                "- **Integrity Check**: `hash_ok={}`, `checked_files={}`, `mismatches={}`\n",
                r.proof_hash_ok,
                r.checked_files,
                r.mismatches.len()
            ));
        }
        if let Some(inp) = val.get("input").filter(|v| v.is_object()) {
            out.push_str(&format!(
                "\n- **Input**: `{}` ({} bytes, sha256 `{}`)\n",
                inp["path"].as_str().unwrap_or("?"),
                inp["bytes"].as_u64().unwrap_or(0),
                inp["sha256"].as_str().unwrap_or("")
            ));
        }
        out.push_str(&format!(
            "- **Output**: `{}` ({} bytes, sha256 `{}`)\n",
            val["output"]["path"].as_str().unwrap_or("?"),
            val["output"]["bytes"].as_u64().unwrap_or(0),
            val["output"]["sha256"].as_str().unwrap_or("")
        ));
        return out;
    }
    if let Some("desktop_proof") = val.get("kind").and_then(Value::as_str) {
        let op = val["operation"].as_str().unwrap_or("unknown");
        let broker = val["broker_id"].as_str().unwrap_or("unknown");
        let lease = val["lease_id"].as_str().unwrap_or("unknown");
        let released = val["lease_released"].as_bool().unwrap_or(false);
        let sha = val["receipt_sha256"].as_str().unwrap_or("");
        let mut out = format!(
            "## Desktop Proof of Work (`{op}`)\n\n\
- **Status**: `{status}`\n\
- **Broker**: `{broker}`\n\
- **Lease**: `{lease}` (`released={released}`)\n\
- **Receipt SHA-256**: `{sha}`\n"
        );
        if let Some(r) = report {
            out.push_str(&format!(
                "- **Integrity Check**: `hash_ok={}`, `mismatches={}`\n",
                r.proof_hash_ok,
                r.mismatches.len()
            ));
        }
        if let Some(steps) = val["steps"].as_array().filter(|s| !s.is_empty()) {
            out.push_str(&format!("\n### Steps ({})\n", steps.len()));
            for s in steps {
                out.push_str(&format!("- `{}`\n", s.as_str().unwrap_or("?")));
            }
        }
        if let Some(arts) = val["artifacts"].as_array().filter(|a| !a.is_empty()) {
            out.push_str(&format!("\n### Artifacts ({})\n", arts.len()));
            for a in arts {
                out.push_str(&format!(
                    "- `{}` ({} bytes, sha256 `{}`)\n",
                    a["label"].as_str().unwrap_or("?"),
                    a["bytes"].as_u64().unwrap_or(0),
                    a["sha256"].as_str().unwrap_or("")
                ));
            }
        }
        return out;
    }

    let run_id = val["run_id"].as_str().unwrap_or("unknown");
    let provider = val["provider"].as_str().unwrap_or("unknown");
    let model = val["model"].as_str().unwrap_or("unknown");
    let workspace = val["workspace"].as_str().unwrap_or(".");
    let proof_sha = val["proof_sha256"].as_str().unwrap_or("");
    let mut out = format!(
        "## Proof of Work (`{run_id}`)\n\n\
- **Status**: `{status}`\n\
- **Model**: `{provider}` / `{model}`\n\
- **Workspace**: `{workspace}`\n\
- **Proof SHA-256**: `{proof_sha}`\n"
    );
    if let Some(r) = report {
        out.push_str(&format!(
            "- **Integrity Check**: `hash_ok={}`, `checked_files={}`, `mismatches={}`\n",
            r.proof_hash_ok,
            r.checked_files,
            r.mismatches.len()
        ));
    }
    let files = val["files_changed"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    out.push_str(&format!("\n### Files Changed ({})\n", files.len()));
    if files.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for f in files {
            out.push_str(&format!(
                "- `{}` (`{}`, {} bytes, sha256 `{}`)\n",
                f["path"].as_str().unwrap_or("?"),
                f["op"].as_str().unwrap_or("edit"),
                f["bytes"].as_u64().unwrap_or(0),
                f["sha256_after"].as_str().unwrap_or("")
            ));
        }
    }
    let cmds = val["commands_run"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    out.push_str(&format!("\n### Commands Run ({})\n", cmds.len()));
    if cmds.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for c in cmds {
            let mark = if c["ok"].as_bool() == Some(true) {
                "PASS"
            } else {
                "FAIL"
            };
            let cmd_safe = super::redact::redact_secrets(c["command"].as_str().unwrap_or("?"));
            out.push_str(&format!(
                "- [{mark}] `{cmd_safe}` (exit `{}`)\n",
                c["exit_code"].as_i64().unwrap_or(-1)
            ));
        }
    }
    if let Some(deliv) = val["deliverables"].as_array().filter(|d| !d.is_empty()) {
        out.push_str(&format!("\n### Deliverables ({})\n", deliv.len()));
        for d in deliv {
            out.push_str(&format!(
                "- `{}` ({} bytes)\n",
                d["path"].as_str().unwrap_or("?"),
                d["bytes"].as_u64().unwrap_or(0)
            ));
        }
    }
    out.push_str("\n> Rollback: run `/rewind turn` to revert the latest turn's file edits and conversation history.\n");
    out
}

/// Render a concise, PR/delivery-ready Markdown Proof-of-Work summary for an `ExecutionProof`.
#[allow(dead_code)]
pub fn render_proof_markdown(proof: &ExecutionProof) -> String {
    render_proof_markdown_from_value(&proof.to_json_value(), None)
}

/// Aggregate and verify multiple `ExecutionProof`, `doc_proof`, or `desktop_proof` files.
pub fn verify_proof_bundle(workspace: &Path, paths: &[PathBuf]) -> Value {
    let mut items = Vec::with_capacity(paths.len());
    let mut passed = 0usize;
    for path in paths {
        let resolved = if path.is_absolute() {
            path.clone()
        } else {
            workspace.join(path)
        };
        let kind = fs::read_to_string(&resolved)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| {
                v.get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        v.get("run_id")
                            .and_then(Value::as_str)
                            .map(|_| "execution_proof".to_owned())
                    })
            })
            .unwrap_or_else(|| "unknown".to_owned());
        match verify_proof_file(workspace, &resolved) {
            Ok(report) => {
                if report.valid {
                    passed += 1;
                }
                items.push(json!({
                    "path": resolved.display().to_string(),
                    "kind": kind,
                    "valid": report.valid,
                    "hash_ok": report.proof_hash_ok,
                    "checked_files": report.checked_files,
                    "mismatches": report.mismatches,
                }));
            }
            Err(err) => {
                items.push(json!({
                    "path": resolved.display().to_string(),
                    "kind": kind,
                    "valid": false,
                    "hash_ok": false,
                    "checked_files": 0,
                    "mismatches": [err],
                }));
            }
        }
    }
    let total = items.len();
    json!({
        "schema_version": 1,
        "kind": "proof_bundle",
        "valid": total > 0 && passed == total,
        "passed": passed,
        "total": total,
        "items": items,
    })
}

/// Render a concise Markdown summary for a verified `proof_bundle` value.
pub fn render_proof_bundle_markdown(bundle: &Value) -> String {
    let valid = bundle["valid"].as_bool() == Some(true);
    let passed = bundle["passed"].as_u64().unwrap_or(0);
    let total = bundle["total"].as_u64().unwrap_or(0);
    let status = if valid { "VERIFIED" } else { "INVALID" };
    let mut out = format!(
        "## Proof Bundle ({status} — {passed}/{total})\n\n\
| Kind | Status | Checked Files | Path |\n\
|---|---|---:|---|\n"
    );
    if let Some(items) = bundle["items"].as_array() {
        for item in items {
            let st = if item["valid"].as_bool() == Some(true) {
                "PASS"
            } else {
                "FAIL"
            };
            out.push_str(&format!(
                "| `{}` | `{st}` | {} | `{}` |\n",
                item["kind"].as_str().unwrap_or("unknown"),
                item["checked_files"].as_u64().unwrap_or(0),
                item["path"].as_str().unwrap_or("?"),
            ));
        }
    }
    out
}

pub fn format_verification_report(report: &ProofVerificationReport) -> Value {
    json!({
        "valid": report.valid,
        "proof_path": report.proof_path,
        "proof_hash_ok": report.proof_hash_ok,
        "checked_files": report.checked_files,
        "mismatches": report.mismatches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_saves_and_verifies_proof_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::write(ws.join("src/app.rs"), "pub fn run() {}\n").unwrap();
        fs::write(ws.join("report.xlsx"), b"xlsx-bytes").unwrap();

        let mut collector = ProofCollector::default();
        collector.record_tool_event(
            ws,
            "edit_file",
            &json!({"path": "src/app.rs"}),
            &json!({"ok": true}),
        );
        collector.record_tool_event(
            ws,
            "run_command",
            &json!({"command": "cargo test"}),
            &json!({"ok": true, "exit_code": 0}),
        );
        collector.record_tool_event(
            ws,
            "export_xlsx",
            &json!({"output_path": "report.xlsx"}),
            &json!({"ok": true, "output_path": "report.xlsx"}),
        );

        let (json_path, html_path, proof) = collector
            .finalize_and_save(ws, "ollama", "qwen2.5-coder:7b")
            .unwrap();
        assert!(json_path.is_file());
        assert!(html_path.is_file());
        assert!(ws.join(".aria/proofs/latest.json").is_file());
        assert_eq!(proof.files_changed.len(), 1);
        assert_eq!(proof.deliverables.len(), 1);

        let ok_report = verify_proof_file(ws, &json_path).unwrap();
        assert!(ok_report.valid);
        assert!(ok_report.proof_hash_ok);
        assert_eq!(ok_report.checked_files, 2);

        // Tamper with workspace file -> verification must fail
        fs::write(ws.join("src/app.rs"), "pub fn run() { panic!(); }\n").unwrap();
        let tampered_file = verify_proof_file(ws, &json_path).unwrap();
        assert!(!tampered_file.valid);
        assert!(tampered_file.proof_hash_ok);
        assert_eq!(tampered_file.mismatches.len(), 1);

        // Restore file, tamper with proof JSON -> proof_hash_ok must fail
        fs::write(ws.join("src/app.rs"), "pub fn run() {}\n").unwrap();
        let mut altered = proof.clone();
        altered.verified = !altered.verified;
        fs::write(
            &json_path,
            serde_json::to_vec(&altered.to_json_value()).unwrap(),
        )
        .unwrap();
        let tampered_json = verify_proof_file(ws, &json_path).unwrap();
        assert!(!tampered_json.valid);
        assert!(!tampered_json.proof_hash_ok);

        let md = render_proof_markdown(&proof);
        assert!(md.contains("## Proof of Work"));
        assert!(md.contains("src/app.rs"));
        assert!(md.contains("/rewind turn"));
        assert!(md.contains(&proof.proof_sha256));
    }

    #[test]
    fn render_proof_markdown_from_value_covers_verified_invalid_and_missing_fields() {
        let val = json!({
            "run_id": "run-42",
            "verified": true,
            "provider": "ollama",
            "model": "qwen2.5:7b",
            "workspace": "/tmp/ws",
            "proof_sha256": "abc123",
            "files_changed": [
                {"path": "src/lib.rs", "op": "edit", "bytes": 120, "sha256_after": "def456"}
            ],
            "commands_run": [
                {"command": "cargo test", "ok": true, "exit_code": 0},
                {"command": "cargo lint", "ok": false, "exit_code": 1}
            ],
            "deliverables": [
                {"path": "out.csv", "bytes": 512}
            ]
        });

        let ok_report = ProofVerificationReport {
            valid: true,
            proof_path: "/tmp/ws/.aria/proofs/run-42.json".into(),
            proof_hash_ok: true,
            checked_files: 2,
            mismatches: vec![],
        };
        let md_ok = render_proof_markdown_from_value(&val, Some(&ok_report));
        assert!(md_ok.contains("## Proof of Work (`run-42`)"));
        assert!(md_ok.contains("- **Status**: `verified`"));
        assert!(md_ok.contains("`hash_ok=true`, `checked_files=2`, `mismatches=0`"));
        assert!(md_ok.contains("- `src/lib.rs` (`edit`, 120 bytes, sha256 `def456`)"));
        assert!(md_ok.contains("- [PASS] `cargo test` (exit `0`)"));
        assert!(md_ok.contains("- [FAIL] `cargo lint` (exit `1`)"));
        assert!(md_ok.contains("### Deliverables (1)"));
        assert!(md_ok.contains("- `out.csv` (512 bytes)"));

        let bad_report = ProofVerificationReport {
            valid: false,
            proof_path: "/tmp/ws/.aria/proofs/run-42.json".into(),
            proof_hash_ok: false,
            checked_files: 2,
            mismatches: vec!["proof_sha256 mismatch".into()],
        };
        let md_bad = render_proof_markdown_from_value(&val, Some(&bad_report));
        assert!(md_bad.contains("- **Status**: `INVALID`"));
        assert!(md_bad.contains("`hash_ok=false`, `checked_files=2`, `mismatches=1`"));

        let minimal = json!({});
        let md_min = render_proof_markdown_from_value(&minimal, None);
        assert!(md_min.contains("## Proof of Work (`unknown`)"));
        assert!(md_min.contains("- **Status**: `unverified`"));
        assert!(md_min.contains("### Files Changed (0)\n- (none)\n"));
        assert!(md_min.contains("### Commands Run (0)\n- (none)\n"));
        assert!(!md_min.contains("### Deliverables"));
    }

    #[test]
    fn verifies_doc_proof_and_desktop_proof_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let out_file = ws.join("out.docx");
        fs::write(&out_file, b"doc-bytes").unwrap();
        let out_sha = sha256_hex(b"doc-bytes");
        let mut doc_receipt = json!({
            "schema_version": 1,
            "kind": "doc_proof",
            "operation": "docx_replace_text",
            "output": { "path": out_file.to_string_lossy(), "bytes": 9, "sha256": out_sha }
        });
        let mut canon = String::new();
        write_canonical_json(&doc_receipt, &mut canon);
        doc_receipt["receipt_sha256"] = json!(sha256_hex(canon.as_bytes()));
        let doc_path = ws.join("doc_proof.json");
        fs::write(&doc_path, serde_json::to_vec(&doc_receipt).unwrap()).unwrap();

        let ok_doc = verify_proof_file(ws, &doc_path).unwrap();
        assert!(ok_doc.valid);
        assert!(ok_doc.proof_hash_ok);
        assert_eq!(ok_doc.checked_files, 1);
        let doc_md = render_proof_markdown_from_value(&doc_receipt, Some(&ok_doc));
        assert!(doc_md.contains("## Document Proof of Work (`docx_replace_text`)"));
        assert!(doc_md.contains("- **Status**: `verified`"));

        fs::write(&out_file, b"tampered").unwrap();
        let bad_doc = verify_proof_file(ws, &doc_path).unwrap();
        assert!(!bad_doc.valid);
        assert!(bad_doc.proof_hash_ok);

        let mut desk_receipt = json!({
            "schema_version": 1,
            "kind": "desktop_proof",
            "operation": "click",
            "lease_released": false
        });
        let mut dcanon = String::new();
        write_canonical_json(&desk_receipt, &mut dcanon);
        desk_receipt["receipt_sha256"] = json!(sha256_hex(dcanon.as_bytes()));
        let desk_path = ws.join("desktop_proof.json");
        fs::write(&desk_path, serde_json::to_vec(&desk_receipt).unwrap()).unwrap();

        let bad_lease = verify_proof_file(ws, &desk_path).unwrap();
        assert!(!bad_lease.valid);
        assert!(bad_lease.proof_hash_ok);
        assert!(bad_lease
            .mismatches
            .iter()
            .any(|m| m.contains("lease not released")));
        let desk_md = render_proof_markdown_from_value(&desk_receipt, Some(&bad_lease));
        assert!(desk_md.contains("## Desktop Proof of Work (`click`)"));
        assert!(desk_md.contains("- **Status**: `INVALID`"));
        assert!(desk_md.contains("released=false"));

        // Restore output file and verify bundle aggregation
        fs::write(&out_file, b"doc-bytes").unwrap();
        let bundle = verify_proof_bundle(ws, &[doc_path, desk_path]);
        assert_eq!(bundle["kind"], "proof_bundle");
        assert_eq!(bundle["total"], 2);
        assert_eq!(bundle["passed"], 1);
        assert_eq!(bundle["valid"], false);
        let bmd = render_proof_bundle_markdown(&bundle);
        assert!(bmd.contains("## Proof Bundle (INVALID — 1/2)"));
        assert!(bmd.contains("| `doc_proof` | `PASS` |"));
        assert!(bmd.contains("| `desktop_proof` | `FAIL` |"));
    }
}
