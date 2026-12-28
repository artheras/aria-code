//! Native Rust `/review` code review engine.
//!
//! Replaces legacy Python `review_service.py` + `review_runner.py` with a fast,
//! zero-dependency git diff collector and static/security heuristic reviewer.
//!
//! Supported targets:
//! - `/review`                  — uncommitted changes (staged, unstaged, untracked)
//! - `/review --staged`         — staged changes only
//! - `/review --base <branch>`  — changes since merge-base with `<branch>`
//! - `/review --commit <sha>`   — single commit diff
//! - `/review <path>`           — single file diff
//! - `--json`                   — structured JSON output

use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewTarget {
    Uncommitted,
    Staged,
    Base(String),
    Commit(String),
    File(String),
}

impl ReviewTarget {
    pub fn describe(&self) -> String {
        match self {
            Self::Uncommitted => "uncommitted changes (staged, unstaged and untracked)".into(),
            Self::Staged => "staged changes".into(),
            Self::Base(b) => format!("changes against {b}"),
            Self::Commit(c) => format!("commit {c}"),
            Self::File(f) => format!("file {f}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewFinding {
    pub priority: &'static str, // P0, P1, P2, P3
    pub title: String,
    pub file: String,
    pub line: usize,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct ReviewReport {
    pub target: String,
    pub files: Vec<String>,
    pub added: usize,
    pub removed: usize,
    pub findings: Vec<ReviewFinding>,
    pub instruction_files: Vec<String>,
}

impl ReviewReport {
    pub fn verdict(&self) -> &'static str {
        if self
            .findings
            .iter()
            .any(|f| f.priority == "P0" || f.priority == "P1")
        {
            "changes_requested"
        } else {
            "approved"
        }
    }

    pub fn worst_priority(&self) -> Option<u8> {
        self.findings
            .iter()
            .filter_map(|f| parse_fail_on(f.priority).ok())
            .min()
    }

    pub fn to_json(&self) -> Value {
        let items: Vec<Value> = self
            .findings
            .iter()
            .map(|f| {
                json!({
                    "priority": f.priority,
                    "title": f.title,
                    "file": f.file,
                    "line": f.line,
                    "detail": f.detail,
                })
            })
            .collect();
        json!({
            "target": self.target,
            "verdict": self.verdict(),
            "files": self.files,
            "added": self.added,
            "removed": self.removed,
            "findings": items,
            "instruction_files": self.instruction_files,
        })
    }
}

pub fn parse_fail_on(raw: &str) -> Result<u8, String> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "P0" | "0" => Ok(0),
        "P1" | "1" => Ok(1),
        "P2" | "2" => Ok(2),
        "P3" | "3" => Ok(3),
        other => Err(format!(
            "Invalid --fail-on priority '{other}': expected P0, P1, P2, or P3"
        )),
    }
}

pub fn parse_review_args(arg: &str) -> Result<(ReviewTarget, bool), String> {
    let tokens: Vec<&str> = arg.split_whitespace().collect();
    let mut as_json = false;
    let mut rest: Vec<&str> = Vec::new();
    for t in tokens {
        if t == "--json" {
            as_json = true;
        } else {
            rest.push(t);
        }
    }
    if rest.is_empty() {
        return Ok((ReviewTarget::Uncommitted, as_json));
    }
    match rest.as_slice() {
        ["--staged"] => Ok((ReviewTarget::Staged, as_json)),
        ["--base", branch] => Ok((ReviewTarget::Base((*branch).to_owned()), as_json)),
        ["--commit", sha] => Ok((ReviewTarget::Commit((*sha).to_owned()), as_json)),
        [path] if !path.starts_with('-') => Ok((ReviewTarget::File((*path).to_owned()), as_json)),
        _ => Err(
            "Usage: /review [--staged | --base BRANCH | --commit SHA | PATH] [--json]".to_owned(),
        ),
    }
}

fn run_git(workspace: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(workspace)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("git {:?} exited with {}", args, out.status)
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn collect_diff(workspace: &Path, target: &ReviewTarget) -> Result<String, String> {
    match target {
        ReviewTarget::Staged => run_git(workspace, &["diff", "--cached", "--unified=3"]),
        ReviewTarget::Base(branch) => {
            let range = format!("{branch}...HEAD");
            run_git(workspace, &["diff", "--unified=3", &range])
        }
        ReviewTarget::Commit(sha) => run_git(workspace, &["show", "--format=", "--unified=3", sha]),
        ReviewTarget::File(path) => {
            run_git(workspace, &["diff", "HEAD", "--unified=3", "--", path])
        }
        ReviewTarget::Uncommitted => {
            let mut combined = run_git(workspace, &["diff", "HEAD", "--unified=3"])
                .or_else(|_| run_git(workspace, &["diff", "--unified=3"]))?;
            if let Ok(untracked) =
                run_git(workspace, &["ls-files", "--others", "--exclude-standard"])
            {
                for rel in untracked
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .take(30)
                {
                    let full = workspace.join(rel);
                    if let Ok(text) = std::fs::read_to_string(&full) {
                        if text.len() <= 64_000 {
                            combined.push_str(&format!(
                                "\ndiff --git a/{rel} b/{rel}\n+++ b/{rel}\n@@ -0,0 +1,{} @@\n",
                                text.lines().count()
                            ));
                            for line in text.lines() {
                                combined.push('+');
                                combined.push_str(line);
                                combined.push('\n');
                            }
                        }
                    }
                }
            }
            Ok(combined)
        }
    }
}

fn is_sensitive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    name == ".env"
        || name.starts_with(".env.") && !name.ends_with(".example") && !name.ends_with(".template")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name == "id_rsa"
        || name == "id_ed25519"
        || name == "credentials.json"
}

fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let name = Path::new(&lower)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    lower.contains("/tests/")
        || lower.starts_with("tests/")
        || lower.contains("/__tests__/")
        || lower.starts_with("__tests__/")
        || lower.contains("/spec/")
        || lower.starts_with("spec/")
        || name.starts_with("test_")
        || name.contains("_test.")
        || name.contains(".test.")
        || name.contains(".spec.")
}

fn is_comment_only_line(trimmed: &str) -> bool {
    trimmed.is_empty()
        || trimmed.starts_with("//")
        || (trimmed.starts_with('#') && !trimmed.starts_with("#["))
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
}

/// Detects strict / exact test assertions (value equality, status codes, exact exceptions).
fn is_strict_assertion(trimmed: &str) -> bool {
    if is_comment_only_line(trimmed) {
        return false;
    }
    if trimmed.contains("assert_eq!(")
        || trimmed.contains("assert_ne!(")
        || trimmed.contains("assertEqual(")
        || trimmed.contains("assertNotEqual(")
        || trimmed.contains("assertDictEqual(")
        || trimmed.contains("assertListEqual(")
        || trimmed.contains("assertRaises(")
        || trimmed.contains(".toBe(")
        || trimmed.contains(".toEqual(")
        || trimmed.contains(".toStrictEqual(")
        || trimmed.contains(".toHaveStatus(")
        || trimmed.contains(".toThrow(")
        || trimmed.contains("expectStatus(")
        || trimmed.contains("assert_status(")
    {
        return true;
    }
    if trimmed.starts_with("assert ") {
        let lower = trimmed.to_ascii_lowercase();
        if lower == "assert true" || lower.ends_with(" is not none") {
            return false;
        }
        return trimmed.contains("==")
            || trimmed.contains("!=")
            || trimmed.contains("<=")
            || trimmed.contains(">=")
            || trimmed.contains(" in ")
            || trimmed.contains("status_code");
    }
    false
}

/// Detects weak / existence-only assertions that can mask behavioral regressions.
fn is_weak_assertion(trimmed: &str) -> bool {
    if is_comment_only_line(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    trimmed.contains(".toBeDefined()")
        || trimmed.contains(".toBeTruthy()")
        || trimmed.contains(".toBeAnything()")
        || lower == "assert true"
        || lower == "assert!(true)"
        || lower.starts_with("assert!(true")
        || (trimmed.starts_with("assert ") && lower.contains(" is not none"))
        || (trimmed.starts_with("assert!(")
            && (trimmed.contains(".is_some()") || trimmed.contains(".is_ok()")))
}

/// Detects newly added skip/ignore directives in test files or test hunks.
fn detect_newly_skipped_test(trimmed: &str) -> Option<&'static str> {
    if is_comment_only_line(trimmed) {
        return None;
    }
    for (pat, label) in [
        ("@pytest.mark.skip", "@pytest.mark.skip"),
        ("@unittest.skip", "@unittest.skip"),
        ("pytest.skip(", "pytest.skip("),
        ("#[ignore", "#[ignore]"),
        ("it.skip(", "it.skip("),
        ("test.skip(", "test.skip("),
        ("describe.skip(", "describe.skip("),
        (".skip(", ".skip("),
        ("xit(", "xit("),
        ("xtest(", "xtest("),
        ("xdescribe(", "xdescribe("),
        ("t.Skip(", "t.Skip("),
        ("t.SkipNow(", "t.SkipNow("),
    ] {
        if trimmed.contains(pat) {
            return Some(label);
        }
    }
    None
}

fn is_test_fn_header(trimmed: &str) -> bool {
    trimmed.starts_with("fn test_")
        || trimmed.starts_with("async fn test_")
        || trimmed.starts_with("pub fn test_")
        || trimmed.starts_with("def test_")
        || trimmed.starts_with("async def test_")
        || trimmed.starts_with("it(")
        || trimmed.starts_with("test(")
        || trimmed.starts_with("func Test")
        || trimmed == "#[test]"
        || trimmed == "#[tokio::test]"
}

#[derive(Default)]
struct TestHunkTracker {
    in_test_context: bool,
    removed_strict: Vec<String>,
    added_strict: usize,
    added_weak: Vec<(usize, String)>,
    removed_test_fn_header: bool,
    first_hunk_line: usize,
}

impl TestHunkTracker {
    fn flush(&mut self, file: &str, out: &mut Vec<ReviewFinding>) {
        if self.in_test_context && !file.is_empty() && !self.removed_strict.is_empty() {
            if let Some((weak_line, weak_text)) = self.added_weak.first() {
                let sample_removed: String = self.removed_strict[0].chars().take(80).collect();
                let sample_weak: String = weak_text.chars().take(80).collect();
                out.push(ReviewFinding {
                    priority: "P1",
                    title: "Test assertion weakened in diff".into(),
                    file: file.to_owned(),
                    line: *weak_line,
                    detail: format!(
                        "Strict assertion `{sample_removed}` was replaced by weak/existence-only assertion `{sample_weak}`."
                    ),
                });
            } else if self.added_strict == 0 && !self.removed_test_fn_header {
                let sample_removed: String = self.removed_strict[0].chars().take(80).collect();
                out.push(ReviewFinding {
                    priority: "P1",
                    title: "Test assertion removed without replacement".into(),
                    file: file.to_owned(),
                    line: self.first_hunk_line.max(1),
                    detail: format!(
                        "Strict assertion `{sample_removed}` was removed in a modified test without an equivalent replacement."
                    ),
                });
            }
        }
        *self = Self::default();
    }
}

pub fn analyze_diff(target_desc: String, diff: &str) -> ReviewReport {
    let mut files: Vec<String> = Vec::new();
    let mut findings: Vec<ReviewFinding> = Vec::new();
    let mut current_file = String::new();
    let mut current_line: usize = 0;
    let mut added: usize = 0;
    let mut removed: usize = 0;
    let mut file_added: usize = 0;
    let mut file_in_cfg_test = false;
    let mut test_hunk = TestHunkTracker::default();

    let flush_file_size = |file: &str, f_added: usize, out: &mut Vec<ReviewFinding>| {
        if !file.is_empty() && f_added > 400 {
            out.push(ReviewFinding {
                priority: "P2",
                title: "Oversized single-file change".into(),
                file: file.to_owned(),
                line: 1,
                detail: format!(
                    "{f_added} lines added in one file; consider splitting into smaller modules."
                ),
            });
        }
    };

    for raw in diff.lines() {
        if let Some(rest) = raw.strip_prefix("+++ b/") {
            test_hunk.flush(&current_file, &mut findings);
            flush_file_size(&current_file, file_added, &mut findings);
            current_file = rest.trim().to_owned();
            file_added = 0;
            file_in_cfg_test = false;
            if !files.contains(&current_file) {
                files.push(current_file.clone());
            }
            if is_sensitive_path(&current_file) {
                findings.push(ReviewFinding {
                    priority: "P0",
                    title: "Sensitive secret/credential file in diff".into(),
                    file: current_file.clone(),
                    line: 1,
                    detail: "Never commit .env, private keys, or credential files.".into(),
                });
            }
            continue;
        }
        if let Some(hunk) = raw.strip_prefix("@@ ") {
            test_hunk.flush(&current_file, &mut findings);
            // Parse "+<start>" from "@@ -a,b +c,d @@"
            if let Some(plus_part) = hunk.split_whitespace().find(|s| s.starts_with('+')) {
                let start_str = plus_part
                    .trim_start_matches('+')
                    .split(',')
                    .next()
                    .unwrap_or("1");
                current_line = start_str.parse::<usize>().unwrap_or(1).saturating_sub(1);
            }
            if current_file.ends_with(".rs")
                && (hunk.contains("mod tests") || hunk.contains("fn test_"))
            {
                file_in_cfg_test = true;
            }
            test_hunk.in_test_context = is_test_path(&current_file) || file_in_cfg_test;
            test_hunk.first_hunk_line = current_line.saturating_add(1);
            continue;
        }
        if raw.starts_with('+') && !raw.starts_with("+++") {
            added += 1;
            file_added += 1;
            current_line += 1;
            let body = &raw[1..];
            let trimmed = body.trim();
            if current_file.ends_with(".rs")
                && (trimmed.contains("#[cfg(test)]") || trimmed.starts_with("mod tests"))
            {
                file_in_cfg_test = true;
                test_hunk.in_test_context = true;
            }
            let in_test = is_test_path(&current_file) || file_in_cfg_test;
            if in_test {
                if let Some(skip_marker) = detect_newly_skipped_test(trimmed) {
                    findings.push(ReviewFinding {
                        priority: "P1",
                        title: "Test newly skipped or ignored in diff".into(),
                        file: current_file.clone(),
                        line: current_line,
                        detail: format!(
                            "Added `{skip_marker}` in test code; skipping tests can hide regressions."
                        ),
                    });
                }
                if is_strict_assertion(trimmed) {
                    test_hunk.added_strict += 1;
                } else if is_weak_assertion(trimmed) {
                    test_hunk
                        .added_weak
                        .push((current_line, trimmed.to_owned()));
                }
            }

            if body.contains("-----BEGIN PRIVATE KEY-----")
                || body.contains("-----BEGIN RSA PRIVATE KEY-----")
                || body.contains("AKIA") && body.len() >= 20
            {
                findings.push(ReviewFinding {
                    priority: "P0",
                    title: "Potential hardcoded secret or private key".into(),
                    file: current_file.clone(),
                    line: current_line,
                    detail: "Move secrets to environment variables or a secret manager.".into(),
                });
            }
            if !in_test && current_file.ends_with(".py") {
                if trimmed == "except:" || trimmed.starts_with("except: ") {
                    findings.push(ReviewFinding {
                        priority: "P1",
                        title: "Bare `except:` swallows KeyboardInterrupt/SystemExit".into(),
                        file: current_file.clone(),
                        line: current_line,
                        detail: "Catch a specific exception type (e.g. `except ValueError:`)."
                            .into(),
                    });
                }
                if body.contains("shell=True") {
                    findings.push(ReviewFinding {
                        priority: "P1",
                        title: "Subprocess call with `shell=True`".into(),
                        file: current_file.clone(),
                        line: current_line,
                        detail:
                            "Pass an argv list without `shell=True` to prevent command injection."
                                .into(),
                    });
                }
                if body.contains("pdb.set_trace()") || body.contains("breakpoint()") {
                    findings.push(ReviewFinding {
                        priority: "P2",
                        title: "Debug breakpoint left in Python code".into(),
                        file: current_file.clone(),
                        line: current_line,
                        detail: "Remove interactive debugger call before merging.".into(),
                    });
                }
            }
            if !in_test && current_file.ends_with(".rs") && body.contains("dbg!(") {
                findings.push(ReviewFinding {
                    priority: "P2",
                    title: "Debug `dbg!()` macro left in Rust code".into(),
                    file: current_file.clone(),
                    line: current_line,
                    detail: "Remove `dbg!()` or replace with structured logging.".into(),
                });
            }
            if trimmed.contains("TODO:") || trimmed.contains("FIXME:") {
                findings.push(ReviewFinding {
                    priority: "P3",
                    title: "Unresolved TODO/FIXME added".into(),
                    file: current_file.clone(),
                    line: current_line,
                    detail: trimmed.chars().take(100).collect(),
                });
            }
        } else if raw.starts_with('-') && !raw.starts_with("---") {
            removed += 1;
            let trimmed = raw[1..].trim();
            if is_test_path(&current_file) || file_in_cfg_test {
                test_hunk.in_test_context = true;
                if is_test_fn_header(trimmed) {
                    test_hunk.removed_test_fn_header = true;
                }
                if is_strict_assertion(trimmed) {
                    test_hunk.removed_strict.push(trimmed.to_owned());
                }
            }
        } else if !raw.starts_with('\\') {
            let trimmed = raw.strip_prefix(' ').unwrap_or(raw).trim();
            if current_file.ends_with(".rs")
                && (trimmed.contains("#[cfg(test)]") || trimmed.starts_with("mod tests"))
            {
                file_in_cfg_test = true;
                test_hunk.in_test_context = true;
            }
            current_line += 1;
        }
    }
    test_hunk.flush(&current_file, &mut findings);
    flush_file_size(&current_file, file_added, &mut findings);

    ReviewReport {
        target: target_desc,
        files,
        added,
        removed,
        findings,
        instruction_files: Vec::new(),
    }
}

/// Run `analyze_diff` and attach discovered project instruction files
/// (`ARIA.md` and `AGENTS.md`, with `ARIA.md` taking precedence on conflicts).
pub fn analyze_diff_in_workspace(
    workspace: &Path,
    target_desc: String,
    diff: &str,
) -> ReviewReport {
    let mut report = analyze_diff(target_desc, diff);
    report.instruction_files = super::skills::load_all_project_instructions(workspace)
        .into_iter()
        .filter_map(|(p, _)| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .collect();
    report
}

pub fn format_review_report(report: &ReviewReport, zh: bool) -> String {
    if report.files.is_empty() && report.added == 0 && report.removed == 0 {
        return if zh {
            "没有可审查的改动。".to_owned()
        } else {
            "No changes to review.".to_owned()
        };
    }
    let mut lines = Vec::new();
    let verdict_label = match (report.verdict(), zh) {
        ("approved", true) => "✓ 通过 (approved)",
        ("approved", false) => "✓ Approved",
        (_, true) => "✗ 建议修改 (changes_requested)",
        (_, false) => "✗ Changes requested",
    };
    lines.push(format!(
        "### Native Rust `/review` — {verdict_label}\n- Target: {} · {} files · +{} −{}",
        report.target,
        report.files.len(),
        report.added,
        report.removed
    ));
    if !report.instruction_files.is_empty() {
        let precedence = if report.instruction_files.len() > 1 {
            if zh {
                "（冲突时以 ARIA.md 为准）"
            } else {
                " (ARIA.md takes precedence on conflicts)"
            }
        } else {
            ""
        };
        lines.push(format!(
            "- Project instructions: {}{}",
            report.instruction_files.join(", "),
            precedence
        ));
    }
    if report.findings.is_empty() {
        lines.push(if zh {
            "- 未发现静态/安全问题。".to_owned()
        } else {
            "- No static or security findings.".to_owned()
        });
    } else {
        for (i, f) in report.findings.iter().enumerate() {
            lines.push(format!(
                "{}. `[{}]` **{}** (`{}:{}`)\n   - {}",
                i + 1,
                f.priority,
                f.title,
                f.file,
                f.line,
                f.detail
            ));
        }
    }
    lines.join("\n")
}

pub fn handle_review_command(workspace: &Path, arg: &str, zh: bool) -> (String, &'static str) {
    let (target, as_json) = match parse_review_args(arg) {
        Ok(parsed) => parsed,
        Err(usage) => return (usage, "failed"),
    };
    let diff = match collect_diff(workspace, &target) {
        Ok(d) => d,
        Err(err) => return (format!("Review error: {err}"), "failed"),
    };
    let report = analyze_diff_in_workspace(workspace, target.describe(), &diff);
    let text = if as_json {
        serde_json::to_string_pretty(&report.to_json()).unwrap_or_else(|_| "{}".to_owned())
    } else {
        format_review_report(&report, zh)
    };
    (text, "completed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_review_targets_and_flags() {
        assert_eq!(
            parse_review_args("").unwrap(),
            (ReviewTarget::Uncommitted, false)
        );
        assert_eq!(
            parse_review_args("--staged --json").unwrap(),
            (ReviewTarget::Staged, true)
        );
        assert_eq!(
            parse_review_args("--base main").unwrap(),
            (ReviewTarget::Base("main".into()), false)
        );
        assert_eq!(
            parse_review_args("--commit abc123").unwrap(),
            (ReviewTarget::Commit("abc123".into()), false)
        );
    }

    #[test]
    fn analyzes_diff_for_secrets_shell_true_and_clean_verdict() {
        let risky = "\
diff --git a/app.py b/app.py
+++ b/app.py
@@ -1,2 +1,4 @@
 import subprocess
+subprocess.run(cmd, shell=True)
+except:
+    pass
";
        let report = analyze_diff("staged".into(), risky);
        assert_eq!(report.verdict(), "changes_requested");
        assert_eq!(report.files, vec!["app.py"]);
        assert_eq!(report.added, 3);
        assert!(report
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title.contains("shell=True")));
        assert!(report
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title.contains("Bare `except:`")));

        let clean = "\
diff --git a/lib.rs b/lib.rs
+++ b/lib.rs
@@ -1,1 +1,2 @@
 pub fn add(a: i32, b: i32) -> i32 { a + b }
+pub fn sub(a: i32, b: i32) -> i32 { a - b }
";
        let ok_report = analyze_diff("staged".into(), clean);
        assert_eq!(ok_report.verdict(), "approved");
        assert!(ok_report.findings.is_empty());
    }

    #[test]
    fn flags_weakened_removed_and_skipped_test_assertions_as_p1() {
        let weakened_js = "\
diff --git a/tests/auth.spec.ts b/tests/auth.spec.ts
+++ b/tests/auth.spec.ts
@@ -10,4 +10,4 @@
 it('rejects unauthorized', () => {
-  expect(response.status).toBe(401);
+  expect(response.status).toBeDefined();
 });
";
        let r1 = analyze_diff("staged".into(), weakened_js);
        assert_eq!(r1.verdict(), "changes_requested");
        assert!(r1
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title == "Test assertion weakened in diff"));

        let weakened_py = "\
diff --git a/tests/test_api.py b/tests/test_api.py
+++ b/tests/test_api.py
@@ -5,3 +5,4 @@
+@pytest.mark.skip(reason='flaky')
 def test_health():
-    assert resp.status_code == 200
+    assert resp is not None
";
        let r2 = analyze_diff("staged".into(), weakened_py);
        assert!(r2
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title == "Test newly skipped or ignored in diff"));
        assert!(r2
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title == "Test assertion weakened in diff"));

        let weakened_rs_cfg_test = "\
diff --git a/src/lib.rs b/src/lib.rs
+++ b/src/lib.rs
@@ -40,5 +40,6 @@ mod tests {
     #[test]
+    #[ignore]
     fn checks_math() {
-        assert_eq!(calc(), Ok(42));
+        assert!(calc().is_ok());
     }
";
        let r3 = analyze_diff("staged".into(), weakened_rs_cfg_test);
        assert!(r3
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title == "Test newly skipped or ignored in diff"));
        assert!(r3
            .findings
            .iter()
            .any(|f| f.priority == "P1" && f.title == "Test assertion weakened in diff"));

        let removed_only = "\
diff --git a/tests/test_calc.py b/tests/test_calc.py
+++ b/tests/test_calc.py
@@ -1,4 +1,3 @@
 def test_add():
     res = add(1, 2)
-    assert res == 3
     return res
";
        let r4 = analyze_diff("staged".into(), removed_only);
        assert!(
            r4.findings
                .iter()
                .any(|f| f.priority == "P1"
                    && f.title == "Test assertion removed without replacement")
        );

        // Replacing a strict assertion with another strict assertion stays clean.
        let clean_replacement = "\
diff --git a/tests/test_calc.py b/tests/test_calc.py
+++ b/tests/test_calc.py
@@ -1,3 +1,3 @@
 def test_add():
-    assert add(1, 2) == 3
+    assert add(1, 2) == 3 and add(2, 2) == 4
";
        let r5 = analyze_diff("staged".into(), clean_replacement);
        assert_eq!(r5.verdict(), "approved");
        assert!(r5.findings.is_empty());
    }

    #[test]
    fn review_in_workspace_loads_aria_and_agents_md_with_precedence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ARIA.md"), "Aria rules\n").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Agents rules\n").unwrap();
        let report = analyze_diff_in_workspace(dir.path(), "staged".into(), "");
        assert_eq!(report.instruction_files, vec!["ARIA.md", "AGENTS.md"]);
        assert_eq!(
            report.to_json()["instruction_files"],
            json!(["ARIA.md", "AGENTS.md"])
        );
    }
}
