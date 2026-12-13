//! Verification command planner for `aria-native verify-plan`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn py_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^[ \t]*import[ \t]+([^\n#;]+)").unwrap())
}

fn py_from_import_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^[ \t]*from[ \t]+([A-Za-z_][\w.]*)[ \t]+import\b").unwrap())
}

fn py_top_level_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^(?:async[ \t]+)?def[ \t]+test").unwrap())
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn has_any(root: &Path, names: &[&str]) -> bool {
    names.iter().any(|name| root.join(name).exists())
}

fn package_scripts(root: &Path) -> serde_json::Map<String, Value> {
    let Ok(text) = fs::read_to_string(root.join("package.json")) else {
        return serde_json::Map::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return serde_json::Map::new();
    };
    val.get("scripts")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default()
}

fn has_python_tests_walk(dir: &Path, depth: usize) -> bool {
    const SKIP: [&str; 9] = [
        ".git",
        "node_modules",
        ".venv",
        "venv",
        "env",
        "__pycache__",
        "build",
        "dist",
        "site-packages",
    ];
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if depth > 0 && (SKIP.contains(&name) || name.starts_with('.')) {
                continue;
            }
            if depth >= 2 {
                continue;
            }
            if has_python_tests_walk(&path, depth + 1) {
                return true;
            }
        } else if (name.starts_with("test_") && name.ends_with(".py"))
            || name.ends_with("_test.py")
            || name == "conftest.py"
        {
            return true;
        }
    }
    false
}

fn collect_test_py_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if out.len() >= 100 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if out.len() >= 100 {
            return;
        }
        if path.is_dir() {
            collect_test_py_files(&path, out);
        } else {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with("test") && name.ends_with(".py") {
                out.push(path);
            }
        }
    }
}

fn python_test_command(root: &Path) -> String {
    for name in ["pytest.ini", "pyproject.toml", "setup.cfg"] {
        let path = root.join(name);
        if path.is_file() {
            let text = fs::read_to_string(&path).unwrap_or_default();
            if name == "pytest.ini"
                || text.contains("[tool.pytest")
                || text.contains("[tool:pytest]")
            {
                return "python3 -m pytest -q".to_string();
            }
        }
    }

    let tests_dir = root.join("tests");
    let mut candidates = Vec::new();
    let in_tests_dir = tests_dir.is_dir();
    if in_tests_dir {
        collect_test_py_files(&tests_dir, &mut candidates);
    } else if let Ok(entries) = fs::read_dir(root) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        (n.starts_with("test") && n.ends_with(".py")) || n.ends_with("_test.py")
                    })
            })
            .collect();
        paths.sort();
        paths.truncate(100);
        candidates = paths;
    }

    let mut uses_unittest = false;
    for path in candidates {
        let Ok(bytes) = fs::read(&path) else {
            return "python3 -m pytest -q".to_string();
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return "python3 -m pytest -q".to_string();
        };
        let mut modules = Vec::new();
        for caps in py_import_re().captures_iter(text) {
            if let Some(m) = caps.get(1) {
                for item in m.as_str().split(',') {
                    if let Some(first) = item.split_whitespace().next() {
                        if let Some(top) = first.split('.').next() {
                            modules.push(top);
                        }
                    }
                }
            }
        }
        for caps in py_from_import_re().captures_iter(text) {
            if let Some(m) = caps.get(1) {
                if let Some(top) = m.as_str().split('.').next() {
                    modules.push(top);
                }
            }
        }
        if modules.contains(&"pytest") {
            return "python3 -m pytest -q".to_string();
        }
        if modules.contains(&"unittest") {
            uses_unittest = true;
        }
        if py_top_level_def_re().is_match(text) {
            return "python3 -m pytest -q".to_string();
        }
    }

    if uses_unittest {
        let directory = if in_tests_dir { "tests" } else { "." };
        return format!("python3 -m unittest discover -s {directory} -v");
    }
    "python3 -m pytest -q".to_string()
}

fn git_changed_files(root: &Path) -> Vec<String> {
    if let Ok(out) = Command::new("git")
        .current_dir(root)
        .args(["diff", "--name-only", "HEAD"])
        .output()
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if !stdout.trim().is_empty() {
                return stdout
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect();
            }
        }
    }
    if let Ok(out) = Command::new("git")
        .current_dir(root)
        .args(["status", "--short"])
        .output()
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return stdout
                .lines()
                .filter(|l| !l.trim().is_empty() && l.len() > 3)
                .map(|l| l[3..].trim().to_string())
                .collect();
        }
    }
    Vec::new()
}

fn dedup_preserve(items: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

pub fn plan_verification(root: &Path, paths: &[String]) -> Value {
    let resolved_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut changed: Vec<String> = paths.iter().filter(|p| !p.is_empty()).cloned().collect();
    if changed.is_empty() {
        changed = git_changed_files(&resolved_root);
    }

    let mut commands = Vec::new();
    let mut reasons = Vec::new();

    let py: Vec<&str> = changed
        .iter()
        .map(String::as_str)
        .filter(|p| p.ends_with(".py"))
        .collect();
    if !py.is_empty() {
        let quoted: Vec<String> = py.iter().take(20).map(|p| shell_quote(p)).collect();
        commands.push(format!("python3 -m py_compile {}", quoted.join(" ")));
        reasons.push("Python files changed".to_string());
        if has_any(
            &resolved_root,
            &["pytest.ini", "pyproject.toml", "setup.cfg", "tox.ini"],
        ) || resolved_root.join("tests").exists()
            || has_python_tests_walk(&resolved_root, 0)
        {
            commands.push(python_test_command(&resolved_root));
        }
    }

    let rust_changed = changed
        .iter()
        .any(|p| p.ends_with(".rs") || p.ends_with("Cargo.toml") || p.ends_with("Cargo.lock"));
    if rust_changed {
        if resolved_root.join("Cargo.toml").exists() {
            commands.push("cargo test --workspace --locked".to_string());
            reasons.push("Rust files changed".to_string());
        } else if resolved_root.join("rust").join("Cargo.toml").exists() {
            commands.push(
                "cargo test --manifest-path rust/Cargo.toml --workspace --locked".to_string(),
            );
            reasons.push("Rust files changed".to_string());
        }
    }

    let go_changed: Vec<&str> = changed
        .iter()
        .map(String::as_str)
        .filter(|p| p.ends_with(".go") || p.ends_with("go.mod"))
        .collect();
    if !go_changed.is_empty() {
        let mut go_dirs = Vec::new();
        for p in go_changed {
            let rel = Path::new(p);
            let mut cur = rel.parent();
            while let Some(dir) = cur {
                if !dir.as_os_str().is_empty() && resolved_root.join(dir).join("go.mod").exists() {
                    go_dirs.push(dir.display().to_string());
                    break;
                }
                cur = dir.parent();
            }
        }
        if !go_dirs.is_empty() {
            for dir in dedup_preserve(go_dirs) {
                commands.push(format!("(cd {} && go test ./...)", shell_quote(&dir)));
            }
            reasons.push("Go files changed".to_string());
        } else if resolved_root.join("go.mod").exists() {
            commands.push("go test ./...".to_string());
            reasons.push("Go files changed".to_string());
        }
    }

    let frontend = changed.iter().any(|p| {
        [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".css"]
            .iter()
            .any(|ext| p.ends_with(ext))
    });
    if frontend && resolved_root.join("package.json").exists() {
        let scripts = package_scripts(&resolved_root);
        reasons.push("Node/TypeScript files changed".to_string());
        if scripts.contains_key("test") {
            commands.push("npm test".to_string());
        }
        if scripts.contains_key("build") {
            commands.push("npm run build".to_string());
        } else if resolved_root.join("tsconfig.json").exists() {
            commands.push("npx tsc --noEmit".to_string());
        }
    }

    if commands.is_empty() {
        if resolved_root.join("pyproject.toml").exists() || resolved_root.join("tests").exists() {
            commands.push(python_test_command(&resolved_root));
            reasons.push("Python project detected".to_string());
        } else if resolved_root.join("package.json").exists() {
            let scripts = package_scripts(&resolved_root);
            if scripts.contains_key("test") {
                commands.push("npm test".to_string());
                reasons.push("Node project detected".to_string());
            } else if scripts.contains_key("build") {
                commands.push("npm run build".to_string());
                reasons.push("Node project detected".to_string());
            }
        }
    }

    let reasons = dedup_preserve(reasons);
    let reason = if reasons.is_empty() {
        "No focused check inferred".to_string()
    } else {
        reasons.join("; ")
    };
    let commands = dedup_preserve(commands);
    json!({
        "commands": commands,
        "reason": reason,
    })
}

const TRIM_HEAD_LINES: usize = 20;
const TRIM_TAIL_LINES: usize = 45;
const TRIM_MAX_CHARS: usize = 6000;

fn py_anchor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"File "([^"]+)", line (\d+)"#).unwrap())
}

fn colon_anchor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\s*([\w./\\-]+\.[A-Za-z]{1,4}):(\d+)(?::\d+)?").unwrap())
}

fn runner_missing_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?m)^\S*python[\d.]*: No module named ['"]?([\w.]+)['"]?\s*$"#).unwrap()
    })
}

fn program_missing_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^(?:\S+: )*(?:([\w.+-]+): (?:command )?not found|command not found: ([\w.+-]+))\s*$").unwrap()
    })
}

fn pytest_failure_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^(?:FAILED|ERROR)\s+(\S+?)(?:\s+-\s|$)").unwrap())
}

fn pytest_command_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[\s/])(?:py\.test|pytest)(?:\s|$)").unwrap())
}

fn shell_meta_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[|;&<>`$]").unwrap())
}

pub fn unavailable_reason(exit_code: i32, output: &str, error_text: &str) -> String {
    let text = format!("{output}\n{error_text}");
    if let Some(caps) = runner_missing_re().captures(&text) {
        if let Some(m) = caps.get(1) {
            return format!("{} is not installed for this python", m.as_str());
        }
    }
    let m = program_missing_re().captures(&text);
    if m.is_some() || exit_code == 127 {
        let mut name = m
            .as_ref()
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|x| x.as_str())
            .unwrap_or("");
        if name.is_empty() {
            name = "the command";
        }
        return format!("{name} is not installed");
    }
    String::new()
}

pub fn trim_output(text: &str) -> String {
    let body = text.trim();
    if body.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = body.lines().collect();
    let mut joined = if lines.len() > TRIM_HEAD_LINES + TRIM_TAIL_LINES {
        let omitted = lines.len() - TRIM_HEAD_LINES - TRIM_TAIL_LINES;
        let mut kept: Vec<String> = lines[..TRIM_HEAD_LINES]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        kept.push(format!("… [{omitted} lines omitted] …"));
        kept.extend(
            lines[lines.len() - TRIM_TAIL_LINES..]
                .iter()
                .map(|s| (*s).to_string()),
        );
        kept.join("\n")
    } else {
        lines.join("\n")
    };
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() > TRIM_MAX_CHARS {
        let keep = TRIM_MAX_CHARS / 2;
        let head: String = chars[..keep].iter().collect();
        let tail: String = chars[chars.len() - keep..].iter().collect();
        joined = format!("{head}\n… [truncated] …\n{tail}");
    }
    joined
}

pub fn failure_anchors(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for re in [py_anchor_re(), colon_anchor_re()] {
        for caps in re.captures_iter(text) {
            if let (Some(f), Some(l)) = (caps.get(1), caps.get(2)) {
                let item = format!("{}:{}", f.as_str(), l.as_str());
                if !out.contains(&item) {
                    out.push(item);
                }
            }
        }
    }
    if out.len() > 5 {
        out.drain(..out.len() - 5);
    }
    out
}

pub fn failing_tests(output: &str) -> HashSet<String> {
    pytest_failure_re()
        .captures_iter(output)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

pub fn compare_baseline(
    after_output: &str,
    after_failed: bool,
    before_code: Option<i32>,
    before_output: &str,
) -> Value {
    let Some(code) = before_code else {
        return json!({
            "preexisting": false,
            "new_failures": [],
            "old_failures": [],
            "note": "",
        });
    };
    if !after_failed {
        return json!({
            "preexisting": false,
            "new_failures": [],
            "old_failures": [],
            "note": "",
        });
    }
    if code == 0 {
        return json!({
            "preexisting": false,
            "new_failures": [],
            "old_failures": [],
            "note": "passed before this change",
        });
    }
    let after = failing_tests(after_output);
    let previous = failing_tests(before_output);
    if !after.is_empty() {
        let mut added = Vec::new();
        let mut kept = Vec::new();
        for id in after {
            if previous.contains(&id) {
                kept.push(id);
            } else {
                added.push(id);
            }
        }
        added.sort();
        kept.sort();
        let preexisting = added.is_empty();
        let note = if preexisting {
            "failing before this change"
        } else {
            ""
        };
        return json!({
            "preexisting": preexisting,
            "new_failures": added,
            "old_failures": kept,
            "note": note,
        });
    }
    json!({
        "preexisting": true,
        "new_failures": [],
        "old_failures": [],
        "note": "failing before this change",
    })
}

pub fn keep_collecting(command: &str) -> String {
    if !pytest_command_re().is_match(command)
        || command.contains("--continue-on-collection-errors")
        || shell_meta_re().is_match(command)
    {
        return command.to_string();
    }
    format!("{command} --continue-on-collection-errors")
}

pub fn handle_verify_analyze_cli(raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid verify-analyze JSON: {e}"))?;
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let out = match op {
        "unavailable" => {
            let code = req.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let output = req.get("output").and_then(|v| v.as_str()).unwrap_or("");
            let error = req.get("error").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "reason": unavailable_reason(code, output, error) })
        }
        "trim" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "text": trim_output(text) })
        }
        "anchors" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "anchors": failure_anchors(text) })
        }
        "compare" => {
            let after_output = req
                .get("after_output")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let after_failed = req
                .get("after_failed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let before_code = req
                .get("before_code")
                .and_then(|v| v.as_i64())
                .map(|c| c as i32);
            let before_output = req
                .get("before_output")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            compare_baseline(after_output, after_failed, before_code, before_output)
        }
        "keep-collecting" => {
            let cmd = req.get("command").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "command": keep_collecting(cmd) })
        }
        "strip-json-comments" => {
            let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
            json!({ "text": strip_json_comments(text) })
        }
        "acceptance-report" => acceptance_report_text(&req),
        other => return Err(format!("Unknown verify-analyze op: {other}")),
    };
    serde_json::to_string(&out).map_err(|e| e.to_string())
}

fn block_comment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)/\*.*?\*/").unwrap())
}

pub fn strip_json_comments(text: &str) -> String {
    let cleaned = block_comment_re().replace_all(text, "");
    let bytes = cleaned.as_bytes();
    let mut out = String::with_capacity(cleaned.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//")
            && !(i > 0 && bytes[i - 1] == b':')
            && !bytes[..i].ends_with(b"https")
        {
            if let Some(rel) = bytes[i..].iter().position(|&b| b == b'\n') {
                i += rel;
                continue;
            }
            break;
        }
        let ch = cleaned[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn backticked(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn acceptance_report_text(req: &Value) -> Value {
    let revision_status = req
        .get("revision_status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let attempts_remaining = req
        .get("attempts_remaining")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let checks = req
        .get("checks")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let str_field = |c: &Value, k: &str| -> String {
        c.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
    };
    let bool_field =
        |c: &Value, k: &str| -> bool { c.get(k).and_then(|v| v.as_bool()).unwrap_or(false) };
    let int_field = |c: &Value, k: &str| -> i64 { c.get(k).and_then(|v| v.as_i64()).unwrap_or(0) };
    let list_field = |c: &Value, k: &str| -> Vec<String> {
        c.get(k)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    let not_run: Vec<&Value> = checks
        .iter()
        .filter(|c| !str_field(c, "unavailable").is_empty())
        .collect();
    let ran = checks
        .iter()
        .any(|c| str_field(c, "unavailable").is_empty());
    let failures: Vec<&Value> = checks
        .iter()
        .filter(|c| !bool_field(c, "passed") && str_field(c, "unavailable").is_empty())
        .collect();
    let passed = revision_status != "changed_during_checks"
        && revision_status != "unavailable"
        && ran
        && failures.is_empty();
    let regressed = failures.iter().any(|c| !bool_field(c, "preexisting"));

    let headline = if (revision_status == "changed_during_checks"
        || revision_status == "unavailable")
        && failures.is_empty()
    {
        "验收未确认：检查期间文件版本变化或无法取得安全的文件指纹".to_string()
    } else if !ran {
        if let Some(first) = not_run.first() {
            format!(
                "验收未执行：`{}` 无法运行（{}）",
                str_field(first, "command"),
                str_field(first, "unavailable")
            )
        } else {
            "验收未执行：未推断出检查命令".to_string()
        }
    } else if passed {
        let names: Vec<String> = checks
            .iter()
            .filter(|c| str_field(c, "unavailable").is_empty())
            .map(|c| str_field(c, "command"))
            .collect();
        if !not_run.is_empty() {
            let parts: Vec<String> = not_run
                .iter()
                .map(|c| {
                    format!(
                        "`{}` ({})",
                        str_field(c, "command"),
                        str_field(c, "unavailable")
                    )
                })
                .collect();
            format!(
                "验收部分通过 ({})；未能运行：{}",
                names.join(", "),
                parts.join("; ")
            )
        } else {
            format!("验收通过 ({})", names.join(", "))
        }
    } else {
        let first = failures[0];
        if !regressed {
            format!(
                "验收未通过，但失败在改动前就已存在：`{}` exit {}",
                str_field(first, "command"),
                int_field(first, "exit_code")
            )
        } else {
            format!(
                "验收失败：`{}` exit {}",
                str_field(first, "command"),
                int_field(first, "exit_code")
            )
        }
    };

    let repair_directive = if revision_status == "changed_during_checks"
        || revision_status == "unavailable"
    {
        "文件内容在检查期间变化，或无法取得安全指纹；当前结果未验证。先重新读取工作区并确认变更，不要覆盖用户修改。保留原有权限与审批，通过正常验收流程重新检查。".to_string()
    } else {
        let mut blocks = vec![
            "## 验收未通过 (Acceptance check failed)".to_string(),
            String::new(),
            "你声明任务已完成，但改动过的文件没有通过自动验收检查。以下是**实际执行**的命令和真实输出：".to_string(),
            String::new(),
        ];
        for c in &failures {
            if bool_field(c, "preexisting") {
                continue;
            }
            blocks.push(format!(
                "### `{}` → exit {}",
                str_field(c, "command"),
                int_field(c, "exit_code")
            ));
            let new_failures = list_field(c, "new_failures");
            if !new_failures.is_empty() {
                blocks.push(format!(
                    "本次改动新引入的失败：{}",
                    backticked(&new_failures)
                ));
            }
            let old_failures = list_field(c, "old_failures");
            if !old_failures.is_empty() {
                blocks.push(format!(
                    "以下失败在改动前就存在，与本任务无关，不要修改：{}",
                    backticked(&old_failures)
                ));
            }
            let err_text = str_field(c, "error");
            if !err_text.is_empty() {
                blocks.push(format!("（执行错误：{err_text}）"));
            }
            let body = trim_output(&str_field(c, "output"));
            if !body.is_empty() {
                blocks.push(format!("```\n{body}\n```"));
            }
            let anchors = failure_anchors(&str_field(c, "output"));
            if !anchors.is_empty() {
                blocks.push(format!("定位：{}", backticked(&anchors)));
            }
            blocks.push(String::new());
        }
        blocks.push("请依次：(1) 读出错位置的代码确认原因，(2) 用 `edit_file` 定点修补——不要整文件重写，(3) 修好后直接说明修了什么。修改后验收会自动重跑，你**不需要**自己调用验收命令。".to_string());
        if attempts_remaining <= 0 {
            blocks.push(
                "注意：这是最后一次修复机会。若仍未通过，请如实说明失败原因，不要声称任务已完成。"
                    .to_string(),
            );
        } else {
            blocks.push(format!("剩余自动重试次数：{attempts_remaining}。"));
        }
        blocks.join("\n")
    };

    json!({
        "ran": ran,
        "passed": passed,
        "regressed": regressed,
        "headline": headline,
        "repair_directive": repair_directive,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plan_verification_python_unittest() {
        let tmp =
            std::env::temp_dir().join(format!("aria_verify_plan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("tests")).unwrap();
        fs::write(
            tmp.join("tests/test_app.py"),
            "import unittest\nclass T(unittest.TestCase):\n    pass\n",
        )
        .unwrap();
        let plan = plan_verification(&tmp, &["app.py".to_string()]);
        let cmds = plan["commands"].as_array().unwrap();
        assert_eq!(cmds[0], "python3 -m py_compile app.py");
        assert_eq!(cmds[1], "python3 -m unittest discover -s tests -v");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_compare_baseline_and_keep_collecting() {
        assert_eq!(
            keep_collecting("python3 -m pytest -q"),
            "python3 -m pytest -q --continue-on-collection-errors"
        );
        let cmp = compare_baseline(
            "FAILED tests/test_a.py::t1\n",
            true,
            Some(1),
            "FAILED tests/test_a.py::t1\n",
        );
        assert_eq!(cmp["preexisting"], true);
        let anchors = failure_anchors("File \"a.py\", line 12\nsrc/main.go:34:5: err");
        assert_eq!(anchors, vec!["a.py:12", "src/main.go:34"]);
    }

    #[test]
    fn test_strip_json_comments_and_acceptance_report() {
        let stripped =
            strip_json_comments("{\"a\": \"https://x.io/y\", // note\n/* block\n */ \"b\": 1}");
        let parsed: Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(parsed["a"], "https://x.io/y");
        assert_eq!(parsed["b"], 1);

        let report = acceptance_report_text(&json!({
            "revision_status": "clean",
            "attempts_remaining": 1,
            "checks": [
                {"command": "go test ./...", "passed": false, "exit_code": 1, "output": "main.go:10: boom", "new_failures": ["TestA"]}
            ]
        }));
        assert_eq!(report["passed"], false);
        assert_eq!(report["regressed"], true);
        assert_eq!(report["headline"], "验收失败：`go test ./...` exit 1");
        assert!(report["repair_directive"]
            .as_str()
            .unwrap()
            .contains("剩余自动重试次数：1。"));
    }

    #[test]
    fn test_plan_verification_detects_rust_and_go_in_monorepo() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname = \"x\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("rust/cli/src")).unwrap();
        std::fs::write(dir.path().join("rust/Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::create_dir_all(dir.path().join("go/relay")).unwrap();
        std::fs::write(dir.path().join("go/relay/go.mod"), "module relay\n").unwrap();

        let rust_plan = plan_verification(dir.path(), &["rust/cli/src/main.rs".to_string()]);
        assert_eq!(
            rust_plan["commands"],
            serde_json::json!(["cargo test --manifest-path rust/Cargo.toml --workspace --locked"])
        );
        let go_plan = plan_verification(dir.path(), &["go/relay/main.go".to_string()]);
        assert_eq!(
            go_plan["commands"],
            serde_json::json!(["(cd go/relay && go test ./...)"])
        );
    }
}
