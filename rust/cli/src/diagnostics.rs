//! Multi-language code diagnostics runner and parser for `aria-native diagnostics`.

use regex::Regex;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const PYTHON_SYNTAX_SCRIPT: &str = r#"import ast,sys
p=sys.argv[1]
try:
    ast.parse(open(p,encoding="utf-8").read())
except SyntaxError as e:
    print(f"{p}:{e.lineno or 1}: {e.msg}")
    sys.exit(1)
"#;

fn diagnostic_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^(?:\./)?([^\s:][^:\n]*?):(\d+)(?::\d+)?:\s*(.+)$").unwrap())
}

fn tsc_diagnostic_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^([^\s(][^(]*?)\((\d+),\d+\):\s*(.+)$").unwrap())
}

fn cap_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

fn which_exists(program: &str) -> bool {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return p.is_file();
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                if dir.join(format!("{program}.{ext}")).is_file() {
                    return true;
                }
            }
        }
    }
    false
}

fn push_if_exists(specs: &mut Vec<Vec<String>>, argv: Vec<String>) {
    if let Some(first) = argv.first() {
        if which_exists(first) {
            specs.push(argv);
        }
    }
}

fn checker_commands(language: &str, rel: &str) -> Vec<Vec<String>> {
    let mut specs: Vec<Vec<String>> = Vec::new();
    match language {
        "python" => {
            push_if_exists(
                &mut specs,
                vec![
                    "ruff".into(),
                    "check".into(),
                    "--output-format".into(),
                    "concise".into(),
                    rel.into(),
                ],
            );
            push_if_exists(
                &mut specs,
                vec!["pyright".into(), "--outputjson".into(), rel.into()],
            );
            if specs.is_empty() {
                push_if_exists(
                    &mut specs,
                    vec![
                        "python3".into(),
                        "-c".into(),
                        PYTHON_SYNTAX_SCRIPT.into(),
                        rel.into(),
                    ],
                );
            }
        }
        "go" => {
            let dir = Path::new(rel)
                .parent()
                .and_then(|p| p.to_str())
                .map(|s| s.replace('\\', "/"))
                .filter(|s| !s.is_empty() && s != ".")
                .unwrap_or_else(|| ".".to_string());
            let target = if dir == "." {
                "./.".to_string()
            } else {
                format!("./{dir}")
            };
            push_if_exists(&mut specs, vec!["go".into(), "vet".into(), target]);
        }
        "javascript" => {
            push_if_exists(
                &mut specs,
                vec![
                    "npx".into(),
                    "--no-install".into(),
                    "tsc".into(),
                    "--noEmit".into(),
                    "--pretty".into(),
                    "false".into(),
                    "--incremental".into(),
                    "false".into(),
                ],
            );
        }
        "rust" => {
            push_if_exists(
                &mut specs,
                vec![
                    "cargo".into(),
                    "check".into(),
                    "--message-format".into(),
                    "short".into(),
                ],
            );
        }
        "java" => {
            push_if_exists(
                &mut specs,
                vec!["javac".into(), "-Xlint".into(), rel.into()],
            );
        }
        "kotlin" => {
            push_if_exists(&mut specs, vec!["kotlinc".into(), rel.into()]);
        }
        _ => {}
    }
    specs
}

fn diagnostic_item(file: &str, line_text: &str, message: &str, fallback: &str) -> Value {
    let mut f = file.trim().replace('\\', "/");
    if f.is_empty() {
        f = fallback.to_string();
    }
    let mut line: usize = 0;
    for ch in line_text.chars() {
        if !ch.is_ascii_digit() {
            break;
        }
        line = line * 10 + (ch as usize - '0' as usize);
    }
    if line < 1 {
        line = 1;
    }
    json!({
        "file": f,
        "line": line,
        "message": cap_text(message.trim(), 400),
    })
}

fn pyright_items(text: &str) -> Option<Vec<Value>> {
    let val: Value = serde_json::from_str(text).ok()?;
    let arr = val.get("generalDiagnostics")?.as_array()?;
    let mut items = Vec::with_capacity(arr.len().min(40));
    for entry in arr.iter().take(40) {
        let file = entry
            .get("file")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .replace('\\', "/");
        let message = entry.get("message").and_then(|v| v.as_str()).unwrap_or("");
        let line = entry
            .get("range")
            .and_then(|r| r.get("start"))
            .and_then(|s| s.get("line"))
            .and_then(|l| l.as_u64())
            .unwrap_or(0)
            + 1;
        items.push(json!({
            "file": file,
            "line": line,
            "message": cap_text(message, 400),
        }));
    }
    Some(items)
}

pub fn diagnostic_items(command: &str, text: &str, fallback: &str) -> Vec<Value> {
    if command == "pyright" {
        if let Some(items) = pyright_items(text) {
            return items;
        }
    }
    let mut items = Vec::new();
    for caps in tsc_diagnostic_re().captures_iter(text) {
        let f = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let l = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let msg = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        items.push(diagnostic_item(f, l, msg, fallback));
    }
    if !items.is_empty() {
        return items;
    }
    for caps in diagnostic_line_re().captures_iter(text) {
        let f = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let l = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let msg = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        items.push(diagnostic_item(f, l, msg, fallback));
        if items.len() >= 40 {
            break;
        }
    }
    items
}

fn filter_diagnostic_file(items: Vec<Value>, rel: &str) -> Vec<Value> {
    let rel_norm = rel.replace('\\', "/");
    let rel_clean = rel_norm.strip_prefix("./").unwrap_or(&rel_norm);
    let kept: Vec<Value> = items
        .iter()
        .filter(|item| {
            let file = item
                .get("file")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .replace('\\', "/");
            let file_clean = file.strip_prefix("./").unwrap_or(&file);
            file_clean == rel_clean
                || file_clean.ends_with(&format!("/{rel_clean}"))
                || rel_clean.ends_with(&format!("/{file_clean}"))
        })
        .cloned()
        .collect();
    if kept.is_empty() {
        items
    } else {
        kept
    }
}

struct TempDirGuard(Option<PathBuf>);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn run_one_check(workspace: &Path, language: &str, rel: &str, args: &[String]) -> Value {
    let mut run_args = args.to_vec();
    let mut _guard = TempDirGuard(None);
    if matches!(
        run_args.first().map(String::as_str),
        Some("cargo" | "javac" | "kotlinc")
    ) {
        let dir =
            env::temp_dir().join(format!("aria-check-{}-{}", std::process::id(), run_args[0]));
        if fs::create_dir_all(&dir).is_ok() {
            let dir_str = dir.to_string_lossy().to_string();
            if run_args[0] == "cargo" {
                run_args.push("--target-dir".into());
                run_args.push(dir_str);
            } else {
                let first = run_args[0].clone();
                let rest = run_args[1..].to_vec();
                run_args = vec![first, "-d".into(), dir_str];
                run_args.extend(rest);
            }
            _guard = TempDirGuard(Some(dir));
        }
    }

    let (code, text) = match Command::new(&run_args[0])
        .args(&run_args[1..])
        .current_dir(workspace)
        .output()
    {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
            if !out.stderr.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            let code = if out.status.success() {
                0
            } else {
                out.status.code().unwrap_or(-1)
            };
            (code, combined.trim().to_string())
        }
        Err(e) => (-1, e.to_string()),
    };

    let mut items = diagnostic_items(&run_args[0], &text, rel);
    if code != 0 && items.is_empty() && !text.is_empty() {
        items.push(json!({
            "file": rel,
            "line": 1,
            "message": cap_text(&text, 500),
        }));
    }
    if !rel.is_empty() && !rel.ends_with('/') {
        items = filter_diagnostic_file(items, rel);
    }

    json!({
        "language": language,
        "command": run_args.join(" "),
        "ran": true,
        "exit_code": code,
        "diagnostics": cap_text(&text, 8000),
        "items": items,
    })
}

pub fn run_language_checks(workspace: &Path, language: &str, rel: &str) -> Vec<Value> {
    let commands = checker_commands(language, rel);
    commands
        .iter()
        .map(|args| run_one_check(workspace, language, rel, args))
        .collect()
}

pub fn format_diagnostics(req: &Value) -> String {
    let err = req.get("error").and_then(|v| v.as_str()).unwrap_or("");
    if !err.is_empty() {
        return err.to_string();
    }
    let items = req
        .get("items")
        .and_then(|v| v.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if items.is_empty() {
        if req.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            return "No diagnostics.".to_string();
        }
        let checks = req
            .get("checks")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut lines = Vec::new();
        for check in checks {
            let line = check
                .get("error")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    check
                        .get("diagnostics")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("");
            if !line.is_empty() {
                lines.push(line);
            }
        }
        let text = lines.join("\n");
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return "No diagnostics.".to_string();
        }
        return trimmed.to_string();
    }
    items
        .iter()
        .map(|item| {
            let file = item.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let line = item.get("line").and_then(|v| v.as_i64()).unwrap_or(0);
            let message = item.get("message").and_then(|v| v.as_str()).unwrap_or("");
            format!("{file}:{line}: {message}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn handle_diagnostics_cli(workspace: &Path, raw: &str) -> Result<String, String> {
    let req: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid diagnostics JSON: {e}"))?;
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("run");
    if op == "parse" {
        let cmd = req.get("command").and_then(|v| v.as_str()).unwrap_or("");
        let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let fallback = req.get("fallback").and_then(|v| v.as_str()).unwrap_or("");
        let items = diagnostic_items(cmd, text, fallback);
        return serde_json::to_string(&items).map_err(|e| e.to_string());
    }
    if op == "format" {
        return serde_json::to_string(&json!({ "text": format_diagnostics(&req) }))
            .map_err(|e| e.to_string());
    }
    let language = req.get("language").and_then(|v| v.as_str()).unwrap_or("");
    let rel = req.get("rel").and_then(|v| v.as_str()).unwrap_or("");
    let checks = run_language_checks(workspace, language, rel);
    serde_json::to_string(&checks).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_diagnostic_items_ruff_and_tsc() {
        let items = diagnostic_items("ruff", "Widget.java:4:1: broken", "Widget.java");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["file"], "Widget.java");
        assert_eq!(items[0]["line"], 4);

        let tsc = diagnostic_items(
            "tsc",
            "src/app.ts(12,5): error TS1005: ';' expected.",
            "src/app.ts",
        );
        assert_eq!(tsc.len(), 1);
        assert_eq!(tsc[0]["line"], 12);
    }

    #[test]
    fn test_format_diagnostics() {
        assert_eq!(format_diagnostics(&json!({"error": "boom"})), "boom");
        assert_eq!(
            format_diagnostics(&json!({"ok": true, "items": []})),
            "No diagnostics."
        );
        assert_eq!(
            format_diagnostics(&json!({
                "items": [{"file": "a.go", "line": 7, "message": "unused"}]
            })),
            "a.go:7: unused"
        );
        assert_eq!(
            format_diagnostics(&json!({
                "ok": false,
                "items": [],
                "checks": [{"diagnostics": "vet failed"}]
            })),
            "vet failed"
        );
    }
}
