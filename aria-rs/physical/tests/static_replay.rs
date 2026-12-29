use serde_json::{json, Value};
use std::process::Command;

fn replay() -> Vec<u8> {
    let result = Command::new(env!("CARGO_BIN_EXE_aria-physical"))
        .arg("replay-static")
        .output()
        .expect("run static replay executable");
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty());
    result.stdout
}

#[test]
fn static_observation_replay_is_deterministic_and_explains_each_result() {
    let output = replay();
    assert_eq!(
        output,
        replay(),
        "identical fixture produces identical bytes"
    );
    let report: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(report["schema"], "aria.static_observation_replay.v1");
    assert_eq!(report["scene"], "static_bench_marker_v1");
    assert_eq!(report["simulation_only"], true);
    assert_eq!(report["physics_engine"], false);
    assert_eq!(report["max_age_ms"], 100);

    let records = report["records"].as_array().unwrap();
    assert_eq!(records.len(), 4);
    let expected = [
        ("fresh", json!(60), "observation_within_age_limit"),
        ("at_limit", json!(100), "observation_within_age_limit"),
        ("stale", json!(125), "observation_too_old"),
        (
            "clock_mismatch",
            Value::Null,
            "observation_after_replay_clock",
        ),
    ];
    for (record, (case, age, reason)) in records.iter().zip(expected) {
        assert_eq!(record["case"], case);
        assert_eq!(record["age_ms"], age);
        assert_eq!(record["reason"], reason);
    }
}
