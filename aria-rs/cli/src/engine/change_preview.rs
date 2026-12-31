#![allow(dead_code)]

//! Compact change preview and bounded command output formatting.
//!
//! Ported from `go/runtime/change_preview.go`.

use serde_json::Value;
use sha2::{Digest, Sha256};

const PREVIEW_LINE_LIMIT: usize = 6;
const PREVIEW_CHAR_LIMIT: usize = 240;
const COMMAND_OUT_CHAR_LIMIT: usize = 6000;

fn cap_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars).collect();
    format!("{prefix}...")
}

/// Formats a compact SHA-256 + changed-hunk preview for a file mutation.
pub fn change_preview(before: &[u8], after: &[u8]) -> String {
    let before_text = String::from_utf8_lossy(before).replace("\r\n", "\n");
    let after_text = String::from_utf8_lossy(after).replace("\r\n", "\n");
    let before_lines: Vec<&str> = before_text.split('\n').collect();
    let after_lines: Vec<&str> = after_text.split('\n').collect();

    let mut start = 0usize;
    while start < before_lines.len()
        && start < after_lines.len()
        && before_lines[start] == after_lines[start]
    {
        start += 1;
    }
    let mut old_end = before_lines.len();
    let mut new_end = after_lines.len();
    while old_end > start
        && new_end > start
        && before_lines[old_end - 1] == after_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let digest = Sha256::digest(after);
    let mut sha_hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        sha_hex.push_str(&format!("{b:02x}"));
    }

    let mut out = format!(
        "After SHA-256: {sha_hex}\nChange preview (line {}):\n",
        start + 1
    );
    for (prefix, slice) in [
        ("- ", &before_lines[start..old_end]),
        ("+ ", &after_lines[start..new_end]),
    ] {
        let shown = slice.len().min(PREVIEW_LINE_LIMIT);
        for line in &slice[..shown] {
            out.push_str(prefix);
            out.push_str(&cap_text(line, PREVIEW_CHAR_LIMIT));
            out.push('\n');
        }
        if slice.len() > shown {
            out.push_str(&format!("{prefix}... {} more lines\n", slice.len() - shown));
        }
    }
    out
}

/// Formats bounded `stdout` / `stderr` blocks from a command tool result object.
pub fn command_output(data: &Value) -> String {
    let mut out = String::new();
    for key in ["stdout", "stderr"] {
        if let Some(text) = data.get(key).and_then(Value::as_str) {
            if !text.is_empty() {
                out.push_str(key);
                out.push_str(":\n");
                out.push_str(&cap_text(text, COMMAND_OUT_CHAR_LIMIT));
                out.push('\n');
            }
        }
    }
    out
}

/// Summary statistics for a single file diff hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffStats {
    pub added: usize,
    pub removed: usize,
    pub hunk_line: usize,
}

/// Build a unified inline diff with surrounding context lines suitable for TUI/desktop review.
pub fn inline_unified_diff(
    rel_path: &str,
    before: &str,
    after: &str,
    context_lines: usize,
) -> (String, DiffStats) {
    let before_norm = before.replace("\r\n", "\n");
    let after_norm = after.replace("\r\n", "\n");
    let before_lines: Vec<&str> = before_norm.split('\n').collect();
    let after_lines: Vec<&str> = after_norm.split('\n').collect();

    let mut start = 0usize;
    while start < before_lines.len()
        && start < after_lines.len()
        && before_lines[start] == after_lines[start]
    {
        start += 1;
    }
    let mut old_end = before_lines.len();
    let mut new_end = after_lines.len();
    while old_end > start
        && new_end > start
        && before_lines[old_end - 1] == after_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let removed = old_end.saturating_sub(start);
    let added = new_end.saturating_sub(start);
    if removed == 0 && added == 0 {
        return (
            String::new(),
            DiffStats {
                added: 0,
                removed: 0,
                hunk_line: 0,
            },
        );
    }

    let ctx_start = start.saturating_sub(context_lines);
    let old_ctx_end = (old_end + context_lines).min(before_lines.len());
    let new_ctx_end = (new_end + context_lines).min(after_lines.len());
    let old_len = old_ctx_end - ctx_start;
    let new_len = new_ctx_end - ctx_start;

    let mut out = String::new();
    out.push_str(&format!("--- a/{rel_path}\n"));
    out.push_str(&format!("+++ b/{rel_path}\n"));
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_len,
        ctx_start + 1,
        new_len
    ));
    for line in &before_lines[ctx_start..start] {
        out.push_str(" ");
        out.push_str(&cap_text(line, PREVIEW_CHAR_LIMIT));
        out.push('\n');
    }
    for line in &before_lines[start..old_end] {
        out.push_str("-");
        out.push_str(&cap_text(line, PREVIEW_CHAR_LIMIT));
        out.push('\n');
    }
    for line in &after_lines[start..new_end] {
        out.push_str("+");
        out.push_str(&cap_text(line, PREVIEW_CHAR_LIMIT));
        out.push('\n');
    }
    for line in &before_lines[old_end..old_ctx_end] {
        out.push_str(" ");
        out.push_str(&cap_text(line, PREVIEW_CHAR_LIMIT));
        out.push('\n');
    }
    (
        out,
        DiffStats {
            added,
            removed,
            hunk_line: start + 1,
        },
    )
}

/// Count added and removed lines in a unified diff string (excluding `+++`/`---` headers).
pub fn diff_line_counts(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// Apply compact ANSI colors to a unified inline diff for terminal review.
pub fn colorize_inline_diff(diff: &str) -> String {
    let mut out = String::with_capacity(diff.len() + 64);
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            out.push_str("\x1b[1m");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        } else if line.starts_with("@@") {
            out.push_str("\x1b[36m");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        } else if line.starts_with('+') {
            out.push_str("\x1b[32m");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        } else if line.starts_with('-') {
            out.push_str("\x1b[31m");
            out.push_str(line);
            out.push_str("\x1b[0m\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn change_preview_shows_sha_and_bounded_hunk() {
        let before = b"line1\nold2\nline3\n";
        let after = b"line1\nnew2\nline3\n";
        let preview = change_preview(before, after);
        assert!(preview.contains("After SHA-256:"));
        assert!(preview.contains("Change preview (line 2):"));
        assert!(preview.contains("- old2"));
        assert!(preview.contains("+ new2"));
    }

    #[test]
    fn change_preview_caps_excess_lines_and_formats_command_output() {
        let before = b"a\n";
        let after = b"1\n2\n3\n4\n5\n6\n7\n8\n";
        let preview = change_preview(before, after);
        assert!(preview.contains("+ ... 2 more lines"));

        let out = command_output(&json!({"stdout": "ok", "stderr": "warn"}));
        assert_eq!(out, "stdout:\nok\nstderr:\nwarn\n");
    }

    #[test]
    fn inline_unified_diff_includes_context_stats_and_ansi_colors() {
        let before = "a\nb\nold\nc\nd\n";
        let after = "a\nb\nnew1\nnew2\nc\nd\n";
        let (diff, stats) = inline_unified_diff("src/lib.rs", before, after, 1);
        assert_eq!(stats.added, 2);
        assert_eq!(stats.removed, 1);
        assert_eq!(stats.hunk_line, 3);
        assert!(diff.contains("--- a/src/lib.rs"));
        assert!(diff.contains("+++ b/src/lib.rs"));
        assert!(diff.contains("@@ -2,3 +2,4 @@"));
        assert!(diff.contains(" b\n-old\n+new1\n+new2\n c\n"));
        assert_eq!(diff_line_counts(&diff), (2, 1));

        let colored = colorize_inline_diff(&diff);
        assert!(colored.contains("\x1b[32m+new1\x1b[0m"));
        assert!(colored.contains("\x1b[31m-old\x1b[0m"));
        assert!(colored.contains("\x1b[36m@@"));

        let (empty, empty_stats) = inline_unified_diff("src/lib.rs", before, before, 1);
        assert!(empty.is_empty());
        assert_eq!(empty_stats.added, 0);
        assert_eq!(empty_stats.removed, 0);
    }
}
