//! Persistent workspace Research Briefs stored under `.aria/research/<slug>.md`.
//!
//! Keeps evidence, citations, open questions, and decisions anchored on disk so
//! long-running projects survive context compaction and model switches.

#![allow(dead_code)]

use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchBrief {
    pub slug: String,
    pub title: String,
    pub goal: String,
    pub findings: Vec<String>,
    pub sources: Vec<String>,
    pub open_questions: Vec<String>,
    pub decision: String,
}

/// Sanitize a brief slug to safe lowercase ASCII filename characters.
pub fn sanitize_slug(raw: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if (ch == '-' || ch.is_whitespace()) && !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let cleaned = out.trim_matches('-').to_owned();
    if cleaned.is_empty() {
        return Err("Research brief slug must contain alphanumeric characters".into());
    }
    Ok(cleaned)
}

pub fn render_research_brief_markdown(brief: &ResearchBrief) -> String {
    let mut out = format!("# {}\n\n", brief.title.trim());
    out.push_str(&format!("- **Slug**: `{}`\n", brief.slug.trim()));
    if !brief.goal.trim().is_empty() {
        out.push_str(&format!("- **Goal**: {}\n", brief.goal.trim()));
    }
    out.push_str("\n## Key Findings\n");
    if brief.findings.is_empty() {
        out.push_str("- (none recorded)\n");
    } else {
        for item in &brief.findings {
            out.push_str(&format!("- {}\n", item.trim()));
        }
    }
    out.push_str("\n## Sources & Evidence\n");
    if brief.sources.is_empty() {
        out.push_str("- (none recorded)\n");
    } else {
        for src in &brief.sources {
            out.push_str(&format!("- {}\n", src.trim()));
        }
    }
    out.push_str("\n## Open Questions\n");
    if brief.open_questions.is_empty() {
        out.push_str("- (none)\n");
    } else {
        for q in &brief.open_questions {
            out.push_str(&format!("- {}\n", q.trim()));
        }
    }
    out.push_str("\n## Decision\n");
    if brief.decision.trim().is_empty() {
        out.push_str("(pending)\n");
    } else {
        out.push_str(&format!("{}\n", brief.decision.trim()));
    }
    out
}

pub fn save_research_brief(workspace: &Path, brief: &ResearchBrief) -> Result<PathBuf, String> {
    let slug = sanitize_slug(&brief.slug)?;
    let dir = workspace.join(".aria").join("research");
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create research dir: {e}"))?;
    let path = dir.join(format!("{slug}.md"));
    let mut normalized = brief.clone();
    normalized.slug = slug;
    fs::write(&path, render_research_brief_markdown(&normalized))
        .map_err(|e| format!("Failed to write research brief: {e}"))?;
    Ok(path)
}

pub fn load_research_brief(workspace: &Path, slug: &str) -> Result<String, String> {
    let safe = sanitize_slug(slug)?;
    let path = workspace
        .join(".aria")
        .join("research")
        .join(format!("{safe}.md"));
    fs::read_to_string(&path).map_err(|e| format!("Research brief `{safe}` not found: {e}"))
}

pub fn list_research_briefs(workspace: &Path) -> Vec<String> {
    let dir = workspace.join(".aria").join("research");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut slugs: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) == Some("md") {
                path.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
            } else {
                None
            }
        })
        .collect();
    slugs.sort();
    slugs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_slugs_and_rejects_traversal_only_input() {
        assert_eq!(
            sanitize_slug("Auth Token Flow!").unwrap(),
            "auth-token-flow"
        );
        assert!(sanitize_slug("../..").is_err());
        assert!(sanitize_slug("   ").is_err());
    }

    #[test]
    fn saves_lists_and_loads_research_brief() {
        let dir = tempfile::tempdir().unwrap();
        let brief = ResearchBrief {
            slug: "Sandbox Policy".into(),
            title: "Sandbox Policy Review".into(),
            goal: "Confirm read-only git hooks".into(),
            findings: vec!["Seatbelt denies .git/hooks".into()],
            sources: vec!["aria-rs/cli/src/engine/sandbox.rs".into()],
            open_questions: vec!["Windows backend timeline".into()],
            decision: "Ship Seatbelt and bwrap guards first.".into(),
        };
        let saved = save_research_brief(dir.path(), &brief).unwrap();
        assert!(saved.ends_with(".aria/research/sandbox-policy.md"));
        assert_eq!(list_research_briefs(dir.path()), vec!["sandbox-policy"]);
        let text = load_research_brief(dir.path(), "sandbox-policy").unwrap();
        assert!(text.contains("# Sandbox Policy Review"));
        assert!(text.contains("Seatbelt denies .git/hooks"));
        assert!(text.contains("aria-rs/cli/src/engine/sandbox.rs"));
        assert!(text.contains("Ship Seatbelt and bwrap guards first."));
    }
}
