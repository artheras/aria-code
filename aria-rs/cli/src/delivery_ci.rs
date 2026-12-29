//! Keep external historical CI evidence separate from the workspace report.
use serde_json::{json, Value};

pub(crate) fn envelope(report: Value, local_text: String, ci: Option<Value>) -> Value {
    let Some(ci) = ci else {
        return json!({ "ok": true, "text": local_text, "report": report });
    };
    let mut lines = vec![
        "工作区交付（改动与本地检查）".to_string(),
        local_text,
        String::new(),
        "GitHub 历史 CI（不代表当前工作区的改动已通过）".to_string(),
    ];
    if let Some(t) = ci["selected_target"].as_object() {
        if let (Some(repo), Some(sha), Some(run), Some(attempt)) = (
            t["repo"].as_str(),
            t["commit"].as_str(),
            t["run"].as_u64(),
            t["attempt"].as_u64(),
        ) {
            lines.push(format!("  {repo} · {sha} · 运行 {run} / 第 {attempt} 次"));
        }
    }
    if let Some(repo) = ci["delivery_repo"].as_str() {
        lines.push(format!("  待交付仓库：{repo}"));
    }
    if let Some(expected) = ci["delivery_commit"].as_str() {
        lines.push(format!("  待交付提交：{expected}"));
        if ci["input_commit_match"] == true && ci["outcome"] == "verified" {
            lines.push("  CI 证据与指定提交一致；未提交改动不在本次核验范围。".to_string());
        }
    }
    if let Some(message) = ci["message"].as_str() {
        lines.push(format!("  {message}"));
    }
    if ci["outcome"] == "verified" {
        if let (Some(passed), Some(skipped)) = (ci["passed"].as_u64(), ci["skipped"].as_u64()) {
            lines.push(format!(
                "  通过 {passed} 项，跳过 {skipped} 项（仅指定测试步骤）。"
            ));
        }
    } else {
        lines.push("  没有可核实的测试计数。".to_string());
        if let Some(next) = ci["next_action"].as_str() {
            lines.push(format!("  {next}"));
        }
    }
    if let Some(link) = ci["source"].as_str() {
        lines.push(format!("  GitHub：{link}"));
    }
    json!({ "ok": true, "text": lines.join("\n"), "report": report, "github_ci": ci })
}

/// Reports are still emitted on a strict CI failure. Their rendering status
/// does not represent either local verification or the external CI gate.
pub(crate) fn finish(
    report: Value,
    local_text: String,
    ci: Option<Value>,
    require_ci: bool,
) -> (Value, i32) {
    let met = require_ci
        && ci.as_ref().is_some_and(|result| {
            result["outcome"].as_str() == Some("verified")
                && result["status"].as_str() == Some("verified")
                && result["input_commit_match"].as_bool() == Some(true)
                && result["input_repo_match"].as_bool() == Some(true)
                && result["passed"].as_u64().is_some_and(|n| n > 0)
        });
    let mut output = envelope(report, local_text, ci);
    if !require_ci {
        return (output, 0);
    }
    output["ci_requirement_met"] = json!(met);
    let summary = if met {
        "严格 CI 核验：已满足（仅指定仓库、提交和测试步骤）。"
    } else {
        "严格 CI 核验：未满足；交付报告已生成，但不能据此报告 CI 通过。"
    };
    output["text"] = json!(format!(
        "{}\n\n{summary}",
        output["text"].as_str().unwrap_or_default()
    ));
    (output, if met { 0 } else { 3 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_status_is_independent_of_report_rendering_and_local_status() {
        let report = json!({"status":"incomplete","verified":null});
        let verified = json!({"outcome":"verified","status":"verified","passed":242,"skipped":0,
                            "input_repo_match":true,"input_commit_match":true});
        let (out, exit) = finish(
            report.clone(),
            "INCOMPLETE".into(),
            Some(verified.clone()),
            true,
        );
        assert_eq!((exit, &out["ci_requirement_met"]), (0, &json!(true)));
        assert_eq!(out["report"], report);
        for (key, val) in [
            ("outcome", json!("ci_failed")),
            ("status", json!("unverified")),
            ("input_repo_match", json!(false)),
            ("input_commit_match", json!(null)),
            ("passed", json!(null)),
        ] {
            let mut wrong = verified.clone();
            wrong[key] = val;
            let (out, exit) = finish(report.clone(), "INCOMPLETE".into(), Some(wrong), true);
            assert_eq!(exit, 3);
            assert_eq!(out["ok"], true);
            assert_eq!(out["ci_requirement_met"], false);
            assert_eq!(out["report"], report);
        }
        assert_eq!(finish(report.clone(), "INCOMPLETE".into(), None, true).1, 3);
        let (out, exit) = finish(report, "INCOMPLETE".into(), None, false);
        assert_eq!(exit, 0);
        assert!(out.get("ci_requirement_met").is_none());
    }

    #[test]
    fn no_change_to_existing_report_without_target() {
        let report = json!({"status":"done","verified":null});
        let out = envelope(report.clone(), "DONE".into(), None);
        assert_eq!(out, json!({"ok":true,"text":"DONE","report":report}));
    }

    #[test]
    fn historical_failure_never_overwrites_local_status() {
        let report = json!({"status":"done","verified":true,"checks":[{"command":"local test","passed":true}]});
        let ci = json!({"status":"unverified","outcome":"ci_failed","message":"CI 已失败","passed":null,
                        "source":"https://github.com/artheras/web/actions/runs/49567925716/attempts/2"});
        let out = envelope(
            report.clone(),
            "DONE\nVerified\n  ✓ local test".into(),
            Some(ci),
        );
        assert_eq!(out["report"], report);
        assert!(out["github_ci"]["passed"].is_null());
        assert!(out["text"].as_str().unwrap().contains("CI 已失败"));
    }

    #[test]
    fn historical_pass_never_promotes_unverified_workspace() {
        let report = json!({"status":"incomplete","verified":null});
        let ci = json!({"status":"verified","outcome":"verified","message":"测试结果已核实","passed":242,"skipped":0});
        let out = envelope(report.clone(), "INCOMPLETE".into(), Some(ci));
        assert_eq!(out["report"], report);
        let text = out["text"].as_str().unwrap();
        assert!(text.contains("不代表当前工作区的改动已通过"));
        assert!(text.contains("通过 242 项"));
    }
}
