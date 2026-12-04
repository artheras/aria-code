//! Real CLI entrypoints with isolated homes; never touch the user's state.
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn cli(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aria-native"));
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("ARIA_HOME");
    command
}

#[test]
fn default_cli_imports_legacy_native_snapshot_without_changing_original() {
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join(".aria/sessions");
    fs::create_dir_all(&legacy).unwrap();
    let snapshot = json!({"id":"native","messages":[{"role":"assistant","content":"saved","future":17}],"metadata":{"title":"旧会话"}});
    let raw = snapshot.to_string();
    fs::write(legacy.join("native.json"), &raw).unwrap();
    let output = cli(home.path())
        .args(["sessions", "show", "native"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        snapshot
    );
    assert_eq!(fs::read_to_string(legacy.join("native.json")).unwrap(), raw);
    let paths = cli(home.path()).args(["config", "paths"]).output().unwrap();
    assert!(paths.status.success());
    let paths: Value = serde_json::from_slice(&paths.stdout).unwrap();
    let root = home.path().join(".aria-code");
    assert_eq!(
        Path::new(paths["config_file"].as_str().unwrap()),
        root.join("config.json")
    );
    assert!(root.join("sessions/native.json").is_file());
}

#[test]
fn explicit_home_expands_tilde_and_does_not_import_other_state() {
    let home = tempfile::tempdir().unwrap();
    let legacy = home.path().join(".aria/sessions");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(
        legacy.join("native.json"),
        r#"{"id":"native","messages":[]}"#,
    )
    .unwrap();
    let output = cli(home.path())
        .env("ARIA_HOME", "~/isolated")
        .args(["sessions", "list"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["sessions"], json!([]));
    assert!(!home.path().join("isolated/sessions/native.json").exists());
    let paths = cli(home.path())
        .env("ARIA_HOME", "~/isolated")
        .args(["config", "paths"])
        .output()
        .unwrap();
    assert!(paths.status.success());
    let paths: Value = serde_json::from_slice(&paths.stdout).unwrap();
    assert_eq!(
        Path::new(paths["config_dir"].as_str().unwrap()),
        home.path().join("isolated")
    );
}

#[test]
fn existing_legacy_config_root_is_used_consistently() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".arthera");
    fs::create_dir_all(root.join("sessions")).unwrap();
    fs::write(
        root.join("sessions/saved.json"),
        r#"{"id":"saved","messages":[]}"#,
    )
    .unwrap();
    let paths = cli(home.path()).args(["config", "paths"]).output().unwrap();
    assert!(paths.status.success());
    let paths: Value = serde_json::from_slice(&paths.stdout).unwrap();
    assert_eq!(Path::new(paths["config_dir"].as_str().unwrap()), root);
    assert!(cli(home.path())
        .args(["sessions", "show", "saved"])
        .status()
        .unwrap()
        .success());
}
