//! Symbol-level change detection for delivery reports (`aria-native index delivery-symbols`).

use crate::project::graph_language_of;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Deserialize)]
pub struct DeliverySymbolsRequest {
    pub path: String,
    pub after: String,
    pub diffs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryChange {
    pub kind: String,
    pub name: String,
    pub symbol_kind: String,
}

#[derive(Debug, Clone)]
struct DeliveryDef {
    qualified: String,
    kind: String,
    parent: String,
    line: usize,
}

#[derive(Debug, Clone)]
struct SymbolBody {
    kind: String,
    text: String,
}

struct ApplyHunk {
    new_start: usize,
    old: Vec<String>,
    new: Vec<String>,
}

fn hunk_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@").unwrap())
}

fn py_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^([ \t]*)(?:async[ \t]+)?(def|class)[ \t]+([A-Za-z_]\w*)").unwrap()
    })
}

fn js_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*(?:export[ \t]+)?(?:default[ \t]+)?(?:async[ \t]+)?(function\*?|class|interface|type|enum|const|let)[ \t]+([A-Za-z_$][\w$]*)").unwrap()
    })
}

fn go_func_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^func[ \t]+(?:\([ \t]*\w*[ \t]*\*?([A-Za-z_]\w*)[^)]*\)[ \t]*)?([A-Za-z_]\w*)",
        )
        .unwrap()
    })
}

fn go_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^type[ \t]+([A-Za-z_]\w*)").unwrap())
}

fn rust_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:async[ \t]+)?(fn|struct|enum|trait|mod|type)[ \t]+([A-Za-z_]\w*)").unwrap()
    })
}

fn split_keep(source: &str) -> Vec<String> {
    if source.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let bytes = source.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                lines.push(source[start..i + 2].to_string());
                i += 2;
            } else {
                lines.push(source[start..i + 1].to_string());
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(source[start..i + 1].to_string());
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(source[start..].to_string());
    }
    lines
}

fn trim_newline(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn reverse_apply(after: &str, diff: &str) -> Option<String> {
    let mut lines = split_keep(after);
    let mut hunks: Vec<ApplyHunk> = Vec::new();
    for raw in split_keep(diff) {
        let header = trim_newline(&raw);
        if let Some(caps) = hunk_re().captures(header) {
            let start = caps
                .get(3)
                .and_then(|m| m.as_str().parse::<usize>().ok())
                .unwrap_or(0);
            hunks.push(ApplyHunk {
                new_start: start,
                old: Vec::new(),
                new: Vec::new(),
            });
            continue;
        }
        let Some(cur) = hunks.last_mut() else {
            continue;
        };
        if raw.starts_with("---") || raw.starts_with("+++") || raw.starts_with('\\') {
            continue;
        }
        let mut chars = raw.chars();
        let (tag, body) = match chars.next() {
            Some(ch) => (Some(ch), &raw[ch.len_utf8()..]),
            None => (None, raw.as_str()),
        };
        match tag {
            Some(' ') => {
                cur.old.push(body.to_string());
                cur.new.push(body.to_string());
            }
            Some('-') => {
                cur.old.push(body.to_string());
            }
            Some('+') => {
                cur.new.push(body.to_string());
            }
            _ => {
                if raw.trim().is_empty() {
                    cur.old.push(raw.clone());
                    cur.new.push(raw);
                }
            }
        }
    }
    if hunks.is_empty() {
        return None;
    }
    for hunk in hunks.into_iter().rev() {
        let mut start = hunk.new_start;
        if !hunk.new.is_empty() && start > 0 {
            start -= 1;
        }
        let end = start + hunk.new.len();
        if end > lines.len() {
            return None;
        }
        for (idx, new_line) in hunk.new.iter().enumerate() {
            if trim_newline(&lines[start + idx]) != trim_newline(new_line) {
                return None;
            }
        }
        lines.splice(start..end, hunk.old);
    }
    Some(lines.concat())
}

fn delivery_defs(source: &str, language: &str) -> Vec<DeliveryDef> {
    let mut out = Vec::new();
    match language {
        "python" => {
            let mut classes: Vec<(usize, String)> = Vec::new();
            for caps in py_def_re().captures_iter(source) {
                let Some(full_m) = caps.get(0) else { continue };
                let Some(indent_m) = caps.get(1) else {
                    continue;
                };
                let Some(kind_m) = caps.get(2) else { continue };
                let Some(name_m) = caps.get(3) else { continue };
                let indent = indent_m.as_str().replace('\t', "    ").len();
                while classes.last().is_some_and(|(ci, _)| *ci >= indent) {
                    classes.pop();
                }
                let parent = classes.last().map(|(_, p)| p.clone()).unwrap_or_default();
                let raw_kind = kind_m.as_str();
                let kind = if full_m.as_str().contains("async") {
                    "async def".to_string()
                } else {
                    raw_kind.to_string()
                };
                let name = name_m.as_str();
                let qualified = if parent.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent}.{name}")
                };
                let line = 1 + source[..full_m.start()]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                out.push(DeliveryDef {
                    qualified: qualified.clone(),
                    kind,
                    parent,
                    line,
                });
                if raw_kind == "class" {
                    classes.push((indent, qualified));
                }
            }
        }
        "javascript" => {
            for caps in js_def_re().captures_iter(source) {
                let Some(full_m) = caps.get(0) else { continue };
                let Some(kind_m) = caps.get(1) else { continue };
                let Some(name_m) = caps.get(2) else { continue };
                let line = 1 + source[..full_m.start()]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                out.push(DeliveryDef {
                    qualified: name_m.as_str().to_string(),
                    kind: kind_m.as_str().trim_end_matches('*').to_string(),
                    parent: String::new(),
                    line,
                });
            }
        }
        "go" => {
            for caps in go_func_re().captures_iter(source) {
                let Some(full_m) = caps.get(0) else { continue };
                let Some(name_m) = caps.get(2) else { continue };
                let parent = caps
                    .get(1)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default();
                let qualified = if parent.is_empty() {
                    name_m.as_str().to_string()
                } else {
                    format!("{parent}.{}", name_m.as_str())
                };
                let line = 1 + source[..full_m.start()]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                out.push(DeliveryDef {
                    qualified,
                    kind: "func".to_string(),
                    parent,
                    line,
                });
            }
            for caps in go_type_re().captures_iter(source) {
                let Some(full_m) = caps.get(0) else { continue };
                let Some(name_m) = caps.get(1) else { continue };
                let line = 1 + source[..full_m.start()]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                out.push(DeliveryDef {
                    qualified: name_m.as_str().to_string(),
                    kind: "type".to_string(),
                    parent: String::new(),
                    line,
                });
            }
        }
        "rust" => {
            for caps in rust_def_re().captures_iter(source) {
                let Some(full_m) = caps.get(0) else { continue };
                let Some(kind_m) = caps.get(1) else { continue };
                let Some(name_m) = caps.get(2) else { continue };
                let line = 1 + source[..full_m.start()]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                out.push(DeliveryDef {
                    qualified: name_m.as_str().to_string(),
                    kind: kind_m.as_str().to_string(),
                    parent: String::new(),
                    line,
                });
            }
        }
        _ => {}
    }
    out
}

fn inside_child(number: usize, parent: &str, defs: &[DeliveryDef]) -> bool {
    for child in defs {
        if child.parent != parent {
            continue;
        }
        let mut next = defs.len() + 1_000_000;
        for later in defs {
            if later.line > child.line && later.line < next {
                next = later.line;
            }
        }
        if child.line <= number && number < next {
            return true;
        }
    }
    false
}

fn symbol_bodies(source: &str, language: &str) -> HashMap<String, SymbolBody> {
    let mut defs = delivery_defs(source, language);
    defs.sort_by_key(|d| d.line);
    let lines: Vec<&str> = if source.is_empty() {
        Vec::new()
    } else {
        let normalized = source.replace("\r\n", "\n");
        let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
        // Collect owned below via split
        let _ = trimmed;
        Vec::new()
    };
    let _ = lines;
    let normalized = source.replace("\r\n", "\n");
    let line_vec: Vec<&str> = if source.is_empty() {
        Vec::new()
    } else {
        let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
        trimmed.split('\n').collect()
    };

    let mut out = HashMap::new();
    for (index, symbol) in defs.iter().enumerate() {
        let mut end = line_vec.len();
        for later in &defs[index + 1..] {
            if later.parent != symbol.qualified
                && !later.parent.starts_with(&format!("{}.", symbol.qualified))
            {
                end = later.line.saturating_sub(1);
                break;
            }
        }
        if end > line_vec.len() {
            end = line_vec.len();
        }
        let start = symbol.line.saturating_sub(1);
        let mut own: Vec<&str> = Vec::new();
        if start < end {
            for (offset, line) in line_vec[start..end].iter().enumerate() {
                if !inside_child(symbol.line + offset, &symbol.qualified, &defs) {
                    own.push(line);
                }
            }
        }
        while let Some(&last) = own.last() {
            let trimmed = last.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("//") {
                break;
            }
            own.pop();
        }
        out.insert(
            symbol.qualified.clone(),
            SymbolBody {
                kind: symbol.kind.clone(),
                text: own.join("\n"),
            },
        );
    }
    out
}

fn parent_symbol(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((p, _)) => p,
        None => "",
    }
}

fn change_rank(kind: &str) -> u8 {
    match kind {
        "added" => 0,
        "modified" => 1,
        _ => 2,
    }
}

pub fn compare_symbol_bodies(before: &str, after: &str, language: &str) -> Vec<DeliveryChange> {
    let old = symbol_bodies(before, language);
    let new_bodies = symbol_bodies(after, language);
    let mut changes = Vec::new();

    for (name, body) in &new_bodies {
        match old.get(name) {
            None => {
                let parent = parent_symbol(name);
                if !parent.is_empty()
                    && new_bodies.get(parent).is_some_and(|b| !b.kind.is_empty())
                    && !old.get(parent).is_some_and(|b| !b.kind.is_empty())
                {
                    continue;
                }
                changes.push(DeliveryChange {
                    kind: "added".to_string(),
                    name: name.clone(),
                    symbol_kind: body.kind.clone(),
                });
            }
            Some(prev) => {
                if prev.text != body.text {
                    changes.push(DeliveryChange {
                        kind: "modified".to_string(),
                        name: name.clone(),
                        symbol_kind: body.kind.clone(),
                    });
                }
            }
        }
    }

    for (name, body) in &old {
        if new_bodies.contains_key(name) {
            continue;
        }
        let parent = parent_symbol(name);
        if !parent.is_empty()
            && old.get(parent).is_some_and(|b| !b.kind.is_empty())
            && !new_bodies.get(parent).is_some_and(|b| !b.kind.is_empty())
        {
            continue;
        }
        changes.push(DeliveryChange {
            kind: "removed".to_string(),
            name: name.clone(),
            symbol_kind: body.kind.clone(),
        });
    }

    changes.sort_by(|a, b| {
        change_rank(&a.kind)
            .cmp(&change_rank(&b.kind))
            .then_with(|| a.name.cmp(&b.name))
    });
    changes
}

pub fn symbol_changes(req: &DeliverySymbolsRequest) -> Vec<DeliveryChange> {
    let language = graph_language_of(&req.path);
    if req.diffs.is_empty() || language.is_empty() {
        return Vec::new();
    }
    let mut before = req.after.clone();
    for diff in req.diffs.iter().rev() {
        if diff.contains("--- /dev/null") {
            before.clear();
            break;
        }
        let Some(prev) = reverse_apply(&before, diff) else {
            return Vec::new();
        };
        before = prev;
    }
    compare_symbol_bodies(&before, &req.after, language)
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeliveryDiffRequest {
    pub op: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
    #[serde(default)]
    pub existed: bool,
    #[serde(default)]
    pub diff: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeliveryDiffResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<bool>,
}

pub fn line_diff(path: &str, before: &str, after: &str, existed: bool) -> String {
    let split_lines = |s: &str| -> Vec<String> {
        let norm = s.replace("\r\n", "\n");
        if norm.is_empty() {
            return Vec::new();
        }
        let trimmed = norm.strip_suffix('\n').unwrap_or(&norm);
        trimmed.split('\n').map(str::to_string).collect()
    };
    let a = split_lines(before);
    let b = split_lines(after);

    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end_a = a.len();
    let mut end_b = b.len();
    while end_a > start && end_b > start && a[end_a - 1] == b[end_b - 1] {
        end_a -= 1;
        end_b -= 1;
    }
    if start == end_a && start == end_b {
        return String::new();
    }

    let mid_a = &a[start..end_a];
    let mid_b = &b[start..end_b];
    let mut ops = Vec::new();
    if mid_a.len().saturating_mul(mid_b.len()) <= 4_000_000 {
        let m = mid_a.len();
        let n = mid_b.len();
        let mut lcs = vec![vec![0_i32; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                if mid_a[i] == mid_b[j] {
                    lcs[i][j] = lcs[i + 1][j + 1] + 1;
                } else {
                    lcs[i][j] = lcs[i + 1][j].max(lcs[i][j + 1]);
                }
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m || j < n {
            if i < m && j < n && mid_a[i] == mid_b[j] {
                ops.push(format!(" {}", mid_a[i]));
                i += 1;
                j += 1;
            } else if j < n && (i == m || lcs[i][j + 1] >= lcs[i + 1][j]) {
                ops.push(format!("+{}", mid_b[j]));
                j += 1;
            } else {
                ops.push(format!("-{}", mid_a[i]));
                i += 1;
            }
        }
    } else {
        for line in mid_a {
            ops.push(format!("-{line}"));
        }
        for line in mid_b {
            ops.push(format!("+{line}"));
        }
    }

    let lead = start.saturating_sub(3);
    let tail = (a.len() - end_a).min(3);
    let mut body = Vec::new();
    for line in &a[lead..start] {
        body.push(format!(" {line}"));
    }
    body.extend(ops);
    for line in &a[end_a..end_a + tail] {
        body.push(format!(" {line}"));
    }

    let mut old_count = 0usize;
    let mut new_count = 0usize;
    for line in &body {
        if !line.starts_with('+') {
            old_count += 1;
        }
        if !line.starts_with('-') {
            new_count += 1;
        }
    }

    let slash_path = path.replace('\\', "/");
    let from = if existed {
        format!("a/{slash_path}")
    } else {
        "/dev/null".to_string()
    };
    let old_start = lead + old_count.min(1);
    let new_start = lead + new_count.min(1);
    format!(
        "--- {from}\n+++ b/{slash_path}\n@@ -{old_start},{old_count} +{new_start},{new_count} @@\n{}\n",
        body.join("\n")
    )
}

pub fn diff_stats(diff: &str) -> (usize, usize, bool) {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut created = false;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            if line.starts_with("--- /dev/null") {
                created = true;
            }
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed, created)
}

pub fn handle_delivery_diff(req: &DeliveryDiffRequest) -> DeliveryDiffResponse {
    if req.op == "stats" {
        let (added, removed, created) = diff_stats(&req.diff);
        return DeliveryDiffResponse {
            diff: None,
            added: Some(added),
            removed: Some(removed),
            created: Some(created),
        };
    }
    let diff = line_diff(&req.path, &req.before, &req.after, req.existed);
    DeliveryDiffResponse {
        diff: Some(diff),
        added: None,
        removed: None,
        created: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_delivery_symbol_changes_python() {
        let req = DeliverySymbolsRequest {
            path: "app/calc.py".to_string(),
            after: "def add(a, b):\n    return a + b + 1\n\ndef mul(a, b):\n    return a * b\n"
                .to_string(),
            diffs: vec![
                "--- a/app/calc.py\n+++ b/app/calc.py\n@@ -1,2 +1,5 @@\n def add(a, b):\n-    return a + b\n+    return a + b + 1\n+\n+def mul(a, b):\n+    return a * b\n"
                    .to_string(),
            ],
        };
        let changes = symbol_changes(&req);
        assert_eq!(
            changes,
            vec![
                DeliveryChange {
                    kind: "added".to_string(),
                    name: "mul".to_string(),
                    symbol_kind: "def".to_string(),
                },
                DeliveryChange {
                    kind: "modified".to_string(),
                    name: "add".to_string(),
                    symbol_kind: "def".to_string(),
                },
            ]
        );
    }

    #[test]
    fn test_line_diff_and_stats() {
        let diff = line_diff("a/b.txt", "one\ntwo\n", "one\nthree\n", true);
        assert!(diff.contains("--- a/a/b.txt\n+++ b/a/b.txt\n"));
        let (added, removed, created) = diff_stats(&diff);
        assert_eq!((added, removed, created), (1, 1, false));
    }
}
