//! Independent clients exercise the library without importing the CLI or IO adapters.
use aria_core::{conversation::*, response::*, tool_loop::*, ToolCall};
use serde_json::{json, Value};

fn call(name: &str) -> ToolCall {
    ToolCall {
        name: name.into(),
        arguments: json!({}),
    }
}

#[test]
fn native_provider_parsers_preserve_text_arguments_and_call_ids() {
    let expected = json!({"path":"数据.rs","future":{"keep":[1,true]}});
    let (_, ollama) = parse_ollama_turn(
        &json!({"message":{"content":"你好","tool_calls":[{
        "function":{"name":"read_file","arguments":expected}}]}})
        .to_string(),
    )
    .unwrap();
    let (text, openai) = parse_openai_turn(
        &json!({"choices":[{"message":{"content":"你好","tool_calls":[{
        "id":"id-1","function":{"name":"read_file","arguments":expected.to_string()}}]}}]})
        .to_string(),
    )
    .unwrap();
    let (anthropic, blocks) = parse_messages_turn(
        &json!({"content":[{"type":"text","text":"你好"},{
        "type":"tool_use","id":"id-2","name":"read_file","input":expected}]})
        .to_string(),
    )
    .unwrap();
    let (gemini, parts) = parse_gemini_turn(
        &json!({"candidates":[{"content":{"parts":[{"text":"你好"},{
        "functionCall":{"name":"read_file","args":expected}}]}}]})
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        (text.as_str(), anthropic.as_str(), gemini.as_str()),
        ("你好", "你好", "你好")
    );
    assert_eq!(openai[0].0, "id-1");
    assert_eq!(blocks[0].0, "id-2");
    for result in [&ollama[0], &openai[0].1, &blocks[0].1, &parts[0]] {
        assert_eq!(result.arguments, expected);
        assert_eq!(result.name, "read_file");
    }
}

#[test]
fn stream_decoders_preserve_empty_text_tool_frames_and_completion() {
    let (_, calls, done) = parse_ollama_stream_line(
        r#"{"done":true,"message":{"tool_calls":[{"function":{"name":"list_files"}}]}}"#,
    )
    .unwrap();
    assert!(done);
    assert_eq!(calls[0].arguments, json!({}));
    assert_eq!(parse_openai_sse_data("[DONE]"), Some((String::new(), true)));
    assert_eq!(
        parse_openai_sse_data(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#),
        Some((String::new(), true))
    );
    assert_eq!(
        parse_anthropic_sse_data(r#"{"type":"content_block_delta","delta":{"text":"中文"}}"#),
        Some(("中文".into(), false))
    );
    assert_eq!(
        parse_anthropic_sse_data(r#"{"type":"message_stop"}"#),
        Some((String::new(), true))
    );
    assert_eq!(
        parse_gemini_sse_data(
            r#"{"candidates":[{"content":{"parts":[{"text":"一"},{"text":"二"}]},"finishReason":"STOP"}]}"#
        ),
        Some(("一二".into(), true))
    );
    for invalid in ["", "not JSON", "null"] {
        assert!(parse_openai_sse_data(invalid).is_none());
        assert!(parse_anthropic_sse_data(invalid).is_none());
        assert!(parse_gemini_sse_data(invalid).is_none());
    }
}

#[test]
fn message_history_and_tool_schema_adapters_remain_transport_independent() {
    let history = vec![
        ("user".into(), "问题".into()),
        ("tool".into(), "not replayed".into()),
        ("assistant".into(), "  ".into()),
    ];
    let messages = build_agent_messages("system".into(), &history, "follow-up");
    assert_eq!(messages,json!([{"role":"system","content":"system"},{"role":"user","content":"问题"},{"role":"user","content":"follow-up"}]).as_array().unwrap().clone());
    let schema = json!([{"function":{"name":"read_file","parameters":{"type":"object","required":["path"]}}}]);
    assert_eq!(
        messages_tool_schemas(&schema)[0]["input_schema"],
        schema[0]["function"]["parameters"]
    );
    assert_eq!(
        gemini_tool_schemas(&schema)[0]["functionDeclarations"][0]["parameters"],
        schema[0]["function"]["parameters"]
    );
}

#[test]
fn verification_requires_both_a_successful_dispatch_and_a_passing_check() {
    for output in [
        json!({"ok":true}),
        json!({"ok":true,"data":{"passed":false,"exit_code":1}}),
        json!({"ok":true,"data":{"passed":true,"exit_code":1}}),
        json!({"ok":false,"passed":true,"exit_code":0}),
        json!({"ok":true,"success":false,"passed":true,"exit_code":0}),
        json!({"ok":true,"data":{"passed":true,"exit_code":"0"}}),
    ] {
        assert!(
            !verification_succeeded(&output),
            "incorrect verification: {output}"
        );
    }
    for output in [
        json!({"ok":true,"data":{"passed":true,"exit_code":0}}),
        json!({"success":true,"passed":true,"exit_code":0}),
    ] {
        assert!(verification_succeeded(&output));
    }
    assert_eq!(
        command_outcome(&json!({"ok":true,"data":{"exit_code":7}})),
        (7, false)
    );
    assert_eq!(command_outcome(&json!({"ok":false})), (1, false));
}

#[test]
fn edits_failed_checks_and_repairs_drive_the_shared_turn_state() {
    let mut state = ToolLoopState::default();
    assert!(state.verification_nudge(true).is_none());
    state.record_result(&call("write_file"), &json!({"ok":true}));
    assert!(state.verification_nudge(false).is_none());
    assert!(state.verification_nudge(true).is_some());
    assert!(state.verification_nudge(true).is_none());
    state.record_result(
        &call("verify_workspace"),
        &json!({"ok":true,"data":{"passed":false,"exit_code":1}}),
    );
    assert!(!state.verified());
    assert!(state.verification_nudge(true).is_some());
    state.record_result(
        &call("verify_workspace"),
        &json!({"ok":true,"data":{"passed":true,"exit_code":0}}),
    );
    assert!(state.verified());
    assert!(state.verification_nudge(true).is_none());
    state.record_result(&call("edit_file"), &json!({"ok":true}));
    assert!(!state.verified());
    assert!(state.verification_nudge(true).is_some());
}

#[test]
fn duplicate_and_batch_decisions_are_deterministic_and_do_not_authorize_tools() {
    let mut state = ToolLoopState::default();
    let read = call("read_file");
    let list = call("list_files");
    assert!(!state.record_result(&read, &json!({"ok":true})));
    assert!(state.record_result(&read, &json!({"ok":false})));
    assert!(!state.record_result(&list, &json!({"ok":true})));
    assert!(!state.record_result(&read, &json!({"ok":true})));
    assert!(can_parallelize(&[read.clone(), list.clone()]));
    assert!(!can_parallelize(&[read.clone(), call("write_file")]));
    assert!(!can_parallelize(&[read.clone(), call("mcp__server__read")]));
    assert!(!can_parallelize(&[read]));
    assert!(!can_parallelize(&[]));
    assert!(!is_read_only_tool("process", &json!({"action":"start"})));
    assert!(tool_mutates("git_worktree", &json!({"action":"create"})));
    assert!(!tool_mutates("git_worktree", &json!({"action":"list"})));
}

#[test]
fn output_clipping_keeps_unicode_and_discloses_omission() {
    let small = json!({"text":"你好"});
    assert_eq!(clip_tool_output(&small, 100), small.to_string());
    let large = json!({"text":"你好😀".repeat(100)});
    let clipped = clip_tool_output(&large, 60);
    assert!(clipped.contains("truncated"));
    assert!(clipped.contains("你好"));
    assert!(clipped.chars().count() < large.to_string().chars().count());
    assert!(serde_json::from_str::<Value>(&clip_tool_output(&small, 100)).is_ok());
}

#[test]
fn promotes_bare_json_tool_calls_from_ollama_content() {
    let (text, calls) = parse_ollama_turn(
        &json!({"message":{"content":"{\"name\":\"read_file\",\"arguments\":{\"path\":\"数据.rs\"}}"}}).to_string(),
    )
    .unwrap();
    assert!(
        text.is_empty(),
        "promoted content should be cleared: {text}"
    );
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, json!({"path":"数据.rs"}));

    let (kept, none) = parse_ollama_turn(
        &json!({"message":{"content":"Just prose.","tool_calls":[]}}).to_string(),
    )
    .unwrap();
    assert_eq!(kept, "Just prose.");
    assert!(none.is_empty());

    let promoted = promote_tool_calls_from_content(
        "<tool_call>{\"name\":\"list_files\",\"arguments\":{}}</tool_call>",
    )
    .unwrap();
    assert_eq!(promoted[0].name, "list_files");
}
