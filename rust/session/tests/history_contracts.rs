use aria_session::history::{handle_request, legacy_contents, MAX_REQUEST_BYTES};
use serde_json::{json, Value};

fn call(id: &str) -> Value {
    json!({"id":id,"function":{"name":"read_file","arguments":"{\"path\":\"你好.txt\"}"},"extra_content":{"google":{"thought_signature":"c2lnbmVk"}}})
}

#[test]
fn signed_calls_attachments_and_results_keep_identity_without_mutating_input() {
    let messages = vec![
        json!({"role":"system","content":"Instruction"}),
        json!({"role":"user","content":[{"type":"text","text":"图片"},{"type":"image_url","image_url":{"url":"data:image/png;base64,aW1hZ2U="}}],"future":{"opaque":true}}),
        json!({"role":"assistant","content":null,"tool_calls":[call("saved")]}),
        json!({"role":"tool","content":"{\"success\":true}","tool_call_id":"saved"}),
    ];
    let original = messages.clone();
    let contents =
        legacy_contents(&messages, || panic!("supplied IDs must not be regenerated")).unwrap();
    assert_eq!(messages, original);
    assert_eq!(
        contents[0]["parts"][0]["text"],
        "Saved session instruction:\n"
    );
    assert_eq!(
        contents[1]["parts"][1]["inlineData"],
        json!({"mimeType":"image/png","data":"aW1hZ2U="})
    );
    assert_eq!(contents[2]["parts"][0]["thoughtSignature"], "c2lnbmVk");
    assert_eq!(
        contents[3]["parts"][0]["functionResponse"],
        json!({"id":"saved","name":"read_file","response":{"success":true}})
    );
}

#[test]
fn interrupted_batches_stay_failed_and_do_not_consume_later_results() {
    let messages = vec![
        json!({"role":"assistant","tool_calls":[call("first"),call("second")]}),
        json!({"role":"tool","tool_call_id":"second","content":{"ok":true}}),
        json!({"role":"user","content":"next request"}),
        json!({"role":"tool","tool_call_id":"first","name":"read_file","content":"late"}),
    ];
    let contents = legacy_contents(&messages, || unreachable!()).unwrap();
    assert_eq!(contents.len(), 5);
    assert_eq!(contents[1]["parts"][0]["functionResponse"]["id"], "second");
    assert_eq!(contents[2]["parts"][0]["functionResponse"]["id"], "first");
    assert_eq!(
        contents[2]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
    assert_eq!(
        contents[4]["parts"][0]["text"],
        "Result of read_file:\n{\"output\":\"late\"}"
    );
    let last = legacy_contents(
        &[json!({"role":"assistant","tool_calls":[call("pending")]})],
        || unreachable!(),
    )
    .unwrap();
    assert_eq!(
        last[1]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
}

#[test]
fn generated_ids_are_explicit_host_inputs_and_link_results() {
    let raw = json!({"schema_version":1,"id_prefix":"native_fixture","messages":[
        {"role":"assistant","tool_calls":[call(""),call("")]},
        {"role":"tool","name":"read_file","content":"done"}
    ]})
    .to_string();
    let value: Value = serde_json::from_str(&handle_request(&raw).unwrap()).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(
        value["contents"][0]["parts"][0]["functionCall"]["id"],
        "native_fixture_1"
    );
    assert_eq!(
        value["contents"][0]["parts"][1]["functionCall"]["id"],
        "native_fixture_2"
    );
    assert_eq!(
        value["contents"][1]["parts"][0]["functionResponse"]["id"],
        "native_fixture_1"
    );
    assert_eq!(
        value["contents"][2]["parts"][0]["functionResponse"]["id"],
        "native_fixture_2"
    );
    assert!(legacy_contents(&[json!({"tool_calls":[call("")]})], || Err(
        "host entropy unavailable".into()
    ))
    .unwrap_err()
    .contains("entropy"));
}

#[test]
fn base64_matches_legacy_padding_and_crlf_and_remote_files_stay_references() {
    let value = json!({"role":"user","content":[
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"Zh==\r\n"}},
        {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":""}},
        {"type":"image_url","image_url":"https://example.invalid/image"},
        {"type":"input_image","image_url":"gs://bucket/image"}
    ]});
    let out = legacy_contents(&[value], || unreachable!()).unwrap();
    assert_eq!(out[0]["parts"][0]["inlineData"]["data"], "Zg==");
    assert_eq!(
        out[0]["parts"][2]["fileData"]["fileUri"],
        "https://example.invalid/image"
    );
    assert_eq!(
        out[0]["parts"][3]["fileData"]["fileUri"],
        "gs://bucket/image"
    );
}

#[test]
fn malformed_histories_are_rejected_instead_of_dropping_payloads() {
    for value in [
        json!({"content":true}),
        json!({"content":[null]}),
        json!({"content":[{"type":"unknown","private":"do not discard"}]}),
        json!({"content":[{"type":"text","text":false}]}),
        json!({"content":[{"type":"image_url","image_url":"file:///private"}]}),
        json!({"content":[{"type":"image_url","image_url":"data:image/png,abc"}]}),
        json!({"content":[{"type":"document","source":{"type":"url"}}]}),
        json!({"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"YQ"}}]}),
        json!({"tool_calls":{}}),
        json!({"tool_calls":[null]}),
        json!({"tool_calls":[{"function":{}}]}),
        json!({"tool_calls":[{"id":"x","function":{"name":"read_file","arguments":"null"}}]}),
        json!({"role":"tool","content":[]}),
    ] {
        assert!(
            legacy_contents(std::slice::from_ref(&value), || Ok("native_id".into())).is_err(),
            "{value}"
        );
    }
    let mut bad_signature = call("signed");
    bad_signature["extra_content"]["google"]["thought_signature"] = json!("not-base64");
    assert!(legacy_contents(&[json!({"tool_calls":[bad_signature]})], || unreachable!()).is_err());
    for raw in [
        "{",
        "null",
        "[]",
        "{\"schema_version\":2,\"messages\":[]}",
        "{\"schema_version\":1,\"messages\":null}",
    ] {
        assert!(handle_request(raw).is_err());
    }
    assert!(handle_request(&"x".repeat(MAX_REQUEST_BYTES + 1))
        .unwrap_err()
        .contains("32 MiB"));
}

#[test]
fn attachments_keep_the_legacy_decoded_and_encoded_size_limits() {
    use base64::Engine;
    for data in [
        "A".repeat((12 << 20) + 1),
        base64::engine::general_purpose::STANDARD.encode(vec![0u8; (8 << 20) + 1]),
    ] {
        let message = json!({"role":"user","content":[{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":data}}]});
        assert!(legacy_contents(&[message], || unreachable!()).is_err());
    }
}

#[test]
fn native_cache_preserves_opaque_parts_and_settles_without_regenerating_ids() {
    use aria_session::history::provider_contents;
    let original = vec![json!({"role":"model","future":{"opaque":true},"parts":[
        {"thoughtSignature":"c2lnbmVk","functionCall":{"name":"write_file","id":"pending","args":{"path":"never.txt"}},"vendor":{"keep":true}}
    ]})];
    let before = original.clone();
    let restored = provider_contents(&original).unwrap();
    assert_eq!(original, before);
    assert_eq!(restored[0], original[0]);
    assert_eq!(restored[1]["parts"][0]["functionResponse"]["id"], "pending");
    assert_eq!(
        restored[1]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
    assert_eq!(provider_contents(&restored).unwrap(), restored);
    let reply: Value = serde_json::from_str(
        &handle_request(&json!({"schema_version":2,"provider_contents":original}).to_string())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply["schema_version"], 2);
    assert_eq!(reply["contents"], json!(restored));
}

#[test]
fn native_cache_keeps_optional_id_matching_and_rejects_invalid_roles_or_parts() {
    use aria_session::history::provider_contents;
    let complete = vec![
        json!({"role":"model","parts":[{"functionCall":{"name":"read_file"}}]}),
        json!({"role":"user","parts":[{"functionResponse":{"name":"read_file","id":"response-only","response":{"ok":true}}}]}),
    ];
    assert_eq!(provider_contents(&complete).unwrap(), complete);
    let pending =
        provider_contents(&[json!({"role":"model","parts":[{"functionCall":{}}]})]).unwrap();
    assert!(pending[1]["parts"][0]["functionResponse"]
        .get("id")
        .is_none());
    assert!(pending[1]["parts"][0]["functionResponse"]
        .get("name")
        .is_none());
    for value in [
        Value::Null,
        json!({"role":"assistant"}),
        json!({"role":"user","parts":[null]}),
        json!({"role":"model","parts":false}),
    ] {
        assert!(provider_contents(&[value]).is_err());
    }
    assert!(handle_request(r#"{"schema_version":2,"provider_contents":null}"#).is_err());
    assert_eq!(
        provider_contents(&[json!({"role":"user"})]).unwrap(),
        vec![json!({"role":"user"})]
    );
}

#[test]
fn startup_restore_matches_legacy_and_rejects_the_wrong_snapshot() {
    let request = json!({
        "schema_version": 5, "session_id": "saved_1", "id_prefix": "known",
        "snapshot": {"id": "saved_1", "messages": [
            {"role": "user", "content": "previous message"},
            {"role": "assistant", "tool_calls": [call("saved-call")]}
        ]}
    });
    let actual: Value =
        serde_json::from_str(&handle_request(&request.to_string()).unwrap()).unwrap();
    let compat: Value = serde_json::from_str(&handle_request(&json!({
        "schema_version": 1, "messages": request["snapshot"]["messages"], "id_prefix": "known"
    }).to_string()).unwrap()).unwrap();
    assert_eq!(actual["schema_version"], 5);
    assert_eq!(actual["contents"], compat["contents"]);

    for (id, stored, role) in [
        ("saved", "another", "user"),
        ("../bad", "../bad", "user"),
        ("_not_a_go_session", "_not_a_go_session", "user"),
        ("saved", "saved", "alien"),
    ] {
        let invalid = json!({"schema_version":5, "session_id":id,
            "snapshot":{"id":stored,"messages":[{"role":role,"content":"x"}]}});
        assert!(handle_request(&invalid.to_string()).is_err());
    }
}

#[test]
fn startup_restore_checks_roles_even_with_a_provider_cache() {
    let mut request = json!({
        "schema_version":5,"session_id":"saved",
        "snapshot":{"id":"saved","messages":[{"role":"assistant","content":"prior"}]},
        "provider_contents":[{"role":"model","parts":[{"functionCall":{"name":"write_file","id":"interrupted","args":{}}}]}]
    });
    let out: Value = serde_json::from_str(&handle_request(&request.to_string()).unwrap()).unwrap();
    assert_eq!(
        out["contents"][1]["parts"][0]["functionResponse"]["id"],
        "interrupted"
    );
    assert_eq!(
        out["contents"][1]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
    request["snapshot"]["messages"][0]["role"] = json!("unknown");
    assert!(handle_request(&request.to_string()).is_err());
}
