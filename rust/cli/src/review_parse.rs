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
    }
}
