//! Verification command planner for `aria-native verify-plan`.

use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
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
}
