//! World-model transition recording, reward scoring, and DPO preference pair export.
//!
//! Migrated from `go/runtime/world_model.go`.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub struct WorldTransition {
    pub timestamp: String,
    pub domain: String,
    pub state_summary: Value,
    pub action_tool: String,
    pub action_args: Value,
    pub outcome_ok: bool,
    pub reward_score: f64,
    pub error_summary: String,
    pub elapsed_ms: u64,
}

impl WorldTransition {
    pub fn to_json(&self) -> Value {
        json!({
            "timestamp": self.timestamp,
            "domain": self.domain,
            "state_summary": self.state_summary,
            "action_tool": self.action_tool,
            "action_args": self.action_args,
            "outcome_ok": self.outcome_ok,
            "reward_score": self.reward_score,
            "error_summary": self.error_summary,
            "elapsed_ms": self.elapsed_ms,
        })
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            timestamp: obj
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            domain: obj
                .get("domain")
                .and_then(Value::as_str)
                .unwrap_or("general")
                .to_owned(),
            state_summary: obj.get("state_summary").cloned().unwrap_or(Value::Null),
            action_tool: obj
                .get("action_tool")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            action_args: obj.get("action_args").cloned().unwrap_or(Value::Null),
            outcome_ok: obj
                .get("outcome_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reward_score: obj
                .get("reward_score")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            error_summary: obj
                .get("error_summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            elapsed_ms: obj.get("elapsed_ms").and_then(Value::as_u64).unwrap_or(0),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldDomainStats {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub success_rate: f64,
    pub avg_reward: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorldDpoPair {
    pub domain: String,
    pub chosen_tool: String,
    pub chosen_args: Value,
    pub rejected_tool: String,
    pub rejected_args: Value,
    pub rejected_err: String,
    pub reward_margin: f64,
}

impl WorldDpoPair {
    pub fn to_json(&self) -> Value {
        json!({
            "domain": self.domain,
            "chosen": {
                "tool": self.chosen_tool,
                "arguments": self.chosen_args,
            },
            "rejected": {
                "tool": self.rejected_tool,
                "arguments": self.rejected_args,
                "error": self.rejected_err,
            },
            "reward_margin": self.reward_margin,
        })
    }
}

pub fn world_trajectories_enabled() -> bool {
    matches!(
        std::env::var("ARIA_WORLD_TRAJECTORIES")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

pub fn world_transitions_path(state_root: &Path) -> PathBuf {
    state_root.join("world_transitions.jsonl")
}

pub fn classify_transition_domain(tool_name: &str) -> &'static str {
    match tool_name {
        "edit_file" | "multi_edit" | "write_file" | "verify_changes" | "simulate_action"
        | "run_command" | "git_status" | "git_diff" => "code",
        "solve_spatial_constraints"
        | "inspect_3d_asset"
        | "smooth_trajectory"
        | "validate_velocity" => "physical",
        "price_option" | "optimize_portfolio" | "run_backtest" | "dcf_valuation"
        | "risk_metrics" | "wacc_valuation" | "peer_comps" => "quant",
        _ => "general",
    }
}

pub fn compute_transition_reward(tool_name: &str, outcome_ok: bool, exit_code: Option<i64>) -> f64 {
    if !outcome_ok {
        return -1.0;
    }
    if exit_code.is_some_and(|c| c != 0) {
        return -0.8;
    }
    match tool_name {
        "verify_changes" => 1.0,
        "edit_file" | "multi_edit" | "write_file" => 0.6,
        "solve_spatial_constraints"
        | "inspect_3d_asset"
        | "run_backtest"
        | "optimize_portfolio"
        | "price_option"
        | "dcf_valuation"
        | "risk_metrics"
        | "wacc_valuation"
        | "peer_comps" => 0.5,
        _ => 0.2,
    }
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct TransitionOutcome<'a> {
    pub ok: bool,
    pub exit_code: Option<i64>,
    pub error_summary: &'a str,
    pub elapsed_ms: u64,
}

pub fn record_world_transition(
    state_root: &Path,
    workspace: &Path,
    tool_name: &str,
    action_args: Value,
    outcome: TransitionOutcome<'_>,
) {
    let path = world_transitions_path(state_root);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let ws_name = workspace
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();
    let entry = WorldTransition {
        timestamp: unix_timestamp_secs().to_string(),
        domain: classify_transition_domain(tool_name).to_owned(),
        state_summary: json!({ "workspace_name": ws_name }),
        action_tool: tool_name.to_owned(),
        action_args: super::trajectory::full_params(&action_args),
        outcome_ok: outcome.ok,
        reward_score: compute_transition_reward(tool_name, outcome.ok, outcome.exit_code),
        error_summary: super::trajectory::mask_text(outcome.error_summary)
            .chars()
            .take(500)
            .collect(),
        elapsed_ms: outcome.elapsed_ms,
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{}", entry.to_json());
    }
}

pub fn load_world_transitions(state_root: &Path, limit: usize) -> Vec<WorldTransition> {
    let path = world_transitions_path(state_root);
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Some(item) = WorldTransition::from_json(&val) {
                entries.push(item);
            }
        }
    }
    if limit > 0 && entries.len() > limit {
        entries.drain(0..(entries.len() - limit));
    }
    entries
}

pub fn summarize_world_transitions(
    entries: &[WorldTransition],
) -> BTreeMap<String, WorldDomainStats> {
    let mut out: BTreeMap<String, WorldDomainStats> = BTreeMap::new();
    let mut reward_sums: BTreeMap<String, f64> = BTreeMap::new();
    for entry in entries {
        let domain = if entry.domain.is_empty() {
            "general".to_owned()
        } else {
            entry.domain.clone()
        };
        let st = out.entry(domain.clone()).or_default();
        st.total += 1;
        if entry.outcome_ok {
            st.succeeded += 1;
        } else {
            st.failed += 1;
        }
        *reward_sums.entry(domain).or_insert(0.0) += entry.reward_score;
    }
    for (domain, st) in &mut out {
        if st.total > 0 {
            st.success_rate = st.succeeded as f64 / st.total as f64;
            st.avg_reward = reward_sums.get(domain).copied().unwrap_or(0.0) / st.total as f64;
        }
    }
    out
}

pub fn export_world_dpo_pairs(entries: &[WorldTransition]) -> Vec<WorldDpoPair> {
    let mut pairs = Vec::new();
    let mut last_failed: BTreeMap<String, WorldTransition> = BTreeMap::new();
    for entry in entries {
        if !entry.outcome_ok || entry.reward_score < 0.0 {
            last_failed.insert(entry.domain.clone(), entry.clone());
            continue;
        }
        if let Some(prev) = last_failed.get(&entry.domain) {
            if entry.reward_score > prev.reward_score {
                pairs.push(WorldDpoPair {
                    domain: entry.domain.clone(),
                    chosen_tool: entry.action_tool.clone(),
                    chosen_args: entry.action_args.clone(),
                    rejected_tool: prev.action_tool.clone(),
                    rejected_args: prev.action_args.clone(),
                    rejected_err: prev.error_summary.clone(),
                    reward_margin: entry.reward_score - prev.reward_score,
                });
                last_failed.remove(&entry.domain);
            }
        }
    }
    pairs
}

pub fn predict_risk_tier(
    targets: &[String],
    fanout_count: usize,
    code_stats: Option<&WorldDomainStats>,
) -> &'static str {
    let mut risk = if fanout_count >= 10 || targets.len() >= 5 {
        "high"
    } else if fanout_count >= 3 || targets.len() >= 2 {
        "medium"
    } else {
        "low"
    };

    if risk == "low"
        && targets.iter().any(|p| {
            let lower = p.to_ascii_lowercase();
            lower.contains("schema")
                || lower.contains("agent.rs")
                || lower.contains("agent.go")
                || lower.contains("cargo.toml")
                || lower.contains("go.mod")
        })
    {
        risk = "medium";
    }

    if risk == "low" {
        if let Some(cs) = code_stats {
            if cs.total >= 4 && cs.success_rate < 0.5 {
                risk = "medium";
            }
        }
    }

    risk
}

/// Export verified SFT (`sft.jsonl`) and preference (`dpo.jsonl`) datasets from collected transitions.
pub fn export_training_datasets(
    state_root: &Path,
    domain_filter: Option<&str>,
    out_dir: &Path,
    limit: usize,
) -> Result<Value, String> {
    let entries = load_world_transitions(state_root, limit);
    let filtered: Vec<WorldTransition> = entries
        .into_iter()
        .filter(|e| {
            domain_filter
                .map(|d| d.eq_ignore_ascii_case(&e.domain))
                .unwrap_or(true)
        })
        .collect();
    let dpo_pairs = export_world_dpo_pairs(&filtered);

    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let sft_path = out_dir.join("sft.jsonl");
    let dpo_path = out_dir.join("dpo.jsonl");

    let mut sft_count = 0usize;
    {
        let mut sft_file = fs::File::create(&sft_path).map_err(|e| e.to_string())?;
        for item in &filtered {
            if item.outcome_ok && item.reward_score > 0.0 {
                let row = json!({
                    "domain": item.domain,
                    "state_summary": item.state_summary,
                    "tool": item.action_tool,
                    "arguments": item.action_args,
                    "reward": item.reward_score,
                    "timestamp": item.timestamp,
                });
                writeln!(sft_file, "{row}").map_err(|e| e.to_string())?;
                sft_count += 1;
            }
        }
    }
    {
        let mut dpo_file = fs::File::create(&dpo_path).map_err(|e| e.to_string())?;
        for pair in &dpo_pairs {
            writeln!(dpo_file, "{}", pair.to_json()).map_err(|e| e.to_string())?;
        }
    }

    Ok(json!({
        "ok": true,
        "domain": domain_filter,
        "transitions_scanned": filtered.len(),
        "sft_examples": sft_count,
        "dpo_pairs": dpo_pairs.len(),
        "sft_path": sft_path.display().to_string(),
        "dpo_path": dpo_path.display().to_string(),
    }))
}

pub fn run_training_cli(workspace: &Path, args: &[String]) -> Result<String, String> {
    let state_root = workspace.join(".aria");
    match args {
        [sub, rest @ ..] if sub == "stats" => {
            let want_json = rest.iter().any(|a| a == "--json");
            let entries = load_world_transitions(&state_root, 0);
            let stats = summarize_world_transitions(&entries);
            let dpo = export_world_dpo_pairs(&entries);
            if want_json {
                let domains: BTreeMap<String, Value> = stats
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!({
                                "total": v.total,
                                "succeeded": v.succeeded,
                                "failed": v.failed,
                                "success_rate": v.success_rate,
                                "avg_reward": v.avg_reward,
                            }),
                        )
                    })
                    .collect();
                serde_json::to_string_pretty(&json!({
                    "total_transitions": entries.len(),
                    "dpo_pairs_ready": dpo.len(),
                    "domains": domains,
                }))
                .map_err(|e| e.to_string())
            } else {
                Ok(format!(
                    "Transitions: {} | DPO pairs ready: {} | Domains: {}",
                    entries.len(),
                    dpo.len(),
                    stats.len()
                ))
            }
        }
        [sub, rest @ ..] if sub == "export" => {
            let mut domain: Option<String> = None;
            let mut out_dir = state_root.join("training_export");
            let mut limit = 0usize;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--domain" if i + 1 < rest.len() => {
                        domain = Some(rest[i + 1].clone());
                        i += 2;
                    }
                    "--out" if i + 1 < rest.len() => {
                        out_dir = PathBuf::from(&rest[i + 1]);
                        i += 2;
                    }
                    "--limit" if i + 1 < rest.len() => {
                        limit = rest[i + 1]
                            .parse::<usize>()
                            .map_err(|_| "invalid --limit integer")?;
                        i += 2;
                    }
                    other => return Err(format!("unexpected training export arg: {other}")),
                }
            }
            let summary =
                export_training_datasets(&state_root, domain.as_deref(), &out_dir, limit)?;
            serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())
        }
        _ => Err(
            "Usage: training <stats [--json] | export [--domain DOMAIN] [--out DIR] [--limit N]>"
                .into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_scores_records_and_exports_dpo_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("repo");
        record_world_transition(
            dir.path(),
            &ws,
            "edit_file",
            json!({"path": "a.rs"}),
            TransitionOutcome {
                ok: false,
                exit_code: None,
                error_summary: "target not found",
                elapsed_ms: 12,
            },
        );
        record_world_transition(
            dir.path(),
            &ws,
            "verify_changes",
            json!({"path": "a.rs"}),
            TransitionOutcome {
                ok: true,
                exit_code: Some(0),
                error_summary: "",
                elapsed_ms: 45,
            },
        );
        record_world_transition(
            dir.path(),
            &ws,
            "solve_spatial_constraints",
            json!({"operation": "reachability_check"}),
            TransitionOutcome {
                ok: true,
                exit_code: None,
                error_summary: "",
                elapsed_ms: 5,
            },
        );

        let loaded = load_world_transitions(dir.path(), 10);
        assert_eq!(loaded.len(), 3);
        let stats = summarize_world_transitions(&loaded);
        assert_eq!(stats["code"].total, 2);
        assert!((stats["code"].success_rate - 0.5).abs() < 1e-9);
        assert_eq!(stats["physical"].succeeded, 1);

        let pairs = export_world_dpo_pairs(&loaded);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].chosen_tool, "verify_changes");
        assert_eq!(pairs[0].rejected_tool, "edit_file");
        assert!((pairs[0].reward_margin - 2.0).abs() < 1e-9);
    }

    #[test]
    fn predicts_risk_tier_from_fanout_and_critical_files() {
        assert_eq!(predict_risk_tier(&["Cargo.toml".into()], 0, None), "medium");
        assert_eq!(predict_risk_tier(&["a.rs".into()], 10, None), "high");
        assert_eq!(predict_risk_tier(&["a.rs".into()], 1, None), "low");
    }

    #[test]
    fn exports_sft_and_dpo_jsonl_filtered_by_domain() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let state = ws.join(".aria");
        record_world_transition(
            &state,
            ws,
            "price_option",
            json!({"s": 0.0}),
            TransitionOutcome {
                ok: false,
                exit_code: None,
                error_summary: "s must be positive",
                elapsed_ms: 4,
            },
        );
        record_world_transition(
            &state,
            ws,
            "price_option",
            json!({"s": 100.0, "k": 100.0, "t": 1.0}),
            TransitionOutcome {
                ok: true,
                exit_code: None,
                error_summary: "",
                elapsed_ms: 8,
            },
        );
        record_world_transition(
            &state,
            ws,
            "solve_spatial_constraints",
            json!({"operation": "reachability_check"}),
            TransitionOutcome {
                ok: true,
                exit_code: None,
                error_summary: "",
                elapsed_ms: 6,
            },
        );

        let out = dir.path().join("export_quant");
        let res = export_training_datasets(&state, Some("quant"), &out, 0).unwrap();
        assert_eq!(res["transitions_scanned"], 2);
        assert_eq!(res["sft_examples"], 1);
        assert_eq!(res["dpo_pairs"], 1);
        assert!(out.join("sft.jsonl").is_file());
        assert!(out.join("dpo.jsonl").is_file());

        let stats_out = run_training_cli(ws, &["stats".into(), "--json".into()]).unwrap();
        let parsed: Value = serde_json::from_str(&stats_out).unwrap();
        assert_eq!(parsed["total_transitions"], 3);
        assert_eq!(parsed["dpo_pairs_ready"], 1);
    }
}
