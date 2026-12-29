//! Diff slicing and structured review-JSON parsing for `aria-native review-parse`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

fn file_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^diff --git a/(.+?) b/(.+)$").unwrap())
}

fn hunk_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@").unwrap())
}

fn title_priority_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*\[P([0-3])\]").unwrap())
}

fn title_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*\[P[0-3?]\]\s*").unwrap())
}

fn fenced_json_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```(?:json)?\s*(\{.*\})\s*```").unwrap())
}

fn cap_runes(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

fn clamp_unit(val: Option<&Value>, fallback: f64) -> f64 {
    let num = match val {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(fallback),
        _ => return fallback,
    };
    if num.is_nan() {
        fallback
    } else {
        num.clamp(0.0, 1.0)
    }
}

fn review_int(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn review_priority(raw: &serde_json::Map<String, Value>) -> Option<i64> {
    if let Some(p) = raw
        .get("priority")
        .and_then(|v| v.as_f64())
        .filter(|&v| (0.0..=3.0).contains(&v))
    {
        return Some(p as i64);
    }
    let title = raw.get("title").and_then(|v| v.as_str()).unwrap_or("");
    title_priority_re()
        .captures(title)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok())
}

fn review_json(text: &str) -> Option<serde_json::Map<String, Value>> {
    let trimmed = text.trim();
    let mut candidates = vec![trimmed.to_string()];
    if let Some(caps) = fenced_json_re().captures(trimmed) {
        if let Some(m) = caps.get(1) {
            candidates.push(m.as_str().to_string());
        }
    }
    if let (Some(i), Some(j)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if j > i {
            candidates.push(trimmed[i..=j].to_string());
        }
    }
    for c in candidates {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&c) {
            return Some(map);
        }
    }
    None
}

pub fn fit_review(diff: &str, max_chars: usize) -> Value {
    let matches: Vec<_> = file_header_re().captures_iter(diff).collect();
    let mut kept = String::new();
    let mut files = Vec::new();
    let mut omitted = Vec::new();
    let mut hunks: BTreeMap<String, Vec<Value>> = BTreeMap::new();

    for (idx, caps) in matches.iter().enumerate() {
        let m0 = caps.get(0).unwrap();
        let name = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let end = if idx + 1 < matches.len() {
            matches[idx + 1].get(0).unwrap().start()
        } else {
            diff.len()
        };
        let section = &diff[m0.start()..end];
        if kept.len() + section.len() > max_chars && !kept.is_empty() {
            omitted.push(name.to_string());
            continue;
        }
        kept.push_str(section);
        files.push(name.to_string());
        let mut ranges = Vec::new();
        for hc in hunk_re().captures_iter(section) {
            let start = hc
                .get(1)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(0);
            let count = hc
                .get(2)
                .and_then(|m| m.as_str().parse::<i64>().ok())
                .unwrap_or(1);
            if count > 0 {
                ranges.push(json!({"start": start, "end": start + count - 1}));
            }
        }
        hunks.insert(name.to_string(), ranges);
    }

    let mut added = 0usize;
    let mut removed = 0usize;
    for line in kept.split('\n') {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }

    json!({
        "diff": kept,
        "files": files,
        "omitted": omitted,
        "added": added,
        "removed": removed,
        "hunks": hunks,
    })
}

pub fn parse_code_review(
    text: &str,
    root: &str,
    has_input: bool,
    hunks: &serde_json::Map<String, Value>,
) -> Value {
    let Some(data) = review_json(text) else {
        let mut explanation = text.trim().to_string();
        if explanation.is_empty() {
            explanation = "The reviewer returned nothing.".to_string();
        }
        return json!({
            "findings": [],
            "structured": false,
            "correct": null,
            "explanation": explanation,
            "confidence": 0.0,
        });
    };

    let mut findings: Vec<(bool, i64, f64, Value)> = Vec::new();
    if let Some(arr) = data.get("findings").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(raw) = item.as_object() else {
                continue;
            };
            let location = raw.get("code_location").and_then(|v| v.as_object());
            let lines = location
                .and_then(|l| l.get("line_range"))
                .and_then(|v| v.as_object());
            let mut path = location
                .and_then(|l| l.get("file_path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if path.is_empty() {
                path = location
                    .and_then(|l| l.get("absolute_file_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
            }
            let mut path_str = path.trim().to_string();
            if has_input && !root.is_empty() && Path::new(&path_str).is_absolute() {
                if let Ok(rel) = Path::new(&path_str).strip_prefix(Path::new(root)) {
                    path_str = rel.to_string_lossy().replace('\\', "/");
                }
            }

            let mut start = review_int(lines.and_then(|l| l.get("start"))).unwrap_or(0);
            let mut end = review_int(lines.and_then(|l| l.get("end"))).unwrap_or(0);
            if end == 0 {
                end = start;
            }
            if start > end {
                std::mem::swap(&mut start, &mut end);
            }

            let raw_title = raw
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let title = cap_runes(&title_prefix_re().replace(raw_title, ""), 120);
            let body = raw
                .get("body")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let priority = review_priority(raw);
            let confidence = clamp_unit(raw.get("confidence_score"), 0.5);

            let in_change = if has_input {
                hunks
                    .get(&path_str)
                    .and_then(|v| v.as_array())
                    .is_some_and(|ranges| {
                        ranges.iter().any(|r| {
                            let rs = r.get("start").and_then(|v| v.as_i64()).unwrap_or(0);
                            let re = r.get("end").and_then(|v| v.as_i64()).unwrap_or(0);
                            start <= re && end >= rs
                        })
                    })
            } else {
                true
            };

            let val = json!({
                "title": title,
                "body": body,
                "priority": priority,
                "confidence": confidence,
                "file_path": path_str,
                "start": start,
                "end": end,
                "in_change": in_change,
            });
            findings.push((in_change, priority.unwrap_or(9), confidence, val));
        }
    }

    findings.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
    });

    let sorted_findings: Vec<Value> = findings.into_iter().map(|(_, _, _, v)| v).collect();
    let confidence = clamp_unit(data.get("overall_confidence_score"), 0.0);
    let verdict = data
        .get("overall_correctness")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let correct: Value = match verdict.as_str() {
        "patch is correct" => json!(true),
        "patch is incorrect" => json!(false),
        _ => Value::Null,
    };
    let explanation = data
        .get("overall_explanation")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    json!({
        "findings": sorted_findings,
        "structured": true,
        "correct": correct,
        "explanation": explanation,
        "confidence": confidence,
    })
}

pub fn render_code_review(req: &Value) -> String {
    let lang = req.get("lang").and_then(|v| v.as_str()).unwrap_or("");
    let zh = lang.to_ascii_lowercase().starts_with("zh");
    let (
        title,
        correct_lbl,
        incorrect_lbl,
        unknown_lbl,
        none_lbl,
        outside_lbl,
        omitted_lbl,
        conf_lbl,
        unstruct_lbl,
    ) = if zh {
        (
            "审查",
            "可以合并",
            "需要修改",
            "无结论",
            "没有发现问题。",
            "不在本次改动范围内",
            "未审查（改动过大未纳入）",
            "置信度",
            "审查模型未按约定格式回答，原文如下：",
        )
    } else {
        (
            "Review",
            "Looks correct",
            "Needs changes",
            "No verdict",
            "No findings.",
            "Outside this change",
            "Not reviewed (too large to include)",
            "confidence",
            "The reviewer did not answer in the expected format; its reply:",
        )
    };

    let target = req.get("target").and_then(|v| v.as_str()).unwrap_or("");
    let mut head = title.to_string();
    if !target.is_empty() {
        head.push_str(" · ");
        head.push_str(target);
    }
    let mut lines = vec![head];
    let structured = req
        .get("structured")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let explanation = req
        .get("explanation")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !structured {
        lines.push(unstruct_lbl.to_string());
        lines.push(explanation.to_string());
        return lines.join("\n");
    }

    let verdict = match req.get("correct").and_then(|v| v.as_bool()) {
        Some(true) => correct_lbl,
        Some(false) => incorrect_lbl,
        None => unknown_lbl,
    };
    let confidence = req
        .get("confidence")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    lines.push(format!("{verdict} · {conf_lbl} {confidence:.2}"));
    if !explanation.is_empty() {
        lines.push(explanation.to_string());
    }

    let findings = req
        .get("findings")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if findings.is_empty() {
        lines.push(none_lbl.to_string());
    }

    let mut outside = false;
    for (i, f) in findings.iter().enumerate() {
        let in_change = f
            .get("in_change")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !in_change && !outside {
            lines.push(format!("— {outside_lbl} —"));
            outside = true;
        }
        let label = match f.get("priority").and_then(|v| v.as_i64()) {
            Some(p) => format!("P{p}"),
            None => "P?".to_string(),
        };
        let f_title = f.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let file_path = f.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
        let start = f.get("start").and_then(|v| v.as_i64()).unwrap_or(0);
        let end = f.get("end").and_then(|v| v.as_i64()).unwrap_or(0);
        let loc = if end != start {
            format!("{file_path}:{start}-{end}")
        } else {
            format!("{file_path}:{start}")
        };
        let f_conf = f.get("confidence").and_then(|v| v.as_f64()).unwrap_or(0.0);
        lines.push(String::new());
        lines.push(format!(
            "{}. [{label}] {f_title}  {loc}  ({f_conf:.2})",
            i + 1
        ));
        let body = f.get("body").and_then(|v| v.as_str()).unwrap_or("");
        for line in body.split('\n') {
            if !line.trim().is_empty() {
                lines.push(format!("   {line}"));
            }
        }
    }

    let omitted: Vec<&str> = req
        .get("omitted")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    if !omitted.is_empty() {
        lines.push(String::new());
        lines.push(format!("{omitted_lbl}: {}", omitted.join(", ")));
    }

    lines.join("\n")
}

const REVIEW_RUBRIC: &str = "You review one code change for the engineer who wrote it. Report only problems they would want to fix before merging.\n\n\
What counts as a finding:\n\
- It changes behaviour for the worse: a wrong result, a crash, lost or leaked data, a security hole, a serious slowdown, or code that will clearly be hard to maintain.\n\
- It was introduced by this change. Problems that were already there are out of scope.\n\
- It is specific: one problem, one place, one fix. Say which inputs, settings or environments trigger it; if it depends on them, say so in the first sentence.\n\
- It is shown, not guessed. \"This might affect X\" is not a finding unless you can point to the code in X that breaks.\n\
- It is not an obvious, deliberate choice by the author.\n\n\
What does not: style, naming, formatting, typos and missing comments, unless a documented project rule requires them.\n\n\
Priorities, at the start of each title:\n\
[P0] blocks a release or breaks the main path for everyone, whatever the input.\n\
[P1] urgent: fix in the next cycle.\n\
[P2] normal: fix when convenient.\n\
[P3] minor.\n\n\
Each finding: a title of at most 80 characters that names the problem; a body of one short paragraph saying why it is wrong and when it happens; at most three lines of code, in backticks; the narrowest line range (new-side line numbers of the change, no more than about ten lines); and a confidence from 0 to 1. List every qualifying problem — and none when there are none. A short empty review is better than padding.\n\n\
Then give an overall verdict: \"patch is correct\" when existing code and tests will keep working and nothing above P3 is wrong, otherwise \"patch is incorrect\", with a one-to-three sentence explanation and a confidence.\n\n\
Respond with JSON only, no prose and no code fences, in exactly this shape:\n\
{\"findings\": [{\"title\": \"[P1] ...\", \"body\": \"...\", \"confidence_score\": 0.8, \"priority\": 1,\n  \
\"code_location\": {\"file_path\": \"path/relative/to/repo\", \"line_range\": {\"start\": 10, \"end\": 12}}}],\n \
\"overall_correctness\": \"patch is correct\" | \"patch is incorrect\",\n \
\"overall_explanation\": \"...\",\n \
\"overall_confidence_score\": 0.8}";

pub fn build_code_review(req: &Value) -> Value {
    let lang = req.get("lang").and_then(|v| v.as_str()).unwrap_or("");
    let rules = req.get("rules").and_then(|v| v.as_str()).unwrap_or("");
    let mut system = format!("{REVIEW_RUBRIC}\n\n");
    if lang.to_ascii_lowercase().starts_with("zh") {
        system.push_str("标题、正文和总体说明用简体中文书写；JSON 字段名和优先级标签保持英文。");
    } else {
        system.push_str("Write titles, bodies and the explanation in English.");
    }
    if !rules.is_empty() {
        system.push_str("\n\nThis project's own guidance follows. It overrides the defaults above where they conflict; when a finding rests on it, cite the file.\n\n");
        system.push_str(rules);
    }

    let target = req.get("target").and_then(|v| v.as_str()).unwrap_or("");
    let target_kind = req
        .get("target_kind")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let commit_title = req
        .get("commit_title")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let base_sha = req.get("base_sha").and_then(|v| v.as_str()).unwrap_or("");
    let added = req.get("added").and_then(|v| v.as_i64()).unwrap_or(0);
    let removed = req.get("removed").and_then(|v| v.as_i64()).unwrap_or(0);
    let diff = req.get("diff").and_then(|v| v.as_str()).unwrap_or("");
    let files: Vec<&str> = req
        .get("files")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let omitted: Vec<&str> = req
        .get("omitted")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    let mut parts = vec![format!("Review target: {target}.")];
    if !commit_title.is_empty() {
        parts.push(format!("Commit title: {commit_title:?}."));
    }
    if !base_sha.is_empty() && target_kind == "base" {
        parts.push(format!("Merge base: {base_sha}."));
    }
    let files_str = if files.is_empty() {
        "(none)".to_string()
    } else {
        files.join(", ")
    };
    parts.push(format!("Files: {files_str} (+{added} -{removed})."));
    if !omitted.is_empty() {
        parts.push(format!(
            "The change was too large to show whole. These files were NOT shown and must not be reviewed or guessed about: {}.",
            omitted.join(", ")
        ));
    }
    parts.push(format!("The change:\n{diff}"));

    json!({
        "system": system,
        "user": parts.join("\n\n"),
    })
}

pub fn handle_review_parse_cli(raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid review-parse JSON: {e}"))?;
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let out = match op {
        "fit" => {
            let diff = req.get("diff").and_then(|v| v.as_str()).unwrap_or("");
            let max_chars = req
                .get("max_chars")
                .and_then(|v| v.as_u64())
                .unwrap_or(60000) as usize;
            fit_review(diff, max_chars)
        }
        "parse" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let root = req.get("root").and_then(|v| v.as_str()).unwrap_or("");
            let has_input = req
                .get("has_input")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let empty = serde_json::Map::new();
            let hunks = req
                .get("hunks")
                .and_then(|v| v.as_object())
                .unwrap_or(&empty);
            parse_code_review(text, root, has_input, hunks)
        }
        "render" => json!({ "text": render_code_review(&req) }),
        "build" => build_code_review(&req),
        other => return Err(format!("Unknown review-parse op: {other}")),
    };
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_review_and_parse() {
        let diff = "diff --git a/a.py b/a.py\n@@ -1,1 +1,2 @@\n line1\n+line2\n";
        let fitted = fit_review(diff, 60000);
        assert_eq!(fitted["added"], 1);
        assert_eq!(fitted["files"][0], "a.py");

        let reply = r#"```json
{"findings":[{"title":"[P1] Bug","body":"bad","code_location":{"file_path":"a.py","line_range":{"start":1,"end":2}},"confidence_score":0.9}],"overall_correctness":"patch is incorrect","overall_explanation":"fix it","overall_confidence_score":0.85}
```"#;
        let parsed = parse_code_review(reply, "/repo", true, fitted["hunks"].as_object().unwrap());
        assert_eq!(parsed["structured"], true);
        assert_eq!(parsed["correct"], false);
        assert_eq!(parsed["findings"][0]["title"], "Bug");
        assert_eq!(parsed["findings"][0]["priority"], 1);
        assert_eq!(parsed["findings"][0]["in_change"], true);

        let rendered = render_code_review(&json!({
            "lang": "en",
            "target": "working tree",
            "structured": true,
            "correct": false,
            "confidence": 0.85,
            "explanation": "fix it",
            "findings": parsed["findings"],
            "omitted": ["big.lock"]
        }));
        assert!(rendered.starts_with("Review · working tree\nNeeds changes · confidence 0.85"));
        assert!(rendered.contains("1. [P1] Bug  a.py:1-2  (0.90)"));
        assert!(rendered.contains("Not reviewed (too large to include): big.lock"));

        let built = build_code_review(&json!({
            "lang": "zh",
            "rules": "AGENTS.md:\nCheck nil.",
            "target": "working tree",
            "target_kind": "uncommitted",
            "files": ["a.py"],
            "added": 1,
            "removed": 0,
            "omitted": ["big.lock"],
            "diff": diff,
        }));
        assert!(built["system"]
            .as_str()
            .unwrap()
            .contains("标题、正文和总体说明用简体中文书写"));
        assert!(built["system"].as_str().unwrap().contains("AGENTS.md:"));
        assert!(built["user"]
            .as_str()
            .unwrap()
            .contains("Files: a.py (+1 -0)."));
    }
}
