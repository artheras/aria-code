//! Deterministic Best-of-N worktree tournament judge.
//!
//! Scores isolated candidate branches produced by parallel subagents using
//! objective external signals (verification result, residual diagnostics,
//! minimal diff size, safety gate, and duration). Never lets a model grade its
//! own patch.

#![allow(dead_code)]

use serde_json::{json, Value};

/// Objective evaluation record for a single isolated worktree candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateResult {
    pub id: String,
    pub worktree_name: String,
    pub verify_passed: bool,
    pub security_ok: bool,
    pub diagnostic_count: usize,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub duration_ms: u64,
    pub summary: String,
}

impl CandidateResult {
    pub fn total_diff_lines(&self) -> usize {
        self.lines_added.saturating_add(self.lines_removed)
    }

    /// Lower score is better only? No: higher score is better, strictly ordered by:
    /// 1) security_ok == true
    /// 2) verify_passed == true
    /// 3) fewer residual diagnostics
    /// 4) smaller total diff (minimal surgical patch preference)
    /// 5) lower latency
    pub fn rank_key(
        &self,
    ) -> (
        bool,
        bool,
        std::cmp::Reverse<usize>,
        std::cmp::Reverse<usize>,
        std::cmp::Reverse<u64>,
    ) {
        (
            self.security_ok,
            self.verify_passed,
            std::cmp::Reverse(self.diagnostic_count),
            std::cmp::Reverse(self.total_diff_lines()),
            std::cmp::Reverse(self.duration_ms),
        )
    }

    pub fn to_json_value(&self) -> Value {
        json!({
            "id": self.id,
            "worktree_name": self.worktree_name,
            "verify_passed": self.verify_passed,
            "security_ok": self.security_ok,
            "diagnostic_count": self.diagnostic_count,
            "lines_added": self.lines_added,
            "lines_removed": self.lines_removed,
            "total_diff_lines": self.total_diff_lines(),
            "duration_ms": self.duration_ms,
            "summary": self.summary,
        })
    }

    pub fn from_json_value(v: &Value) -> Result<Self, String> {
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("candidate missing non-empty `id`")?
            .to_owned();
        let worktree_name = v
            .get("worktree_name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        Ok(Self {
            id,
            worktree_name,
            verify_passed: v
                .get("verify_passed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            security_ok: v
                .get("security_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            diagnostic_count: v
                .get("diagnostic_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            lines_added: v.get("lines_added").and_then(Value::as_u64).unwrap_or(0) as usize,
            lines_removed: v.get("lines_removed").and_then(Value::as_u64).unwrap_or(0) as usize,
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
            summary: v
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        })
    }
}

/// Decision produced by the deterministic tournament judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TournamentDecision {
    pub winner: Option<CandidateResult>,
    pub discarded: Vec<CandidateResult>,
    pub reason: String,
}

impl TournamentDecision {
    pub fn to_json_value(&self) -> Value {
        json!({
            "winner": self.winner.as_ref().map(CandidateResult::to_json_value),
            "discarded": self.discarded.iter().map(CandidateResult::to_json_value).collect::<Vec<_>>(),
            "reason": self.reason,
        })
    }
}

/// Pick the best candidate deterministically.
///
/// Refuses to select a winner if zero candidates pass both `security_ok` and
/// `verify_passed` — every candidate is marked for discard/review instead of
/// merging an unverified patch.
pub fn select_tournament_winner(candidates: &[CandidateResult]) -> TournamentDecision {
    if candidates.is_empty() {
        return TournamentDecision {
            winner: None,
            discarded: Vec::new(),
            reason: "no candidates submitted".into(),
        };
    }

    let mut ranked: Vec<CandidateResult> = candidates.to_vec();
    ranked.sort_by_key(|c| std::cmp::Reverse(c.rank_key()));

    let best = &ranked[0];
    if !best.security_ok || !best.verify_passed {
        return TournamentDecision {
            winner: None,
            discarded: ranked,
            reason: "no candidate passed both security and verification gates".into(),
        };
    }

    let winner = ranked.remove(0);
    let reason = format!(
        "selected `{}` (verify=PASS, security=OK, diagnostics={}, diff={} lines, duration={} ms)",
        winner.id,
        winner.diagnostic_count,
        winner.total_diff_lines(),
        winner.duration_ms,
    );
    TournamentDecision {
        winner: Some(winner),
        discarded: ranked,
        reason,
    }
}

/// Render a compact Markdown summary of a tournament outcome.
pub fn render_tournament_markdown(decision: &TournamentDecision) -> String {
    let mut out = String::from("### Worktree Tournament Result\n\n");
    if let Some(w) = &decision.winner {
        out.push_str(&format!(
            "- **Winner**: `{}` (worktree `{}`, diff `+{}/-{}`, diagnostics `{}`, `{} ms`)\n",
            w.id,
            w.worktree_name,
            w.lines_added,
            w.lines_removed,
            w.diagnostic_count,
            w.duration_ms
        ));
    } else {
        out.push_str("- **Winner**: `(none)`\n");
    }
    out.push_str(&format!("- **Reason**: {}\n", decision.reason));
    if !decision.discarded.is_empty() {
        out.push_str("\n| Candidate | Security | Verify | Diagnostics | Diff | Duration (ms) |\n");
        out.push_str("|---|---:|---:|---:|---:|---:|\n");
        for c in &decision.discarded {
            out.push_str(&format!(
                "| `{}` | {} | {} | {} | +{}/-{} | {} |\n",
                c.id,
                if c.security_ok { "OK" } else { "FAIL" },
                if c.verify_passed { "PASS" } else { "FAIL" },
                c.diagnostic_count,
                c.lines_added,
                c.lines_removed,
                c.duration_ms
            ));
        }
    }
    out
}

/// Export secret-redacted DPO preference pairs (`{prompt, chosen, rejected, reason, verified}`)
/// for a verified tournament outcome. Returns an empty Vec if there is no passing winner.
///
/// Strictly local-only helper: never writes to disk or transmits anything automatically.
pub fn export_preference_pairs(prompt: &str, decision: &TournamentDecision) -> Vec<Value> {
    let Some(winner) = decision.winner.as_ref() else {
        return Vec::new();
    };
    if !winner.security_ok || !winner.verify_passed {
        return Vec::new();
    }
    let clean_prompt = super::redact::redact_secrets(prompt.trim());
    let clean_chosen = super::redact::redact_secrets(winner.summary.trim());
    let clean_reason = super::redact::redact_secrets(decision.reason.trim());
    decision
        .discarded
        .iter()
        .map(|loser| {
            json!({
                "schema_version": 1,
                "kind": "preference_pair",
                "prompt": clean_prompt,
                "chosen": clean_chosen,
                "chosen_id": winner.id,
                "rejected": super::redact::redact_secrets(loser.summary.trim()),
                "rejected_id": loser.id,
                "reason": clean_reason,
                "verified": true,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(
        id: &str,
        security_ok: bool,
        verify_passed: bool,
        diagnostics: usize,
        added: usize,
        removed: usize,
        ms: u64,
    ) -> CandidateResult {
        CandidateResult {
            id: id.into(),
            worktree_name: format!("wt-{id}"),
            verify_passed,
            security_ok,
            diagnostic_count: diagnostics,
            lines_added: added,
            lines_removed: removed,
            duration_ms: ms,
            summary: format!("attempt {id}"),
        }
    }

    #[test]
    fn picks_passing_secure_candidate_with_smallest_diff() {
        let candidates = vec![
            cand("big-pass", true, true, 0, 40, 20, 500),
            cand("insecure-tiny", false, true, 0, 1, 0, 100),
            cand("small-pass", true, true, 0, 4, 2, 900),
            cand("diag-fail", true, false, 3, 2, 1, 200),
        ];
        let decision = select_tournament_winner(&candidates);
        assert_eq!(
            decision.winner.as_ref().map(|c| c.id.as_str()),
            Some("small-pass")
        );
        assert_eq!(decision.discarded.len(), 3);
        let md = render_tournament_markdown(&decision);
        assert!(md.contains("**Winner**: `small-pass`"));
        assert!(md.contains("`insecure-tiny`"));
    }

    #[test]
    fn refuses_to_pick_winner_when_none_pass_gates() {
        let candidates = vec![
            cand("a", true, false, 2, 3, 1, 400),
            cand("b", false, true, 0, 1, 0, 200),
        ];
        let decision = select_tournament_winner(&candidates);
        assert!(decision.winner.is_none());
        assert_eq!(decision.discarded.len(), 2);
        assert!(decision.reason.contains("no candidate passed"));
        assert!(export_preference_pairs("fix bug", &decision).is_empty());
    }

    #[test]
    fn export_preference_pairs_redacts_secrets_and_tags_verified() {
        let fake_key = format!("sk-proj-{}", "1234567890abcdefghij12345");
        let mut winner = cand("win", true, true, 0, 2, 1, 120);
        winner.summary = format!("fixed using key OPENAI_API_KEY={fake_key}");
        let mut loser = cand("lose", true, false, 1, 8, 4, 240);
        loser.summary = "broke unit test".into();

        let decision = select_tournament_winner(&[loser, winner]);
        let pairs = export_preference_pairs(&format!("prompt {fake_key}"), &decision);
        assert_eq!(pairs.len(), 1);
        let pair = &pairs[0];
        assert_eq!(pair["kind"], "preference_pair");
        assert_eq!(pair["verified"], true);
        assert_eq!(pair["chosen_id"], "win");
        assert_eq!(pair["rejected_id"], "lose");
        assert!(!pair["prompt"]
            .as_str()
            .unwrap()
            .contains("sk-proj-1234567890"));
        assert!(!pair["chosen"]
            .as_str()
            .unwrap()
            .contains("sk-proj-1234567890"));
        assert!(pair["chosen"]
            .as_str()
            .unwrap()
            .contains("[REDACTED_API_KEY]"));
    }
}
