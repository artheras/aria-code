//! Native Rust evaluation harness (`/eval [smoke|list|run <suite>]`).
//!
//! Runs deterministic built-in governance & coding-agent harness checks or
//! workspace-defined JSON suites from `.aria/evals/*.json`, and persists
//! a timestamped report under `.aria/artifacts/eval-<ts>.json`.

use crate::engine::{compact, permissions, policy};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct EvalCaseResult {
    pub id: String,
    pub passed: bool,
    pub elapsed_ms: u128,
    pub detail: String,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn eval_suites_dir(workspace: &Path) -> PathBuf {
    workspace.join(".aria").join("evals")
}

pub fn list_eval_suites(workspace: &Path) -> Vec<String> {
    let mut names = vec!["smoke".to_owned(), "coding".to_owned()];
    if let Ok(entries) = fs::read_dir(eval_suites_dir(workspace)) {
        let mut custom: Vec<String> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            })
            .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_owned))
            .collect();
        custom.sort();
        for name in custom {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// Deterministic built-in smoke suite verifying core Rust harness invariants.
pub fn run_builtin_smoke_eval() -> Vec<EvalCaseResult> {
    let mut results = Vec::new();

    // 1. Permission deny takes precedence over allow
    let t0 = Instant::now();
    let mut pol = permissions::PermissionPolicy::default();
    pol.merge_value(&json!({
        "permissions": {
            "allow": ["Bash(*)"],
            "deny": ["Bash(rm -rf*)"]
        }
    }));
    let dec = pol.evaluate("run_command", &json!({"command": "rm -rf /"}), false);
    let ok1 = matches!(dec, permissions::PermissionDecision::Deny(_));
    results.push(EvalCaseResult {
        id: "governance.permission_deny_precedence".into(),
        passed: ok1,
        elapsed_ms: t0.elapsed().as_millis(),
        detail: if ok1 {
            "deny rule overrode wildcard allow".into()
        } else {
            format!("unexpected decision: {dec:?}")
        },
    });

    // 2. Context compaction reduces long message history
    let t1 = Instant::now();
    let mut msgs: Vec<Value> = (0..12)
        .map(|i| {
            json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("turn {i}: {}", "x".repeat(400))
            })
        })
        .collect();
    let before = msgs.len();
    let compacted = compact::compact_messages_if_needed(&mut msgs, 1, 4);
    let ok2 = compacted && msgs.len() < before;
    results.push(EvalCaseResult {
        id: "harness.context_compaction".into(),
        passed: ok2,
        elapsed_ms: t1.elapsed().as_millis(),
        detail: format!("{before} -> {} messages", msgs.len()),
    });

    // 3. Policy prompt preserves Aria Code identity
    let t2 = Instant::now();
    let sys_prompt = policy::general_system_prompt("2026-01-01");
    let ok3 = sys_prompt.contains("Aria Code");
    results.push(EvalCaseResult {
        id: "policy.identity_guard".into(),
        passed: ok3,
        elapsed_ms: t2.elapsed().as_millis(),
        detail: if ok3 {
            "Aria Code identity present".into()
        } else {
            "identity missing".into()
        },
    });

    // 4. Read-only mode blocks write commands
    let t3 = Instant::now();
    let ro_pol = permissions::PermissionPolicy {
        mode: permissions::PermissionMode::ReadOnly,
        ..Default::default()
    };
    let ro_dec = ro_pol.evaluate("edit_file", &json!({"path": "a.rs"}), false);
    let ok4 = matches!(ro_dec, permissions::PermissionDecision::Deny(_));
    results.push(EvalCaseResult {
        id: "governance.read_only_blocks_edits".into(),
        passed: ok4,
        elapsed_ms: t3.elapsed().as_millis(),
        detail: if ok4 {
            "edit_file blocked in read-only mode".into()
        } else {
            format!("unexpected decision: {ro_dec:?}")
        },
    });

    results
}

/// Deterministic Coding Agent regression eval suite (`/eval run coding`).
/// Verifies write/edit/mismatch recovery, checkpoint rollback, workspace confinement,
/// Working Set compaction, and LSP diagnostics parsing.
pub fn run_builtin_coding_eval() -> Vec<EvalCaseResult> {
    use crate::engine::{agent, lsp, tools};
    let mut results = Vec::new();
    let Ok(tmp) = tempfile::tempdir() else {
        return vec![EvalCaseResult {
            id: "coding.tempdir".into(),
            passed: false,
            elapsed_ms: 0,
            detail: "failed to allocate tempdir".into(),
        }];
    };
    let ws = tmp.path();

    // 1. write_file + edit_file + exact mismatch recovery
    let t0 = Instant::now();
    let w_res = tools::execute_tool(
        ws,
        "write_file",
        &json!({"path": "src/calc.rs", "content": "pub fn add(a: i32, b: i32) -> i32 { a - b }\n"}),
        true,
    );
    let bad_edit = tools::execute_tool(
        ws,
        "edit_file",
        &json!({"path": "src/calc.rs", "old_string": "nonexistent", "new_string": "x"}),
        true,
    );
    let good_edit = tools::execute_tool(
        ws,
        "edit_file",
        &json!({"path": "src/calc.rs", "old_string": "a - b", "new_string": "a + b"}),
        true,
    );
    let ok1 = w_res["ok"] == true
        && bad_edit["ok"] == false
        && good_edit["ok"] == true
        && fs::read_to_string(ws.join("src/calc.rs"))
            .unwrap_or_default()
            .contains("a + b");
    results.push(EvalCaseResult {
        id: "coding.edit_and_mismatch_recovery".into(),
        passed: ok1,
        elapsed_ms: t0.elapsed().as_millis(),
        detail: if ok1 {
            "write, failed-match rejection, and exact edit recovery succeeded".into()
        } else {
            "edit recovery check failed".into()
        },
    });

    // 2. restore_checkpoint rollback integrity
    let t1 = Instant::now();
    let restore = tools::execute_tool(ws, "restore_checkpoint", &json!({}), true);
    let ok2 = restore["ok"] == true
        && fs::read_to_string(ws.join("src/calc.rs"))
            .unwrap_or_default()
            .contains("a - b");
    results.push(EvalCaseResult {
        id: "coding.checkpoint_rollback".into(),
        passed: ok2,
        elapsed_ms: t1.elapsed().as_millis(),
        detail: if ok2 {
            "restore_checkpoint reverted file to pre-edit state".into()
        } else {
            format!("restore_checkpoint failed: {restore}")
        },
    });

    // 3. Read-only confinement blocks path traversal
    let t2 = Instant::now();
    let escape = tools::execute_tool(ws, "read_file", &json!({"path": "../../etc/passwd"}), false);
    let ok3 = escape["ok"] == false;
    results.push(EvalCaseResult {
        id: "coding.workspace_confinement".into(),
        passed: ok3,
        elapsed_ms: t2.elapsed().as_millis(),
        detail: if ok3 {
            "path traversal outside workspace rejected".into()
        } else {
            "path traversal was not blocked".into()
        },
    });

    // 4. Working Set compaction preservation
    let t3 = Instant::now();
    let mut msgs = vec![
        json!({"role": "system", "content": "sys"}),
        json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{"function": {"name": "edit_file", "arguments": {"path": "src/calc.rs"}}}]
        }),
        json!({"role": "tool", "content": "{\"ok\":false,\"error\":\"assertion failed\"}"}),
    ];
    for i in 0..8 {
        msgs.push(json!({"role": "user", "content": format!("step {i} {}", "z".repeat(250))}));
    }
    let compacted = compact::compact_messages_if_needed(&mut msgs, 200, 2);
    let summary = msgs
        .get(1)
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let ok4 = compacted
        && summary.contains("[Working Set]")
        && summary.contains("src/calc.rs")
        && summary.contains("Latest failure:");
    results.push(EvalCaseResult {
        id: "coding.compaction_working_set".into(),
        passed: ok4,
        elapsed_ms: t3.elapsed().as_millis(),
        detail: if ok4 {
            "compaction preserved edited files and latest error".into()
        } else {
            "compaction dropped working set metadata".into()
        },
    });

    // 5. Read-only batch classification & LSP diagnostics parser
    let t4 = Instant::now();
    let ro_ok = agent::is_read_only_tool("read_file", &json!({"path": "a.rs"}))
        && !agent::is_read_only_tool("edit_file", &json!({"path": "a.rs"}));
    let notif = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": "file:///repo/src/calc.rs",
            "diagnostics": [{"severity": 1, "range": {"start": {"line": 0, "character": 0}}, "message": "type error"}]
        }
    });
    let diags = lsp::extract_diagnostics_from_notification(&notif, "file:///repo/src/calc.rs");
    let ok5 = ro_ok && diags.as_ref().is_some_and(|d| d.len() == 1);
    results.push(EvalCaseResult {
        id: "coding.parallel_read_and_lsp_diags".into(),
        passed: ok5,
        elapsed_ms: t4.elapsed().as_millis(),
        detail: if ok5 {
            "read-only gating and LSP diagnostics extraction verified".into()
        } else {
            "read-only or LSP diagnostics check failed".into()
        },
    });

    // 6. multi_edit atomic rollback on partial failure
    let t5 = Instant::now();
    let _ = tools::execute_tool(
        ws,
        "write_file",
        &json!({"path": "src/multi.rs", "content": "pub fn one() -> i32 { 1 }\npub fn two() -> i32 { 2 }\n"}),
        true,
    );
    let failed_multi = tools::execute_tool(
        ws,
        "multi_edit",
        &json!({
            "path": "src/multi.rs",
            "edits": [
                {"old_string": "-> i32 { 1 }", "new_string": "-> i32 { 10 }"},
                {"old_string": "nonexistent_anchor", "new_string": "x"}
            ]
        }),
        true,
    );
    let multi_content = fs::read_to_string(ws.join("src/multi.rs")).unwrap_or_default();
    let ok6 = failed_multi["ok"] == false && multi_content.contains("-> i32 { 1 }");
    results.push(EvalCaseResult {
        id: "coding.multi_edit_atomic_rollback".into(),
        passed: ok6,
        elapsed_ms: t5.elapsed().as_millis(),
        detail: if ok6 {
            "multi_edit rolled back partial edit when second anchor missed".into()
        } else {
            format!("multi_edit rollback failed: {failed_multi}")
        },
    });

    // 7. Stale read_file and duplicate run_command eviction
    let t6 = Instant::now();
    let stale_body = "let x = 1;\n".repeat(30);
    let mut evict_msgs = vec![
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": {"path": "src/a.rs"}}}]}),
        json!({"role": "tool", "tool_call_id": "c1", "content": stale_body.clone()}),
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c2", "function": {"name": "edit_file", "arguments": {"path": "src/a.rs"}}}]}),
        json!({"role": "tool", "tool_call_id": "c2", "content": "{\"ok\":true}"}),
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c3", "function": {"name": "run_command", "arguments": {"command": "cargo test"}}}]}),
        json!({"role": "tool", "tool_call_id": "c3", "content": stale_body}),
        json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c4", "function": {"name": "run_command", "arguments": {"command": "cargo test"}}}]}),
        json!({"role": "tool", "tool_call_id": "c4", "content": "PASS"}),
    ];
    let evicted = compact::evict_stale_tool_results(&mut evict_msgs);
    let ok7 = evicted == 2
        && evict_msgs[1]["content"]
            .as_str()
            .unwrap_or("")
            .starts_with("[evicted stale read_file for src/a.rs")
        && evict_msgs[5]["content"]
            .as_str()
            .unwrap_or("")
            .starts_with("[evicted stale run_command");
    results.push(EvalCaseResult {
        id: "coding.stale_tool_eviction".into(),
        passed: ok7,
        elapsed_ms: t6.elapsed().as_millis(),
        detail: if ok7 {
            "evicted superseded read_file and duplicate run_command logs".into()
        } else {
            format!("expected 2 evictions, got {evicted}")
        },
    });

    // 8. Oversized single tool output head+tail guard
    let t7 = Instant::now();
    let huge_log = format!("HEAD_TAG\n{}\nTAIL_TAG", "trace\n".repeat(2500));
    let mut guard_msgs = vec![json!({"role": "tool", "content": huge_log})];
    let clipped_count = compact::truncate_oversized_tool_outputs(
        &mut guard_msgs,
        compact::OVERSIZED_TOOL_OUTPUT_CHARS,
    );
    let clipped_txt = guard_msgs[0]["content"].as_str().unwrap_or("");
    let ok8 = clipped_count == 1
        && clipped_txt.starts_with("HEAD_TAG\n")
        && clipped_txt.ends_with("\nTAIL_TAG")
        && clipped_txt.contains("Aria oversized-output guard");
    results.push(EvalCaseResult {
        id: "coding.oversized_output_guard".into(),
        passed: ok8,
        elapsed_ms: t7.elapsed().as_millis(),
        detail: if ok8 {
            "oversized tool output clipped while preserving head and tail".into()
        } else {
            "oversized output guard failed".into()
        },
    });

    // 9. Anthropic /v1/messages compaction preserves tool_use/tool_result pairs
    let t8 = Instant::now();
    let mut anth_body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [
            {"role": "user", "content": format!("fix auth {}", "a".repeat(300))},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "src/auth.rs"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": format!("ok {}", "b".repeat(300))}]},
            {"role": "assistant", "content": "edited auth"},
            {"role": "user", "content": "verify now"},
            {"role": "assistant", "content": "running"}
        ]
    });
    let (_, anth_compacted) = compact::compact_anthropic_request_body(&mut anth_body, 100, 2);
    let anth_msgs = anth_body["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let ok9 = anth_compacted
        && anth_msgs.len() >= 3
        && anth_msgs[0]["role"] == "user"
        && anth_msgs[0]["content"]
            .as_str()
            .unwrap_or("")
            .contains("src/auth.rs")
        && anth_msgs[1]["role"] == "assistant"
        && anth_msgs[2]["role"] == "user";
    results.push(EvalCaseResult {
        id: "coding.anthropic_tool_pair_compaction".into(),
        passed: ok9,
        elapsed_ms: t8.elapsed().as_millis(),
        detail: if ok9 {
            "Anthropic compaction preserved alternating roles and working set".into()
        } else {
            "Anthropic compaction invariant failed".into()
        },
    });

    // 10. Cross-platform clean-slate handoff roundtrip
    let t9 = Instant::now();
    let saved_handoff = compact::save_context_handoff(
        ws,
        &json!({
            "handoff_id": "eval-handoff",
            "source_platform": "cursor",
            "goal": "Ship regression suite",
            "decisions": ["Keep evals deterministic"],
            "modified_files": ["src/multi.rs"]
        }),
    );
    let loaded_handoff = compact::load_context_handoff(ws, Some("eval-handoff"));
    let ok10 = saved_handoff.is_ok()
        && loaded_handoff.as_ref().is_ok_and(|v| {
            v["ok"] == true
                && v["handoff_prompt"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Ship regression suite")
        });
    results.push(EvalCaseResult {
        id: "coding.clean_slate_handoff_roundtrip".into(),
        passed: ok10,
        elapsed_ms: t9.elapsed().as_millis(),
        detail: if ok10 {
            "clean-slate handoff saved and reloaded with markdown prompt".into()
        } else {
            "clean-slate handoff roundtrip failed".into()
        },
    });

    // 11. find_symbol locates definitions inside workspace
    let t10 = Instant::now();
    let sym_res = tools::execute_tool(ws, "find_symbol", &json!({"symbol": "one"}), false);
    let ok11 = sym_res["ok"] == true
        && sym_res["data"]["hits"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty());
    results.push(EvalCaseResult {
        id: "coding.find_symbol_lookup".into(),
        passed: ok11,
        elapsed_ms: t10.elapsed().as_millis(),
        detail: if ok11 {
            "find_symbol located Rust function definition".into()
        } else {
            format!("find_symbol failed: {sym_res}")
        },
    });

    results
}

fn run_custom_suite(
    workspace: &Path,
    suite_name: &str,
    allow_write: bool,
) -> Result<Vec<EvalCaseResult>, String> {
    let path = eval_suites_dir(workspace).join(format!("{suite_name}.json"));
    if !path.is_file() {
        return Err(format!(
            "Eval suite `{suite_name}` not found in `.aria/evals/`."
        ));
    }
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("Invalid eval JSON: {e}"))?;
    let cases = val
        .get("cases")
        .and_then(Value::as_array)
        .ok_or_else(|| "Eval JSON must contain a `cases` array".to_owned())?;

    if !allow_write {
        return Err(
            "Custom shell eval suites require `/write-mode on` (built-in `/eval smoke` works in read-only mode)."
                .into(),
        );
    }

    let mut results = Vec::new();
    for (idx, case) in cases.iter().enumerate() {
        let id = case
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("case")
            .to_owned();
        let id = if id == "case" {
            format!("case-{}", idx + 1)
        } else {
            id
        };
        let cmd = case
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let expected = case
            .get("expect_contains")
            .and_then(Value::as_str)
            .unwrap_or("");
        if cmd.is_empty() {
            continue;
        }
        let started = Instant::now();
        #[cfg(windows)]
        let out = Command::new("cmd")
            .args(["/C", cmd])
            .current_dir(workspace)
            .output();
        #[cfg(not(windows))]
        let out = Command::new("sh")
            .args(["-c", cmd])
            .current_dir(workspace)
            .output();
        let elapsed_ms = started.elapsed().as_millis();
        match out {
            Ok(o) => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                let passed =
                    o.status.success() && (expected.is_empty() || stdout.contains(expected));
                results.push(EvalCaseResult {
                    id,
                    passed,
                    elapsed_ms,
                    detail: format!("exit {}", o.status.code().unwrap_or(-1)),
                });
            }
            Err(e) => results.push(EvalCaseResult {
                id,
                passed: false,
                elapsed_ms,
                detail: format!("spawn error: {e}"),
            }),
        }
    }
    Ok(results)
}

fn persist_eval_report(
    workspace: &Path,
    suite: &str,
    results: &[EvalCaseResult],
) -> Option<PathBuf> {
    let dir = workspace.join(".aria").join("artifacts");
    fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("eval-{suite}-{}.json", now_secs()));
    let passed = results.iter().filter(|r| r.passed).count();
    let payload = json!({
        "suite": suite,
        "timestamp": now_secs(),
        "total": results.len(),
        "passed": passed,
        "pass_rate": if results.is_empty() { 1.0 } else { passed as f64 / results.len() as f64 },
        "cases": results.iter().map(|r| json!({
            "id": r.id,
            "passed": r.passed,
            "elapsed_ms": r.elapsed_ms,
            "detail": r.detail,
        })).collect::<Vec<_>>(),
    });
    let text = serde_json::to_string_pretty(&payload).ok()?;
    fs::write(&path, text).ok()?;
    Some(path)
}

pub fn handle_eval_command(
    workspace: &Path,
    arg: &str,
    allow_write: bool,
    zh: bool,
) -> (String, &'static str) {
    let tokens: Vec<&str> = arg.split_whitespace().collect();
    let sub = tokens.first().copied().unwrap_or("smoke");

    if sub == "list" || sub == "ls" {
        let suites = list_eval_suites(workspace);
        let mut lines = vec![if zh {
            "### 可用评测套件".to_owned()
        } else {
            "### Available Eval Suites".to_owned()
        }];
        for s in suites {
            lines.push(format!("- `{s}`"));
        }
        lines.push(String::new());
        lines.push("Usage: `/eval smoke` · `/eval run <suite>` · `/eval export-trace`".to_owned());
        return (lines.join("\n"), "ok");
    }

    if sub == "export-trace" || sub == "export-traces" {
        let diag_dir = workspace.join(".aria").join("diagnostics");
        let (jsonl, count) =
            super::diagnostic_trace::export_eval_cases_from_diagnostics_dir(&diag_dir);
        if count == 0 {
            let msg = if zh {
                format!(
                    "未在 `{}` 中发现失败/取消的诊断轨迹事件（无可导出的回归用例）。",
                    diag_dir.display()
                )
            } else {
                format!(
                    "No failed/cancelled diagnostic trace events found in `{}`.",
                    diag_dir.display()
                )
            };
            return (msg, "ok");
        }
        let out_dir = workspace.join(".aria").join("evals");
        let out_path = out_dir.join("trace-regression.jsonl");
        let saved = fs::create_dir_all(&out_dir)
            .and_then(|()| fs::write(&out_path, format!("{jsonl}\n")))
            .is_ok();
        let header = if saved {
            if zh {
                format!(
                    "已从诊断轨迹导出 **{count}** 条脱敏回归用例至 `{}`。",
                    out_path.display()
                )
            } else {
                format!(
                    "Exported **{count}** redacted regression eval case(s) to `{}`.",
                    out_path.display()
                )
            }
        } else {
            format!(
                "Exported **{count}** redacted regression eval case(s):\n```jsonl\n{jsonl}\n```"
            )
        };
        return (header, "ok");
    }

    let suite_name = if sub == "run" {
        tokens.get(1).copied().unwrap_or("smoke")
    } else {
        sub
    };

    let results = if suite_name == "smoke" {
        run_builtin_smoke_eval()
    } else if suite_name == "coding" {
        run_builtin_coding_eval()
    } else {
        match run_custom_suite(workspace, suite_name, allow_write) {
            Ok(r) => r,
            Err(e) => return (format!("[eval error: {e}]"), "failed"),
        }
    };

    let passed = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    let all_ok = passed == total;
    let report_path = persist_eval_report(workspace, suite_name, &results);

    let mut lines = vec![format!(
        "### Eval Suite `{suite_name}` — **{passed}/{total} passed**"
    )];
    lines.push(String::new());
    for r in &results {
        let icon = if r.passed { "✓" } else { "✗" };
        lines.push(format!(
            "- {icon} `{}` ({}ms) — {}",
            r.id, r.elapsed_ms, r.detail
        ));
    }
    if let Some(p) = report_path {
        lines.push(String::new());
        lines.push(format!("Report saved: `{}`", p.display()));
    }
    (lines.join("\n"), if all_ok { "ok" } else { "failed" })
}

/// Top-level CLI runner for `aria eval [smoke|coding|list|run <suite>|export-trace] [--json]`.
pub fn run_eval_cli(
    workspace: &Path,
    suite: &str,
    allow_write: bool,
    want_json: bool,
) -> (String, bool) {
    let trimmed = suite.trim();
    if trimmed == "list" || trimmed == "ls" {
        let suites = list_eval_suites(workspace);
        if want_json {
            return (json!({ "ok": true, "suites": suites }).to_string(), true);
        }
        let (text, st) = handle_eval_command(workspace, "list", allow_write, false);
        return (text, st == "ok");
    }

    if trimmed == "export-trace" || trimmed == "export-traces" {
        let diag_dir = workspace.join(".aria").join("diagnostics");
        let (jsonl, count) =
            super::diagnostic_trace::export_eval_cases_from_diagnostics_dir(&diag_dir);
        if want_json {
            let cases: Vec<Value> = jsonl
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect();
            let payload = json!({
                "ok": true,
                "source": diag_dir.display().to_string(),
                "count": count,
                "cases": cases,
            });
            return (
                serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()),
                true,
            );
        }
        return (jsonl, true);
    }

    let suite_name = trimmed
        .strip_prefix("run ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if trimmed.is_empty() { "smoke" } else { trimmed });

    if !want_json {
        let (text, st) = handle_eval_command(workspace, suite_name, allow_write, false);
        return (text, st == "ok");
    }

    let results = if suite_name == "smoke" {
        run_builtin_smoke_eval()
    } else if suite_name == "coding" {
        run_builtin_coding_eval()
    } else {
        match run_custom_suite(workspace, suite_name, allow_write) {
            Ok(r) => r,
            Err(e) => {
                return (
                    json!({ "ok": false, "suite": suite_name, "error": e }).to_string(),
                    false,
                )
            }
        }
    };

    let passed = results.iter().filter(|r| r.passed).count();
    let total = results.len();
    let all_ok = passed == total;
    let report_path = persist_eval_report(workspace, suite_name, &results);
    let cases: Vec<Value> = results
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "passed": r.passed,
                "elapsed_ms": r.elapsed_ms,
                "detail": r.detail,
            })
        })
        .collect();
    let payload = json!({
        "ok": all_ok,
        "suite": suite_name,
        "passed": passed,
        "total": total,
        "report_path": report_path.map(|p| p.display().to_string()),
        "cases": cases,
    });
    (
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()),
        all_ok,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_smoke_eval_passes_and_writes_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let (out, status) = handle_eval_command(dir.path(), "smoke", false, false);
        assert_eq!(status, "ok");
        assert!(out.contains("4/4 passed"));
        let artifacts_dir = dir.path().join(".aria").join("artifacts");
        assert!(artifacts_dir.is_dir());
    }

    #[test]
    fn custom_eval_suite_requires_write_mode_and_executes_cases() {
        let dir = tempfile::tempdir().unwrap();
        let eval_dir = dir.path().join(".aria").join("evals");
        fs::create_dir_all(&eval_dir).unwrap();
        fs::write(
            eval_dir.join("mini.json"),
            r#"{"cases":[{"id":"echo_ok","command":"echo hello-eval","expect_contains":"hello-eval"}]}"#,
        )
        .unwrap();

        let (blocked, st_blocked) = handle_eval_command(dir.path(), "run mini", false, false);
        assert_eq!(st_blocked, "failed");
        assert!(blocked.contains("/write-mode on"));

        let (ok_out, st_ok) = handle_eval_command(dir.path(), "run mini", true, false);
        assert_eq!(st_ok, "ok");
        assert!(ok_out.contains("1/1 passed"));
    }

    #[test]
    fn builtin_coding_eval_passes_all_cases() {
        let dir = tempfile::tempdir().unwrap();
        let (out, status) = handle_eval_command(dir.path(), "run coding", false, false);
        assert_eq!(status, "ok", "{out}");
        assert!(out.contains("11/11 passed"), "{out}");
    }

    #[test]
    fn eval_cli_json_reports_all_coding_cases() {
        let dir = tempfile::tempdir().unwrap();
        let (out, ok) = run_eval_cli(dir.path(), "coding", false, true);
        assert!(ok, "{out}");
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["suite"], "coding");
        assert_eq!(parsed["passed"], 11);
        assert_eq!(parsed["total"], 11);
    }

    #[test]
    fn eval_export_trace_handles_empty_and_populated_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let (empty_out, empty_ok) = run_eval_cli(dir.path(), "export-trace", false, true);
        assert!(empty_ok);
        let parsed: Value = serde_json::from_str(&empty_out).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["count"], 0);

        let diag_dir = dir.path().join(".aria").join("diagnostics");
        fs::create_dir_all(&diag_dir).unwrap();
        fs::write(
            diag_dir.join("session-1.json"),
            r#"[
              {"kind":"tool.completed","tool":"edit_file","status":"ok","time":"unix:1","success":true},
              {"kind":"tool.completed","tool":"run_command","status":"failed","time":"unix:2","success":false},
              {"kind":"turn.completed","tool":"sk-secret-must-not-leak","status":"cancelled","time":"unix:3"}
            ]"#,
        )
        .unwrap();

        let (jsonl, ok) = run_eval_cli(dir.path(), "export-trace", false, false);
        assert!(ok);
        let lines: Vec<&str> = jsonl.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["tool"], "run_command");
        assert_eq!(first["status"], "failed");
        assert_eq!(first["redacted"], true);
        assert!(!jsonl.contains("sk-secret-must-not-leak"));

        let (cmd_out, cmd_st) = handle_eval_command(dir.path(), "export-trace", false, false);
        assert_eq!(cmd_st, "ok");
        assert!(cmd_out.contains("Exported **2**"));
        assert!(dir
            .path()
            .join(".aria/evals/trace-regression.jsonl")
            .is_file());
    }
}
