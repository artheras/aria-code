//! Deterministic sample-quality replay for a fixed, synthetic bench scene.
//! This does not touch the navigation, hardware, or command paths.

use serde_json::{json, Value};

const SCENE: &str = "static_bench_marker_v1";
const MAX_AGE_MS: u64 = 100;

fn sample(case: &str, observed_ms: u64, replay_ms: u64) -> Value {
    let age_ms = replay_ms.checked_sub(observed_ms);
    let reason = match age_ms {
        None => "observation_after_replay_clock",
        Some(age) if age > MAX_AGE_MS => "observation_too_old",
        Some(_) => "observation_within_age_limit",
    };
    json!({
        "case": case,
        "observed_ms": observed_ms,
        "replay_ms": replay_ms,
        "age_ms": age_ms,
        "reason": reason,
    })
}

pub(crate) fn report() -> Value {
    json!({
        "schema": "aria.static_observation_replay.v1",
        "scene": SCENE,
        "simulation_only": true,
        "physics_engine": false,
        "max_age_ms": MAX_AGE_MS,
        "records": [
            sample("fresh", 940, 1000),
            sample("at_limit", 1000, 1100),
            sample("stale", 1075, 1200),
            sample("clock_mismatch", 1301, 1300),
        ],
    })
}
