//! Native Rust MCP stdio JSON-RPC 2.0 server (`aria-native mcp-serve`).
//!
//! Exposes `aria-code` workspace tools over MCP stdio without requiring Python.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{audit, compact, license, proof, report, skills, sql_readonly, tools};

const PROTOCOL_VERSION: &str = "2024-11-05";

fn is_read_only_tool(name: &str) -> bool {
    matches!(
        name,
        "list_files"
            | "read_file"
            | "search_code"
            | "git_status"
            | "git_diff"
            | "git_log"
            | "find_symbol"
            | "repo_map"
            | "glob_files"
            | "project_scan"
            | "sql_query_readonly"
            | "verify_proof"
            | "get_clean_handoff"
            | "risk_policy_check"
            | "solve_spatial_constraints"
            | "inspect_3d_asset"
            | "price_option"
            | "optimize_portfolio"
            | "run_backtest"
            | "dcf_valuation"
            | "risk_metrics"
            | "wacc_valuation"
            | "peer_comps"
            | "inspect_data"
            | "aggregate_data"
    )
}

fn get_clean_handoff_schema() -> Value {
    json!({
        "name": "get_clean_handoff",
        "description": "Load a saved clean-slate context handoff bundle (.aria/handoffs/latest.json or by handoff_id) merged with live workspace git state so a fresh chat session on any platform can resume without context rot.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "handoff_id": { "type": "string", "description": "Optional handoff ID (defaults to 'latest')" }
            }
        },
        "annotations": {
            "readOnlyHint": true
        }
    })
}

fn save_context_handoff_schema() -> Value {
    json!({
        "name": "save_context_handoff",
        "description": "Persist a clean-slate context handoff anchor (.aria/handoffs/latest.json) capturing goal, decisions, verified facts, modified files, open issues, and next steps so a new chat window can resume at turn-1 clarity.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "goal": { "type": "string", "description": "Current objective to carry into the next clean session" },
                "handoff_id": { "type": "string", "description": "Optional identifier for this handoff snapshot" },
                "source_platform": { "type": "string", "description": "Originating client/platform (e.g. cursor, claude-code, windsurf, aria-code)" },
                "decisions": { "type": "array", "items": { "type": "string" }, "description": "Key architectural or implementation decisions already locked in" },
                "verified_facts": { "type": "array", "items": { "type": "string" }, "description": "Confirmed test results, file paths, or constraints" },
                "modified_files": { "type": "array", "items": { "type": "string" }, "description": "Workspace files modified so far" },
                "open_issues": { "type": "array", "items": { "type": "string" }, "description": "Remaining failures, blockers, or edge cases" },
                "next_steps": { "type": "array", "items": { "type": "string" }, "description": "Ordered next actions for the fresh session" }
            },
            "required": ["goal"]
        },
        "annotations": {
            "readOnlyHint": false
        }
    })
}

fn verify_proof_schema() -> Value {
    json!({
        "name": "verify_proof",
        "description": "Verify an Aria ExecutionProof JSON bundle (.aria/proofs/latest.json or specified relative path) against its canonical SHA-256 and workspace files.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Optional relative path to a proof JSON file (defaults to .aria/proofs/latest.json)" }
            }
        },
        "annotations": {
            "readOnlyHint": true
        }
    })
}

fn export_report_schema() -> Value {
    json!({
        "name": "export_report",
        "description": "Export a workspace Markdown file to HTML, PDF, Word (.docx), PowerPoint (.pptx), or Excel (.xlsx).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "input_path": { "type": "string", "description": "Relative path to the source Markdown file" },
                "output_path": { "type": "string", "description": "Relative destination path ending in .html, .pdf, .docx, .pptx, or .xlsx" }
            },
            "required": ["input_path", "output_path"]
        },
        "annotations": {
            "readOnlyHint": false
        }
    })
}

fn sql_query_readonly_schema() -> Value {
    json!({
        "name": "sql_query_readonly",
        "description": "Execute a read-only SQL query (SELECT/WITH/EXPLAIN/PRAGMA) against a workspace SQLite database.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "db": { "type": "string", "description": "Relative path to the SQLite file inside the workspace" },
                "sql": { "type": "string", "description": "Read-only SQL statement" },
                "max_rows": { "type": "integer", "description": "Maximum rows to return (1-500, default 100)" }
            },
            "required": ["db", "sql"]
        },
        "annotations": {
            "readOnlyHint": true
        }
    })
}

pub fn verify_external_license(
    token: Option<&str>,
    secret: Option<&str>,
    expected_package: Option<&str>,
    now_secs: u64,
) -> Result<(), String> {
    let secret = secret.map(str::trim).filter(|s| !s.is_empty());
    let Some(secret) = secret else {
        return Ok(());
    };
    let token = token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "ARIA_LICENSE_KEY is required when ARIA_LICENSE_SECRET is set".to_string()
        })?;
    license::verify_license(token, secret, expected_package, now_secs).map(|_| ())
}

fn check_env_license() -> Result<(), String> {
    let token = std::env::var("ARIA_LICENSE_KEY").ok();
    let secret = std::env::var("ARIA_LICENSE_SECRET").ok();
    let pkg = std::env::var("ARIA_LICENSE_PACKAGE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    verify_external_license(
        token.as_deref(),
        secret.as_deref(),
        pkg.as_deref(),
        audit::now_unix_secs(),
    )
}

fn record_mcp_audit(workspace: &Path, tool_name: &str, approved: bool, outcome: &str) {
    let actor = std::env::var("ARIA_MCP_ACTOR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mcp-client".to_string());
    let event = audit::AuditEvent {
        timestamp_secs: audit::now_unix_secs(),
        actor,
        package: "aria-native-mcp".to_string(),
        action: "mcp_tools_call".to_string(),
        tool: Some(tool_name.to_string()),
        approved,
        outcome: outcome.to_string(),
    };
    let _ = audit::record_audit_event(workspace, &event);
}

pub fn mcp_tools_list(allow_write: bool) -> Vec<Value> {
    let schemas = tools::tool_schemas();
    let mut out: Vec<Value> = schemas
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| {
                    let func = entry.get("function")?;
                    let name = func.get("name")?.as_str()?;
                    let read_only = is_read_only_tool(name);
                    if !allow_write && !read_only {
                        return None;
                    }
                    let description = func.get("description").and_then(Value::as_str).unwrap_or("");
                    let description = if name == "export_xlsx" {
                        format!("{description} Creates a new workbook and never overwrites an existing file.")
                    } else {
                        description.to_owned()
                    };
                    Some(json!({
                        "name": name,
                        "description": description,
                        "inputSchema": func.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object"})),
                        "annotations": {
                            "readOnlyHint": read_only
                        }
                    }))
                })
                .collect()
        })
        .unwrap_or_default();
    out.push(sql_query_readonly_schema());
    out.push(verify_proof_schema());
    out.push(get_clean_handoff_schema());
    if allow_write {
        out.push(export_report_schema());
        out.push(save_context_handoff_schema());
    }
    out
}

pub fn handle_jsonrpc_request(req: &Value, workspace: &Path, allow_write: bool) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications (no id) must not emit a response.
    let id = id?;

    let response = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "skills": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "aria-native",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": mcp_tools_list(allow_write)
            }
        }),
        "skills/list" => {
            let discovered: Vec<Value> = skills::discover_skills(workspace)
                .into_iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "description": s.description,
                        "scope": s.scope,
                        "path": s.path.display().to_string(),
                    })
                })
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "skills": discovered
                }
            })
        }
        "skills/get" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if name.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "Missing skill name" }
                })
            } else if let Some(skill) = skills::discover_skills(workspace)
                .into_iter()
                .find(|s| s.name == name)
            {
                match std::fs::read_to_string(&skill.path) {
                    Ok(content) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "skill": {
                                "name": skill.name,
                                "description": skill.description,
                                "scope": skill.scope,
                                "path": skill.path.display().to_string(),
                                "content": content,
                            }
                        }
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": format!("Failed to read skill: {err}") }
                    }),
                }
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": format!("Skill not found: {name}") }
                })
            }
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": "Missing tool name" }
                })
            } else if let Err(msg) = check_env_license() {
                record_mcp_audit(workspace, name, false, &format!("denied: {msg}"));
                let payload = json!({ "ok": false, "error": msg });
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": payload.to_string() }],
                        "isError": true
                    }
                })
            } else {
                let result = if name == "sql_query_readonly" {
                    let db = args.get("db").and_then(Value::as_str).unwrap_or("");
                    let sql = args.get("sql").and_then(Value::as_str).unwrap_or("");
                    let max_rows =
                        args.get("max_rows").and_then(Value::as_u64).unwrap_or(100) as usize;
                    match sql_readonly::query_sqlite_readonly(workspace, db, sql, max_rows) {
                        Ok(data) => json!({ "ok": true, "data": data }),
                        Err(err) => json!({ "ok": false, "error": err }),
                    }
                } else if name == "verify_proof" {
                    let rel = args
                        .get("path")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(".aria/proofs/latest.json");
                    match tools::resolve_read_path(workspace, rel) {
                        Ok(abs_path) => match proof::verify_proof_file(workspace, &abs_path) {
                            Ok(report) => json!({
                                "ok": report.valid,
                                "report": proof::format_verification_report(&report),
                            }),
                            Err(err) => json!({ "ok": false, "error": err }),
                        },
                        Err(err) => json!({ "ok": false, "error": err }),
                    }
                } else if name == "get_clean_handoff" {
                    let handoff_id = args.get("handoff_id").and_then(Value::as_str);
                    match compact::load_context_handoff(workspace, handoff_id) {
                        Ok(payload) => payload,
                        Err(err) => json!({ "ok": false, "error": err }),
                    }
                } else if name == "save_context_handoff" {
                    if !allow_write {
                        json!({ "ok": false, "error": "save_context_handoff requires --allow-write" })
                    } else {
                        match compact::save_context_handoff(workspace, &args) {
                            Ok(payload) => payload,
                            Err(err) => json!({ "ok": false, "error": err }),
                        }
                    }
                } else if name == "export_report" {
                    if !allow_write {
                        json!({ "ok": false, "error": "export_report requires --allow-write" })
                    } else {
                        let in_rel = args.get("input_path").and_then(Value::as_str).unwrap_or("");
                        let out_rel = args
                            .get("output_path")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        match (
                            tools::resolve_read_path(workspace, in_rel),
                            tools::resolve_workspace_path(workspace, out_rel),
                        ) {
                            (Ok(abs_in), Ok(abs_out)) => {
                                let ext = abs_out
                                    .extension()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("html")
                                    .to_ascii_lowercase();
                                let res = match ext.as_str() {
                                    "xlsx" => {
                                        report::export_markdown_xlsx(workspace, &abs_in, &abs_out)
                                    }
                                    "pptx" => {
                                        report::export_markdown_pptx(workspace, &abs_in, &abs_out)
                                    }
                                    "docx" => {
                                        report::export_markdown_docx(workspace, &abs_in, &abs_out)
                                    }
                                    "pdf" => report::export_markdown_report(
                                        workspace, &abs_in, &abs_out, true, false,
                                    ),
                                    _ => report::export_markdown_report(
                                        workspace, &abs_in, &abs_out, false, false,
                                    ),
                                };
                                match res {
                                    Ok(written) => {
                                        json!({ "ok": true, "path": written.display().to_string(), "format": ext })
                                    }
                                    Err(err) => json!({ "ok": false, "error": err }),
                                }
                            }
                            (Err(e), _) | (_, Err(e)) => json!({ "ok": false, "error": e }),
                        }
                    }
                } else {
                    tools::execute_mcp_tool(workspace, name, &args, allow_write)
                };
                let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                record_mcp_audit(workspace, name, ok, if ok { "ok" } else { "error" });
                let text =
                    serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string());
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": !ok
                    }
                })
            }
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    };

    Some(response)
}

pub fn serve_stdio_with_io<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    workspace: &Path,
    allow_write: bool,
) -> Result<(), String> {
    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("MCP stdin read error: {e}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_jsonrpc_request(&req, workspace, allow_write),
            Err(err) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {err}") }
            })),
        };
        if let Some(payload) = resp {
            let encoded = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
            writeln!(writer, "{encoded}").map_err(|e| format!("MCP stdout write error: {e}"))?;
            writer
                .flush()
                .map_err(|e| format!("MCP stdout flush error: {e}"))?;
        }
    }
    Ok(())
}

pub fn serve_stdio(workspace: &Path, allow_write: bool) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_stdio_with_io(stdin.lock(), stdout.lock(), workspace, allow_write)
}

#[derive(Clone)]
struct PendingAuthCode {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    scope: String,
    expires_at: u64,
}

#[derive(Default)]
struct OAuthPkceStore {
    codes: HashMap<String, PendingAuthCode>,
    tokens: HashMap<String, u64>,
    counter: u64,
}

fn oauth_store() -> &'static Mutex<OAuthPkceStore> {
    static STORE: OnceLock<Mutex<OAuthPkceStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(OAuthPkceStore::default()))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn next_random_hex(prefix: &str, seq: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(now_unix().to_le_bytes());
    format!("{prefix}_{:x}", hasher.finalize())
}

fn parse_query_or_form(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in raw.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let key = url_decode_component(k.trim());
        let val = url_decode_component(v.trim());
        if !key.is_empty() {
            out.insert(key, val);
        }
    }
    out
}

fn url_decode_component(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn verify_pkce_s256(code_verifier: &str, code_challenge: &str) -> bool {
    if code_verifier.len() < 43 || code_verifier.len() > 128 {
        return false;
    }
    let digest = Sha256::digest(code_verifier.as_bytes());
    let computed = URL_SAFE_NO_PAD.encode(digest);
    computed == code_challenge
}

fn handle_oauth_authorize(path: &str, body: &str) -> (u16, String) {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut params = parse_query_or_form(query);
    if !body.trim().is_empty() {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(body) {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    params.insert(k, s.to_owned());
                }
            }
        } else {
            for (k, v) in parse_query_or_form(body) {
                params.insert(k, v);
            }
        }
    }
    let client_id = params.get("client_id").cloned().unwrap_or_default();
    let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
    let code_challenge = params.get("code_challenge").cloned().unwrap_or_default();
    let method = params
        .get("code_challenge_method")
        .map(String::as_str)
        .unwrap_or("S256");
    let state = params.get("state").cloned().unwrap_or_default();
    let scope = params
        .get("scope")
        .cloned()
        .unwrap_or_else(|| "mcp".to_owned());

    if client_id.trim().is_empty()
        || redirect_uri.trim().is_empty()
        || code_challenge.trim().is_empty()
    {
        return (
            400,
            json!({ "error": "invalid_request", "error_description": "client_id, redirect_uri, and code_challenge are required" }).to_string(),
        );
    }
    if method != "S256" {
        return (
            400,
            json!({ "error": "invalid_request", "error_description": "only S256 code_challenge_method is supported" }).to_string(),
        );
    }

    let Ok(mut store) = oauth_store().lock() else {
        return (500, json!({ "error": "server_error" }).to_string());
    };
    store.counter += 1;
    let code = next_random_hex("ac", store.counter);
    store.codes.insert(
        code.clone(),
        PendingAuthCode {
            client_id,
            redirect_uri: redirect_uri.clone(),
            code_challenge,
            scope,
            expires_at: now_unix() + 300,
        },
    );
    let sep = if redirect_uri.contains('?') { '&' } else { '?' };
    let redirect_to = if state.is_empty() {
        format!("{redirect_uri}{sep}code={code}")
    } else {
        format!("{redirect_uri}{sep}code={code}&state={state}")
    };
    (
        200,
        json!({
            "ok": true,
            "code": code,
            "state": state,
            "redirect_to": redirect_to,
        })
        .to_string(),
    )
}

fn handle_oauth_token(body: &str) -> (u16, String) {
    let mut params = HashMap::new();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(body.trim()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                params.insert(k, s.to_owned());
            }
        }
    } else {
        params = parse_query_or_form(body.trim());
    }
    if params.get("grant_type").map(String::as_str) != Some("authorization_code") {
        return (
            400,
            json!({ "error": "unsupported_grant_type" }).to_string(),
        );
    }
    let code = params.get("code").map(String::as_str).unwrap_or("");
    let verifier = params
        .get("code_verifier")
        .map(String::as_str)
        .unwrap_or("");
    let redirect_uri = params.get("redirect_uri").map(String::as_str).unwrap_or("");
    let client_id = params.get("client_id").map(String::as_str).unwrap_or("");

    let Ok(mut store) = oauth_store().lock() else {
        return (500, json!({ "error": "server_error" }).to_string());
    };
    let Some(pending) = store.codes.remove(code) else {
        return (400, json!({ "error": "invalid_grant" }).to_string());
    };
    if now_unix() > pending.expires_at
        || (!client_id.is_empty() && client_id != pending.client_id)
        || (!redirect_uri.is_empty() && redirect_uri != pending.redirect_uri)
        || !verify_pkce_s256(verifier, &pending.code_challenge)
    {
        return (
            400,
            json!({ "error": "invalid_grant", "error_description": "PKCE verification failed" })
                .to_string(),
        );
    }
    store.counter += 1;
    let token = next_random_hex("at", store.counter);
    store.tokens.insert(token.clone(), now_unix() + 3600);
    (
        200,
        json!({
            "access_token": token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": pending.scope,
        })
        .to_string(),
    )
}

fn is_valid_oauth_token(token: &str) -> bool {
    let Ok(mut store) = oauth_store().lock() else {
        return false;
    };
    let now = now_unix();
    store.tokens.retain(|_, exp| *exp >= now);
    store.tokens.contains_key(token)
}

pub fn handle_http_request(
    method: &str,
    path: &str,
    auth_header: Option<&str>,
    body: &str,
    workspace: &Path,
    allow_write: bool,
    expected_bearer: Option<&str>,
) -> (u16, String) {
    let clean_path = path.split('?').next().unwrap_or(path);
    if method == "GET" && clean_path == "/healthz" {
        return (
            200,
            json!({ "ok": true, "server": "aria-native" }).to_string(),
        );
    }
    if method == "GET" && clean_path == "/.well-known/oauth-authorization-server" {
        return (
            200,
            json!({
                "authorization_endpoint": "/oauth/authorize",
                "token_endpoint": "/oauth/token",
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code"],
                "code_challenge_methods_supported": ["S256"],
            })
            .to_string(),
        );
    }
    if (method == "GET" || method == "POST") && clean_path == "/oauth/authorize" {
        return handle_oauth_authorize(path, body);
    }
    if method == "POST" && clean_path == "/oauth/token" {
        return handle_oauth_token(body);
    }
    if clean_path != "/mcp" && clean_path != "/" {
        return (404, json!({ "error": "Not Found" }).to_string());
    }
    if method != "POST" {
        return (405, json!({ "error": "Method Not Allowed" }).to_string());
    }
    if let Some(expected) = expected_bearer.map(str::trim).filter(|s| !s.is_empty()) {
        let provided = auth_header
            .and_then(|h| {
                h.strip_prefix("Bearer ")
                    .or_else(|| h.strip_prefix("bearer "))
            })
            .map(str::trim)
            .unwrap_or("");
        if provided != expected && !is_valid_oauth_token(provided) {
            return (401, json!({ "error": "Unauthorized" }).to_string());
        }
    }
    match serde_json::from_str::<Value>(body.trim()) {
        Ok(req) => match handle_jsonrpc_request(&req, workspace, allow_write) {
            Some(resp) => (200, resp.to_string()),
            None => (202, String::new()),
        },
        Err(err) => (
            400,
            json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("Parse error: {err}") }
            })
            .to_string(),
        ),
    }
}

pub fn is_loopback_bind_addr(addr: &str) -> bool {
    let trimmed = addr.trim();
    if let Ok(sock) = trimmed.parse::<std::net::SocketAddr>() {
        return sock.ip().is_loopback();
    }
    let host = if let Some(rest) = trimmed.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        trimmed.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

pub fn is_allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(ipv6) = authority.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

pub fn serve_http(workspace: &Path, allow_write: bool, addr: &str) -> Result<(), String> {
    use std::io::Read;
    use std::net::TcpListener;

    let expected_bearer = std::env::var("ARIA_MCP_BEARER_TOKEN").ok();
    let has_bearer = expected_bearer
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let allow_insecure_bind = std::env::var("ARIA_MCP_ALLOW_INSECURE_BIND")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
    if !is_loopback_bind_addr(addr) && !has_bearer && !allow_insecure_bind {
        return Err(format!(
            "Refusing to bind MCP HTTP to non-loopback address {addr} without ARIA_MCP_BEARER_TOKEN (set ARIA_MCP_ALLOW_INSECURE_BIND=1 to override)."
        ));
    }

    let listener =
        TcpListener::bind(addr).map_err(|e| format!("Failed to bind MCP HTTP {addr}: {e}"))?;
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut reader = io::BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => continue,
        });
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            continue;
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("/");
        let mut content_length: usize = 0;
        let mut auth_header: Option<String> = None;
        let mut origin_header: Option<String> = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0);
                } else if k.eq_ignore_ascii_case("authorization") {
                    auth_header = Some(v.trim().to_string());
                } else if k.eq_ignore_ascii_case("origin") {
                    origin_header = Some(v.trim().to_string());
                }
            }
        }
        if let Some(origin) = origin_header.as_deref() {
            if !is_allowed_origin(origin) {
                let body = r#"{"error":"Forbidden cross-origin request"}"#;
                let header = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                let _ = stream.flush();
                continue;
            }
        }
        let mut buf = vec![0u8; content_length.min(4 * 1024 * 1024)];
        if content_length > 0 && reader.read_exact(&mut buf).is_err() {
            continue;
        }
        let body_str = String::from_utf8_lossy(&buf);
        let (status, resp_body) = handle_http_request(
            method,
            path,
            auth_header.as_deref(),
            &body_str,
            workspace,
            allow_write,
            expected_bearer.as_deref(),
        );
        let reason = match status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            _ => "Error",
        };
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp_body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        if !resp_body.is_empty() {
            let _ = stream.write_all(resp_body.as_bytes());
        }
        let _ = stream.flush();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn mcp_serve_initialize_list_and_notification() {
        let dir = tempfile::tempdir().unwrap();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\",\"params\":{}}\n"
        );
        let mut out = Vec::new();
        serve_stdio_with_io(Cursor::new(input), &mut out, dir.path(), false).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "aria-native");
        assert_eq!(lines[1]["id"], 2);
        let tools = lines[2]["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "read_file"));
        assert!(!tools.iter().any(|t| t["name"] == "write_file"));
    }

    #[test]
    fn mcp_serve_tools_call_respects_write_policy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), "world\n").unwrap();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"read_file\",\"arguments\":{\"path\":\"hello.txt\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"write_file\",\"arguments\":{\"path\":\"blocked.txt\",\"content\":\"x\"}}}\n"
        );
        let mut out = Vec::new();
        serve_stdio_with_io(Cursor::new(input), &mut out, dir.path(), false).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["result"]["isError"], false);
        assert!(lines[0]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("world"));
        assert_eq!(lines[1]["result"]["isError"], true);
        assert!(!dir.path().join("blocked.txt").exists());
    }

    #[test]
    fn mcp_serve_unknown_method_returns_32601() {
        let dir = tempfile::tempdir().unwrap();
        let input = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"unknown/op\"}\n";
        let mut out = Vec::new();
        serve_stdio_with_io(Cursor::new(input), &mut out, dir.path(), true).unwrap();
        let resp: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn mcp_serve_skills_list_and_sql_readonly_audit() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join(".aria").join("skills").join("ops-audit");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: ops-audit\ndescription: Ops audit skill\n---\n\nRun checks.\n",
        )
        .unwrap();

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"skills/list\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"sql_query_readonly\",\"arguments\":{\"db\":\"missing.db\",\"sql\":\"DROP TABLE users\"}}}\n"
        );
        let mut out = Vec::new();
        serve_stdio_with_io(Cursor::new(input), &mut out, dir.path(), false).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        let skills_arr = lines[0]["result"]["skills"].as_array().unwrap();
        assert!(skills_arr.iter().any(|s| s["name"] == "ops-audit"));
        assert_eq!(lines[1]["result"]["isError"], true);
        let events = audit::read_audit_events(dir.path(), 10);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["tool"].as_str(), Some("sql_query_readonly"));
        assert_eq!(events[0]["approved"].as_bool(), Some(false));
    }

    #[test]
    fn mcp_serve_external_license_verification() {
        assert!(verify_external_license(None, None, None, 1000).is_ok());
        assert!(verify_external_license(None, Some("secret"), None, 1000).is_err());

        let claims = license::LicenseClaims {
            customer: "grok-bot".into(),
            package: "aria-mcp".into(),
            tier: "enterprise".into(),
            expires_at: 2000,
            seats: 10,
        };
        let token = license::issue_license(&claims, "top-secret").unwrap();
        assert!(
            verify_external_license(Some(&token), Some("top-secret"), Some("aria-mcp"), 1000)
                .is_ok()
        );
        assert!(verify_external_license(
            Some(&token),
            Some("wrong-secret"),
            Some("aria-mcp"),
            1000
        )
        .is_err());
        assert!(
            verify_external_license(Some(&token), Some("top-secret"), Some("other-pkg"), 1000)
                .is_err()
        );
    }

    #[test]
    fn mcp_serve_skills_get_and_http_transport() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join(".aria").join("skills").join("grok-sync");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: grok-sync\ndescription: Sync Grok brief\n---\n\n# Steps\n1. Run\n",
        )
        .unwrap();

        let (code, body) =
            handle_http_request("GET", "/healthz", None, "", dir.path(), false, None);
        assert_eq!(code, 200);
        assert!(body.contains("aria-native"));

        let req_body =
            r#"{"jsonrpc":"2.0","id":7,"method":"skills/get","params":{"name":"grok-sync"}}"#;
        let (unauth_code, _) = handle_http_request(
            "POST",
            "/mcp",
            None,
            req_body,
            dir.path(),
            false,
            Some("secret-token"),
        );
        assert_eq!(unauth_code, 401);

        let (ok_code, ok_body) = handle_http_request(
            "POST",
            "/mcp",
            Some("Bearer secret-token"),
            req_body,
            dir.path(),
            false,
            Some("secret-token"),
        );
        assert_eq!(ok_code, 200);
        let resp: Value = serde_json::from_str(&ok_body).unwrap();
        assert_eq!(resp["result"]["skill"]["name"], "grok-sync");
        assert!(resp["result"]["skill"]["content"]
            .as_str()
            .unwrap()
            .contains("# Steps"));
    }

    #[test]
    fn verifies_execution_proof_bundle_over_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

        let mut collector = proof::ProofCollector::default();
        collector.record_tool_event(
            ws,
            "write_file",
            &json!({"path": "main.rs"}),
            &json!({"ok": true}),
        );
        collector.finalize_and_save(ws, "native", "aria").unwrap();

        let req = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "verify_proof",
                "arguments": {}
            }
        });
        let resp = handle_jsonrpc_request(&req, ws, false).unwrap();
        assert_eq!(resp["result"]["isError"], false);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["report"]["valid"], true);
        assert_eq!(parsed["report"]["checked_files"], 1);
    }

    #[test]
    fn saves_and_loads_clean_handoff_over_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let save_req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "save_context_handoff",
                "arguments": {
                    "goal": "Resolve CI flaky test",
                    "source_platform": "claude-code",
                    "decisions": ["Mock find_engine in unit test"],
                    "next_steps": ["Push and verify GitHub Actions"]
                }
            }
        });
        let save_resp = handle_jsonrpc_request(&save_req, ws, true).unwrap();
        assert_eq!(save_resp["result"]["isError"], false);
        let save_text = save_resp["result"]["content"][0]["text"].as_str().unwrap();
        let save_parsed: Value = serde_json::from_str(save_text).unwrap();
        assert_eq!(save_parsed["ok"], true);

        let load_req = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "get_clean_handoff",
                "arguments": {}
            }
        });
        let load_resp = handle_jsonrpc_request(&load_req, ws, false).unwrap();
        assert_eq!(load_resp["result"]["isError"], false);
        let load_text = load_resp["result"]["content"][0]["text"].as_str().unwrap();
        let load_parsed: Value = serde_json::from_str(load_text).unwrap();
        assert_eq!(load_parsed["ok"], true);
        assert_eq!(load_parsed["handoff"]["source_platform"], "claude-code");
        assert!(load_parsed["handoff_prompt"]
            .as_str()
            .unwrap()
            .contains("Resolve CI flaky test"));
    }

    #[test]
    fn oauth_pkce_s256_issues_token_and_authorizes_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let (disc_code, disc_body) = handle_http_request(
            "GET",
            "/.well-known/oauth-authorization-server",
            None,
            "",
            ws,
            false,
            Some("static-secret"),
        );
        assert_eq!(disc_code, 200);
        assert!(disc_body.contains("S256"));

        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk-verifier-12345";
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

        let (auth_code, auth_body) = handle_http_request(
            "GET",
            &format!(
                "/oauth/authorize?client_id=web-client&redirect_uri=https://example.com/cb&code_challenge={challenge}&code_challenge_method=S256&state=xyz"
            ),
            None,
            "",
            ws,
            false,
            Some("static-secret"),
        );
        assert_eq!(auth_code, 200);
        let auth_json: Value = serde_json::from_str(&auth_body).unwrap();
        let code = auth_json["code"].as_str().unwrap();

        let (tok_code, tok_body) = handle_http_request(
            "POST",
            "/oauth/token",
            None,
            &format!(
                "grant_type=authorization_code&code={code}&redirect_uri=https://example.com/cb&client_id=web-client&code_verifier={verifier}"
            ),
            ws,
            false,
            Some("static-secret"),
        );
        assert_eq!(tok_code, 200);
        let tok_json: Value = serde_json::from_str(&tok_body).unwrap();
        let access_token = tok_json["access_token"].as_str().unwrap();

        let mcp_req = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}).to_string();
        let (denied_code, _) = handle_http_request(
            "POST",
            "/mcp",
            Some("Bearer wrong-token"),
            &mcp_req,
            ws,
            false,
            Some("static-secret"),
        );
        assert_eq!(denied_code, 401);

        let (ok_code, ok_body) = handle_http_request(
            "POST",
            "/mcp",
            Some(&format!("Bearer {access_token}")),
            &mcp_req,
            ws,
            false,
            Some("static-secret"),
        );
        assert_eq!(ok_code, 200);
        assert!(ok_body.contains("get_clean_handoff"));
    }

    #[test]
    fn mcp_serve_exposes_and_executes_deterministic_domain_tools() {
        let dir = tempfile::tempdir().unwrap();
        let tools = mcp_tools_list(false);
        for expected in [
            "risk_policy_check",
            "solve_spatial_constraints",
            "inspect_3d_asset",
            "price_option",
            "optimize_portfolio",
            "run_backtest",
            "dcf_valuation",
            "risk_metrics",
            "wacc_valuation",
            "peer_comps",
            "inspect_data",
            "aggregate_data",
        ] {
            let entry = tools
                .iter()
                .find(|t| t["name"] == expected)
                .unwrap_or_else(|| panic!("missing read-only MCP tool: {expected}"));
            assert_eq!(entry["annotations"]["readOnlyHint"], true);
        }

        std::fs::write(
            dir.path().join("sales.csv"),
            "region,amount\nUS,100\nEU,200\n",
        )
        .unwrap();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"risk_policy_check\",\"arguments\":{\"target_weight\":0.10,\"leverage\":1.0,\"drawdown_pct\":0.02,\"cash_reserve_pct\":0.20}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"solve_spatial_constraints\",\"arguments\":{\"operation\":\"inverse_kinematics_2d\",\"l1\":1.0,\"l2\":1.0,\"target\":[1.0,1.0]}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"price_option\",\"arguments\":{\"s\":100.0,\"k\":100.0,\"t\":1.0,\"r\":0.05,\"sigma\":0.2,\"is_call\":true}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"inspect_data\",\"arguments\":{\"path\":\"sales.csv\",\"head\":2}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"aggregate_data\",\"arguments\":{\"path\":\"sales.csv\",\"group_by\":\"region\",\"metric\":\"amount\",\"function\":\"sum\"}}}\n"
        );
        let mut out = Vec::new();
        serve_stdio_with_io(Cursor::new(input), &mut out, dir.path(), false).unwrap();
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 5);
        for line in &lines {
            assert_eq!(line["result"]["isError"], false, "unexpected error: {line}");
        }
        let risk_payload: Value =
            serde_json::from_str(lines[0]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(risk_payload["ok"], true);
        let ik_payload: Value =
            serde_json::from_str(lines[1]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(ik_payload["ok"], true);
        let opt_payload: Value =
            serde_json::from_str(lines[2]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(opt_payload["ok"], true);
    }

    #[test]
    fn http_loopback_bind_and_origin_guards_reject_external_hosts() {
        assert!(is_loopback_bind_addr("127.0.0.1:8765"));
        assert!(is_loopback_bind_addr("localhost:8765"));
        assert!(is_loopback_bind_addr("[::1]:8765"));
        assert!(!is_loopback_bind_addr("0.0.0.0:8765"));
        assert!(!is_loopback_bind_addr("[::]:8765"));

        assert!(is_allowed_origin("http://127.0.0.1:3000"));
        assert!(is_allowed_origin("https://localhost:5173"));
        assert!(is_allowed_origin("http://[::1]:8080"));
        assert!(!is_allowed_origin("https://evil.example"));
        assert!(!is_allowed_origin("null"));
    }
}
