#[test]
fn new_workbook_publication_never_clobbers_a_concurrent_winner() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("report.xlsx");
    let barrier = std::sync::Barrier::new(2);
    let (left, right) = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            barrier.wait();
            persist_new_workbook(&target, b"first")
        });
        let right = scope.spawn(|| {
            barrier.wait();
            persist_new_workbook(&target, b"second")
        });
        (left.join().unwrap(), right.join().unwrap())
    });
    let expected: &[u8] = match (left, right) {
        (Ok(()), Err(e)) => {
            assert!(e.contains("already exists"), "{e}");
            b"first"
        }
        (Err(e), Ok(())) => {
            assert!(e.contains("already exists"), "{e}");
            b"second"
        }
        outcomes => panic!("expected exactly one complete workbook: {outcomes:?}"),
    };
    assert_eq!(std::fs::read(&target).unwrap(), expected);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn xlsx_export_keeps_cached_formula_value_and_rejects_invalid_formula_before_writes() {
    let dir = tempfile::tempdir().unwrap();
    let workbook = |row: Value| {
        json!({
            "path": "reports/model.xlsx",
            "sheets": [{"name": "Model", "columns": ["Metric", "Value"], "rows": [["Total", row]]}]
        })
    };
    let bad = workbook(json!("=A1+#REF!"));
    let error = execute_office_export(
        dir.path(),
        "xlsx",
        &bad,
        true,
        ExportWriteMode::ReplaceWithCheckpoint,
    )
    .unwrap_err();
    assert!(
        error.contains("#REF!") && error.contains("row 1 col 2"),
        "{error}"
    );
    assert!(!dir.path().join("reports").exists());

    let good = workbook(json!({"formula": "=B2*2", "value": 1095.89}));
    execute_office_export(
        dir.path(),
        "xlsx",
        &good,
        true,
        ExportWriteMode::ReplaceWithCheckpoint,
    )
    .unwrap();
    let path = dir.path().join("reports/model.xlsx");
    let bytes = std::fs::read(&path).unwrap();
    let out = super::super::office_read::extract_office_text(&bytes, "xlsx").unwrap();
    assert!(out.contains("1095.89") && out.contains("B2*2"), "{out}");

    let bad_object = workbook(json!({"formula": "=SUM(1", "value": 1}));
    assert!(execute_office_export(
        dir.path(),
        "xlsx",
        &bad_object,
        true,
        ExportWriteMode::ReplaceWithCheckpoint
    )
    .unwrap_err()
    .contains("unbalanced parentheses"));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

use super::*;
use tempfile::tempdir;

#[test]
fn confines_paths_inside_workspace() {
    let dir = tempdir().unwrap();
    assert!(resolve_workspace_path(dir.path(), "../../etc/passwd").is_err());
    assert!(resolve_workspace_path(dir.path(), "/etc/passwd").is_err());
    assert!(resolve_workspace_path(dir.path(), "src/main.rs").is_ok());
}

#[test]
fn gates_writes_and_supports_read_search_edit() {
    let dir = tempdir().unwrap();
    let denied = write_file(dir.path(), "note.txt", "hello world", false);
    assert!(denied.is_err());

    assert!(write_file(dir.path(), "note.txt", "hello world", true).is_ok());
    assert!(edit_file(dir.path(), "note.txt", "world", "Aria", true, false).is_ok());
    let text = read_file(dir.path(), "note.txt", 1, 10).unwrap();
    assert!(text.contains("1: hello Aria"));

    let hits = search_code(dir.path(), "Aria", 10, None, None).unwrap();
    assert_eq!(hits, vec!["note.txt:1: hello Aria"]);
}

#[test]
fn edit_requires_a_unique_match_and_multi_edit_is_atomic() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "note.txt", "alpha alpha\nbeta\n", true).unwrap();
    let ambiguous = edit_file(dir.path(), "note.txt", "alpha", "ALPHA", true, false);
    assert!(ambiguous.unwrap_err().contains("matched 2 times"));
    assert!(read_file(dir.path(), "note.txt", 1, 5)
        .unwrap()
        .contains("alpha alpha"));

    let replaced = edit_file(dir.path(), "note.txt", "alpha", "ALPHA", true, true).unwrap();
    assert_eq!(replaced["replacements"], 2);
    assert!(read_file(dir.path(), "note.txt", 1, 5)
        .unwrap()
        .contains("ALPHA ALPHA"));

    write_file(dir.path(), "note.txt", "alpha\nbeta\n", true).unwrap();
    let failed = multi_edit(
        dir.path(),
        "note.txt",
        &[
            ("alpha".into(), "ALPHA".into()),
            ("missing".into(), "x".into()),
        ],
        true,
    );
    assert!(failed.unwrap_err().contains("no changes written"));
    assert!(read_file(dir.path(), "note.txt", 1, 5)
        .unwrap()
        .contains("alpha"));

    let applied = multi_edit(
        dir.path(),
        "note.txt",
        &[
            ("alpha".into(), "ALPHA".into()),
            ("beta".into(), "BETA".into()),
        ],
        true,
    )
    .unwrap();
    assert_eq!(applied["replacements"], 2);
    let text = read_file(dir.path(), "note.txt", 1, 5).unwrap();
    assert!(text.contains("ALPHA"));
    assert!(text.contains("BETA"));
}

#[test]
fn read_reports_truncation_and_search_is_scoped() {
    let dir = tempdir().unwrap();
    let body = (1..=250)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_file(dir.path(), "long.txt", &body, true).unwrap();
    let slice = read_file_slice(dir.path(), "long.txt", 1, 0).unwrap();
    assert!(slice.truncated);
    assert_eq!(slice.total_lines, 250);
    assert!(slice.content.contains("1: line 1"));
    assert!(!slice.content.contains("250: line 250"));

    for i in 0..520 {
        write_file(dir.path(), &format!("bulk/f{i:04}.txt"), "plain\n", true).unwrap();
    }
    write_file(
        dir.path(),
        "nested/hidden.rs",
        "fn unique_marker() {}\n",
        true,
    )
    .unwrap();
    let hits = search_code(dir.path(), "unique_marker", 10, None, None).unwrap();
    assert_eq!(hits.len(), 1);
    let missed = search_code(dir.path(), "unique_marker", 10, Some("bulk"), None).unwrap();
    assert!(missed.is_empty());
    let rust_only = search_code(dir.path(), "plain", 5, None, Some("*.rs")).unwrap();
    assert!(rust_only.is_empty());
}

#[test]
fn enforces_command_policy_and_readonly_gating() {
    let dir = tempdir().unwrap();
    assert!(validate_command("/health").is_err());
    assert!(validate_command("rm -rf /").is_err());
    assert!(run_command(dir.path(), "echo hi", false).is_err());
    let ro = run_command(dir.path(), "pwd", false).unwrap();
    assert_eq!(ro["exit_code"], 0);
    let rw = run_command(dir.path(), "echo ok", true).unwrap();
    assert_eq!(rw["exit_code"], 0);
    assert_eq!(rw["stdout"].as_str().unwrap().trim(), "ok");
}

#[test]
fn git_status_and_diff_work_in_git_repo() {
    let dir = tempdir().unwrap();
    assert!(Command::new("git")
        .args(["init"])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());
    write_file(dir.path(), "a.txt", "hello\n", true).unwrap();
    let st = git_status(dir.path()).unwrap();
    assert!(st["status"].as_str().unwrap().contains("a.txt"));
    let df = git_diff(dir.path(), None, false).unwrap();
    assert!(df["diff"].as_str().is_some());
}

#[test]
fn glob_matches_nested_and_basename_patterns() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "src/lib.rs", "pub fn x() {}", true).unwrap();
    write_file(dir.path(), "README.md", "# hi", true).unwrap();
    let rs = glob_files(dir.path(), "*.rs", 20).unwrap();
    assert_eq!(rs, vec!["src/lib.rs"]);
    let nested = glob_files(dir.path(), "src/*.rs", 20).unwrap();
    assert_eq!(nested, vec!["src/lib.rs"]);
    write_file(dir.path(), "root.rs", "fn main() {}", true).unwrap();
    let deep = glob_files(dir.path(), "**/*.rs", 20).unwrap();
    assert_eq!(deep, vec!["root.rs", "src/lib.rs"]);
}

#[test]
fn project_scan_detects_manifests_and_counts_files() {
    let dir = tempdir().unwrap();
    write_file(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"demo\"\n",
        true,
    )
    .unwrap();
    write_file(dir.path(), "src/main.rs", "fn main() {}\n", true).unwrap();
    let scan = project_scan(dir.path()).unwrap();
    assert_eq!(scan["project_types"], json!(["Rust"]));
    assert_eq!(scan["key_files"], json!(["Cargo.toml"]));
    assert_eq!(scan["sampled_files"], 2);
}

#[test]
fn find_symbol_locates_rust_and_python_definitions() {
    let dir = tempdir().unwrap();
    write_file(
        dir.path(),
        "src/lib.rs",
        "pub struct AgentLoop;\npub fn run_agent() {}\n",
        true,
    )
    .unwrap();
    write_file(
        dir.path(),
        "app.py",
        "class AgentLoop:\n    pass\ndef run_agent_helper():\n    return run_agent()\n",
        true,
    )
    .unwrap();
    let structs = find_symbol(dir.path(), "AgentLoop", 10).unwrap();
    assert_eq!(structs.len(), 2);
    let funcs = find_symbol(dir.path(), "run_agent", 10).unwrap();
    assert_eq!(funcs.len(), 1);
    assert_eq!(
        funcs[0].replace('\\', "/"),
        "src/lib.rs:2: pub fn run_agent() {}"
    );
}

#[test]
fn verify_workspace_reports_when_no_runner_exists() {
    let dir = tempdir().unwrap();
    let err = verify_workspace(dir.path(), None).unwrap_err();
    assert!(err.contains("No supported verification runner"));
}

#[test]
fn checkpoint_and_repo_map_work_together() {
    let dir = tempdir().unwrap();
    write_file(dir.path(), "src/app.rs", "pub fn alpha() {}\n", true).unwrap();
    edit_file(dir.path(), "src/app.rs", "alpha", "beta", true, false).unwrap();
    assert!(read_file(dir.path(), "src/app.rs", 1, 5)
        .unwrap()
        .contains("beta"));

    let map = repo_map(dir.path(), 10).unwrap();
    let files = map["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["symbols"][0], "pub fn beta()");

    let restored = restore_checkpoint(dir.path()).unwrap();
    assert_eq!(restored["restored"], "src/app.rs");
    assert!(read_file(dir.path(), "src/app.rs", 1, 5)
        .unwrap()
        .contains("alpha"));
}

#[test]
fn git_worktree_lists_creates_and_removes() {
    let dir = tempdir().unwrap();
    assert!(Command::new("git")
        .args(["init"])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Tester"])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());
    write_file(dir.path(), "README.md", "# demo\n", true).unwrap();
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status
        .success());

    assert!(git_worktree(dir.path(), "create", Some("feat1"), false).is_err());
    let created = git_worktree(dir.path(), "create", Some("feat1"), true).unwrap();
    assert_eq!(created["branch"], "aria-wt/feat1");
    let listed = git_worktree(dir.path(), "list", None, false).unwrap();
    assert!(listed["worktrees"].as_str().unwrap().contains("feat1"));
    let removed = git_worktree(dir.path(), "remove", Some("feat1"), true).unwrap();
    assert!(removed["removed"].as_str().unwrap().contains("feat1"));
}

#[test]
fn exposes_process_and_lsp_tools_and_gates_process_start() {
    let schemas = tool_schemas();
    let names: Vec<&str> = schemas
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["function"]["name"].as_str())
        .collect();
    for expected in [
        "process",
        "lsp_hover",
        "lsp_definition",
        "lsp_references",
        "spawn_subagent",
        "web_search",
        "web_fetch",
    ] {
        assert!(names.contains(&expected), "missing schema for {expected}");
    }

    let dir = tempdir().unwrap();
    let ws_empty = execute_tool(dir.path(), "web_search", &json!({"query": ""}), false);
    assert_eq!(ws_empty["ok"], false);
    let wf_bad = execute_tool(
        dir.path(),
        "web_fetch",
        &json!({"url": "file:///etc/passwd"}),
        false,
    );
    assert_eq!(wf_bad["ok"], false);
    assert_eq!(
            strip_html_to_text("<html><style>body{}</style><body><h1>Hello</h1><script>x()</script><p>World</p></body></html>"),
            "Hello World"
        );
    let sub_denied = execute_tool(
        dir.path(),
        "spawn_subagent",
        &json!({"role": "coder", "prompt": "edit file"}),
        false,
    );
    assert_eq!(sub_denied["ok"], false);
    let denied = execute_tool(
        dir.path(),
        "process",
        &json!({"action": "start", "command": "echo hi"}),
        false,
    );
    assert_eq!(denied["ok"], false);

    let started = execute_tool(
        dir.path(),
        "process",
        &json!({"action": "start", "command": "echo hi_tool"}),
        true,
    );
    assert_eq!(started["ok"], true);
    let id = started["data"]["id"].as_str().unwrap().to_owned();
    let stopped = execute_tool(
        dir.path(),
        "process",
        &json!({"action": "stop", "id": id}),
        true,
    );
    assert_eq!(stopped["ok"], true);
}

#[test]
fn read_skill_lists_and_loads_workspace_skills() {
    let dir = tempfile::tempdir().unwrap();
    let skill_dir = dir.path().join(".claude").join("skills").join("release");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: release\ndescription: Release workflow\n---\nRun cargo test first.\n",
    )
    .unwrap();

    let listed = execute_tool(dir.path(), "read_skill", &json!({}), false);
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["data"]["skills"][0]["name"], "release");

    let loaded = execute_tool(dir.path(), "read_skill", &json!({"name": "release"}), false);
    assert_eq!(loaded["ok"], true);
    assert!(loaded["data"]["content"]
        .as_str()
        .unwrap()
        .contains("Run cargo test first."));
}

#[test]
fn impact_structured_finds_importing_test_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("pricing.py"), "def quote(): return 1\n").unwrap();
    fs::create_dir_all(dir.path().join("tests")).unwrap();
    fs::write(
        dir.path().join("tests/test_pricing.py"),
        "import pricing\ndef test_q(): assert pricing.quote() == 1\n",
    )
    .unwrap();

    let res = impact_structured(dir.path(), &["pricing.py".into()]).unwrap();
    let tests = res["tests"].as_array().unwrap();
    assert!(tests
        .iter()
        .any(|v| v.as_str() == Some("tests/test_pricing.py")));
    assert!(res["impact_summary"]
        .as_str()
        .unwrap()
        .contains("impact: 1 changed"));
}

#[test]
fn restore_checkpoint_handles_b64_and_compact_tool_works() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let cp_dir = dir.path().join(".aria").join("checkpoints");
    fs::create_dir_all(&cp_dir).unwrap();
    let raw_bytes = b"line1\r\nline2\r\n";
    let b64 = base64::engine::general_purpose::STANDARD.encode(raw_bytes);
    fs::write(
        cp_dir.join("history.json"),
        serde_json::to_string(&json!([{"path": "crlf.txt", "existed": true, "content_b64": b64}]))
            .unwrap(),
    )
    .unwrap();
    fs::write(dir.path().join("crlf.txt"), "mutated").unwrap();

    let restored = restore_checkpoint(dir.path()).unwrap();
    assert_eq!(restored["restored"], "crlf.txt");
    assert_eq!(fs::read(dir.path().join("crlf.txt")).unwrap(), raw_bytes);

    let bin_path = dir.path().join("blob.bin");
    fs::write(&bin_path, [0xffu8, 0x00, 0xfe, 0x01]).unwrap();
    save_checkpoint(dir.path(), &bin_path, "blob.bin");
    fs::write(&bin_path, b"overwritten").unwrap();
    let listed = list_checkpoints(dir.path()).unwrap();
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["checkpoints"][0]["kind"], "binary");
    let restored_bin = restore_checkpoint(dir.path()).unwrap();
    assert_eq!(restored_bin["restored"], "blob.bin");
    assert_eq!(fs::read(&bin_path).unwrap(), [0xffu8, 0x00, 0xfe, 0x01]);

    let mut msgs = Vec::new();
    for i in 0..12 {
        msgs.push(json!({"role": if i % 2 == 0 { "user" } else { "assistant" }, "content": "x".repeat(400)}));
    }
    let compacted = execute_tool(
        dir.path(),
        "compact",
        &json!({"messages": msgs, "max_tokens": 200, "keep_recent": 4}),
        false,
    );
    assert_eq!(compacted["ok"], true);
    assert_eq!(compacted["data"]["compacted"], true);
}

#[test]
fn edit_file_tolerates_trailing_whitespace_only_when_unique() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.rs");
    fs::write(&file, "fn alpha() {   \n    let x = 1;\t\n}\n").unwrap();
    let ok = edit_file(
        dir.path(),
        "sample.rs",
        "fn alpha() {\n    let x = 1;\n}",
        "fn alpha() {\n    let x = 2;\n}",
        true,
        false,
    )
    .unwrap();
    assert_eq!(ok["replacements"], 1);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "fn alpha() {\n    let x = 2;\n}\n"
    );

    fs::write(&file, "let a = 1;  \nlet a = 1;\t\n").unwrap();
    let err = edit_file(
        dir.path(),
        "sample.rs",
        "let a = 1;",
        "let a = 2;",
        true,
        false,
    )
    .unwrap_err();
    assert!(err.contains("2 times"));
}

#[test]
fn simulate_action_computes_cross_file_and_test_impact() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("core.py"),
        "def calc(x):\n    return x + 1\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("app.py"),
        "from core import calc\ndef run():\n    return calc(1)\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("test_app.py"),
        "from app import run\ndef test_run():\n    assert run() == 2\n",
    )
    .unwrap();

    let res = execute_tool(
        dir.path(),
        "simulate_action",
        &json!({"path": "core.py"}),
        false,
    );
    assert_eq!(res["ok"], true);
    let data = &res["data"];
    let direct = data["direct"].as_array().unwrap();
    let tests = data["tests"].as_array().unwrap();
    assert!(direct.iter().any(|v| v.as_str() == Some("app.py")));
    assert!(tests.iter().any(|v| v.as_str() == Some("test_app.py")));
    assert!(data["predicted_risk"].is_string());
    assert!(data["fanout_count"].is_u64());
}

#[test]
fn code_diagnostics_reports_python_syntax_errors() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("broken.py");
    fs::write(&bad, "def broken(:\n    pass\n").unwrap();
    let res = execute_tool(
        dir.path(),
        "code_diagnostics",
        &json!({"path": "broken.py"}),
        false,
    );
    if res["ok"].as_bool() == Some(true) {
        assert_eq!(res["data"]["clean"], false);
    }
}

#[test]
fn verify_changes_computes_affected_tests_for_targets() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("lib.py"),
        "def add(a, b):\n    return a + b\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("test_lib.py"),
        "from lib import add\ndef test_add():\n    assert add(1, 2) == 3\n",
    )
    .unwrap();
    let res = execute_tool(
        dir.path(),
        "verify_changes",
        &json!({"paths": ["lib.py"]}),
        false,
    );
    if res["ok"].as_bool() == Some(true) {
        let tests = res["data"]["affected_tests"].as_array().unwrap();
        assert!(tests.iter().any(|v| v.as_str() == Some("test_lib.py")));
    }
}

#[test]
fn agent_finance_dispatch_preserves_method_and_provenance() {
    // A standalone aria-native build is allowed to omit the companion;
    // workspace and packaged runtime tests exercise the real binary.
    if super::super::quant_tools::find_quant_binary().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for (tool, method, input) in [
        (
            "dcf_valuation",
            "dcf",
            json!({"base_fcf": 100, "growth_rates": [0.08], "wacc": 0.10}),
        ),
        (
            "wacc_valuation",
            "wacc",
            json!({"risk_free_rate": 0.04, "beta": 1.2, "equity_risk_premium": 0.05,
                    "cost_of_debt": 0.06, "tax_rate": 0.25, "equity_value": 800}),
        ),
        (
            "peer_comps",
            "peer-comps",
            json!({"peers": [{"symbol": "A", "ev_ebitda": 12}], "target_ebitda": 80}),
        ),
        (
            "optimize_portfolio",
            "portfolio",
            json!({"assets": ["A", "B"], "returns": [0.08, 0.12],
                    "cov_matrix": [[0.04, 0.01], [0.01, 0.09]]}),
        ),
        (
            "risk_metrics",
            "risk-metrics",
            json!({"returns": [0.01, -0.02, 0.015, -0.005, 0.02]}),
        ),
    ] {
        let result = execute_tool(dir.path(), tool, &input, false);
        assert_eq!(result["ok"], true, "{tool}: {result}");
        assert_eq!(result["data"]["source"], "aria-quant");
        let provenance = &result["data"]["provenance"];
        assert_eq!(provenance["method"], method);
        assert_eq!(provenance["source"], "caller-supplied inputs");
        assert_eq!(provenance["market_quote"], false);
    }
}

#[test]
fn agent_backtest_dispatch_keeps_fixture_output_and_provenance() {
    if super::super::quant_tools::find_quant_binary().is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../../quant/tests/fixtures/agent-backtest.json"
    ))
    .unwrap();
    for fixture in fixtures.as_array().unwrap() {
        let result = execute_tool(dir.path(), "run_backtest", &fixture["agent"], false);
        assert_eq!(result["ok"], true, "{}: {result}", fixture["name"]);
        let mut expected =
            super::super::quant_tools::run_native_quant_tool("backtest", &fixture["typed"])
                .unwrap();
        let expected_fields = expected.as_object_mut().unwrap();
        let trades = expected_fields.remove("trades").unwrap();
        expected_fields.insert("recent_trades".into(), trades);
        expected_fields.insert("source".into(), json!("aria-quant"));
        assert_eq!(result["data"], expected, "{}", fixture["name"]);
    }
}

#[test]
fn solve_spatial_constraints_tool_runs_via_execute_tool() {
    let dir = tempfile::tempdir().unwrap();
    let res = execute_tool(
        dir.path(),
        "solve_spatial_constraints",
        &json!({
            "operation": "inverse_kinematics_2d",
            "target": [0.5, 0.0],
            "link_lengths": [0.4, 0.4]
        }),
        false,
    );
    assert_eq!(res["ok"], true);
    assert_eq!(res["data"]["reachable"], true);
}

#[test]
fn execute_tool_enforces_workspace_tool_policy_json() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".aria")).unwrap();
    fs::write(dir.path().join("secret.txt"), "top-secret").unwrap();
    fs::write(
        dir.path().join(".aria/tool_policy.json"),
        json!({ "denied": ["read_file(secret.txt)"] }).to_string(),
    )
    .unwrap();
    let denied = execute_tool(
        dir.path(),
        "read_file",
        &json!({"path": "secret.txt"}),
        true,
    );
    assert_eq!(denied["ok"], false);
    assert!(denied["error"].as_str().unwrap().contains("denied"));
}

#[test]
fn risk_policy_check_tool_enforces_strictest_limits() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = execute_tool(
        dir.path(),
        "risk_policy_check",
        &json!({
            "target_weight": 0.30,
            "max_position_weight": 0.20,
            "is_short": true
        }),
        false,
    );
    assert_eq!(blocked["ok"], true);
    assert_eq!(blocked["data"]["allowed"], false);
    assert!(blocked["data"]["violations"].as_array().unwrap().len() >= 2);
}

#[test]
fn detect_destructive_git_command_catches_direct_chained_and_shell_wrapped() {
    assert_eq!(
        detect_destructive_git_command("git reset --hard HEAD~1"),
        Some("git reset --hard")
    );
    assert_eq!(
        detect_destructive_git_command("git clean -fd"),
        Some("git clean")
    );
    assert_eq!(
        detect_destructive_git_command("git checkout -- src/main.rs"),
        Some("git checkout --")
    );
    assert_eq!(
        detect_destructive_git_command("git restore src/main.rs"),
        Some("git restore")
    );
    assert_eq!(
        detect_destructive_git_command("sh -c \"echo ok && git reset --hard\""),
        Some("git reset --hard")
    );
    assert_eq!(
        detect_destructive_git_command("bash -c 'git -C repo clean -fdx'"),
        Some("git clean")
    );
    // Safe git commands are not flagged.
    assert_eq!(detect_destructive_git_command("git status"), None);
    assert_eq!(detect_destructive_git_command("git clean -n"), None);
    assert_eq!(
        detect_destructive_git_command("git restore --staged foo.rs"),
        None
    );
    assert_eq!(
        detect_destructive_git_command("git checkout -b feat/new"),
        None
    );
}

#[test]
fn managed_worktree_create_reuse_and_refuse_dirty_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    assert!(Command::new("git")
        .args(["init"])
        .current_dir(ws)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(ws)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(ws)
        .status()
        .unwrap()
        .success());
    fs::write(ws.join("README.md"), "hello\n").unwrap();
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(ws)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(ws)
        .status()
        .unwrap()
        .success());

    let wt1 = ensure_managed_worktree(ws, Some("demo")).unwrap();
    assert!(!wt1.reused);
    assert_eq!(wt1.branch, "aria-wt/demo");
    assert!(wt1.path.is_dir());

    // Second call reuses existing worktree.
    let wt2 = ensure_managed_worktree(ws, Some("demo")).unwrap();
    assert!(wt2.reused);
    assert_eq!(wt2.path, wt1.path);

    // Dirty worktree refuses cleanup without force.
    fs::write(wt1.path.join("dirty.txt"), "uncommitted").unwrap();
    let err = remove_managed_worktree(ws, "demo", false).unwrap_err();
    assert!(err.contains("dirty"));

    // Clean worktree removes cleanly.
    fs::remove_file(wt1.path.join("dirty.txt")).unwrap();
    remove_managed_worktree(ws, "demo", false).unwrap();
    assert!(!wt1.path.exists());
}

#[test]
fn recovery_hint_for_tool_guides_edit_and_command_failures() {
    let non_unique = json!({ "ok": false, "error": "old_string is not unique in file" });
    assert!(recovery_hint_for_tool("edit_file", &non_unique)
        .unwrap()
        .contains("more surrounding context"));

    let missing = json!({ "ok": false, "error": "Target text not found" });
    assert!(recovery_hint_for_tool("edit_file", &missing)
        .unwrap()
        .contains("read_file"));

    let failed_cmd = json!({ "ok": true, "data": { "exit_code": 101 } });
    assert!(recovery_hint_for_tool("run_command", &failed_cmd)
        .unwrap()
        .contains("first reported error"));

    let ok_cmd = json!({ "ok": true, "data": { "exit_code": 0 } });
    assert!(recovery_hint_for_tool("run_command", &ok_cmd).is_none());
}

#[test]
fn restore_checkpoints_rewinds_multiple_steps() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    write_file(ws, "a.txt", "v1", true).unwrap();
    write_file(ws, "a.txt", "v2", true).unwrap();
    write_file(ws, "b.txt", "new", true).unwrap();
    assert_eq!(list_checkpoints(ws).unwrap()["count"], 3);

    let rewound = restore_checkpoints(ws, 2).unwrap();
    assert_eq!(rewound["count"], 2);
    assert_eq!(rewound["remaining"], 1);
    assert!(!ws.join("b.txt").exists());
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "v1");

    let single = restore_checkpoint(ws).unwrap();
    assert_eq!(single["restored"], "a.txt");
    assert_eq!(single["remaining"], 0);
    assert!(!ws.join("a.txt").exists());
}

#[test]
fn spawn_subagent_parallel_tasks_validates_write_mode_and_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();

    let empty = execute_subagent_tool(ws, &json!({ "tasks": [] }), false).unwrap_err();
    assert!(empty.contains("must not be empty"));

    let denied = execute_subagent_tool(
        ws,
        &json!({
            "tasks": [
                { "role": "research", "prompt": "read README" },
                { "role": "coder", "prompt": "edit file" }
            ]
        }),
        false,
    )
    .unwrap_err();
    assert!(denied.contains("tasks[1]"));
    assert!(denied.contains("--allow-write"));

    let too_many = execute_subagent_tool(
        ws,
        &json!({
            "tasks": (0..9)
                .map(|i| json!({ "prompt": format!("task {i}") }))
                .collect::<Vec<_>>()
        }),
        false,
    )
    .unwrap_err();
    assert!(too_many.contains("at most 8"));
}

#[test]
fn restore_last_turn_checkpoints_rewinds_entire_turn_only() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    with_checkpoint_turn("turn-1", || {
        write_file(ws, "a.txt", "v1", true).unwrap();
    });
    with_checkpoint_turn("turn-2", || {
        write_file(ws, "a.txt", "v2", true).unwrap();
        write_file(ws, "b.txt", "new", true).unwrap();
    });
    let listed = list_checkpoints(ws).unwrap();
    assert_eq!(listed["count"], 3);
    assert_eq!(listed["checkpoints"][0]["turn_id"], "turn-2");
    assert_eq!(listed["checkpoints"][2]["turn_id"], "turn-1");

    let rewound = restore_last_turn_checkpoints(ws).unwrap();
    assert_eq!(rewound["turn_id"], "turn-2");
    assert_eq!(rewound["count"], 2);
    assert_eq!(rewound["remaining"], 1);
    assert!(!ws.join("b.txt").exists());
    assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "v1");
}

#[test]
fn has_verifier_detects_polyglot_manifests() {
    for manifest in [
        "aria-rs/Cargo.toml",
        "pom.xml",
        "build.gradle.kts",
        "Package.swift",
        "CMakeLists.txt",
    ] {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_verifier(dir.path()));
        let path = dir.path().join(manifest);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, "").unwrap();
        assert!(has_verifier(dir.path()), "expected verifier for {manifest}");
    }
}

#[test]
fn closest_match_hint_surfaces_line_window_and_indentation_note() {
    let content = "fn main() {\n    let x = 1;\n    let y = 2;\n}\n";
    let miss = replace_unique_or_trimmed_lines(
        content,
        "  let x = 1;\n  let y = 3;",
        "  let x = 2;",
        "src/main.rs",
    )
    .unwrap_err();
    assert!(miss.contains("Closest lines 1..=4"));
    assert!(miss.contains("2:     let x = 1;"));
    assert!(miss.contains("indentation or whitespace may differ"));
}

#[test]
fn read_file_attaches_scoped_subdirectory_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("services/api");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("AGENTS.md"), "Always keep endpoints idempotent.").unwrap();
    fs::write(sub.join("handler.rs"), "pub fn handle() {}\n").unwrap();

    let out = execute_tool(
        dir.path(),
        "read_file",
        &json!({ "path": "services/api/handler.rs" }),
        false,
    );
    assert_eq!(out["ok"], true);
    let scoped = out["data"]["scoped_instructions"].as_array().unwrap();
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0]["path"], "services/api/AGENTS.md");
    assert!(scoped[0]["content"]
        .as_str()
        .unwrap()
        .contains("idempotent"));

    fs::write(sub.join("routes.rs"), "pub fn route() {}\n").unwrap();
    with_scoped_instructions_dedup(|| {
        let first = execute_tool(
            dir.path(),
            "read_file",
            &json!({ "path": "services/api/handler.rs" }),
            false,
        );
        assert!(first["data"]["scoped_instructions"].is_array());

        let second = execute_tool(
            dir.path(),
            "read_file",
            &json!({ "path": "services/api/routes.rs" }),
            false,
        );
        assert!(second["data"].get("scoped_instructions").is_none());
    });
}

#[test]
fn plan_mode_write_lock_allows_markdown_and_blocks_source_files() {
    let dir = tempfile::tempdir().unwrap();
    crate::engine::plan::with_plan_mode_write_lock(true, || {
        let blocked = execute_tool(
            dir.path(),
            "write_file",
            &json!({ "path": "src/main.rs", "content": "fn main() {}" }),
            true,
        );
        assert_eq!(blocked["ok"], false);
        assert!(blocked["error"].as_str().unwrap().contains("Plan Mode"));

        let allowed = execute_tool(
            dir.path(),
            "write_file",
            &json!({ "path": "PLAN.md", "content": "# Plan\n" }),
            true,
        );
        assert_eq!(allowed["ok"], true);
    });
    assert!(!crate::engine::plan::is_plan_mode_write_locked());
}
