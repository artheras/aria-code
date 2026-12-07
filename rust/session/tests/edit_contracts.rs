use aria_session::{edit::plan, history::handle_request};
use serde_json::{json, Value};

#[test]
fn undo_keeps_signed_cache_and_marks_pending_calls_without_replay() {
    let snapshot = json!({"messages":[{"role":"user","content":"first"},{"role":"assistant","content":"answer"},{"role":"user","content":"second"}]});
    let cache = json!([
        {"role":"user","parts":[{"text":"first"}]},
        {"role":"model","parts":[{"thoughtSignature":"c2lnbmVk","functionCall":{"id":"pending","name":"write_file","args":{"path":"never.txt"}}}]},
        {"role":"user","parts":[{"text":"second"}]}
    ]);
    let before = cache.clone();
    let result = plan("undo", &snapshot, &cache, "", || unreachable!()).unwrap();
    assert_eq!(cache, before);
    assert_eq!(result["removed"], 1);
    assert_eq!(result["messages"].as_array().unwrap().len(), 2);
    assert_eq!(result["contents"][1], cache[1]);
    assert_eq!(
        result["contents"][2]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
}

#[test]
fn unmatched_cache_rebuilds_from_visible_history_with_stable_supplied_ids() {
    let snapshot = json!({"messages":[
        {"role":"user","content":"first"},
        {"role":"assistant","tool_calls":[{"id":"given","function":{"name":"read_file","arguments":"{}"}}]},
        {"role":"user","content":[{"type":"text","text":"attachment prompt"}]}
    ]});
    let result = plan("undo", &snapshot, &json!([]), "", || unreachable!()).unwrap();
    assert_eq!(result["removed"], 1);
    assert_eq!(
        result["contents"][1]["parts"][0]["functionCall"]["id"],
        "given"
    );
    assert!(plan("regen", &snapshot, &json!([]), "", || unreachable!()).is_err());
}

#[test]
fn regen_returns_original_prompt_and_removes_last_exchange_only() {
    let snap = json!({"messages":[{"role":"user","content":"first"},{"role":"assistant","content":"one"},{"role":"user","content":" 再试一次 "},{"role":"assistant","content":"two"}]});
    let result = plan("regen", &snap, &Value::Null, "", || unreachable!()).unwrap();
    assert_eq!(result["prompt"], " 再试一次 ");
    assert_eq!(result["removed"], 2);
    assert_eq!(result["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        plan("undo", &json!({}), &Value::Null, "", || unreachable!()).unwrap(),
        json!({"changed":false})
    );
    assert!(plan("regen", &json!({}), &Value::Null, "", || unreachable!()).is_err());
}

#[test]
fn fork_keeps_opaque_history_and_metadata_but_resets_creation_and_parent() {
    let snap = json!({"id":"local","messages":[{"future":{"opaque":true}}],"metadata":{"created_at":"old","forked_from":"older","checkpoint_ids":["local-checkpoint"],"title":"Base"}});
    let cache = json!([{"role":"model","parts":[{"thoughtSignature":"opaque","future":true}]}]);
    let before = snap.clone();
    let result = plan("fork", &snap, &cache, "", || unreachable!()).unwrap();
    assert_eq!(snap, before);
    assert_eq!(result["contents"], cache);
    assert_eq!(result["messages"], snap["messages"]);
    assert_eq!(result["metadata"]["title"], "Base (fork)");
    assert_eq!(result["metadata"]["forked_from"], "local");
    assert!(result["metadata"].get("created_at").is_none());
    assert_eq!(
        result["metadata"]["checkpoint_ids"],
        snap["metadata"]["checkpoint_ids"]
    );
    let empty = plan(
        "fork",
        &json!({"id":"empty"}),
        &Value::Null,
        "",
        || unreachable!(),
    )
    .unwrap();
    assert_eq!(empty["metadata"]["title"], "session (fork)");
    assert_eq!(empty["messages"], json!([]));
    assert_eq!(empty["contents"], Value::Null);
    let title = format!("  {} \n ", "中".repeat(90));
    assert_eq!(
        plan("fork", &snap, &cache, &title, || unreachable!()).unwrap()["metadata"]["title"],
        "中".repeat(80)
    );
}

#[test]
fn edit_bridge_is_versioned_and_rejects_unknown_operations() {
    let request = json!({"schema_version":4,"operation":"fork","snapshot":{"id":"source"},"provider_contents":null});
    let response: Value =
        serde_json::from_str(&handle_request(&request.to_string()).unwrap()).unwrap();
    assert_eq!(response["schema_version"], 4);
    assert_eq!(response["plan"]["metadata"]["forked_from"], "source");
    assert!(plan("delete", &json!({}), &Value::Null, "", || unreachable!()).is_err());
    assert!(plan(
        "undo",
        &json!({"messages":false}),
        &Value::Null,
        "",
        || unreachable!()
    )
    .is_err());
}

#[test]
fn legacy_edit_reconstruction_uses_host_entropy_without_rewriting_saved_calls() {
    let mut request = json!({"schema_version":4,"operation":"undo","snapshot":{"messages":[
        {"role":"user","content":"first"},
        {"role":"assistant","tool_calls":[{"function":{"name":"read_file","arguments":"{}"}}]},
        {"role":"user","content":"last"}
    ]},"provider_contents":[],"id_prefix":"native_plan"});
    let original = request.clone();
    let response: Value =
        serde_json::from_str(&handle_request(&request.to_string()).unwrap()).unwrap();
    assert_eq!(request, original);
    let contents = &response["plan"]["contents"];
    assert_eq!(
        contents[1]["parts"][0]["functionCall"]["id"],
        "native_plan_1"
    );
    assert_eq!(
        contents[2]["parts"][0]["functionResponse"]["id"],
        "native_plan_1"
    );
    assert_eq!(
        contents[2]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
    request["id_prefix"] = json!("");
    assert!(handle_request(&request.to_string()).is_err());
}
