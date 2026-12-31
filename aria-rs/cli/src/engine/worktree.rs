//! Git worktree helpers for isolated agent sessions (extracted from `engine::tools`).

use super::tools::truncate_utf8;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn sanitize_worktree_name(raw: &str) -> Result<String, String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        return Err("Worktree name must contain alphanumeric, '-' or '_' characters".into());
    }
    Ok(cleaned)
}

/// Manage isolated git worktrees under `.aria/worktrees/<name>` (`list`, `create`, `remove`).
pub fn git_worktree(
    workspace: &Path,
    action: &str,
    name: Option<&str>,
    allow_write: bool,
) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    match action.trim().to_ascii_lowercase().as_str() {
        "" | "list" => {
            let output = Command::new("git")
                .args(["worktree", "list", "--porcelain"])
                .current_dir(&base)
                .output()
                .map_err(|e| format!("Failed to list git worktrees: {e}"))?;
            if !output.status.success() {
                return Err(truncate_utf8(&output.stderr, 4096));
            }
            Ok(json!({ "worktrees": truncate_utf8(&output.stdout, 16_384) }))
        }
        "create" => {
            if !allow_write {
                return Err(
                    "Worktree create denied: --allow-write or /write-mode on required".into(),
                );
            }
            let wt_name = sanitize_worktree_name(name.unwrap_or(""))?;
            let rel_wt = std::path::PathBuf::from(".aria")
                .join("worktrees")
                .join(&wt_name);
            let _ = fs::create_dir_all(base.join(".aria").join("worktrees"));
            let branch = format!("aria-wt/{wt_name}");
            let output = Command::new("git")
                .args(["worktree", "add", "-b", &branch])
                .arg(&rel_wt)
                .current_dir(&base)
                .output()
                .map_err(|e| format!("Failed to create git worktree: {e}"))?;
            if !output.status.success() {
                return Err(truncate_utf8(&output.stderr, 4096));
            }
            Ok(json!({
                "created": rel_wt.to_string_lossy(),
                "branch": branch,
            }))
        }
        "remove" => {
            if !allow_write {
                return Err(
                    "Worktree remove denied: --allow-write or /write-mode on required".into(),
                );
            }
            let wt_name = sanitize_worktree_name(name.unwrap_or(""))?;
            let rel_wt = std::path::PathBuf::from(".aria")
                .join("worktrees")
                .join(&wt_name);
            let output = Command::new("git")
                .args(["worktree", "remove", "--force"])
                .arg(&rel_wt)
                .current_dir(&base)
                .output()
                .map_err(|e| format!("Failed to remove git worktree: {e}"))?;
            if !output.status.success() {
                return Err(truncate_utf8(&output.stderr, 4096));
            }
            Ok(json!({ "removed": rel_wt.to_string_lossy() }))
        }
        "diff" => {
            let wt_name = sanitize_worktree_name(name.unwrap_or(""))?;
            let rel_wt = std::path::PathBuf::from(".aria")
                .join("worktrees")
                .join(&wt_name);
            let abs_wt = base.join(&rel_wt);
            if !abs_wt.exists() {
                return Err(format!("Worktree `{wt_name}` does not exist"));
            }
            let branch_out = Command::new("git")
                .args(["rev-parse", "--abbrev-ref", "HEAD"])
                .current_dir(&abs_wt)
                .output()
                .map_err(|e| format!("Failed to inspect worktree branch: {e}"))?;
            let branch = String::from_utf8_lossy(&branch_out.stdout)
                .trim()
                .to_owned();
            let diff_out = Command::new("git")
                .args(["diff", "HEAD"])
                .current_dir(&abs_wt)
                .output()
                .map_err(|e| format!("Failed to diff git worktree: {e}"))?;
            let diff_text = truncate_utf8(&diff_out.stdout, 16_384);
            let (added, removed) = super::change_preview::diff_line_counts(&diff_text);
            let status_out = Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&abs_wt)
                .output()
                .map_err(|e| format!("Failed to check worktree status: {e}"))?;
            let status_text = truncate_utf8(&status_out.stdout, 4096);
            Ok(json!({
                "name": wt_name,
                "branch": branch,
                "dirty": !status_text.trim().is_empty(),
                "status": status_text,
                "added": added,
                "removed": removed,
                "diff": diff_text,
            }))
        }
        "merge" => {
            if !allow_write {
                return Err(
                    "Worktree merge denied: --allow-write or /write-mode on required".into(),
                );
            }
            let wt_name = sanitize_worktree_name(name.unwrap_or(""))?;
            let rel_wt = std::path::PathBuf::from(".aria")
                .join("worktrees")
                .join(&wt_name);
            let abs_wt = base.join(&rel_wt);
            if !abs_wt.exists() {
                return Err(format!("Worktree `{wt_name}` does not exist"));
            }
            let status_out = Command::new("git")
                .args(["status", "--porcelain"])
                .current_dir(&abs_wt)
                .output()
                .map_err(|e| format!("Failed to check worktree status: {e}"))?;
            if !String::from_utf8_lossy(&status_out.stdout)
                .trim()
                .is_empty()
            {
                return Err(format!(
                    "Refusing to merge dirty worktree `{wt_name}`: commit or discard uncommitted edits first"
                ));
            }
            let branch = format!("aria-wt/{wt_name}");
            let output = Command::new("git")
                .args(["merge", "--no-edit", &branch])
                .current_dir(&base)
                .output()
                .map_err(|e| format!("Failed to merge worktree branch: {e}"))?;
            if !output.status.success() {
                return Err(truncate_utf8(&output.stderr, 4096));
            }
            Ok(json!({
                "merged": branch,
                "output": truncate_utf8(&output.stdout, 4096),
            }))
        }
        "discard" => {
            if !allow_write {
                return Err(
                    "Worktree discard denied: --allow-write or /write-mode on required".into(),
                );
            }
            let wt_name = sanitize_worktree_name(name.unwrap_or(""))?;
            let rel_wt = std::path::PathBuf::from(".aria")
                .join("worktrees")
                .join(&wt_name);
            let branch = format!("aria-wt/{wt_name}");
            let rm_out = Command::new("git")
                .args(["worktree", "remove", "--force"])
                .arg(&rel_wt)
                .current_dir(&base)
                .output()
                .map_err(|e| format!("Failed to remove git worktree: {e}"))?;
            if !rm_out.status.success() {
                return Err(truncate_utf8(&rm_out.stderr, 4096));
            }
            let del_branch = Command::new("git")
                .args(["branch", "-D", &branch])
                .current_dir(&base)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            Ok(json!({
                "discarded": rel_wt.to_string_lossy(),
                "branch": branch,
                "branch_deleted": del_branch,
            }))
        }
        other => Err(format!(
            "Unknown worktree action `{other}` (expected list, create, diff, merge, discard, remove)"
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWorktree {
    pub name: String,
    pub path: PathBuf,
    pub branch: String,
    pub reused: bool,
}

/// Create or reuse a managed worktree under `<workspace>/.aria/worktrees/<name>` (P2-2).
pub fn ensure_managed_worktree(
    workspace: &Path,
    name: Option<&str>,
) -> Result<ManagedWorktree, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let raw_name = match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => n.to_owned(),
        None => {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("wt-{ts}")
        }
    };
    let wt_name = sanitize_worktree_name(&raw_name)?;
    let rel_wt = PathBuf::from(".aria").join("worktrees").join(&wt_name);
    let abs_wt = base.join(&rel_wt);
    let branch = format!("aria-wt/{wt_name}");

    if abs_wt.exists() {
        // Verify it is a valid git worktree and return its active branch.
        let check = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&abs_wt)
            .output()
            .map_err(|e| format!("Failed to inspect existing worktree: {e}"))?;
        if !check.status.success() {
            return Err(format!(
                "Path {} exists but is not a valid git worktree",
                abs_wt.display()
            ));
        }
        let active_branch = String::from_utf8_lossy(&check.stdout).trim().to_owned();
        return Ok(ManagedWorktree {
            name: wt_name,
            path: abs_wt,
            branch: if active_branch.is_empty() {
                branch
            } else {
                active_branch
            },
            reused: true,
        });
    }

    let _ = fs::create_dir_all(base.join(".aria").join("worktrees"));
    // Check if branch already exists; if so, attach without -b.
    let branch_exists = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(&base)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    let output = if branch_exists {
        Command::new("git")
            .args(["worktree", "add"])
            .arg(&rel_wt)
            .arg(&branch)
            .current_dir(&base)
            .output()
            .map_err(|e| format!("Failed to attach git worktree: {e}"))?
    } else {
        Command::new("git")
            .args(["worktree", "add", "-b", &branch])
            .arg(&rel_wt)
            .current_dir(&base)
            .output()
            .map_err(|e| format!("Failed to create git worktree: {e}"))?
    };
    if !output.status.success() {
        return Err(truncate_utf8(&output.stderr, 4096));
    }
    Ok(ManagedWorktree {
        name: wt_name,
        path: abs_wt,
        branch,
        reused: false,
    })
}

/// Remove a managed worktree, refusing cleanup when uncommitted changes exist unless `force` is true (P2-2).
#[allow(dead_code)]
pub fn remove_managed_worktree(
    workspace: &Path,
    name: &str,
    force: bool,
) -> Result<String, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let wt_name = sanitize_worktree_name(name)?;
    let rel_wt = PathBuf::from(".aria").join("worktrees").join(&wt_name);
    let abs_wt = base.join(&rel_wt);
    if !abs_wt.exists() {
        return Err(format!("Worktree `{wt_name}` does not exist"));
    }
    if !force {
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&abs_wt)
            .output()
            .map_err(|e| format!("Failed to check worktree status: {e}"))?;
        let dirty = String::from_utf8_lossy(&status.stdout);
        if !dirty.trim().is_empty() {
            return Err(format!(
                "Refusing to remove dirty worktree `{wt_name}`: commit, stash, or discard changes first"
            ));
        }
    }
    let mut cmd = Command::new("git");
    cmd.args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    let output = cmd
        .arg(&rel_wt)
        .current_dir(&base)
        .output()
        .map_err(|e| format!("Failed to remove git worktree: {e}"))?;
    if !output.status.success() {
        return Err(truncate_utf8(&output.stderr, 4096));
    }
    Ok(rel_wt.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_diff_and_discard_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        Command::new("git")
            .args(["init"])
            .current_dir(ws)
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "aria@example.com"])
            .current_dir(ws)
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Aria"])
            .current_dir(ws)
            .output()
            .unwrap();
        fs::write(ws.join("hello.txt"), "one\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(ws)
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(ws)
            .output()
            .unwrap();

        let created = git_worktree(ws, "create", Some("feat1"), true).unwrap();
        assert_eq!(created["branch"], "aria-wt/feat1");

        let wt_path = ws.join(".aria").join("worktrees").join("feat1");
        fs::write(wt_path.join("hello.txt"), "one\ntwo\n").unwrap();

        let diff = git_worktree(ws, "diff", Some("feat1"), false).unwrap();
        assert_eq!(diff["dirty"], true);
        assert_eq!(diff["added"], 1);
        assert_eq!(diff["removed"], 0);
        assert!(diff["diff"].as_str().unwrap().contains("+two"));

        let merge_err = git_worktree(ws, "merge", Some("feat1"), true).unwrap_err();
        assert!(merge_err.contains("dirty worktree"));

        let discarded = git_worktree(ws, "discard", Some("feat1"), true).unwrap();
        assert_eq!(discarded["branch_deleted"], true);
        assert!(!wt_path.exists());
    }
}
