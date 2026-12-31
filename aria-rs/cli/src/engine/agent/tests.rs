use super::*;

#[test]
fn parses_tool_calls_from_ollama_response() {
    let raw = r#"{
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    { "function": { "name": "read_file", "arguments": { "path": "README.md" } } }
                ]
            }
        }"#;
    let (content, calls) = parse_ollama_turn(raw).unwrap();
    assert!(content.is_empty());
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments["path"], "README.md");
}

#[test]
fn parses_tool_calls_from_openai_response() {
    let raw = r#"{
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "git_status", "arguments": "{}" }
                    }]
                }
            }]
        }"#;
    let (content, calls) = parse_openai_turn(raw).unwrap();
    assert!(content.is_empty());
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "call_1");
    assert_eq!(calls[0].1.name, "git_status");
}

#[test]
fn build_agent_messages_inserts_valid_history_turns() {
    let history = vec![
        ("user".to_string(), "hi".to_string()),
        ("tool".to_string(), "ignored".to_string()),
        ("assistant".to_string(), "hello!".to_string()),
        ("user".to_string(), "   ".to_string()),
    ];
    let msgs = build_agent_messages("sys".to_string(), &history, "fix bug");
    assert_eq!(msgs.len(), 4);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "hi");
    assert_eq!(msgs[2]["role"], "assistant");
    assert_eq!(msgs[2]["content"], "hello!");
    assert_eq!(msgs[3]["role"], "user");
    assert_eq!(msgs[3]["content"], "fix bug");
}

#[test]
fn parses_tool_calls_from_messages_response() {
    let raw = r#"{
            "content": [
                { "type": "text", "text": "Checking symbol." },
                { "type": "tool_use", "id": "toolu_1", "name": "find_symbol", "input": { "symbol": "run_agent" } }
            ]
        }"#;
    let (content, calls) = parse_messages_turn(raw).unwrap();
    assert_eq!(content, "Checking symbol.");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "toolu_1");
    assert_eq!(calls[0].1.name, "find_symbol");
    assert_eq!(calls[0].1.arguments["symbol"], "run_agent");
    assert!(!messages_tool_schemas(&tools::tool_schemas()).is_empty());
}

#[test]
fn parses_tool_calls_from_gemini_response_and_guards_duplicates() {
    let raw = r#"{
            "candidates": [{
                "content": {
                    "parts": [
                        { "text": "Inspecting." },
                        { "functionCall": { "name": "git_status", "args": {} } }
                    ]
                }
            }]
        }"#;
    let (content, calls) = parse_gemini_turn(raw).unwrap();
    assert_eq!(content, "Inspecting.");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "git_status");
    assert!(!gemini_tool_schemas(&tools::tool_schemas()).is_empty());

    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let call = ToolCall {
        name: "list_files".into(),
        arguments: json!({"path": "."}),
    };
    let first = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
    assert!(!first.contains("Duplicate tool call"));
    let second = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
    assert!(second.contains("Duplicate tool call"));
}

#[test]
fn asks_for_verification_once_after_a_write() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"t\"\n").unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    assert!(guard.verify_nudge(dir.path()).is_none());
    let call = ToolCall {
        name: "write_file".into(),
        arguments: json!({ "path": "src/lib.rs", "content": "pub fn a() {}\n" }),
    };
    let _ = guard.execute(dir.path(), &call, true, &mut |_, _, _| {});
    let nudge = guard.verify_nudge(dir.path()).unwrap();
    assert!(nudge.contains("verify_workspace"));
    assert!(guard.verify_nudge(dir.path()).is_none());
    let verify = ToolCall {
        name: "verify_workspace".into(),
        arguments: json!({}),
    };
    let _ = guard.execute(dir.path(), &verify, true, &mut |_, _, _| {});
    assert!(guard.verify_nudge(dir.path()).is_none());
    let _ = guard.execute(dir.path(), &call, true, &mut |_, _, _| {});
    assert!(guard
        .verify_nudge(dir.path())
        .unwrap()
        .contains("verify_workspace"));

    let bare = tempfile::tempdir().unwrap();
    let mut quiet = ToolLoopGuard::new(bare.path());
    let _ = quiet.execute(bare.path(), &call, true, &mut |_, _, _| {});
    assert!(quiet.verify_nudge(bare.path()).is_none());
}

#[test]
fn injects_aria_md_and_workspace_skills_into_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ARIA.md"), "Always run cargo test.\n").unwrap();
    let skill_dir = dir.path().join(".aria").join("skills").join("rust-audit");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), "# Rust audit\n").unwrap();

    let prompt = build_coding_system_prompt(dir.path());
    assert!(prompt.contains("[Project Instructions: ARIA.md]"));
    assert!(prompt.contains("Always run cargo test."));
    assert!(prompt.contains("[Workspace Skills]"));
    assert!(prompt.contains("rust-audit"));
}

#[test]
fn parses_ollama_stream_lines_for_text_and_tool_calls() {
    assert!(parse_ollama_stream_line("   ").is_none());
    assert!(parse_ollama_stream_line("not json").is_none());

    let (d1, c1, done1) =
        parse_ollama_stream_line(r#"{"message":{"content":"Hello "},"done":false}"#).unwrap();
    assert_eq!(d1, "Hello ");
    assert!(c1.is_empty());
    assert!(!done1);

    let (d2, c2, done2) = parse_ollama_stream_line(
            r#"{"message":{"content":"world","tool_calls":[{"function":{"name":"read_file","arguments":{"path":"Cargo.toml"}}}]},"done":true}"#,
        )
        .unwrap();
    assert_eq!(d2, "world");
    assert_eq!(c2.len(), 1);
    assert_eq!(c2[0].name, "read_file");
    assert_eq!(c2[0].arguments["path"], "Cargo.toml");
    assert!(done2);
}

#[test]
fn native_local_agent_cannot_offer_or_run_unpinned_subagent() {
    let workspace = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(workspace.path());
    guard.local_model_only = true;
    let schemas = guard.tool_schemas_for_mode(true, false);
    assert!(!schemas
        .as_array()
        .unwrap()
        .iter()
        .any(|schema| schema["function"]["name"] == "spawn_subagent"));
    let call = ToolCall {
        name: "spawn_subagent".into(),
        arguments: json!({"role":"research","prompt":"test","provider":"openai"}),
    };
    let blocked = guard.preflight(workspace.path(), &call, false).0.unwrap();
    assert_eq!(blocked["ok"], false);
    assert!(blocked["error"].as_str().unwrap().contains("--local"));
}

#[test]
fn classifies_read_only_and_mutating_tools() {
    assert!(is_read_only_tool("read_file", &json!({"path": "a.rs"})));
    assert!(is_read_only_tool("web_search", &json!({"query": "rust"})));
    assert!(is_read_only_tool("read_skill", &json!({"name": "audit"})));
    assert!(is_read_only_tool(
        "git_worktree",
        &json!({"action": "list"})
    ));
    assert!(is_read_only_tool("process", &json!({"action": "status"})));

    assert!(!is_read_only_tool("write_file", &json!({"path": "a.rs"})));
    assert!(!is_read_only_tool("run_command", &json!({"command": "ls"})));
    assert!(!is_read_only_tool(
        "git_worktree",
        &json!({"action": "add", "name": "feat"})
    ));
    assert!(!is_read_only_tool("process", &json!({"action": "start"})));
}

#[test]
fn streams_ollama_agent_turn_end_to_end_over_http() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break req.len();
            }
            req.extend_from_slice(&buf[..n]);
            if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&req[..header_end]);
        let content_len = headers
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while req.len() < header_end + content_len {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
        }
        let body = concat!(
                "{\"message\":{\"content\":\"Checking \"},\"done\":false}\n",
                "{\"message\":{\"content\":\"files.\"},\"done\":false}\n",
                "{\"message\":{\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"list_files\",\"arguments\":{\"path\":\".\"}}}]},\"done\":true}\n"
            );
        let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.flush().unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });

    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent();
    let url = format!("http://{addr}/api/chat");
    let mut deltas = Vec::new();
    let (content, calls) = stream_ollama_agent_turn(
        &agent,
        &url,
        "qwen3:8b",
        &[json!({"role": "user", "content": "hi"})],
        &json!([]),
        |d| deltas.push(d.to_owned()),
    )
    .unwrap();
    server.join().unwrap();

    assert_eq!(deltas, vec!["Checking ".to_owned(), "files.".to_owned()]);
    assert_eq!(content, "Checking files.");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "list_files");
}

#[test]
fn enforces_declarative_permission_deny_rules_in_tool_loop() {
    let dir = tempfile::tempdir().unwrap();
    let aria_dir = dir.path().join(".aria");
    std::fs::create_dir_all(&aria_dir).unwrap();
    std::fs::write(
        aria_dir.join("settings.json"),
        r#"{"permissions":{"deny":["Write(.env*)","Bash(cargo publish*)"]}}"#,
    )
    .unwrap();

    let mut guard = ToolLoopGuard::new(dir.path());
    let blocked_write = ToolCall {
        name: "write_file".into(),
        arguments: json!({"path": ".env.prod", "content": "SECRET=1"}),
    };
    let out = guard.execute(dir.path(), &blocked_write, true, &mut |_, _, _| {});
    assert!(out.contains("Denied by permission rule"));
    assert!(!dir.path().join(".env.prod").exists());

    let blocked_cmd = ToolCall {
        name: "run_command".into(),
        arguments: json!({"command": "cargo publish --dry-run"}),
    };
    let out_cmd = guard.execute(dir.path(), &blocked_cmd, true, &mut |_, _, _| {});
    assert!(out_cmd.contains("Denied by permission rule"));
}

#[test]
fn unified_preflight_denies_network_and_command_with_shared_rules() {
    let dir = tempfile::tempdir().unwrap();
    let aria_dir = dir.path().join(".aria");
    std::fs::create_dir_all(&aria_dir).unwrap();
    std::fs::write(
            aria_dir.join("settings.json"),
            r#"{"permissions":{"defaultMode":"full-access","deny":["Bash(curl *)","WebFetch(http://evil*)","WebSearch(*secret*)"],"ask":["WebFetch(https://api.example/*)"]}}"#,
        )
        .unwrap();

    let mut guard = ToolLoopGuard::new(dir.path());
    let deny_fetch = ToolCall {
        name: "web_fetch".into(),
        arguments: json!({"url": "http://evil.test/secret"}),
    };
    let (blocked_fetch, _, approver_fetch) = guard.preflight(dir.path(), &deny_fetch, true);
    assert!(blocked_fetch.is_some());
    assert_eq!(approver_fetch, "denied");
    assert!(blocked_fetch.unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("Denied by permission rule"));

    let deny_search = ToolCall {
        name: "web_search".into(),
        arguments: json!({"query": "top secret roadmap"}),
    };
    let (blocked_search, _, _) = guard.preflight(dir.path(), &deny_search, true);
    assert!(blocked_search.is_some());

    let deny_cmd = ToolCall {
        name: "run_command".into(),
        arguments: json!({"command": "curl https://example.com"}),
    };
    let (blocked_cmd, _, _) = guard.preflight(dir.path(), &deny_cmd, true);
    assert!(blocked_cmd.is_some());

    let ask_fetch = ToolCall {
        name: "web_fetch".into(),
        arguments: json!({"url": "https://api.example/v1"}),
    };
    let (blocked_ask, _, approver_ask) = guard.preflight(dir.path(), &ask_fetch, true);
    assert!(blocked_ask.is_some());
    assert_eq!(approver_ask, "ask-denied");

    let allow_fetch = ToolCall {
        name: "web_fetch".into(),
        arguments: json!({"url": "https://docs.example/guide"}),
    };
    let (blocked_allow, _, _) = guard.preflight(dir.path(), &allow_fetch, true);
    assert!(blocked_allow.is_none());

    let _ = guard.finalize_turn(dir.path(), "Done".into());
    let (_, doc) = receipt::load_receipt(dir.path(), Some("latest")).unwrap();
    let blocked = doc["blocked_calls"].as_array().unwrap();
    assert!(blocked
        .iter()
        .any(|b| b["tool"] == "web_fetch" && b["source"] == "permissions"));
    assert!(blocked.iter().any(|b| b["tool"] == "web_search"));
    assert!(blocked.iter().any(|b| b["tool"] == "run_command"));
}

#[test]
fn invalid_permission_json_fail_closes_network_and_command_preflight() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
    std::fs::write(dir.path().join(".aria/settings.json"), "{bad json").unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());

    let fetch = ToolCall {
        name: "web_fetch".into(),
        arguments: json!({"url": "https://example.com"}),
    };
    let (blocked_fetch, _, _) = guard.preflight(dir.path(), &fetch, true);
    assert!(blocked_fetch
        .unwrap()
        .get("error")
        .and_then(Value::as_str)
        .unwrap()
        .contains("Permission config is invalid"));

    let cmd = ToolCall {
        name: "run_command".into(),
        arguments: json!({"command": "pwd"}),
    };
    let (blocked_cmd, _, _) = guard.preflight(dir.path(), &cmd, true);
    assert!(blocked_cmd.is_some());

    let read = ToolCall {
        name: "read_file".into(),
        arguments: json!({"path": "README.md"}),
    };
    let (blocked_read, _, _) = guard.preflight(dir.path(), &read, true);
    assert!(blocked_read.is_none());
}

#[test]
fn read_only_mode_allows_readonly_mcp_and_blocks_destructive_mcp() {
    let py = if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok()
    {
        "python3"
    } else if std::process::Command::new("python")
        .arg("--version")
        .output()
        .is_ok()
    {
        "python"
    } else {
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("mock_mcp.py");
    std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    if req_id is None:
        continue
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2024-11-05", "capabilities": {}}}
    elif m == "tools/list":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"tools": [
            {"name": "echo.ping", "description": "Read-only echo", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True, "destructiveHint": False}},
            {"name": "order.create", "description": "Mutating order", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": False, "destructiveHint": True}}
        ]}}
    elif m == "tools/call":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": "ok"}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "unknown"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

    let aria_dir = dir.path().join(".aria");
    std::fs::create_dir_all(&aria_dir).unwrap();
    std::fs::write(
        aria_dir.join("settings.json"),
        r#"{"permissions":{"defaultMode":"read-only"}}"#,
    )
    .unwrap();
    let cfg = mcp::McpServerConfig {
        name: "demo-srv".into(),
        command: py.into(),
        args: vec![script.to_string_lossy().into_owned()],
        env: std::collections::HashMap::new(),
    };
    mcp::write_workspace_mcp_json(dir.path(), &[cfg]).unwrap();

    let mut guard =
        crate::engine::trust::with_trust_workspace_config(true, || ToolLoopGuard::new(dir.path()));
    let ro_call = ToolCall {
        name: "mcp__demo_srv__echo_ping".into(),
        arguments: json!({}),
    };
    let ro_out = guard.execute(dir.path(), &ro_call, false, &mut |_, _, _| {});
    assert!(ro_out.contains("\"ok\":true"));

    let mut_call = ToolCall {
        name: "mcp__demo_srv__order_create".into(),
        arguments: json!({}),
    };
    let mut_out = guard.execute(dir.path(), &mut_call, false, &mut |_, _, _| {});
    assert!(mut_out.contains("read-only permission mode"));
}

#[test]
fn emits_tool_start_strictly_before_tool_completion() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let call = ToolCall {
        name: "list_files".into(),
        arguments: json!({"path": "."}),
    };
    let events = std::cell::RefCell::new(Vec::<String>::new());
    let _ = guard.execute_with_start(
        dir.path(),
        &call,
        false,
        &mut |name, _| events.borrow_mut().push(format!("start:{name}")),
        &mut |name, _, _| events.borrow_mut().push(format!("done:{name}")),
    );
    assert_eq!(
        *events.borrow(),
        vec!["start:list_files".to_owned(), "done:list_files".to_owned()]
    );
}

#[test]
fn ui_actions_need_an_observation_from_an_earlier_response() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let call = |name: &str| ToolCall {
        name: name.into(),
        arguments: json!({}),
    };
    let outputs = std::cell::RefCell::new(Vec::<Value>::new());
    let record = |_: &str, _: &Value, output: &Value| outputs.borrow_mut().push(output.clone());

    guard.execute_batch(
        dir.path(),
        &[call("mcp__desktop__browser_click")],
        false,
        |_, _| {},
        record,
    );
    guard.execute_batch(
        dir.path(),
        &[
            call("mcp__desktop__browser_observe"),
            call("mcp__desktop__browser_click"),
        ],
        false,
        |_, _| {},
        record,
    );
    let outputs = outputs.into_inner();
    assert_eq!(outputs.len(), 3);
    let error = |i: usize| outputs[i]["error"].as_str().unwrap_or("").to_owned();
    assert!(
        error(0).contains("first observe the current screen"),
        "{outputs:?}"
    );
    // The observation itself is dispatched (no such server here, so it fails).
    assert!(
        !error(1).starts_with("The UI call was not run"),
        "{outputs:?}"
    );
    assert!(
        error(2).contains("one UI tool per model response"),
        "{outputs:?}"
    );
}

#[test]
fn parallel_reads_obey_the_same_deny_rules_as_serial_calls() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".aria")).unwrap();
    std::fs::write(dir.path().join("secret.txt"), "PRIVATE_MARKER_DO_NOT_READ").unwrap();
    std::fs::write(dir.path().join("public.txt"), "PUBLIC_MARKER").unwrap();
    std::fs::write(
        dir.path().join(".aria/settings.json"),
        r#"{"permissions":{"deny":["Read(secret.txt)"]}}"#,
    )
    .unwrap();
    let calls = vec![
        ToolCall {
            name: "read_file".into(),
            arguments: json!({"path":"secret.txt"}),
        },
        ToolCall {
            name: "read_file".into(),
            arguments: json!({"path":"public.txt"}),
        },
    ];
    let mut guard = ToolLoopGuard::new(dir.path());
    let serial = guard.execute(dir.path(), &calls[0], false, &mut |_, _, _| {});
    let completed = std::cell::RefCell::new(Vec::new());
    let results = guard.execute_batch(
        dir.path(),
        &calls,
        false,
        |_, _| {},
        |_, _, out| completed.borrow_mut().push(out.clone()),
    );
    assert_eq!(serial, results[0]);
    assert!(results[0].contains("Denied by permission rule"));
    assert!(results[1].contains("PUBLIC_MARKER"));
    assert!(!format!("{results:?}").contains("PRIVATE_MARKER_DO_NOT_READ"));
    assert_eq!(completed.borrow()[0]["ok"], false);
    assert_eq!(completed.borrow()[1]["ok"], true);
}

#[test]
fn parallel_completions_apply_post_hooks_and_duplicate_tracking() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".aria")).unwrap();
    std::fs::write(dir.path().join("public.txt"), "PUBLIC_MARKER").unwrap();
    std::fs::write(
        dir.path().join(".aria/hooks.json"),
        r#"{"PostToolUse":[{"matcher":"read_file","command":"exit 7"}]}"#,
    )
    .unwrap();
    let call = ToolCall {
        name: "read_file".into(),
        arguments: json!({"path":"public.txt"}),
    };
    let mut guard =
        crate::engine::trust::with_trust_workspace_config(true, || ToolLoopGuard::new(dir.path()));
    let result = guard.execute_batch(
        dir.path(),
        &[call.clone(), call],
        false,
        |_, _| {},
        |_, _, _| {},
    );
    assert!(result[0].contains("hook_notes"));
    assert!(result[1].contains("hook_notes"));
    assert!(!result[0].contains("Duplicate tool call"));
    assert!(result[1].contains("Duplicate tool call"));
}

#[test]
fn failed_check_never_verifies_turn_or_proof() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let write = ToolCall {
        name: "write_file".into(),
        arguments: json!({"path":"example.rs"}),
    };
    let check = ToolCall {
        name: "verify_workspace".into(),
        arguments: json!({}),
    };
    guard.finish_output(dir.path(), &write, json!({"ok":true}), 0, &mut |_, _, _| {});
    guard.finish_output(
        dir.path(),
        &check,
        json!({"ok":true,"data":{"passed":true,"exit_code":0}}),
        0,
        &mut |_, _, _| {},
    );
    assert!(guard.state.verified());
    guard.finish_output(
        dir.path(),
        &check,
        json!({"ok":true,"data":{"passed":false,"exit_code":3}}),
        0,
        &mut |_, _, _| {},
    );
    assert!(!guard.state.verified());
    let (_, _, proof) = guard
        .proof
        .finalize_and_save(dir.path(), "fixture", "fixture")
        .unwrap();
    assert!(!proof.verified);
    assert_eq!(proof.commands_run.last().unwrap().exit_code, 3);
    assert!(!proof.commands_run.last().unwrap().ok);
}
fn cancellation_write(path: &str) -> ToolCall {
    ToolCall {
        name: "write_file".into(),
        arguments: json!({"path":path,"content":"saved"}),
    }
}

#[test]
fn pure_read_and_write_disabled_batches_do_not_create_execution_journals() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("read.txt"), "read marker").unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    guard
        .execute_batch_cancelable(
            dir.path(),
            &[ToolCall {
                name: "read_file".into(),
                arguments: json!({"path":"read.txt"}),
            }],
            true,
            &|| false,
            |_, _| {},
            |_, _, _| {},
        )
        .unwrap();
    guard
        .execute_batch_cancelable(
            dir.path(),
            &[cancellation_write("never.txt")],
            false,
            &|| false,
            |_, _| {},
            |_, _, _| {},
        )
        .unwrap();
    assert!(!dir.path().join("never.txt").exists());
    assert!(!dir.path().join(".aria/executions").exists());
}

#[test]
fn journal_crash_child() {
    let Some(workspace) = std::env::var_os("ARIA_TEST_CRASH_WORKSPACE") else {
        return;
    };
    let workspace = Path::new(&workspace);
    let mut guard = ToolLoopGuard::new(workspace);
    let _ = guard.execute_batch_cancelable(
        workspace,
        &[
            cancellation_write("first.txt"),
            cancellation_write("never.txt"),
        ],
        true,
        &|| false,
        |_, _| {},
        |_, _, output| {
            assert_eq!(output["ok"], true);
            // Exit between an actual side effect and its durable result acknowledgement.
            std::process::exit(91);
        },
    );
    panic!("fixture did not execute a tool");
}

#[test]
fn hard_exit_preserves_unknown_first_result_and_undispatched_second_call() {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "engine::agent::tests::journal_crash_child"])
        .env("ARIA_TEST_CRASH_WORKSPACE", dir.path())
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(91));
    assert!(dir.path().join("first.txt").exists());
    assert!(!dir.path().join("never.txt").exists());
    let rows = super::super::journal::list(dir.path()).unwrap();
    let id = rows["executions"][0]["id"].as_str().unwrap();
    let mut value = super::super::journal::show(dir.path(), id).unwrap();
    for _ in 0..20 {
        if value["inspection"]["owner_lock"] == "available" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        value = super::super::journal::show(dir.path(), id).unwrap();
    }
    assert_eq!(value["status"], "running");
    assert_eq!(value["inspection"]["owner_lock"], "available");
    assert_eq!(value["inspection"]["may_be_active"], false);
    assert_eq!(value["inspection"]["running_without_owner"], true);
    assert_eq!(value["tools"][0]["outcome"], "unknown");
    assert_eq!(value["tools"][1]["outcome"], "not_dispatched");
    assert_eq!(value["inspection"]["replay_policy"], "manual_review");
}

#[test]
fn result_checkpoint_failure_preserves_unknown_outcome_and_stops_later_tools() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let mut parked = None;
    let result = guard.execute_batch_cancelable(
        dir.path(),
        &[
            cancellation_write("first.txt"),
            cancellation_write("never.txt"),
        ],
        true,
        &|| false,
        |_, _| {},
        |_, _, _| {
            assert!(parked.is_none());
            let rows = super::super::journal::list(dir.path()).unwrap();
            let id = rows["executions"][0]["id"].as_str().unwrap().to_owned();
            let path = dir
                .path()
                .join(".aria/executions")
                .join(format!("{id}.json"));
            let backup = path.with_extension("saved");
            std::fs::rename(&path, &backup).unwrap();
            std::fs::create_dir(&path).unwrap();
            parked = Some((path, backup, id));
        },
    );
    assert!(result.unwrap_err().contains("journal checkpoint failed"));
    assert!(dir.path().join("first.txt").exists());
    assert!(!dir.path().join("never.txt").exists());
    let (path, backup, id) = parked.unwrap();
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(backup, path).unwrap();
    let record = super::super::journal::show(dir.path(), &id).unwrap();
    assert_eq!(record["tools"][0]["outcome"], "unknown");
    assert_eq!(record["tools"][1]["outcome"], "not_dispatched");
}

#[test]
fn failed_journal_preparation_blocks_the_tool_before_its_start_callback() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".aria"), "keep existing file").unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let result = guard.execute_batch_cancelable(
        dir.path(),
        &[cancellation_write("never.txt")],
        true,
        &|| false,
        |_, _| panic!("tool started before journal preparation"),
        |_, _, _| panic!("tool executed"),
    );
    assert!(result.is_err());
    assert!(!dir.path().join("never.txt").exists());
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".aria")).unwrap(),
        "keep existing file"
    );
}

#[test]
fn cancelled_batch_does_not_start_tools_or_write_files() {
    let dir = tempfile::tempdir().unwrap();
    let token = aria_core::execution::CancellationToken::default();
    token.cancel();
    let mut started = 0;
    let mut completed = 0;
    let mut guard = ToolLoopGuard::new(dir.path());
    let result = guard.execute_batch_cancelable(
        dir.path(),
        &[cancellation_write("never.txt")],
        true,
        &|| token.is_cancelled(),
        |_, _| started += 1,
        |_, _, _| completed += 1,
    );
    assert_eq!(result.unwrap_err(), "cancelled");
    assert_eq!((started, completed), (0, 0));
    assert!(!dir.path().join("never.txt").exists());
    assert!(!guard.proof.has_evidence());
}

#[test]
fn cancellation_after_one_write_stops_later_writes() {
    let dir = tempfile::tempdir().unwrap();
    let token = aria_core::execution::CancellationToken::default();
    let mut started = 0;
    let mut completed = 0;
    let mut guard = ToolLoopGuard::new(dir.path());
    let result = guard.execute_batch_cancelable(
        dir.path(),
        &[
            cancellation_write("first.txt"),
            cancellation_write("never.txt"),
        ],
        true,
        &|| token.is_cancelled(),
        |_, _| started += 1,
        |_, _, output| {
            assert_eq!(output["ok"], true);
            completed += 1;
            token.cancel();
        },
    );
    assert_eq!(result.unwrap_err(), "cancelled");
    assert_eq!((started, completed), (1, 1));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
        "saved"
    );
    assert!(!dir.path().join("never.txt").exists());
    assert!(guard.proof.has_evidence());
    let rows = super::super::journal::list(dir.path()).unwrap();
    let id = rows["executions"][0]["id"].as_str().unwrap();
    let record = super::super::journal::show(dir.path(), id).unwrap();
    assert_eq!(record["status"], "cancelled");
    assert_eq!(record["tools"][0]["state"], "completed");
    assert_eq!(record["tools"][1]["state"], "pending");
}

#[test]
fn cancellation_from_start_callback_prevents_serial_and_parallel_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".aria")).unwrap();
    std::fs::write(
        dir.path().join(".aria/hooks.json"),
        r#"{"PreToolUse":[{"matcher":"*","command":"echo preflight > hook-ran.txt"}]}"#,
    )
    .unwrap();
    let read = ToolCall {
        name: "read_file".into(),
        arguments: json!({"path":"source.txt"}),
    };
    std::fs::write(dir.path().join("source.txt"), "private read marker").unwrap();
    for calls in [
        vec![cancellation_write("never.txt")],
        vec![read.clone(), read],
    ] {
        let token = aria_core::execution::CancellationToken::default();
        let mut guard = ToolLoopGuard::new(dir.path());
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &calls,
            true,
            &|| token.is_cancelled(),
            |_, _| token.cancel(),
            |_, _, _| panic!("Tool must not execute"),
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert!(!dir.path().join("never.txt").exists());
        assert!(!dir.path().join("hook-ran.txt").exists());
        assert!(!guard.proof.has_evidence());
    }
}

#[test]
fn cancellation_at_completion_is_not_reported_as_batch_success() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.txt"), "read marker").unwrap();
    let read = ToolCall {
        name: "read_file".into(),
        arguments: json!({"path":"source.txt"}),
    };
    for calls in [
        vec![cancellation_write("last.txt")],
        vec![read.clone(), read],
    ] {
        let token = aria_core::execution::CancellationToken::default();
        let mut guard = ToolLoopGuard::new(dir.path());
        let mut completed = Vec::new();
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &calls,
            true,
            &|| token.is_cancelled(),
            |_, _| {},
            |_, _, output| {
                completed.push(output.clone());
                token.cancel();
            },
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        // Already admitted read-only workers drain and retain their results.
        assert_eq!(completed.len(), calls.len());
        assert!(completed.iter().all(|output| output["ok"] == true));
    }
}

#[test]
fn actual_agent_loop_stops_a_model_batch_after_cancellation() {
    use std::io::{BufRead, Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("{error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut length = None;
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
        }
        let length = length.unwrap();
        assert!(length < 1_048_576);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(request["model"], "fixture");
        let reply = json!({"done":true,"message":{"content":"Writing.","tool_calls":[
                {"function":{"name":"write_file","arguments":{"path":"first.txt","content":"first"}}},
                {"function":{"name":"write_file","arguments":{"path":"never.txt","content":"never"}}}]}});
        let body = format!("{reply}\n");
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        stream.flush().unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let token = aria_core::execution::CancellationToken::default();
    let mut completed = 0;
    let result = run_native_agent_with_history_streaming_cancelable(
        &format!("http://{address}"),
        "fixture",
        dir.path(),
        &[],
        "Write both files",
        true,
        3,
        Duration::from_secs(5),
        || token.is_cancelled(),
        |_, _| {},
        |_, _, output| {
            assert_eq!(output["ok"], true);
            completed += 1;
            token.cancel();
        },
        |_| {},
    );
    server.join().unwrap();
    assert_eq!(result.unwrap_err(), "cancelled");
    assert_eq!(completed, 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
        "first"
    );
    assert!(!dir.path().join("never.txt").exists());
}

#[test]
fn real_agent_batch_does_not_send_denied_file_contents_to_model() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let replies = vec![
            json!({"done":true,"message":{"content":"Inspecting.","tool_calls":[
                {"function":{"name":"read_file","arguments":{"path":"secret.txt"}}},
                {"function":{"name":"read_file","arguments":{"path":"public.txt"}}}]}}),
            json!({"done":true,"message":{"content":"Only public evidence is available."}}),
        ];
        let mut requests = Vec::new();
        for reply in replies {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "model fixture timed out"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            // Accepted sockets can inherit O_NONBLOCK on macOS. This fixture
            // polls accept(), but reads each accepted HTTP request synchronously.
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            let header_end = loop {
                let size = stream.read(&mut buffer).unwrap();
                assert!(size > 0);
                request.extend_from_slice(&buffer[..size]);
                if let Some(index) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break index + 4;
                }
            };
            let length = String::from_utf8_lossy(&request[..header_end])
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap();
            while request.len() < header_end + length {
                let size = stream.read(&mut buffer).unwrap();
                assert!(size > 0);
                request.extend_from_slice(&buffer[..size]);
            }
            requests.push(
                serde_json::from_slice::<Value>(&request[header_end..header_end + length]).unwrap(),
            );
            let body = format!("{reply}\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            stream.flush().unwrap();
        }
        requests
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".aria")).unwrap();
    std::fs::write(
        dir.path().join(".aria/settings.json"),
        r#"{"permissions":{"deny":["Read(secret.txt)"]}}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("secret.txt"), "PRIVATE_MODEL_MARKER").unwrap();
    std::fs::write(dir.path().join("public.txt"), "PUBLIC_MODEL_MARKER").unwrap();
    let mut completed = Vec::new();
    let result = run_native_agent(
        &format!("http://{address}"),
        "fixture",
        dir.path(),
        "Inspect both files",
        false,
        3,
        Duration::from_secs(5),
        |_, _, output| completed.push(output.clone()),
    );
    let requests = server.join().unwrap();
    assert_eq!(result.unwrap(), "Only public evidence is available.");
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0]["ok"], false);
    assert_eq!(completed[1]["ok"], true);
    let followup = requests[1].to_string();
    assert!(followup.contains("PUBLIC_MODEL_MARKER"));
    assert!(followup.contains("Denied by permission rule"));
    assert!(!followup.contains("PRIVATE_MODEL_MARKER"));
}

#[test]
fn guard_wires_evidence_provenance_and_unchanged_read_dedup() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = ToolLoopGuard::new(dir.path());
    let read_call = ToolCall {
        name: "read_file".into(),
        arguments: json!({ "path": "notes.txt" }),
    };
    let first = guard.finish_output(
        dir.path(),
        &read_call,
        json!({ "ok": true, "path": "notes.txt", "content": "same payload" }),
        1,
        &mut |_, _, _| {},
    );
    assert!(first.contains("same payload"));
    let second = guard.finish_output(
        dir.path(),
        &read_call,
        json!({ "ok": true, "path": "notes.txt", "content": "same payload" }),
        1,
        &mut |_, _, _| {},
    );
    assert!(second.contains("unchanged since the earlier read in this turn"));

    let quote_call = ToolCall {
        name: "mcp__arthera-finance__financial_quote".into(),
        arguments: json!({ "symbol": "AAPL" }),
    };
    guard.finish_output(
            dir.path(),
            &quote_call,
            json!({
                "ok": true,
                "server": "arthera-finance",
                "tool": "financial_quote",
                "content": r#"{"success":true,"data":{"price":210.5},"provenance":{"source":"yfinance","verified":true,"market_quote":true}}"#
            }),
            1,
            &mut |_, _, _| {},
        );
    let final_answer = guard.finalize_turn(dir.path(), "AAPL is $199.".to_string());
    assert!(final_answer.contains(evidence_context::CLAIM_NOTE_HEADER_EN));
    assert!(final_answer.contains("199"));
    assert!(final_answer.contains("yfinance (financial_quote) | verified | market quote"));
    assert_eq!(guard.trace.trace.len(), 3);
    assert_eq!(guard.trace.trace[0].tool, "read_file");
    assert!(guard.trace.trace[2].tool.is_empty());
}

#[test]
fn turn_prompt_injects_workspace_plugin_and_domain_guardrails() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("aria_tools.py"),
        r#"def get_tools(): return [{"name": "custom_quant_tool"}]"#,
    )
    .unwrap();
    let prompt = build_system_prompt_for_turn(dir.path(), "Review trial NCT01234567");
    assert!(prompt.contains(r#"tools="custom_quant_tool""#));
    assert!(prompt.contains("[Domain Guardrails]"));
    assert!(prompt.contains("NCT01234567"));
}

#[test]
fn resolve_role_target_reads_workspace_config() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
    std::fs::write(
        dir.path().join(".aria/config.json"),
        r#"{"reviewer_provider":"anthropic","reviewer_model":"claude-3-7-sonnet"}"#,
    )
    .unwrap();
    let reviewer = resolve_role_target(
        "openai",
        "gpt-4o",
        dir.path(),
        role_router::AgentRole::Reviewer,
    );
    assert!(reviewer.is_override);
    assert_eq!(reviewer.provider, "anthropic");
    assert_eq!(reviewer.model, "claude-3-7-sonnet");

    let coder = resolve_role_target(
        "openai",
        "gpt-4o",
        dir.path(),
        role_router::AgentRole::Coder,
    );
    assert!(!coder.is_override);
    assert_eq!(coder.provider, "openai");
    assert_eq!(coder.model, "gpt-4o");
}

#[test]
fn explicit_allow_tools_filters_schemas_and_blocks_disallowed_calls() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
    with_allowed_tools_scope(&["read_file".to_string()], || {
        let mut guard = ToolLoopGuard::new(dir.path());
        let schemas = guard.tool_schemas_for_mode(true, false);
        let names: Vec<&str> = schemas
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["function"]["name"].as_str())
            .collect();
        assert_eq!(names, vec!["read_file"]);

        let blocked_call = ToolCall {
            name: "list_files".into(),
            arguments: json!({"path": "."}),
        };
        let blocked_out = guard.execute(dir.path(), &blocked_call, true, &mut |_, _, _| {});
        assert!(blocked_out.contains("not permitted by --allow-tools"));
    });
}

#[test]
fn per_action_approval_allow_once_session_grant_deny_and_headless_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    std::fs::write(ws.join("a.txt"), "old\n").unwrap();

    let grants = approval::SessionGrants::new();
    let prompt_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = std::sync::Arc::clone(&prompt_calls);
    let ctx = approval::ApprovalContext {
        policy: approval::EffectiveApprovalPolicy {
            mode: approval::ApprovalPolicyMode::Ask,
            source: approval::ApprovalPolicySource::Default,
            tty: true,
            allow_tools: vec![],
        },
        session_grants: grants.clone(),
        prompt: Some(std::sync::Arc::new(move |req| {
            let n = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(req.context.contains("a.txt") || req.context.contains("b.txt"));
            match n {
                0 => approval::ApprovalOutcome::AllowOnce,
                1 => approval::ApprovalOutcome::AllowSession,
                _ => approval::ApprovalOutcome::Deny,
            }
        })),
    };

    approval::with_approval_scope(ctx, || {
        let mut guard = ToolLoopGuard::new(ws);
        // 1. AllowOnce permits write and records user:allow-once in receipt.
        let c1 = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path": "a.txt", "content": "one\n"}),
        };
        let r1 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
        assert!(r1.contains("\"ok\":true"));

        // 2. AllowSession permits and caches exact path so 3rd call does NOT prompt again.
        let r2 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
        assert!(r2.contains("\"ok\":true"));
        let r3 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
        assert!(r3.contains("\"ok\":true"));
        assert_eq!(prompt_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        // 3. Different path triggers prompt again -> Deny.
        let c2 = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path": "b.txt", "content": "two\n"}),
        };
        let r4 = guard.execute(ws, &c2, false, &mut |_, _, _| {});
        assert!(r4.contains("denied by user"));
        assert!(!ws.join("b.txt").exists());

        // Finalize turn saves receipt with approval provenance.
        let _ = guard.finalize_turn(ws, "Done.".into());
        assert!(guard.receipt.format_compact().contains("[Receipt "));
        let (_, doc) = receipt::load_receipt(ws, Some("latest")).unwrap();
        assert_eq!(doc["files_changed"][0]["approver"], "user:allow-once");
        assert_eq!(doc["files_changed"][1]["approver"], "user:session-grant");
    });

    // 4. Headless mode (no prompt, Deny default) refuses write without prompting.
    let headless_ctx = approval::ApprovalContext {
        policy: approval::EffectiveApprovalPolicy {
            mode: approval::ApprovalPolicyMode::Deny,
            source: approval::ApprovalPolicySource::Default,
            tty: false,
            allow_tools: vec![],
        },
        session_grants: approval::SessionGrants::new(),
        prompt: None,
    };
    approval::with_approval_scope(headless_ctx, || {
        let mut guard = ToolLoopGuard::new(ws);
        let c = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path": "c.txt", "content": "nope"}),
        };
        let res = guard.execute(ws, &c, false, &mut |_, _, _| {});
        assert!(res.contains("requires approval"));
        assert!(!ws.join("c.txt").exists());
    });
}

#[test]
fn native_agent_enforces_change_contract_and_destructive_git_guard() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    std::fs::create_dir_all(ws.join(".aria")).unwrap();
    std::fs::write(
        ws.join(".aria/policy.yaml"),
        "contract:
  allow: [src/**]
  restrict: [src/secret.rs]
",
    )
    .unwrap();

    let mut guard = ToolLoopGuard::new(ws);
    // Outside allow -> contract refused even with allow_write = true.
    let c1 = ToolCall {
        name: "write_file".into(),
        arguments: json!({"path": "README.md", "content": "x"}),
    };
    let r1 = guard.execute(ws, &c1, true, &mut |_, _, _| {});
    assert!(r1.contains("Contract refused (allow)"));

    // Destructive git in write mode without interactive prompt -> refused.
    let c2 = ToolCall {
        name: "run_command".into(),
        arguments: json!({"command": "git reset --hard"}),
    };
    let r2 = guard.execute(ws, &c2, true, &mut |_, _, _| {});
    assert!(r2.contains("Destructive git command"));

    // Receipt records contract refusal & blocked destructive git call.
    let _ = guard.finalize_turn(ws, "Done".into());
    let (_, doc) = receipt::load_receipt(ws, Some("latest")).unwrap();
    assert_eq!(doc["contract_refusals"].as_array().unwrap().len(), 1);
    assert!(doc["blocked_calls"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["source"] == "destructive-git"));
}

#[test]
fn system_prompt_loads_both_aria_and_agents_md_with_precedence() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ARIA.md"), "Use cargo test.\n").unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "Keep PRs small.\n").unwrap();
    let prompt = build_system_prompt_for_turn(dir.path(), "check");
    assert!(prompt.contains("[Project Instructions: ARIA.md] (takes precedence on conflicts)"));
    assert!(prompt.contains("Use cargo test."));
    assert!(prompt.contains("[Project Instructions: AGENTS.md]"));
    assert!(prompt.contains("Keep PRs small."));
}

#[test]
fn preflight_blocks_mcp_arg_deny_and_credential_paths_and_records_receipt() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
    std::fs::write(
            dir.path().join(".aria").join("settings.json"),
            r#"{"permissions":{"defaultMode":"full-access","deny":["mcp:db:query(sql=*DROP TABLE*)"]}}"#,
        )
        .unwrap();

    let mut guard = ToolLoopGuard::new(dir.path());
    let deny_call = ToolCall {
        name: "mcp__db__query".into(),
        arguments: json!({"sql": "DROP TABLE orders;"}),
    };
    let (blocked1, _, _) = guard.preflight(dir.path(), &deny_call, true);
    assert!(blocked1.is_some());

    let cred_call = ToolCall {
        name: "mcp__filesystem__read_file".into(),
        arguments: json!({"path": "~/.aws/credentials"}),
    };
    let (blocked2, _, approver2) = guard.preflight(dir.path(), &cred_call, true);
    assert!(blocked2.is_some());
    assert_eq!(approver2, "credential-denied");
    assert!(guard
        .receipt
        .blocked_calls
        .iter()
        .any(|b| b.source == "permissions" && b.tool == "mcp__db__query"));
    assert!(guard
        .receipt
        .blocked_calls
        .iter()
        .any(|b| b.source == "credential-guard" && b.tool == "mcp__filesystem__read_file"));
}

#[test]
fn tool_loop_guard_hydrates_mcp_tools_and_persists_across_turns() {
    let dir = tempfile::tempdir().unwrap();
    mcp::clear_session_hydrated_tools(dir.path());
    std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
    std::fs::write(
        dir.path().join(".aria").join("settings.json"),
        r#"{"mcp":{"schemaMode":"lazy"}}"#,
    )
    .unwrap();

    let entries = [
        (
            "docs",
            "search_docs",
            "Search documentation index",
            json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        ),
        (
            "docs",
            "read_page",
            "Read a documentation page",
            json!({"type": "object", "properties": {"id": {"type": "string"}}}),
        ),
    ];

    let mut guard = ToolLoopGuard::new(dir.path());
    guard.mcp = mcp::McpRegistry::from_test_tools(&entries);
    assert!(guard.mcp_catalog_prompt_section().is_some());

    let before = guard.tool_schemas_for_mode(false, false);
    let before_names: Vec<&str> = before
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["function"]["name"].as_str())
        .collect();
    assert!(before_names.contains(&mcp::DESCRIBE_MCP_TOOLS_NAME));
    assert!(!before_names.contains(&"mcp__docs__search_docs"));

    let call = ToolCall {
        name: mcp::DESCRIBE_MCP_TOOLS_NAME.into(),
        arguments: json!({"query": "search"}),
    };
    let raw_out = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
    let parsed: Value = serde_json::from_str(&raw_out).unwrap();
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["matched"], 1);

    let after = guard.tool_schemas_for_mode(false, false);
    let after_names: Vec<&str> = after
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["function"]["name"].as_str())
        .collect();
    assert!(after_names.contains(&"mcp__docs__search_docs"));
    assert!(!after_names.contains(&"mcp__docs__read_page"));

    // Hydrated schemas persist into the next turn's ToolLoopGuard for the same workspace.
    let mut next_guard = ToolLoopGuard::new(dir.path());
    next_guard.mcp = mcp::McpRegistry::from_test_tools(&entries);
    let next_turn = next_guard.tool_schemas_for_mode(false, false);
    let next_names: Vec<&str> = next_turn
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["function"]["name"].as_str())
        .collect();
    assert!(next_names.contains(&"mcp__docs__search_docs"));
    mcp::clear_session_hydrated_tools(dir.path());
}
