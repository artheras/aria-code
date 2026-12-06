use aria_session::{history::handle_request, import::external_session};
use serde_json::{json, Value};

#[test]
fn chatgpt_selects_only_current_ancestry_and_bounds_cycles() {
    let input = json!({"title":" 中文 ","current_node":"chosen","mapping":{
        "root":{"parent":"chosen","message":{"author":{"role":"system"},"content":{"parts":["rule"]}}},
        "chosen":{"parent":"root","message":{"author":{"role":"user"},"content":{"parts":[" chosen ",{"text":"","input_text":" fallback "}]}}},
        "other":{"message":{"author":{"role":"assistant"},"content":{"parts":["not selected"]}}}
    }});
    let decoded = external_session(&input.to_string()).unwrap().unwrap();
    assert_eq!(
        decoded["messages"],
        json!([
            {"role":"system","content":"rule"}, {"role":"user","content":"chosen\nfallback"}
        ])
    );
    assert_eq!(
        decoded["metadata"],
        json!({"source":"chatgpt","title":"中文"})
    );
    let result: Value = serde_json::from_str(
        &handle_request(
            &json!({
                "schema_version":3,"external_body":input.to_string()
            })
            .to_string(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(result["schema_version"], 3);
    assert_eq!(result["external"], decoded);
}

#[test]
fn jsonl_ignores_tool_events_and_never_imports_write_authority() {
    let body = concat!(
        "broken trailing record\n",
        "{\"type\":\"user\",\"message\":{\"content\":\" hello \"},\"checkpoint_id\":\"untrusted\"}\n",
        "{\"type\":\"response_item\",\"payload\":{\"role\":\"assistant\",\"content\":[{\"output_text\":\" answer \"},{\"type\":\"tool_use\",\"name\":\"write_file\",\"input\":{\"path\":\"never.txt\"}}]}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"write_file\"}}\n"
    );
    assert_eq!(
        external_session(body).unwrap(),
        Some(json!({
            "messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"answer"}],
            "metadata":{"source":"claude_code"}
        }))
    );
}

#[test]
fn native_snapshots_remain_for_the_host_and_oversized_jsonl_never_imports_a_prefix() {
    assert_eq!(
        external_session(r#"{"messages":[{"role":"user","content":"native"}]}"#).unwrap(),
        None
    );
    let native = json!({"messages":[{"role":"user","content":"x".repeat(4<<20)}]});
    assert_eq!(external_session(&native.to_string()).unwrap(), None);
    let body = format!(
        "{{\"type\":\"user\",\"message\":{{\"content\":\"keep\"}}}}\n{}",
        "x".repeat(4 << 20)
    );
    assert!(external_session(&body).unwrap_err().contains("4 MiB"));
    assert!(external_session("").is_err());
    assert!(external_session(&"x".repeat((16 << 20) + 1)).is_err());
    assert!(handle_request(r#"{"schema_version":3,"external_body":false}"#).is_err());
}

#[test]
fn chatgpt_fallback_order_first_valid_conversation_and_unicode_title_match_legacy() {
    let body = json!([{}, {"title":"中".repeat(201),"mapping":{
        "z":{"message":{"author":{"role":"assistant"},"content":{"text":"last"}}},
        "a":{"message":{"author":{"role":"user"},"content":{"parts":["first"]}}}
    }}, {"mapping":{"b":{"message":{"author":{"role":"user"},"content":{"parts":["unused"]}}}}}]);
    let decoded = external_session(&body.to_string()).unwrap().unwrap();
    assert_eq!(decoded["messages"][0]["content"], "first");
    assert_eq!(decoded["messages"][1]["content"], "last");
    assert_eq!(
        decoded["metadata"]["title"],
        format!("{}\n[display truncated]", "中".repeat(200))
    );
}
