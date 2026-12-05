use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(workspace: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aria-native"))
        .args(["--python", "nonexistent-python", "-C"])
        .arg(workspace)
        .args(args)
        .env("ARIA_HOME", workspace.join("private-home"))
        .output()
        .unwrap()
}

#[test]
fn actual_cli_inspection_is_read_only_and_keeps_unknown_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let empty = run(dir.path(), &["executions", "list"]);
    assert!(empty.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&empty.stdout).unwrap()["executions"],
        json!([])
    );
    assert!(!dir.path().join(".aria").exists());
    let root = dir.path().join(".aria/executions");
    fs::create_dir_all(&root).unwrap();
    let record = json!({"schema_version":1,"kind":"tool_batch","id":"saved","status":"running","created_at_epoch_ms":"123",
        "future":{"opaque":true},"tools":[
            {"index":0,"name":"write_file","state":"started","arguments_sha256":"a".repeat(64)},
            {"index":1,"name":"write_file","state":"pending","arguments_sha256":"b".repeat(64)}]});
    let raw = record.to_string();
    fs::write(root.join("saved.json"), &raw).unwrap();
    let output = run(dir.path(), &["executions", "show", "saved"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["tools"][0]["outcome"], "unknown");
    assert_eq!(value["tools"][1]["outcome"], "not_dispatched");
    assert_eq!(value["inspection"]["replay_policy"], "manual_review");
    assert_eq!(value["future"], record["future"]);
    assert_eq!(fs::read_to_string(root.join("saved.json")).unwrap(), raw);
    assert!(!run(dir.path(), &["executions", "show", "../saved"])
        .status
        .success());
    fs::write(root.join("broken.json"), "{partial").unwrap();
    let output = run(dir.path(), &["executions", "list"]);
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["executions"].as_array().unwrap().len(), 1);
    assert_eq!(value["skipped"], 1);
    assert_eq!(
        fs::read_to_string(root.join("broken.json")).unwrap(),
        "{partial"
    );
}
