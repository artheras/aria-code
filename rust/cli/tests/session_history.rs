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

#[test]
fn jsonl_cli_resume_is_verified_before_ready() {
    let binary = env!("CARGO_BIN_EXE_aria-native");
    let fixture = tempfile::tempdir().unwrap();
    let workspace = fixture.path().join("workspace");
    let home = fixture.path().join("state");
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();

    let stored = json!({
        "id": "stable-session",
        "metadata": {"workspace": workspace, "unknown_field": true},
        "messages": [
            {"role":"user", "content":"Previous question"},
            {"role":"assistant", "content":[{"type":"text", "text":"Previous answer"}]}
        ]
    })
    .to_string();
    let good_path = sessions.join("stable-session.json");
    let bad_path = sessions.join("corrupt.json");
    std::fs::write(&good_path, &stored).unwrap();
    std::fs::write(&bad_path, b"{broken").unwrap();
    std::fs::write(
        sessions.join("other.json"),
        json!({"id":"other", "metadata":{"workspace":sessions}, "messages":[]}).to_string(),
    )
    .unwrap();

    let run = |resume: &[&str]| {
        let mut child = Command::new(binary)
            .current_dir(&workspace)
            .env("ARIA_HOME", &home)
            .env("ARIA_RUNTIME", binary)
            .env_remove("ARIA_ENGINE")
            .args(["chat", "--jsonl", "--local", "--model", "ollama/fixture"])
            .args(resume)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Leave stdin open until the first protocol event avoids a shutdown
        // request racing the application's initialization.
        let mut input = child.stdin.take().unwrap();
        let mut output = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        use std::io::{BufRead, Read};
        output.read_line(&mut line).unwrap();
        if let Ok(event) = serde_json::from_str::<Value>(&line) {
            if event["type"] == "session.ready" {
                writeln!(input, r#"{{"type":"shutdown","protocol":1}}"#).unwrap();
            }
        }
        output.read_to_string(&mut line).unwrap();
        drop(input);
        let ended = child.wait_with_output().unwrap();
        (
            ended.status.code(),
            line.lines()
                .map(|row| serde_json::from_str::<Value>(row).unwrap())
                .collect::<Vec<_>>(),
        )
    };

    for flags in [
        &["--resume", "stable-session"][..],
        &["--resume=stable-session"][..],
    ] {
        let (status, events) = run(flags);
        assert_eq!(status, Some(0), "{events:?}");
        assert_eq!(events[0]["type"], "session.ready");
        assert_eq!(events[0]["session_id"], "stable-session");
        assert_eq!(events[0]["restored_messages"], 2);
        assert_eq!(events.last().unwrap()["type"], "session.closed");
    }
    let (status, events) = run(&[]);
    assert_eq!(status, Some(0));
    assert_eq!(events[0]["session_id"], "native-app-session");
    assert!(events[0].get("restored_messages").is_none());
    for id in ["missing", "corrupt", "other"] {
        let (status, events) = run(&["--resume", id]);
        assert_eq!(status, Some(1), "{events:?}");
        assert_eq!(events[0]["type"], "protocol.error");
        assert_eq!(events[1]["type"], "session.closed");
        assert_eq!(events.len(), 2);
    }
    assert_eq!(std::fs::read_to_string(good_path).unwrap(), stored);
    assert_eq!(std::fs::read(bad_path).unwrap(), b"{broken");
    assert!(!sessions.join("missing.json").exists());
}
