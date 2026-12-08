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
}
