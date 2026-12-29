use serde_json::{json, Value};
use std::process::{Command, Output};

fn quant(name: &str, payload: &Value) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aria-quant"))
        .args([name, &payload.to_string()])
        .output()
        .unwrap()
}

#[test]
fn option_agent_contract_matches_standalone_quant_commands() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/agent-option.json")).unwrap();
    for case in cases {
        let result = quant("agent-price", &case["input"]);
        if let Some(error) = case["error"].as_str() {
            assert_eq!(result.status.code(), Some(1), "{case}");
            assert!(result.stdout.is_empty(), "{case}");
            assert_eq!(String::from_utf8(result.stderr).unwrap().trim(), error);
            continue;
        }
        assert!(result.status.success(), "{case}: {result:?}");
        let body: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(body["source"], "aria-quant");
        assert_eq!(body["spec"]["is_call"], case["is_call"]);
        assert_eq!(body["spec"]["sigma"], case["sigma"]);
        let greeks = quant("price", &body["spec"]);
        assert!(greeks.status.success());
        assert_eq!(
            body["greeks"],
            serde_json::from_slice::<Value>(&greeks.stdout).unwrap()
        );
        if case["american"] == true {
            let american = quant("american", &body["spec"]);
            assert!(american.status.success());
            let american: Value = serde_json::from_slice(&american.stdout).unwrap();
            assert_eq!(body["american_price"], american["american_price"]);
            assert_eq!(american["steps"], 500);
        } else {
            assert!(body.get("american_price").is_none());
        }
        if let Some(iv) = case["iv"].as_f64() {
            assert!((body["implied_volatility"].as_f64().unwrap() - iv).abs() < 0.001);
        }
        if let Some(error) = case["iv_error"].as_str() {
            assert_eq!(body["implied_volatility_error"], json!(error));
            assert!(body.get("implied_volatility").is_none());
        }
    }
}
