//! Review gate parsing, formatting, and prompt construction for `aria-native review-gate`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const REVIEW_INSTRUCTIONS: &str = "Review the change below against the goal.\n\n\
Report as BLOCKING only what makes the change wrong or unsafe for the goal:\n\
incorrect behaviour, a missed requirement, a broken edge case the goal implies,\n\
a security problem, data loss, or a breach of the change contract. Everything\n\
else — naming, style, structure, extra tests you would like — is a SUGGESTION.\n\
Do not report problems in code the change did not touch. If you are unsure\n\
whether something is a bug, it is a suggestion.\n\n\
Answer with exactly this JSON shape:\n\
{\"verdict\": \"pass\" | \"blocking\",\n \
\"summary\": \"<one sentence>\",\n \
\"findings\": [{\"severity\": \"blocking\" | \"suggestion\",\n               \
\"file\": \"<path>\", \"line\": <number or null>,\n               \
\"issue\": \"<what is wrong and why, one or two sentences>\"}],\n \
\"behaviour\": {\"before\": \"<what the code did before, one sentence>\",\n               \
\"after\": \"<what it does now>\",\n               \
\"why\": \"<why the change was needed, from the goal>\",\n               \
\"impact\": \"<callers, modules or users affected>\"}}\n\
\"verdict\" is \"blocking\" exactly when a finding is blocking. \"behaviour\" describes\n\
the change in terms of behaviour, not lines; leave a field empty if the diff does\n\
not say.";

fn fenced_json_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```(?:json)?\s*(\{.*?\})\s*```").unwrap())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFinding {
    pub severity: String,
    pub file: String,
    pub line: Option<i64>,
    pub issue: String,
}

impl ReviewFinding {
    fn to_json(&self) -> Value {
        json!({
            "severity": self.severity,
            "file": self.file,
            "line": self.line,
            "issue": self.issue,
        })
    }

    fn from_json(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        Some(Self {
            severity: obj
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or("suggestion")
                .to_string(),
            file: obj
                .get("file")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            line: obj.get("line").and_then(|v| v.as_i64()),
            issue: obj
                .get("issue")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        })
    }

    fn is_blocking(&self) -> bool {
        self.severity == "blocking"
    }

    fn where_str(&self) -> String {
        if self.file.is_empty() {
            return String::new();
        }
        match self.line {
            Some(line) => format!("{}:{}", self.file, line),
            None => self.file.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewReport {
    pub verdict: String,
    pub summary: String,
    pub findings: Vec<ReviewFinding>,
    pub attempt: i64,
    pub error: String,
    pub behaviour: BTreeMap<String, String>,
}

impl ReviewReport {
    fn split(&self) -> (Vec<&ReviewFinding>, Vec<&ReviewFinding>) {
        let mut blocking = Vec::new();
        let mut suggestions = Vec::new();
        for f in &self.findings {
            if f.is_blocking() {
                blocking.push(f);
            } else {
                suggestions.push(f);
            }
        }
        (blocking, suggestions)
    }

    pub fn headline(&self) -> String {
        if self.verdict == "error" {
            return format!("Review did not complete: {}", self.error);
        }
        let (blocking, suggestions) = self.split();
        if !blocking.is_empty() {
            return format!("Review: {}", plural(blocking.len(), "blocking finding"));
        }
        let tail = if !suggestions.is_empty() {
            format!(" · {}", plural(suggestions.len(), "suggestion"))
        } else {
            String::new()
        };
        format!("Review: no blocking findings{tail}")
    }

    pub fn lines(&self, limit: usize) -> Vec<String> {
        if self.verdict == "error" {
            return vec![format!("⚠ did not complete: {}", self.error)];
        }
        let (blocking, suggestions) = self.split();
        let mark = if !blocking.is_empty() { "✗ " } else { "✓ " };
        let head = self.headline();
        let trimmed_head = head.strip_prefix("Review: ").unwrap_or(&head);
        let mut out = vec![format!("{mark}{trimmed_head}")];

        let ordered: Vec<&ReviewFinding> = blocking.into_iter().chain(suggestions).collect();
        for (i, f) in ordered.into_iter().enumerate() {
            if i == limit {
                break;
            }
            let sign = if f.is_blocking() { "✗" } else { "·" };
            let w = f.where_str();
            let where_prefix = if w.is_empty() {
                String::new()
            } else {
                format!("{w} — ")
            };
            out.push(format!("  {sign} {where_prefix}{}", f.issue));
        }
        if self.findings.len() > limit {
            let hidden = self.findings.len() - limit;
            out.push(format!("  … +{hidden} more"));
        }
        out
    }

    pub fn repair_directive(&self) -> String {
        let (blocking, _) = self.split();
        let items: Vec<String> = blocking
            .iter()
            .map(|f| {
                let w = f.where_str();
                if w.is_empty() {
                    format!("- {}", f.issue)
                } else {
                    format!("- {w}: {}", f.issue)
                }
            })
            .collect();
        let noun = if blocking.len() == 1 {
            "problem"
        } else {
            "problems"
        };
        format!(
            "[Independent review]\n\
             A reviewer who saw only the goal, the contract, the checks and your diff \
             found {} blocking {}:\n\
             {}\n\n\
             Fix them, or — if a finding is wrong — say why in your final message. \
             The checks will run again after you change files.",
            blocking.len(),
            noun,
            items.join("\n")
        )
    }

    pub fn to_json(&self, limit: usize) -> Value {
        let behaviour_val = if self.behaviour.is_empty() {
            Value::Null
        } else {
            json!(self.behaviour)
        };
        let findings_json: Vec<Value> = self.findings.iter().map(ReviewFinding::to_json).collect();
        json!({
            "verdict": self.verdict,
            "summary": self.summary,
            "findings": findings_json,
            "attempt": self.attempt,
            "error": self.error,
            "headline": self.headline(),
            "lines": self.lines(limit),
            "repair_directive": self.repair_directive(),
            "behaviour": behaviour_val,
        })
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("{n} {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn py_is_space(r: char) -> bool {
    r.is_whitespace() || ('\x1c'..='\x1f').contains(&r)
}

fn py_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn py_str(val: &Value) -> String {
    match val {
        Value::Null => "None".to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                let s = f.to_string();
                if !s.contains(['.', 'e', 'E']) {
                    format!("{s}.0")
                } else {
                    s
                }
            } else {
                n.to_string()
            }
        }
        _ => val.to_string(),
    }
}

fn collapse_ws(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if v.is_null() {
        return String::new();
    }
    let s = py_str(v);
    s.split(py_is_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn cap_runes(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    text.chars().take(limit).collect()
}

pub fn parse_review(text: &str, attempt: i64) -> ReviewReport {
    let raw = text.trim();
    if raw.is_empty() {
        return ReviewReport {
            verdict: "error".to_string(),
            summary: String::new(),
            findings: Vec::new(),
            attempt,
            error: "the reviewer gave no answer".to_string(),
            behaviour: BTreeMap::new(),
        };
    }

    let candidate = if let Some(caps) = fenced_json_re().captures(raw) {
        caps.get(1).map_or("", |m| m.as_str())
    } else if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) {
        if end >= start {
            &raw[start..=end]
        } else {
            ""
        }
    } else {
        ""
    };

    let parsed: Value = match serde_json::from_str(candidate) {
        Ok(v) => v,
        Err(_) => {
            return ReviewReport {
                verdict: "error".to_string(),
                summary: String::new(),
                findings: Vec::new(),
                attempt,
                error: "the reviewer's answer was not JSON".to_string(),
                behaviour: BTreeMap::new(),
            };
        }
    };

    let Some(data) = parsed.as_object() else {
        return ReviewReport {
            verdict: "error".to_string(),
            summary: String::new(),
            findings: Vec::new(),
            attempt,
            error: "the reviewer's answer was not a JSON object".to_string(),
            behaviour: BTreeMap::new(),
        };
    };

    let mut findings = Vec::new();
    if let Some(Value::Array(items)) = data.get("findings") {
        for raw_item in items {
            let Some(item) = raw_item.as_object() else {
                continue;
            };
            let issue_val = item.get("issue");
            if !py_truthy(issue_val) {
                continue;
            }
            let issue_raw = issue_val.map(py_str).unwrap_or_default();
            if issue_raw.trim().is_empty() {
                continue;
            }
            let severity = if item
                .get("severity")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("blocking"))
            {
                "blocking".to_string()
            } else {
                "suggestion".to_string()
            };
            let file = if py_truthy(item.get("file")) {
                item.get("file")
                    .map(py_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            } else {
                String::new()
            };
            let line = item.get("line").and_then(|v| {
                // Match Go's pyNumbers + item["line"].(int): strictly integer JSON numbers > 0.
                v.as_i64().filter(|&n| n > 0)
            });
            findings.push(ReviewFinding {
                severity,
                file,
                line,
                issue: collapse_ws(issue_val),
            });
        }
    }

    let verdict = if findings.iter().any(|f| f.is_blocking()) {
        "blocking".to_string()
    } else {
        "pass".to_string()
    };

    let raw_behaviour = if py_truthy(data.get("behaviour")) {
        data.get("behaviour")
    } else {
        data.get("behavior")
    };
    let mut behaviour = BTreeMap::new();
    if let Some(Value::Object(m)) = raw_behaviour {
        for key in ["before", "after", "why", "impact"] {
            let val = if py_truthy(m.get(key)) {
                cap_runes(&collapse_ws(m.get(key)), 240)
            } else {
                String::new()
            };
            if !val.is_empty() {
                behaviour.insert(key.to_string(), val);
            }
        }
    }

    let summary = if py_truthy(data.get("summary")) {
        data.get("summary")
            .map(py_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    } else {
        String::new()
    };

    ReviewReport {
        verdict,
        summary,
        findings,
        attempt,
        error: String::new(),
        behaviour,
    }
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

pub fn build_review_prompt(
    goal: &str,
    diff: &str,
    checks: &[Value],
    contract: &str,
    max_diff_chars: usize,
) -> String {
    let diff_count = diff.chars().count();
    let mut diff_body = if diff_count > max_diff_chars {
        let omitted = diff_count - max_diff_chars;
        let prefix: String = diff.chars().take(max_diff_chars).collect();
        format!(
            "{prefix}\n… [{} characters of diff omitted]",
            thousands(omitted)
        )
    } else {
        diff.to_string()
    };

    let mut check_lines = Vec::new();
    for c in checks {
        let Some(obj) = c.as_object() else {
            continue;
        };
        let status = if py_truthy(obj.get("passed")) {
            "PASS"
        } else {
            "FAIL"
        };
        let command = obj.get("command").and_then(|v| v.as_str()).unwrap_or("");
        check_lines.push(format!("{status}  {command}"));
    }
    let check_text = if check_lines.is_empty() {
        "(no checks ran)".to_string()
    } else {
        check_lines.join("\n")
    };

    let goal_text = {
        let g = goal.trim();
        if g.is_empty() {
            "(not stated)"
        } else {
            g
        }
    };

    let mut parts = vec![
        REVIEW_INSTRUCTIONS.to_string(),
        String::new(),
        "GOAL".to_string(),
        goal_text.to_string(),
    ];
    if !contract.is_empty() {
        parts.push(String::new());
        parts.push("CONTRACT".to_string());
        parts.push(contract.trim().to_string());
    }
    diff_body = diff_body.trim().to_string();
    if diff_body.is_empty() {
        diff_body = "(empty)".to_string();
    }
    parts.push(String::new());
    parts.push("CHECKS".to_string());
    parts.push(check_text);
    parts.push(String::new());
    parts.push("DIFF".to_string());
    parts.push(diff_body);
    parts.join("\n")
}

pub fn handle_review_gate_cli(raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid review-gate JSON: {e}"))?;
    let action = req.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let out = match action {
        "parse" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let attempt = req.get("attempt").and_then(|v| v.as_i64()).unwrap_or(1);
            let limit = req.get("limit").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
            parse_review(text, attempt).to_json(limit)
        }
        "format_report" => {
            let limit = req.get("limit").and_then(|v| v.as_u64()).unwrap_or(5) as usize;
            let report = ReviewReport {
                verdict: req
                    .get("verdict")
                    .and_then(|v| v.as_str())
                    .unwrap_or("error")
                    .to_string(),
                summary: req
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                findings: req
                    .get("findings")
                    .and_then(|v| v.as_array())
                    .map(|arr| arr.iter().filter_map(ReviewFinding::from_json).collect())
                    .unwrap_or_default(),
                attempt: req.get("attempt").and_then(|v| v.as_i64()).unwrap_or(1),
                error: req
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                behaviour: req
                    .get("behaviour")
                    .and_then(|v| v.as_object())
                    .map(|obj| {
                        obj.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            report.to_json(limit)
        }
        "build_prompt" => {
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");
            let diff = req.get("diff").and_then(|v| v.as_str()).unwrap_or("");
            let checks = req
                .get("checks")
                .and_then(|v| v.as_array())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let contract = req.get("contract").and_then(|v| v.as_str()).unwrap_or("");
            let max_diff_chars = req
                .get("max_diff_chars")
                .and_then(|v| v.as_u64())
                .unwrap_or(24_000) as usize;
            json!({
                "prompt": build_review_prompt(goal, diff, checks, contract, max_diff_chars)
            })
        }
        other => return Err(format!("Unknown review-gate action: {other}")),
    };
    serde_json::to_string(&out).map_err(|e| format!("Serialize review-gate output: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_review_blocking_and_behaviour() {
        let raw = "```json\n{\n  \"verdict\": \"pass\",\n  \"summary\": \"  Broken guard  \",\n  \"findings\": [\n    {\"severity\": \"blocking\", \"file\": \"a.go\", \"line\": 12, \"issue\": \"nil\\n  pointer\"},\n    {\"severity\": \"suggestion\", \"file\": \"b.go\", \"line\": null, \"issue\": \"rename var\"}\n  ],\n  \"behavior\": {\"before\": \"panics\", \"after\": \"checks nil\"}\n}\n```";
        let report = parse_review(raw, 2);
        assert_eq!(report.verdict, "blocking");
        assert_eq!(report.summary, "Broken guard");
        assert_eq!(report.findings.len(), 2);
        assert_eq!(report.findings[0].issue, "nil pointer");
        assert_eq!(report.findings[0].line, Some(12));
        assert_eq!(report.headline(), "Review: 1 blocking finding");
        assert_eq!(
            report.behaviour.get("before").map(String::as_str),
            Some("panics")
        );
        assert!(report.repair_directive().contains("a.go:12: nil pointer"));
        let lines = report.lines(1);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[2], "  … +1 more");
    }

    #[test]
    fn test_parse_review_errors() {
        let empty = parse_review("   ", 1);
        assert_eq!(empty.verdict, "error");
        assert_eq!(
            empty.headline(),
            "Review did not complete: the reviewer gave no answer"
        );

        let bad_json = parse_review("not json", 1);
        assert_eq!(bad_json.verdict, "error");
        assert_eq!(bad_json.error, "the reviewer's answer was not JSON");

        let array_json = parse_review("[1, 2]", 1);
        assert_eq!(array_json.verdict, "error");
        assert_eq!(array_json.error, "the reviewer's answer was not JSON");
    }

    #[test]
    fn test_build_review_prompt_truncates_and_formats() {
        let checks = vec![json!({"passed": true, "command": "go test ./..."})];
        let prompt = build_review_prompt("Fix bug", "abcdefghij", &checks, "Keep API", 4);
        assert!(prompt.contains("GOAL\nFix bug"));
        assert!(prompt.contains("CONTRACT\nKeep API"));
        assert!(prompt.contains("CHECKS\nPASS  go test ./..."));
        assert!(prompt.contains("abcd\n… [6 characters of diff omitted]"));
    }
}
