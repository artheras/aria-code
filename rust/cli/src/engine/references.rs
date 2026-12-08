//! `@path` and `@file:...` prompt reference extraction.
//!
//! Migrated from `go/runtime/references.go`.
#![allow(dead_code)]

use regex::Regex;
use std::sync::OnceLock;

pub const MAX_REFERENCES_PER_TURN: usize = 16;

fn reference_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?:^|\s)@(?:file:)?(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"']+))"#)
            .expect("valid reference regex")
    })
}

/// Extract unique `@path` / `@file:"..."` references from a prompt while ignoring emails.
pub fn reference_paths(prompt: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for caps in reference_regex().captures_iter(prompt) {
        let candidate = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if !candidate.is_empty() && !paths.iter().any(|p| p == candidate) {
            paths.push(candidate.to_owned());
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_quoted_and_unquoted_references_without_emails() {
        let prompt = r#"Check @src/main.rs @file:"docs/design notes.md", @'a b.txt', and email user@example.com plus @src/main.rs"#;
        assert_eq!(
            reference_paths(prompt),
            vec!["src/main.rs", "docs/design notes.md", "a b.txt"]
        );
    }
}
