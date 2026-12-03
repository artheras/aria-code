use std::io::Write;
use std::process::{Command, Stdio};

fn invoke(command: &str, payload: serde_json::Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_aria-quant"))
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn batch_matches_scalar_prices_and_greeks() {
    let spec = serde_json::json!({"s":100.0,"k":105.0,"t":0.5,"r":0.03,"sigma":0.2,"q":0.01,"is_call":true});
    let scalar = invoke("price", spec.clone());
    let batch = invoke(
        "price-batch",
        serde_json::json!({"specs":[spec.clone(),spec]}),
    );
    assert!(scalar.status.success() && batch.status.success());
    let scalar: serde_json::Value = serde_json::from_slice(&scalar.stdout).unwrap();
    let batch: serde_json::Value = serde_json::from_slice(&batch.stdout).unwrap();
    assert_eq!(batch["results"].as_array().unwrap().len(), 2);
    assert_eq!(batch["results"][0], scalar);
    assert_eq!(batch["results"][1], scalar);
}

#[test]
fn invalid_batch_fails_without_success_output() {
    for payload in [
        serde_json::json!({"specs":[]}),
        serde_json::json!({"specs":[{"s":0,"k":100,"t":1,"r":0,"sigma":0.2,"is_call":true}]}),
    ] {
        let result = invoke("price-batch", payload);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}

#[test]
fn cli_rejects_cross_timezone_future_information() {
    let result = invoke(
        "check-pit",
        serde_json::json!({"kind":"quote","success":true,"price":100,
        "available_at":"2026-12-03T09:00:00-05:00","as_of":"2026-12-03T13:00:00Z"}),
    );
    let body: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["passed"], false);
    assert_eq!(body["quality_status"], "rejected");
}
