use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn real_converter_keeps_unknown_outcomes_without_python_or_workspace_writes() {
    let workspace = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_aria-native"))
        .args(["--python", "missing-python", "-C"])
        .arg(workspace.path())
        .arg("session-history")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"schema_version":1,"id_prefix":"native_fixture","messages":[
        {"role":"assistant","content":null,"tool_calls":[{"function":{"name":"write_file","arguments":{"path":"never.txt","content":"not executed"}},"extra_content":{"google":{"thought_signature":"c2lnbmVk"}}}]}
    ]});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(
        value["contents"][0]["parts"][0]["functionCall"]["id"],
        "native_fixture_1"
    );
    assert_eq!(
        value["contents"][0]["parts"][0]["thoughtSignature"],
        "c2lnbmVk"
    );
    assert_eq!(
        value["contents"][1]["parts"][0]["functionResponse"]["response"]["success"],
        false
    );
    assert!(std::fs::read_dir(workspace.path())
        .unwrap()
        .next()
        .is_none());
    assert!(!Command::new(env!("CARGO_BIN_EXE_aria-native"))
        .args(["session-history", "unexpected"])
        .output()
        .unwrap()
        .status
        .success());
}
