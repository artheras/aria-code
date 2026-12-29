use aria_session::{validate_id, SessionSnapshot};
use serde_json::json;

#[test]
fn snapshots_preserve_provider_data_and_rich_messages_when_appending() {
    let original = json!({"id":"saved_1","messages":[{"role":"tool","content":[
        {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}],
        "tool_call_id":"call1","vendor":{"signature":"opaque"}}],
        "provider_state":{"future":[null,3]},"metadata":{"title":"标题"}});
    let mut snapshot = SessionSnapshot::from_json(&original.to_string(), "saved_1").unwrap();
    snapshot.append_turn("你好", "回复", "1234");
    let result = snapshot.into_value();
    assert_eq!(result["messages"][0], original["messages"][0]);
    assert_eq!(result["provider_state"], original["provider_state"]);
    assert_eq!(result["metadata"], original["metadata"]);
    assert_eq!(result["messages"].as_array().unwrap().len(), 3);
    assert_eq!(result["updated_at"], "1234");
}

#[test]
fn envelope_rejects_mismatch_and_invalid_structure() {
    for value in [
        json!([]),
        json!({"id":"other","messages":[]}),
        json!({"id":"ok","messages":{}}),
        json!({"id":"ok"}),
    ] {
        assert!(SessionSnapshot::from_value(value, "ok").is_err());
    }
    assert!(SessionSnapshot::from_json("{partial", "ok").is_err());
}

#[test]
fn legacy_jsonl_retains_unknown_fields_and_recovers_partial_records() {
    let raw = concat!(
        r#"{"type":"meta","id":"ok","vendor":{"cursor":12}}"#,
        "\n",
        r#"{"type":"message","role":"assistant","content":[{"type":"text","text":"hello"}],"tool_calls":[{"id":"1"}],"future":true}"#,
        "\n",
        r#"{"type":"message"}"#,
        "\n{partial"
    );
    let value = SessionSnapshot::from_jsonl(raw, "ok").unwrap().into_value();
    assert_eq!(value["metadata"]["vendor"]["cursor"], 12);
    assert_eq!(value["messages"][0]["tool_calls"][0]["id"], "1");
    assert_eq!(value["messages"][0]["future"], true);
    assert_eq!(value["messages"][0]["content"][0]["text"], "hello");
    assert_eq!(value["messages"][1], json!({"role":"user","content":""}));
    assert!(value["messages"][0].get("type").is_none());
}

#[test]
fn legacy_jsonl_rejects_empty_or_mismatched_history() {
    for raw in [
        "",
        "{partial",
        r#"{"type":"unrecognized"}"#,
        r#"{"type":"meta","id":"elsewhere"}"#,
    ] {
        assert!(SessionSnapshot::from_jsonl(raw, "ok").is_err());
    }
}

#[test]
fn ids_are_bounded_and_safe_for_both_decoders() {
    for id in [
        "",
        "../secret",
        "/tmp/x",
        "a.json",
        "a\\b",
        "é",
        &"x".repeat(129),
    ] {
        assert!(validate_id(id).is_err());
        assert!(SessionSnapshot::from_jsonl(r#"{"type":"message"}"#, id).is_err());
        assert!(SessionSnapshot::from_value(json!({"id":id,"messages":[]}), id).is_err());
    }
    assert!(validate_id(&"x".repeat(128)).is_ok());
}
