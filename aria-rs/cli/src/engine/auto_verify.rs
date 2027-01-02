#![allow(dead_code)]

//! Failure diagnostic extraction for automated verification loops.
//!
//! Ported from `go/runtime/auto_verify.go`. Distills verbose test/compiler logs
//! down to the key failing lines (up to 40 lines / 3000 chars) for rapid
//! self-repair.

use regex::Regex;
use std::sync::OnceLock;

const MAX_DIAG_LINES: usize = 40;
const FALLBACK_TAIL_LINES: usize = 25;
const MAX_DIAG_CHARS: usize = 3000;

/// Structured failure diagnostic parsed from compiler or test output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureDiagnostic {
    pub file: Option<String>,
    pub line: Option<usize>,
    pub code: Option<String>,
    pub message: String,
}

fn rust_err_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^error(?:\[(E\d+)\])?:\s+(.+)$").unwrap())
}

fn rust_loc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-->\s+([^:\s]+):(\d+):(\d+)").unwrap())
}

fn ts_err_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([^(\s]+)\((\d+),\d+\):\s+error\s+(TS\d+):\s+(.+)$").unwrap())
}

fn py_file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"File\s+"([^"]+)",\s+line\s+(\d+)"#).unwrap())
}

fn go_loc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^([^:\s]+\.go):(\d+)(?::\d+)?:\s+(.+)$").unwrap())
}

/// Extract structured failure locations from Rust, Python/pytest, TypeScript, and Go logs.
pub fn parse_failure_diagnostics(output: &str) -> Vec<FailureDiagnostic> {
    let normalized = output.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out = Vec::new();

    for (i, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(cap) = rust_err_re().captures(trimmed) {
            let code = cap.get(1).map(|m| m.as_str().to_owned());
            let message = cap[2].to_owned();
            let mut file = None;
            let mut line = None;
            if let Some(next) = lines.get(i + 1) {
                if let Some(loc) = rust_loc_re().captures(next.trim()) {
                    file = Some(loc[1].to_owned());
                    line = loc[2].parse().ok();
                }
            }
            out.push(FailureDiagnostic {
                file,
                line,
                code,
                message,
            });
            continue;
        }
        if let Some(cap) = ts_err_re().captures(trimmed) {
            out.push(FailureDiagnostic {
                file: Some(cap[1].to_owned()),
                line: cap[2].parse().ok(),
                code: Some(cap[3].to_owned()),
                message: cap[4].to_owned(),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("FAILED ") {
            let target = rest.split_whitespace().next().unwrap_or(rest);
            let file = target.split("::").next().map(str::to_owned);
            out.push(FailureDiagnostic {
                file,
                line: None,
                code: Some("PYTEST_FAIL".into()),
                message: rest.to_owned(),
            });
            continue;
        }
        if let Some(cap) = py_file_re().captures(trimmed) {
            let msg = lines
                .iter()
                .skip(i + 1)
                .map(|l| l.trim())
                .find(|l| !l.is_empty() && !l.starts_with("File "))
                .unwrap_or(trimmed);
            out.push(FailureDiagnostic {
                file: Some(cap[1].to_owned()),
                line: cap[2].parse().ok(),
                code: None,
                message: msg.to_owned(),
            });
            continue;
        }
        if let Some(cap) = go_loc_re().captures(trimmed) {
            out.push(FailureDiagnostic {
                file: Some(cap[1].to_owned()),
                line: cap[2].parse().ok(),
                code: None,
                message: cap[3].to_owned(),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("--- FAIL:") {
            out.push(FailureDiagnostic {
                file: None,
                line: None,
                code: Some("GO_FAIL".into()),
                message: rest.trim().to_owned(),
            });
        }
        if out.len() >= MAX_DIAG_LINES {
            break;
        }
    }
    out
}

/// Suggest minimal, fast per-file/per-package verification commands for a set of changed paths.
/// Deduplicates suggestions and preserves discovery order.
pub fn plan_targeted_verification(changed_files: &[&str]) -> Vec<String> {
    let mut cmds: Vec<String> = Vec::new();
    let mut push_unique = |cmd: String| {
        if !cmds.contains(&cmd) {
            cmds.push(cmd);
        }
    };

    for raw in changed_files {
        let p = raw.replace('\\', "/");
        let p = p.trim_start_matches("./");
        if p.is_empty() {
            continue;
        }
        if p.ends_with(".py") {
            if p.starts_with("tests/")
                || p.rsplit('/').next().is_some_and(|f| f.starts_with("test_"))
            {
                push_unique(format!("pytest -q {p}"));
            } else if let Some(stem) = p
                .rsplit('/')
                .next()
                .and_then(|f| f.strip_suffix(".py"))
                .filter(|s| *s != "__init__")
            {
                push_unique(format!("pytest -q -k {stem}"));
            }
        } else if p.ends_with(".rs") {
            if let Some(rest) = p.strip_prefix("aria-rs/") {
                if let Some((crate_dir, _)) = rest.split_once('/') {
                    let pkg = match crate_dir {
                        "cli" => "aria-cli",
                        "core" => "aria-core",
                        "protocol" => "aria-protocol",
                        "session" => "aria-session",
                        "graph" => "aria-graph",
                        "quant" => "aria-quant",
                        "physical" => "aria-physical",
                        other => other,
                    };
                    if let Some(stem) = p
                        .rsplit('/')
                        .next()
                        .and_then(|f| f.strip_suffix(".rs"))
                        .filter(|s| *s != "mod" && *s != "lib" && *s != "main" && *s != "tests")
                    {
                        push_unique(format!("cargo test --locked -p {pkg} {stem}"));
                    } else {
                        push_unique(format!("cargo test --locked -p {pkg} --quiet"));
                    }
                }
            } else if let Some(stem) = p
                .rsplit('/')
                .next()
                .and_then(|f| f.strip_suffix(".rs"))
                .filter(|s| *s != "mod" && *s != "lib" && *s != "main" && *s != "tests")
            {
                push_unique(format!("cargo test {stem}"));
            } else {
                push_unique("cargo test --quiet".to_owned());
            }
        } else if p.ends_with(".go") {
            let pkg_dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or(".");
            push_unique(format!("go test ./{pkg_dir}"));
        } else if p.ends_with(".test.ts") || p.ends_with(".test.js") || p.ends_with(".test.mjs") {
            if p.ends_with(".ts") {
                let js = p.strip_prefix("src/").unwrap_or(p).trim_end_matches(".ts");
                push_unique(format!("node --test dist/{js}.js"));
            } else {
                push_unique(format!("node --test {p}"));
            }
        } else if p.ends_with(".ts") || p.ends_with(".tsx") {
            push_unique("npx tsc --noEmit".to_owned());
        }
    }
    cmds
}

/// Tracks consecutive identical failure signatures so a loop stops retrying blindly
/// and emits a structured handoff card after `threshold` repeats.
#[derive(Debug, Clone)]
pub struct FailureStreakGuard {
    last_signature: String,
    streak: usize,
    threshold: usize,
}

impl Default for FailureStreakGuard {
    fn default() -> Self {
        Self::new(2)
    }
}

impl FailureStreakGuard {
    pub fn new(threshold: usize) -> Self {
        Self {
            last_signature: String::new(),
            streak: 0,
            threshold: threshold.max(1),
        }
    }

    /// Record a failure signature; returns `true` when the streak reaches `threshold`.
    pub fn record_failure(&mut self, signature: &str) -> bool {
        let sig = signature.trim();
        if sig.is_empty() {
            return false;
        }
        if sig == self.last_signature {
            self.streak += 1;
        } else {
            self.last_signature = sig.to_owned();
            self.streak = 1;
        }
        self.streak >= self.threshold
    }

    pub fn reset(&mut self) {
        self.last_signature.clear();
        self.streak = 0;
    }

    pub fn streak(&self) -> usize {
        self.streak
    }
}

/// Format a compact, actionable handoff card when repeated retries stop making progress.
pub fn format_handoff_card(
    signature: &str,
    modified_files: &[&str],
    diagnostics: &[FailureDiagnostic],
) -> String {
    let mut out = format!("### Stopped After Repeated Failure (`{signature}`)\n\n");
    if modified_files.is_empty() {
        out.push_str("- **Modified files**: `(none)`\n");
    } else {
        out.push_str(&format!(
            "- **Modified files**: {}\n",
            modified_files
                .iter()
                .map(|f| format!("`{f}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !diagnostics.is_empty() {
        out.push_str("\n**Remaining diagnostics:**\n");
        for d in diagnostics.iter().take(5) {
            let loc = match (&d.file, d.line) {
                (Some(f), Some(l)) => format!("{f}:{l}"),
                (Some(f), None) => f.clone(),
                _ => "?".to_owned(),
            };
            let code = d
                .code
                .as_deref()
                .map(|c| format!("[{c}] "))
                .unwrap_or_default();
            out.push_str(&format!("- `{loc}` {code}{}\n", d.message));
        }
    }
    out.push_str(
        "\n**Next:** run `/diff` to review changes, `/rewind turn` to revert, or switch to a stronger model.",
    );
    out
}

/// Distills verbose test/compiler logs down to key failing lines and up to
/// 2 trailing context lines per marker.
pub fn extract_failure_diagnostics(output: &str) -> String {
    let normalized = output.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut key_lines: Vec<&str> = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        let is_marker = trimmed.contains("--- FAIL:")
            || trimmed.starts_with("FAIL\t")
            || trimmed.starts_with("FAILED ")
            || trimmed.starts_with("E   ")
            || upper.contains("ERROR:")
            || upper.contains("PANIC:")
            || trimmed.contains("AssertionError")
            || trimmed.contains("error[E")
            || trimmed.contains(": undefined:");

        if is_marker {
            key_lines.push(line);
            for next in lines.iter().skip(i + 1).take(2) {
                if !next.trim().is_empty() {
                    key_lines.push(next);
                }
            }
        }
    }

    if key_lines.is_empty() {
        let start = lines.len().saturating_sub(FALLBACK_TAIL_LINES);
        key_lines.extend_from_slice(&lines[start..]);
    }
    if key_lines.len() > MAX_DIAG_LINES {
        key_lines.truncate(MAX_DIAG_LINES);
    }

    let out = key_lines.join("\n");
    if out.chars().count() > MAX_DIAG_CHARS {
        let prefix: String = out.chars().take(MAX_DIAG_CHARS).collect();
        format!("{prefix}\n... [truncated]")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_failure_diagnostics_keeps_markers_and_drops_noise() {
        let sample = [
            "=== RUN   TestExample",
            "some noisy setup line 1",
            "some noisy setup line 2",
            "--- FAIL: TestExample (0.01s)",
            "    example_test.go:42: expected 10, got 5",
            "FAIL\tgithub.com/artheras/aria-code/go/runtime\t0.123s",
        ]
        .join("\n");

        let diag = extract_failure_diagnostics(&sample);
        assert!(diag.contains("--- FAIL: TestExample"));
        assert!(diag.contains("example_test.go:42: expected 10, got 5"));
        assert!(!diag.contains("some noisy setup line 1"));
    }

    #[test]
    fn extract_failure_diagnostics_falls_back_to_tail_and_caps_length() {
        let noisy: Vec<String> = (0..30).map(|i| format!("plain line {i}")).collect();
        let diag = extract_failure_diagnostics(&noisy.join("\n"));
        assert!(!diag.contains("plain line 0"));
        assert!(diag.contains("plain line 29"));

        let huge = format!("ERROR: {}", "x".repeat(4000));
        let capped = extract_failure_diagnostics(&huge);
        assert!(capped.ends_with("\n... [truncated]"));
    }

    #[test]
    fn parse_failure_diagnostics_handles_rust_ts_python_and_go() {
        let log = [
            "error[E0308]: mismatched types",
            "  --> src/main.rs:14:9",
            "src/app.ts(22,5): error TS2322: Type 'string' is not assignable to type 'number'.",
            "FAILED tests/test_math.py::test_add - AssertionError",
            "  File \"pkg/math.py\", line 8, in add",
            "    return a - b",
            "--- FAIL: TestSum (0.00s)",
            "    sum_test.go:19: expected 3, got 1",
        ]
        .join("\n");

        let parsed = parse_failure_diagnostics(&log);
        assert!(parsed
            .iter()
            .any(|d| d.file.as_deref() == Some("src/main.rs")
                && d.line == Some(14)
                && d.code.as_deref() == Some("E0308")));
        assert!(parsed
            .iter()
            .any(|d| d.file.as_deref() == Some("src/app.ts")
                && d.line == Some(22)
                && d.code.as_deref() == Some("TS2322")));
        assert!(parsed
            .iter()
            .any(|d| d.file.as_deref() == Some("tests/test_math.py")
                && d.code.as_deref() == Some("PYTEST_FAIL")));
        assert!(parsed
            .iter()
            .any(|d| d.file.as_deref() == Some("pkg/math.py") && d.line == Some(8)));
        assert!(parsed
            .iter()
            .any(|d| d.file.as_deref() == Some("sum_test.go") && d.line == Some(19)));
    }

    #[test]
    fn plan_targeted_verification_maps_and_deduplicates_paths() {
        let cmds = plan_targeted_verification(&[
            "aria-rs/cli/src/engine/proof.rs",
            "aria-rs/cli/src/engine/proof.rs",
            "tests/test_evals_harness.py",
            "src/pkg/widget.py",
            "src/desktop-receipt.test.ts",
            "internal/auth/token.go",
        ]);
        assert_eq!(
            cmds,
            vec![
                "cargo test --locked -p aria-cli proof",
                "pytest -q tests/test_evals_harness.py",
                "pytest -q -k widget",
                "node --test dist/desktop-receipt.test.js",
                "go test ./internal/auth",
            ]
        );
    }

    #[test]
    fn failure_streak_guard_and_handoff_card_trigger_on_repeat() {
        let mut guard = FailureStreakGuard::new(2);
        assert!(!guard.record_failure("E0308:src/main.rs:14"));
        assert_eq!(guard.streak(), 1);
        assert!(guard.record_failure("E0308:src/main.rs:14"));
        assert_eq!(guard.streak(), 2);

        let card = format_handoff_card(
            "E0308:src/main.rs:14",
            &["src/main.rs"],
            &[FailureDiagnostic {
                file: Some("src/main.rs".into()),
                line: Some(14),
                code: Some("E0308".into()),
                message: "mismatched types".into(),
            }],
        );
        assert!(card.contains("Stopped After Repeated Failure"));
        assert!(card.contains("`src/main.rs:14` [E0308] mismatched types"));
        assert!(card.contains("/rewind turn"));

        guard.reset();
        assert_eq!(guard.streak(), 0);
    }
}
