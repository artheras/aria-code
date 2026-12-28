//! Native Rust workspace tools with strict path confinement and write gating.

use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{OnceLock, RwLock},
};

type ExtraDirs = (Vec<PathBuf>, Vec<PathBuf>);
static EXTRA_DIRS: OnceLock<RwLock<ExtraDirs>> = OnceLock::new();

fn extra_dirs_store() -> &'static RwLock<ExtraDirs> {
    EXTRA_DIRS.get_or_init(|| RwLock::new((Vec::new(), Vec::new())))
}

/// Configure additional read-write (`--add-dir`) and read-only (`--read-dir`) roots.
pub fn set_extra_dirs(rw_dirs: Vec<PathBuf>, ro_dirs: Vec<PathBuf>) {
    let canon_list = |dirs: Vec<PathBuf>| -> Vec<PathBuf> {
        dirs.into_iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect()
    };
    if let Ok(mut guard) = extra_dirs_store().write() {
        *guard = (canon_list(rw_dirs), canon_list(ro_dirs));
    }
}

fn is_within_allowed_roots(resolved: &Path, base: &Path, allow_read_only_extras: bool) -> bool {
    if resolved.starts_with(base) {
        return true;
    }
    if let Ok(guard) = extra_dirs_store().read() {
        if guard.0.iter().any(|root| resolved.starts_with(root)) {
            return true;
        }
        if allow_read_only_extras && guard.1.iter().any(|root| resolved.starts_with(root)) {
            return true;
        }
    }
    false
}

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".aria",
    ".claude",
    ".worktrees",
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
    ".venv-adk",
    "dist",
    "build",
];

/// Confine a relative or workspace-scoped path strictly within `workspace` (plus `--add-dir`).
pub fn resolve_workspace_path(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    resolve_path_internal(workspace, raw, false)
}

/// Confine a read-only path within `workspace`, `--add-dir`, or `--read-dir`.
pub fn resolve_read_path(workspace: &Path, raw: &str) -> Result<PathBuf, String> {
    resolve_path_internal(workspace, raw, true)
}

fn resolve_path_internal(
    workspace: &Path,
    raw: &str,
    allow_read_only_extras: bool,
) -> Result<PathBuf, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(base);
    }
    let req = Path::new(trimmed);
    let candidate = if req.is_absolute() {
        req.to_path_buf()
    } else {
        let mut clean = base.clone();
        for comp in req.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => clean.push(seg),
                Component::ParentDir => {
                    if !clean.pop() || !clean.starts_with(&base) {
                        return Err(outside_workspace_err(trimmed, &base));
                    }
                }
                Component::RootDir | Component::Prefix(_) => {
                    return Err("Invalid path component".into());
                }
            }
        }
        clean
    };

    if let Ok(resolved) = candidate.canonicalize() {
        if !is_within_allowed_roots(&resolved, &base, allow_read_only_extras) {
            return Err(outside_workspace_err(trimmed, &base));
        }
        if let Some(cred_rel) = super::permissions::is_protected_credential_path(&resolved) {
            let policy = super::permissions::PermissionPolicy::load(workspace);
            let tool_hint = if allow_read_only_extras {
                Some("read_file")
            } else {
                Some("write_file")
            };
            if !policy.is_credential_path_allowlisted(tool_hint, &resolved) {
                return Err(super::permissions::credential_denial_message(cred_rel));
            }
        }
        return Ok(resolved);
    }

    // New file path: verify nearest existing ancestor is inside allowed roots.
    let mut probe = candidate.as_path();
    while let Some(parent) = probe.parent() {
        if parent.exists() {
            let resolved_parent = parent
                .canonicalize()
                .map_err(|e| format!("Invalid parent path: {e}"))?;
            if !is_within_allowed_roots(&resolved_parent, &base, allow_read_only_extras) {
                return Err(outside_workspace_err(trimmed, &base));
            }
            if let Some(cred_rel) = super::permissions::is_protected_credential_path(&candidate)
                .or_else(|| super::permissions::is_protected_credential_path(&resolved_parent))
            {
                let policy = super::permissions::PermissionPolicy::load(workspace);
                let tool_hint = if allow_read_only_extras {
                    Some("read_file")
                } else {
                    Some("write_file")
                };
                if !policy.is_credential_path_allowlisted(tool_hint, &candidate) {
                    return Err(super::permissions::credential_denial_message(cred_rel));
                }
            }
            return Ok(candidate);
        }
        probe = parent;
    }
    Err("Path has no valid ancestor inside workspace".into())
}

fn outside_workspace_err(raw: &str, base: &Path) -> String {
    format!(
        "Path escapes workspace (`{raw}` is outside `{}`). Start Aria in that folder with `aria -C <dir>` or grant access with `--add-dir <dir>`.",
        base.display()
    )
}

pub fn list_files(workspace: &Path, rel: &str, max_entries: usize) -> Result<Vec<String>, String> {
    walk_files(workspace, rel, max_entries.clamp(1, 500))
}

/// Walk workspace files for search and glob. The listing tool stays capped at 500
/// so a model turn is not flooded; search must see past that cap.
fn walk_files(workspace: &Path, rel: &str, max_entries: usize) -> Result<Vec<String>, String> {
    let normalized = match rel.trim() {
        "" | "/" | "~" | "./" => ".",
        "current" if !workspace.join("current").exists() => ".",
        other => other,
    };
    let target = resolve_read_path(workspace, normalized)?;
    let base = workspace.canonicalize().map_err(|e| e.to_string())?;
    if target.is_file() {
        let rel_path = target
            .strip_prefix(&base)
            .unwrap_or(&target)
            .to_string_lossy()
            .into_owned();
        return Ok(vec![rel_path]);
    }
    if !target.is_dir() {
        return Err("Target path does not exist".into());
    }
    let policy = super::permissions::PermissionPolicy::load(workspace);
    let mut out = Vec::new();
    collect_files(
        &base,
        &target,
        max_entries.clamp(1, 8_000),
        &policy,
        &mut out,
    );
    Ok(out)
}

fn collect_files(
    base: &Path,
    dir: &Path,
    limit: usize,
    policy: &super::permissions::PermissionPolicy,
    out: &mut Vec<String>,
) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<_> = entries.filter_map(Result::ok).collect();
    sorted.sort_by_key(|e| e.file_name());
    let mut subdirs = Vec::new();
    for entry in sorted {
        if out.len() >= limit {
            break;
        }
        let path = entry.path();
        if super::permissions::is_protected_credential_path(&path).is_some()
            && !policy.is_credential_path_allowlisted(Some("list_files"), &path)
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                subdirs.push(path);
            }
        } else if let Ok(rel) = path.strip_prefix(base) {
            out.push(rel.to_string_lossy().into_owned());
        } else {
            out.push(path.to_string_lossy().into_owned());
        }
    }
    for sub in subdirs {
        if out.len() >= limit {
            break;
        }
        collect_files(base, &sub, limit, policy, out);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSlice {
    pub content: String,
    pub total_lines: usize,
    pub truncated: bool,
}

#[cfg(test)]
pub fn read_file(
    workspace: &Path,
    rel: &str,
    start_line: usize,
    end_line: usize,
) -> Result<String, String> {
    read_file_slice(workspace, rel, start_line, end_line).map(|slice| slice.content)
}

pub fn read_file_slice(
    workspace: &Path,
    rel: &str,
    start_line: usize,
    end_line: usize,
) -> Result<FileSlice, String> {
    let path = resolve_read_path(workspace, rel)?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let content = if super::office_read::is_office_extension(ext) {
        let bytes = fs::read(&path).map_err(|e| format!("Read failed: {e}"))?;
        super::office_read::extract_office_text(&bytes, ext)?
    } else {
        fs::read_to_string(&path).map_err(|e| format!("Read failed: {e}"))?
    };
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let start = start_line.saturating_sub(1).min(total_lines);
    let end = if end_line == 0 {
        (start + 200).min(total_lines)
    } else {
        end_line.max(start).min(total_lines)
    };
    let numbered: Vec<String> = lines[start..end]
        .iter()
        .enumerate()
        .map(|(idx, line)| format!("{}: {}", start + idx + 1, line))
        .collect();
    Ok(FileSlice {
        content: numbered.join("\n"),
        total_lines,
        truncated: end < total_lines,
    })
}

fn is_probably_text(path: &Path) -> bool {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let mut buf = [0u8; 512];
    let n = file.read(&mut buf).unwrap_or(0);
    !buf[..n].contains(&0)
}

pub fn search_code(
    workspace: &Path,
    query: &str,
    max_hits: usize,
    scope: Option<&str>,
    file_glob: Option<&str>,
) -> Result<Vec<String>, String> {
    if query.trim().is_empty() {
        return Err("Search query cannot be empty".into());
    }
    let root = scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".");
    let files = walk_files(workspace, root, 8_000)?;
    let base = workspace.canonicalize().map_err(|e| e.to_string())?;
    let limit = max_hits.clamp(1, 100);
    let glob = file_glob.map(str::trim).filter(|s| !s.is_empty());
    let mut hits = Vec::new();
    for rel in files {
        if hits.len() >= limit {
            break;
        }
        let norm = rel.replace('\\', "/");
        if let Some(pat) = glob {
            let base_name = Path::new(&norm)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            let matched =
                glob_match(pat, &norm) || (!pat.contains('/') && glob_match(pat, base_name));
            if !matched {
                continue;
            }
        }
        let path = base.join(&rel);
        if path.metadata().map(|m| m.len() > 1_000_000).unwrap_or(true) || !is_probably_text(&path)
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if line.contains(query) {
                hits.push(format!("{norm}:{}: {}", idx + 1, line.trim()));
                if hits.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(hits)
}

fn save_checkpoint(workspace: &Path, target: &Path, rel: &str) {
    let Ok(base) = workspace.canonicalize() else {
        return;
    };
    let ckpt_dir = base.join(".aria").join("checkpoints");
    if fs::create_dir_all(&ckpt_dir).is_err() {
        return;
    }
    let history_path = ckpt_dir.join("history.json");
    let mut stack: Vec<Value> = fs::read_to_string(&history_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let existed = target.exists();
    let mut entry = serde_json::Map::new();
    entry.insert("path".into(), json!(rel));
    entry.insert("existed".into(), json!(existed));
    if existed {
        if let Ok(bytes) = fs::read(target) {
            if let Ok(text) = String::from_utf8(bytes.clone()) {
                entry.insert("content".into(), json!(text));
            } else {
                use base64::Engine as _;
                entry.insert(
                    "content_b64".into(),
                    json!(base64::engine::general_purpose::STANDARD.encode(&bytes)),
                );
            }
        }
    }
    stack.push(Value::Object(entry));
    if stack.len() > 32 {
        stack.drain(..stack.len() - 32);
    }
    let _ = fs::write(
        &history_path,
        serde_json::to_string(&stack).unwrap_or_else(|_| "[]".into()),
    );
}

/// List available checkpoints in `.aria/checkpoints/history.json` (most recent first).
pub fn list_checkpoints(workspace: &Path) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let history_path = base.join(".aria").join("checkpoints").join("history.json");
    let stack: Vec<Value> = fs::read_to_string(&history_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let items: Vec<Value> = stack
        .iter()
        .rev()
        .enumerate()
        .map(|(rev_idx, entry)| {
            let existed = entry["existed"].as_bool().unwrap_or(false);
            let kind = if !existed {
                "new_file"
            } else if entry["content_b64"].is_string() {
                "binary"
            } else {
                "text"
            };
            json!({
                "steps_back": rev_idx + 1,
                "path": entry["path"],
                "existed": existed,
                "kind": kind,
            })
        })
        .collect();
    Ok(json!({
        "count": items.len(),
        "checkpoints": items,
    }))
}

/// Restore the most recent file edit/write saved in `.aria/checkpoints/history.json`.
pub fn restore_checkpoint(workspace: &Path) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let history_path = base.join(".aria").join("checkpoints").join("history.json");
    let raw = fs::read_to_string(&history_path)
        .map_err(|_| "No checkpoints available to rewind.".to_owned())?;
    let mut stack: Vec<Value> = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let entry = stack
        .pop()
        .ok_or_else(|| "No checkpoints available to rewind.".to_owned())?;
    let rel = entry["path"]
        .as_str()
        .ok_or("Corrupt checkpoint entry: missing path")?;
    let target = resolve_workspace_path(&base, rel)?;
    let existed = entry["existed"].as_bool().unwrap_or(false);
    if existed {
        if let Some(b64) = entry["content_b64"].as_str() {
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| format!("Corrupt checkpoint base64: {e}"))?;
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(&target, bytes).map_err(|e| format!("Restore failed: {e}"))?;
        } else {
            let content = entry["content"]
                .as_str()
                .ok_or("Corrupt checkpoint entry: missing content")?;
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::write(&target, content).map_err(|e| format!("Restore failed: {e}"))?;
        }
    } else if target.exists() {
        fs::remove_file(&target).map_err(|e| format!("Remove failed: {e}"))?;
    }
    let _ = fs::write(
        &history_path,
        serde_json::to_string(&stack).unwrap_or_else(|_| "[]".into()),
    );
    Ok(json!({ "restored": rel, "existed": existed, "remaining": stack.len() }))
}

fn match_count(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        count += 1;
        start += pos + needle.len();
    }
    count
}

fn change_preview(before: &str, after: &str) -> String {
    let before_lines: Vec<&str> = before.lines().collect();
    let after_lines: Vec<&str> = after.lines().collect();
    let mut start = 0;
    while start < before_lines.len()
        && start < after_lines.len()
        && before_lines[start] == after_lines[start]
    {
        start += 1;
    }
    let mut before_end = before_lines.len();
    let mut after_end = after_lines.len();
    while before_end > start
        && after_end > start
        && before_lines[before_end - 1] == after_lines[after_end - 1]
    {
        before_end -= 1;
        after_end -= 1;
    }
    let mut out = String::new();
    const CAP: usize = 12;
    for (idx, line) in before_lines[start..before_end].iter().take(CAP).enumerate() {
        out.push_str(&format!("-{}: {line}\n", start + idx + 1));
    }
    if before_end.saturating_sub(start) > CAP {
        out.push_str(&format!(
            "... {} more removed lines\n",
            before_end - start - CAP
        ));
    }
    for (idx, line) in after_lines[start..after_end].iter().take(CAP).enumerate() {
        out.push_str(&format!("+{}: {line}\n", start + idx + 1));
    }
    if after_end.saturating_sub(start) > CAP {
        out.push_str(&format!(
            "... {} more added lines\n",
            after_end - start - CAP
        ));
    }
    if out.is_empty() {
        out.push_str("(no line changes)\n");
    }
    out
}

pub fn write_file(
    workspace: &Path,
    rel: &str,
    content: &str,
    allow_write: bool,
) -> Result<Value, String> {
    if !allow_write {
        return Err("Write denied: --allow-write is required for file modifications".into());
    }
    let path = resolve_workspace_path(workspace, rel)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create parent dir failed: {e}"))?;
    }
    let before = if path.exists() {
        fs::read_to_string(&path).unwrap_or_default()
    } else {
        String::new()
    };
    save_checkpoint(workspace, &path, rel);
    fs::write(&path, content).map_err(|e| format!("Write failed: {e}"))?;
    Ok(json!({
        "message": format!("Wrote {} bytes to {}", content.len(), rel),
        "diff": change_preview(&before, content),
    }))
}

fn line_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let line = text[start..idx]
                .strip_suffix('\r')
                .unwrap_or(&text[start..idx]);
            spans.push((start, idx, line));
            start = idx + 1;
        }
    }
    if start < text.len() {
        let line = text[start..].strip_suffix('\r').unwrap_or(&text[start..]);
        spans.push((start, text.len(), line));
    }
    spans
}

/// Replace `old_text` in `content` using exact matching first, and if zero exact
/// matches exist, fall back to a unique line-by-line `trim_end()` match.
fn replace_unique_or_trimmed_lines(
    content: &str,
    old_text: &str,
    new_text: &str,
    rel: &str,
) -> Result<String, String> {
    let matches = match_count(content, old_text);
    if matches > 1 {
        return Err(format!(
            "old_string matched {matches} times in {rel}; include more surrounding context, or set replace_all"
        ));
    }
    if matches == 1 {
        return Ok(content.replacen(old_text, new_text, 1));
    }
    let needle_lines: Vec<&str> = old_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).trim_end())
        .collect();
    if needle_lines.is_empty() {
        return Err("Target text not found in file".into());
    }
    let spans = line_spans(content);
    if spans.len() < needle_lines.len() {
        return Err("Target text not found in file".into());
    }
    let mut hit_ranges = Vec::new();
    for i in 0..=(spans.len() - needle_lines.len()) {
        let window = &spans[i..i + needle_lines.len()];
        if window
            .iter()
            .zip(needle_lines.iter())
            .all(|((_, _, line), needle)| line.trim_end() == *needle)
        {
            hit_ranges.push((window[0].0, window[window.len() - 1].1));
        }
    }
    match hit_ranges.len() {
        0 => Err("Target text not found in file".into()),
        1 => {
            let (start, end) = hit_ranges[0];
            let mut out = String::with_capacity(content.len() + new_text.len());
            out.push_str(&content[..start]);
            out.push_str(new_text);
            out.push_str(&content[end..]);
            Ok(out)
        }
        n => Err(format!(
            "old_string matched {n} times (ignoring trailing whitespace) in {rel}; include more surrounding context"
        )),
    }
}

pub fn edit_file(
    workspace: &Path,
    rel: &str,
    old_text: &str,
    new_text: &str,
    allow_write: bool,
    replace_all: bool,
) -> Result<Value, String> {
    if !allow_write {
        return Err("Edit denied: --allow-write is required for file modifications".into());
    }
    if old_text.is_empty() {
        return Err("old_string cannot be empty".into());
    }
    let path = resolve_workspace_path(workspace, rel)?;
    let content = fs::read_to_string(&path).map_err(|e| format!("Read failed: {e}"))?;
    let (updated, count) = if replace_all {
        let matches = match_count(&content, old_text);
        if matches == 0 {
            return Err("Target text not found in file".into());
        }
        (content.replace(old_text, new_text), matches)
    } else {
        (
            replace_unique_or_trimmed_lines(&content, old_text, new_text, rel)?,
            1,
        )
    };
    save_checkpoint(workspace, &path, rel);
    fs::write(&path, &updated).map_err(|e| format!("Write failed: {e}"))?;
    Ok(json!({
        "message": format!("Updated {rel}"),
        "replacements": count,
        "diff": change_preview(&content, &updated),
    }))
}

/// Apply several unique replacements to one file, or leave the file unchanged.
pub fn multi_edit(
    workspace: &Path,
    rel: &str,
    edits: &[(String, String)],
    allow_write: bool,
) -> Result<Value, String> {
    if !allow_write {
        return Err("Edit denied: --allow-write is required for file modifications".into());
    }
    if edits.is_empty() {
        return Err("multi_edit requires at least one edit".into());
    }
    let path = resolve_workspace_path(workspace, rel)?;
    let original = fs::read_to_string(&path).map_err(|e| format!("Read failed: {e}"))?;
    let mut updated = original.clone();
    for (idx, (old_text, new_text)) in edits.iter().enumerate() {
        if old_text.is_empty() {
            return Err(format!("edit {idx} old_string cannot be empty"));
        }
        updated = replace_unique_or_trimmed_lines(&updated, old_text, new_text, rel)
            .map_err(|err| format!("edit {idx}: {err}; no changes written"))?;
    }
    save_checkpoint(workspace, &path, rel);
    fs::write(&path, &updated).map_err(|e| format!("Write failed: {e}"))?;
    Ok(json!({
        "message": format!("Applied {} edits to {rel}", edits.len()),
        "replacements": edits.len(),
        "diff": change_preview(&original, &updated),
    }))
}

/// True when the workspace has a runner `verify_workspace` knows how to start.
pub fn has_verifier(workspace: &Path) -> bool {
    let Ok(base) = workspace.canonicalize() else {
        return false;
    };
    base.join("Cargo.toml").is_file()
        || base.join("rust/Cargo.toml").is_file()
        || base.join("pyproject.toml").is_file()
        || base.join("pytest.ini").is_file()
        || base.join("tests").is_dir()
        || base.join("package.json").is_file()
        || base.join("go.mod").is_file()
}

/// Reject slash commands and high-risk destructive shell patterns before execution.
pub fn validate_command(cmd: &str) -> Result<(), String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err("Command cannot be empty".into());
    }
    if trimmed.starts_with('/') {
        return Err("Slash commands cannot be passed to run_command".into());
    }
    let low = trimmed.to_ascii_lowercase();
    let blocked = [
        "rm -rf /",
        "rm -fr /",
        "mkfs",
        "dd if=",
        ":(){:|:&};:",
        "shutdown",
        "reboot",
        "chmod -r 777 /",
        "sudo ",
    ];
    if blocked.iter().any(|p| low.contains(p)) {
        return Err("Command blocked by native safety policy".into());
    }
    Ok(())
}

/// Detect destructive git commands that discard uncommitted work (P2-1):
/// `git reset --hard`, `git clean`, `git checkout -- <path>`, `git restore`.
/// Inspects chained commands (`&&`, `;`, `||`, `|`) and shell wrappers (`sh -c`, `bash -c`).
pub fn detect_destructive_git_command(cmd: &str) -> Option<&'static str> {
    let lower = cmd.to_ascii_lowercase();
    // Normalize quotes and common shell wrappers so `sh -c "git reset --hard"` is inspected too.
    let normalized = lower
        .replace(['"', '\''], " ")
        .replace("&&", ";")
        .replace("||", ";")
        .replace(['|', '\n'], ";");
    for seg in normalized.split(';') {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let mut i = 0usize;
        while i < tokens.len() {
            if tokens[i] == "git" {
                // Skip global git flags like `-C <dir>`, `-c k=v`, `--no-pager`.
                let mut j = i + 1;
                while j < tokens.len() && tokens[j].starts_with('-') {
                    let flag = tokens[j];
                    j += 1;
                    if matches!(flag, "-c" | "--git-dir" | "--work-tree" | "--namespace")
                        && j < tokens.len()
                    {
                        j += 1;
                    }
                }
                if j >= tokens.len() {
                    break;
                }
                let sub = tokens[j];
                let rest = &tokens[j + 1..];
                if sub == "reset" && rest.contains(&"--hard") {
                    return Some("git reset --hard");
                }
                if sub == "clean" && !rest.iter().any(|t| *t == "-n" || *t == "--dry-run") {
                    return Some("git clean");
                }
                if sub == "checkout" && rest.contains(&"--") {
                    return Some("git checkout --");
                }
                if sub == "restore" {
                    let only_staged = rest.iter().any(|t| *t == "--staged" || *t == "-s")
                        && !rest.iter().any(|t| *t == "--worktree" || *t == "-w");
                    if !only_staged {
                        return Some("git restore");
                    }
                }
            }
            i += 1;
        }
    }
    None
}

fn is_readonly_command(cmd: &str) -> bool {
    let low = cmd.trim().to_ascii_lowercase();
    let allowed_prefixes = [
        "pwd",
        "ls",
        "git status",
        "git diff",
        "git log",
        "git branch",
        "cargo test",
        "cargo check",
        "pytest",
    ];
    allowed_prefixes
        .iter()
        .any(|p| low == *p || low.starts_with(&format!("{p} ")))
}

pub fn run_command(workspace: &Path, cmd: &str, allow_write: bool) -> Result<Value, String> {
    validate_command(cmd)?;
    if !allow_write && !is_readonly_command(cmd) {
        return Err(
            "Command execution denied: --allow-write is required for non-readonly commands".into(),
        );
    }
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let mode = super::sandbox::SandboxMode::from_env();
    let output = super::sandbox::build_sandboxed_shell_command(&base, cmd, mode)
        .output()
        .map_err(|e| format!("Spawn failed: {e}"))?;

    let cap = |bytes: &[u8]| -> String {
        let s = String::from_utf8_lossy(bytes);
        if s.len() > 16_384 {
            format!("{}…\n[truncated]", &s[..16_384])
        } else {
            s.into_owned()
        }
    };
    Ok(json!({
        "exit_code": output.status.code().unwrap_or(-1),
        "stdout": cap(&output.stdout),
        "stderr": cap(&output.stderr),
    }))
}

fn truncate_utf8(bytes: &[u8], limit: usize) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.len() <= limit {
        return s.into_owned();
    }
    let end = s
        .char_indices()
        .take_while(|(idx, _)| *idx <= limit)
        .last()
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    format!("{}…\n[truncated]", &s[..end])
}

/// Read-only `git status --short --branch` inside the workspace.
pub fn git_status(workspace: &Path) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let output = Command::new("git")
        .args(["status", "--short", "--branch"])
        .current_dir(&base)
        .output()
        .map_err(|e| format!("Failed to run git status: {e}"))?;
    if !output.status.success() {
        return Err(truncate_utf8(&output.stderr, 4096));
    }
    Ok(json!({ "status": truncate_utf8(&output.stdout, 16_384) }))
}

/// Read-only `git diff` inside the workspace, optionally scoped to `path` and `staged`.
pub fn git_diff(workspace: &Path, rel: Option<&str>, staged: bool) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let mut cmd = Command::new("git");
    cmd.arg("diff");
    if staged {
        cmd.arg("--cached");
    }
    if let Some(raw_path) = rel.map(str::trim).filter(|s| !s.is_empty()) {
        let confined = resolve_workspace_path(&base, raw_path)?;
        let rel_path = confined
            .strip_prefix(&base)
            .unwrap_or(&confined)
            .to_path_buf();
        cmd.arg("--").arg(rel_path);
    }
    let output = cmd
        .current_dir(&base)
        .output()
        .map_err(|e| format!("Failed to run git diff: {e}"))?;
    if !output.status.success() {
        return Err(truncate_utf8(&output.stderr, 4096));
    }
    Ok(json!({ "diff": truncate_utf8(&output.stdout, 24_576) }))
}

/// Read-only `git log --oneline` inside the workspace, optionally scoped to `path` and `limit`.
pub fn git_log(workspace: &Path, rel: Option<&str>, limit: usize) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let n = limit.clamp(1, 50).to_string();
    let mut cmd = Command::new("git");
    cmd.args(["log", "--oneline", "-n", &n]);
    if let Some(raw_path) = rel.map(str::trim).filter(|s| !s.is_empty()) {
        let confined = resolve_workspace_path(&base, raw_path)?;
        let rel_path = confined
            .strip_prefix(&base)
            .unwrap_or(&confined)
            .to_path_buf();
        cmd.arg("--").arg(rel_path);
    }
    let output = cmd
        .current_dir(&base)
        .output()
        .map_err(|e| format!("Failed to run git log: {e}"))?;
    if !output.status.success() {
        return Err(truncate_utf8(&output.stderr, 4096));
    }
    Ok(json!({ "log": truncate_utf8(&output.stdout, 16_384) }))
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn line_defines_symbol(line: &str, symbol: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "fn ",
        "struct ",
        "enum ",
        "trait ",
        "type ",
        "def ",
        "class ",
        "function ",
        "interface ",
        "func ",
    ];
    for kw in KEYWORDS {
        let mut rest = line;
        while let Some(pos) = rest.find(kw) {
            let before_ok = pos == 0
                || rest[..pos]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !is_ident_char(c));
            let after = &rest[pos + kw.len()..];
            let trimmed = after.trim_start();
            if before_ok {
                if let Some(tail) = trimmed.strip_prefix(symbol) {
                    if tail.chars().next().is_none_or(|c| !is_ident_char(c)) {
                        return true;
                    }
                }
            }
            rest = after;
        }
    }
    false
}

/// Locate symbol definitions (`fn`, `struct`, `enum`, `trait`, `def`, `class`, `function`, `interface`, `func`) in workspace source files.
pub fn find_symbol(workspace: &Path, symbol: &str, max_hits: usize) -> Result<Vec<String>, String> {
    let sym = symbol.trim();
    if sym.is_empty() {
        return Err("Symbol name cannot be empty".into());
    }
    let files = list_files(workspace, ".", 500)?;
    let base = workspace.canonicalize().map_err(|e| e.to_string())?;
    let limit = max_hits.clamp(1, 100);
    let mut hits = Vec::new();
    for rel in files {
        if hits.len() >= limit {
            break;
        }
        let Ok(content) = fs::read_to_string(base.join(&rel)) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            if line_defines_symbol(line, sym) {
                hits.push(format!("{}:{}: {}", rel, idx + 1, line.trim()));
                if hits.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(hits)
}

fn infer_symbol_kind(line: &str) -> &'static str {
    let trimmed = line.trim_start();
    if trimmed.contains("struct ") {
        "struct"
    } else if trimmed.contains("enum ") {
        "enum"
    } else if trimmed.contains("trait ") {
        "trait"
    } else if trimmed.contains("interface ") {
        "interface"
    } else if trimmed.contains("class ") {
        "class"
    } else if trimmed.contains("type ") {
        "type"
    } else if trimmed.contains("func ")
        || trimmed.contains("fn ")
        || trimmed.contains("def ")
        || trimmed.contains("function ")
    {
        "function"
    } else {
        "symbol"
    }
}

fn contains_identifier_token(line: &str, sym: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = line[start..].find(sym) {
        let abs = start + pos;
        let before_ok = abs == 0
            || !line[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = abs + sym.len();
        let after_ok = after >= line.len()
            || !line[after..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if before_ok && after_ok {
            return true;
        }
        start = abs + sym.len();
    }
    false
}

/// Structured symbol definition and reference lookup used as the Rust SSOT for `index find-symbol`.
pub fn find_symbol_structured(workspace: &Path, symbol: &str) -> Result<Value, String> {
    let sym = symbol.trim();
    if sym.is_empty() || sym.len() > 200 || sym.contains('\0') {
        return Err("name must be a symbol of 1 to 200 bytes".into());
    }
    let files = list_files(workspace, ".", 1000)?;
    let base = workspace.canonicalize().map_err(|e| e.to_string())?;
    let mut definitions = Vec::new();
    let mut references: Vec<String> = Vec::new();
    let mut truncated = false;

    for rel in files {
        let Ok(content) = fs::read_to_string(base.join(&rel)) else {
            continue;
        };
        let mut file_has_ref = false;
        for (idx, line) in content.lines().enumerate() {
            if line_defines_symbol(line, sym) {
                if definitions.len() < 100 {
                    definitions.push(json!({
                        "file": rel,
                        "line": idx + 1,
                        "kind": infer_symbol_kind(line),
                    }));
                }
            } else if !file_has_ref && contains_identifier_token(line, sym) {
                file_has_ref = true;
            }
        }
        if file_has_ref {
            if references.len() >= 40 {
                truncated = true;
            } else {
                references.push(rel);
            }
        }
    }

    Ok(json!({
        "name": sym,
        "definitions": definitions,
        "references": references,
        "definition_count": definitions.len(),
        "reference_count": references.len(),
        "references_truncated": truncated,
    }))
}

fn infer_graph_language(rel: &str) -> &'static str {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".py") {
        "python"
    } else if lower.ends_with(".go") {
        "go"
    } else if lower.ends_with(".rs") {
        "rust"
    } else if lower.ends_with(".ts")
        || lower.ends_with(".tsx")
        || lower.ends_with(".js")
        || lower.ends_with(".jsx")
        || lower.ends_with(".mjs")
        || lower.ends_with(".cjs")
    {
        "javascript"
    } else {
        ""
    }
}

fn is_test_path(rel: &str) -> bool {
    let norm = rel.replace('\\', "/").to_ascii_lowercase();
    let base = norm.rsplit('/').next().unwrap_or(&norm);
    norm.starts_with("tests/")
        || norm.contains("/tests/")
        || base.starts_with("test_")
        || base.ends_with("_test.py")
        || base.ends_with("_test.go")
        || base.ends_with(".test.ts")
        || base.ends_with(".test.js")
        || base.ends_with(".spec.ts")
        || base.ends_with(".spec.js")
}

/// Structured cross-file impact analysis used as the Rust SSOT for `index impact`.
pub fn impact_structured(workspace: &Path, paths: &[String]) -> Result<Value, String> {
    let base = workspace.canonicalize().map_err(|e| e.to_string())?;
    let all_files = list_files(workspace, ".", 1000)?;
    let files: Vec<(String, String)> = all_files
        .into_iter()
        .filter_map(|raw_rel| {
            let rel = raw_rel.replace('\\', "/");
            let lang = infer_graph_language(&rel);
            (!lang.is_empty()).then(|| (rel, lang.to_owned()))
        })
        .collect();
    let parse: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let resolved = aria_graph::resolve(&aria_graph::Request {
        root: base.to_string_lossy().into_owned(),
        files: files.clone(),
        parse,
    });

    let mut importers: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for (src, deps) in resolved.imports {
        for dep in deps {
            importers.entry(dep).or_default().push(src.clone());
        }
    }

    let mut roots: Vec<String> = Vec::new();
    for raw in paths {
        let trimmed = raw.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        let norm = trimmed.strip_prefix("./").unwrap_or(&trimmed).to_owned();
        if !roots.contains(&norm) {
            roots.push(norm);
        }
    }

    let mut direct: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut visited: std::collections::BTreeSet<String> = roots.iter().cloned().collect();
    let mut frontier = roots.clone();
    for hop in 0..2 {
        let mut next = Vec::new();
        for node in frontier {
            if let Some(users) = importers.get(&node) {
                for u in users {
                    if hop == 0 && !roots.contains(u) {
                        direct.insert(u.clone());
                    }
                    if visited.insert(u.clone()) {
                        next.push(u.clone());
                    }
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }

    let tests: Vec<String> = visited
        .iter()
        .filter(|p| is_test_path(p))
        .cloned()
        .collect();
    let direct_vec: Vec<String> = direct.into_iter().collect();
    let summary = format!(
        "impact: {} changed, {} direct, {} tests",
        roots.len(),
        direct_vec.len(),
        tests.len()
    );
    Ok(json!({
        "paths": roots,
        "direct": direct_vec,
        "tests": tests,
        "impact_summary": summary,
    }))
}

/// Run the workspace's detected test/verification command (Cargo, pytest, npm, or Go).
pub fn verify_workspace(workspace: &Path, target: Option<&str>) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let rel = target.map(str::trim).filter(|s| !s.is_empty());
    let (runner, program, args): (&str, &str, Vec<String>) = if base.join("Cargo.toml").is_file() {
        let mut a = vec!["test".into(), "--quiet".into()];
        if let Some(t) = rel {
            a.push(t.to_owned());
        }
        ("cargo", "cargo", a)
    } else if base.join("rust/Cargo.toml").is_file() {
        let mut a = vec![
            "test".into(),
            "--manifest-path".into(),
            "rust/Cargo.toml".into(),
            "--quiet".into(),
        ];
        if let Some(t) = rel {
            a.push(t.to_owned());
        }
        ("cargo", "cargo", a)
    } else if base.join("pyproject.toml").is_file()
        || base.join("pytest.ini").is_file()
        || base.join("tests").is_dir()
    {
        let mut a = vec!["-m".into(), "pytest".into(), "-q".into()];
        if let Some(t) = rel {
            let confined = resolve_workspace_path(&base, t)?;
            a.push(
                confined
                    .strip_prefix(&base)
                    .unwrap_or(&confined)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let py = if base.join(".venv/bin/python").is_file() {
            ".venv/bin/python"
        } else {
            "python3"
        };
        ("pytest", py, a)
    } else if base.join("package.json").is_file() {
        ("npm", "npm", vec!["test".into(), "--silent".into()])
    } else if base.join("go.mod").is_file() {
        ("go", "go", vec!["test".into(), "./...".into()])
    } else {
        return Err(
            "No supported verification runner detected (Cargo.toml, pyproject.toml/tests, package.json, go.mod)".into(),
        );
    };

    let output = Command::new(program)
        .args(&args)
        .current_dir(&base)
        .output()
        .map_err(|e| format!("Failed to run `{program}`: {e}"))?;
    let passed = output.status.success();
    let stdout = truncate_utf8(&output.stdout, 8192);
    let stderr = truncate_utf8(&output.stderr, 8192);
    let mut result = json!({
        "runner": runner,
        "command": format!("{program} {}", args.join(" ")),
        "exit_code": output.status.code().unwrap_or(-1),
        "passed": passed,
        "stdout": stdout,
        "stderr": stderr,
    });
    if !passed {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let diagnostics = super::auto_verify::extract_failure_diagnostics(&combined);
        if !diagnostics.is_empty() {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("diagnostics".into(), json!(diagnostics));
            }
        }
    }
    Ok(result)
}

fn extract_top_symbols(content: &str) -> Vec<String> {
    const PREFIXES: &[&str] = &[
        "pub fn ",
        "pub async fn ",
        "fn ",
        "async fn ",
        "pub struct ",
        "struct ",
        "pub enum ",
        "enum ",
        "pub trait ",
        "trait ",
        "def ",
        "async def ",
        "class ",
        "export function ",
        "function ",
        "export interface ",
        "interface ",
        "func ",
    ];
    let mut syms = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.len() != line.len() && !trimmed.starts_with("def ") {
            continue;
        }
        if PREFIXES.iter().any(|p| trimmed.starts_with(p)) {
            let sig = trimmed
                .split(['{', ':'])
                .next()
                .unwrap_or(trimmed)
                .trim()
                .to_owned();
            if !sig.is_empty() {
                syms.push(sig);
                if syms.len() >= 25 {
                    break;
                }
            }
        }
    }
    syms
}

/// Build a compact symbol map across workspace source files (`.rs`, `.py`, `.ts`, `.tsx`, `.js`, `.go`).
pub fn repo_map(workspace: &Path, max_files: usize) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let files = list_files(&base, ".", 500)?;
    let limit = max_files.clamp(1, 200);
    let mut mapped = Vec::new();
    for rel in files {
        if mapped.len() >= limit {
            break;
        }
        let is_source = [".rs", ".py", ".ts", ".tsx", ".js", ".go"]
            .iter()
            .any(|ext| rel.ends_with(ext));
        if !is_source {
            continue;
        }
        let Ok(content) = fs::read_to_string(base.join(&rel)) else {
            continue;
        };
        let symbols = extract_top_symbols(&content);
        if !symbols.is_empty() {
            mapped.push(json!({ "path": rel, "symbols": symbols }));
        }
    }
    Ok(json!({ "files": mapped }))
}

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
        other => Err(format!(
            "Unknown worktree action `{other}` (expected list, create, remove)"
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

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn rec(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => rec(&p[1..], t) || (!t.is_empty() && rec(p, &t[1..])),
            (Some('?'), Some(_)) => rec(&p[1..], &t[1..]),
            (Some(pc), Some(tc)) if pc == tc => rec(&p[1..], &t[1..]),
            _ => false,
        }
    }
    rec(&p, &t)
}

/// Find workspace files matching a glob pattern (`*`, `?`, `**`), bounded by `limit`.
pub fn glob_files(workspace: &Path, pattern: &str, limit: usize) -> Result<Vec<String>, String> {
    let pat = pattern.trim().replace('\\', "/");
    if pat.is_empty() {
        return Err("Empty glob pattern".into());
    }
    let all = walk_files(workspace, ".", limit.saturating_mul(20).clamp(500, 8_000))?;
    let mut matches: Vec<String> = all
        .into_iter()
        .filter_map(|rel| {
            let norm = rel.replace('\\', "/");
            let matched = glob_match(&pat, &norm)
                || pat
                    .strip_prefix("**/")
                    .is_some_and(|rest| glob_match(rest, &norm))
                || (!pat.contains('/')
                    && Path::new(&norm)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| glob_match(&pat, n)));
            matched.then_some(norm)
        })
        .take(limit)
        .collect();
    matches.sort();
    Ok(matches)
}

/// Detect project languages/manifests and summarize workspace structure natively in Rust.
pub fn project_scan(workspace: &Path) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let files = list_files(&base, ".", 500)?;
    let manifests: &[(&str, &str)] = &[
        ("Cargo.toml", "Rust"),
        ("pyproject.toml", "Python"),
        ("setup.py", "Python"),
        ("package.json", "Node.js"),
        ("go.mod", "Go"),
        ("pom.xml", "Java"),
        ("build.gradle", "Java"),
    ];
    let mut detected_types: Vec<&str> = Vec::new();
    let mut key_files: Vec<String> = Vec::new();
    for (file, lang) in manifests {
        if base.join(file).is_file() {
            if !detected_types.contains(lang) {
                detected_types.push(lang);
            }
            key_files.push((*file).to_owned());
        }
    }
    let git = git_status(&base).ok();
    Ok(json!({
        "workspace": base.to_string_lossy(),
        "project_types": detected_types,
        "key_files": key_files,
        "sampled_files": files.len(),
        "top_files": files.into_iter().take(25).collect::<Vec<_>>(),
        "git_status": git.and_then(|v| v.get("status").cloned()),
    }))
}

pub fn tool_schemas() -> Value {
    let base = json!([
        {
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files in the workspace directory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Relative directory path (default '.')" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a text file in the workspace with line numbers.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer" },
                        "end_line": { "type": "integer" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_code",
                "description": "Search for literal text across workspace files. Optionally restrict to a directory and a glob.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "path": { "type": "string", "description": "Directory or file to search (default workspace root)" },
                        "glob": { "type": "string", "description": "Optional glob such as '*.rs' or 'src/**/*.py'" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Write content to a file in the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Replace an exact string in a workspace file. Fails when old_string matches more than once unless replace_all is true.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    },
                    "required": ["path", "old_string", "new_string"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "multi_edit",
                "description": "Apply several exact replacements to one file. Every old_string must match once in sequence; if any edit fails, the file is left unchanged.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "edits": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "old_string": { "type": "string" },
                                    "new_string": { "type": "string" }
                                },
                                "required": ["old_string", "new_string"]
                            }
                        }
                    },
                    "required": ["path", "edits"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Execute a shell command inside the workspace (readonly checks allowed; mutations require --allow-write).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" }
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_status",
                "description": "Show concise git status and current branch for the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_diff",
                "description": "Show git diff for the workspace or a specific path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "staged": { "type": "boolean" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "glob",
                "description": "Find workspace files matching a glob pattern (e.g. '*.rs', 'src/**/*.py').",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string" }
                    },
                    "required": ["pattern"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "project_scan",
                "description": "Scan the workspace to detect project languages, manifests, key files, and git status.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_log",
                "description": "Show recent git commit history (`git log --oneline`) for the workspace or a path.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "find_symbol",
                "description": "Locate function, struct, class, trait, or type definitions by symbol name across the workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "symbol": { "type": "string" }
                    },
                    "required": ["symbol"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "verify_workspace",
                "description": "Run the project's test/verification suite (cargo test, pytest, npm test, or go test) after making edits.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "Optional test file or filter." }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "verify_changes",
                "description": "Analyze cross-file impact via the project symbol graph for modified files (or explicit paths), run targeted tests when available, and return pass/fail diagnostics.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Optional modified file paths (defaults to git changed files)"
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "repo_map",
                "description": "Build a compact symbol outline (functions, structs, classes, interfaces) across workspace source files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "max_files": { "type": "integer" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "restore_checkpoint",
                "description": "Rewind the most recent file edit or write made in this workspace.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_checkpoints",
                "description": "List saved file checkpoints (most recent first) before rewinding.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "git_worktree",
                "description": "List, create, or remove isolated git worktrees under `.aria/worktrees/`.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["list", "create", "remove"] },
                        "name": { "type": "string" }
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "process",
                "description": "Manage background shell processes (start, read, write, stop, list).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["start", "read", "write", "stop", "list"] },
                        "command": { "type": "string" },
                        "id": { "type": "string" },
                        "input": { "type": "string" }
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_hover",
                "description": "Query type/doc hover info at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_definition",
                "description": "Go to symbol definition at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "lsp_references",
                "description": "Find symbol references at a 0-based (line, character) position via LSP.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "character": { "type": "integer" }
                    },
                    "required": ["path", "line", "character"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "simulate_action",
                "description": "Pre-flight impact simulation: compute cross-file blast radius, affected tests, and breadth for candidate file paths BEFORE editing.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Single candidate file path" },
                        "paths": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "List of candidate file paths"
                        }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "inspect_data",
                "description": "Profile and summarize tabular/structured datasets (CSV, TSV, JSON, JSONL, XLSX) without loading raw rows into context.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to dataset file" },
                        "max_rows": { "type": "integer", "description": "Maximum rows to profile (default 10000)" },
                        "head": { "type": "integer", "description": "Sample rows to show (default 5)" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "aggregate_data",
                "description": "Perform streaming group-by aggregation (sum, avg, count, min, max) on CSV, TSV, JSONL, or XLSX datasets.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to dataset file" },
                        "group_by": { "type": "string", "description": "Column name to group by" },
                        "metric": { "type": "string", "description": "Optional numeric column to aggregate" },
                        "function": { "type": "string", "enum": ["count", "sum", "avg", "min", "max"] },
                        "top_n": { "type": "integer", "description": "Maximum groups to return (default 20)" },
                        "sheet": { "type": "string", "description": "Optional Excel worksheet name" }
                    },
                    "required": ["path", "group_by"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_xlsx",
                "description": "Build a styled Excel (.xlsx) workbook with live formulas (=SUM, =NPV), Wall Street color coding, currency/percent formats, frozen headers, and optional Audit_Provenance sheet.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .xlsx path" },
                        "title": { "type": "string" },
                        "sheets": { "type": "array", "items": { "type": "object" } },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" },
                        "highlight_inputs": { "type": "boolean" },
                        "provenance": { "type": "object" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_docx",
                "description": "Render Markdown into an executive Word (.docx) document.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .docx path" },
                        "title": { "type": "string" },
                        "subtitle": { "type": "string" },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "export_pptx",
                "description": "Render Markdown into a 16:9 widescreen PowerPoint (.pptx) deck (each heading starts a slide).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Destination .pptx path" },
                        "title": { "type": "string" },
                        "subtitle": { "type": "string" },
                        "markdown": { "type": "string" },
                        "markdown_path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "code_diagnostics",
                "description": "Run the language's own static checker (ruff/py_compile, go vet, tsc, cargo check) on a file or directory without editing source files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File or directory inside the workspace (defaults to '.')" }
                    }
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "spawn_subagent",
                "description": "Delegate a bounded coding or research subtask to a native subagent (optionally inside an isolated git worktree or routed to a specific provider such as grok/xai, gemini, openai, anthropic, deepseek, or ollama).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "role": { "type": "string", "enum": ["research", "coder", "reviewer"] },
                        "prompt": { "type": "string" },
                        "max_rounds": { "type": "integer" },
                        "isolated_worktree": { "type": "boolean" },
                        "provider": { "type": "string", "description": "Optional provider override (e.g. grok, xai, gemini, openai, anthropic, deepseek, ollama)" },
                        "model": { "type": "string", "description": "Optional model override for the selected provider" }
                    },
                    "required": ["prompt"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web via Brave, Tavily, or Google Programmable Search.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Search query" },
                        "num_results": { "type": "integer", "description": "Max results (1-10)" }
                    },
                    "required": ["query"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "web_fetch",
                "description": "Fetch a web page over HTTP/HTTPS and return extracted plain text.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "url": { "type": "string", "description": "http:// or https:// URL" },
                        "max_chars": { "type": "integer", "description": "Max characters to return (default 8000)" }
                    },
                    "required": ["url"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_skill",
                "description": "List available workspace/global skills (when name is omitted) or load a skill's full SKILL.md instructions by name.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Optional skill name to load" }
                    }
                }
            }
        }
    ]);
    let mut schemas = match base {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "solve_spatial_constraints",
            "description": "Deterministic 3D collision, reachability, planar 2-link inverse kinematics, and trajectory safety checks for physical AI.",
            "parameters": {
                "type": "object",
                "properties": {
                    "operation": {
                        "type": "string",
                        "enum": ["collision_check", "distance_matrix", "reachability_check", "inverse_kinematics_2d", "trajectory_check"]
                    }
                },
                "required": ["operation"]
            }
        }
    }));
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "inspect_3d_asset",
            "description": "Inspect .gltf, .glb, .obj, or .stl 3D model files for triangle count, bounding box, dimensions, materials, mesh watertightness/manifold/volume metrics, and rendering recommendations.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative path to 3D asset" }
                },
                "required": ["path"]
            }
        }
    }));
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "smooth_trajectory",
            "description": "Smooth a 3D waypoint trajectory under kinematic speed/acceleration limits and report peak speed, peak acceleration, and obstacle clearance.",
            "parameters": {
                "type": "object",
                "properties": {
                    "waypoints": { "type": "array", "items": { "type": "array", "items": { "type": "number" } } },
                    "limits": {
                        "type": "object",
                        "properties": {
                            "dt_s": { "type": "number" },
                            "max_speed_mps": { "type": "number" },
                            "max_accel_mps2": { "type": "number" },
                            "smooth_iterations": { "type": "integer" },
                            "smooth_alpha": { "type": "number" }
                        },
                        "required": ["dt_s", "max_speed_mps", "max_accel_mps2"]
                    },
                    "obstacles": { "type": "array", "items": { "type": "object" } }
                },
                "required": ["waypoints", "limits"]
            }
        }
    }));
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "validate_velocity",
            "description": "Validate and clamp a 2D velocity command against kinematic limits, braking stopping distance, and obstacle clearance.",
            "parameters": {
                "type": "object",
                "properties": {
                    "pose": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "yaw_rad": { "type": "number" }
                        },
                        "required": ["x", "y", "yaw_rad"]
                    },
                    "cmd": {
                        "type": "object",
                        "properties": {
                            "linear_mps": { "type": "number" },
                            "angular_rps": { "type": "number" }
                        },
                        "required": ["linear_mps", "angular_rps"]
                    },
                    "obstacles": { "type": "array", "items": { "type": "object" } },
                    "env": { "type": "object" }
                },
                "required": ["pose", "cmd"]
            }
        }
    }));
    schemas.push(json!({
        "type": "function",
        "function": {
            "name": "risk_policy_check",
            "description": "Evaluate a proposed position or trade against default or layered institutional risk policies (position weight, leverage, drawdown circuit-breaker, cash reserve, short-selling).",
            "parameters": {
                "type": "object",
                "properties": {
                    "target_weight": { "type": "number", "description": "Proposed portfolio weight (e.g. 0.12 for 12%)" },
                    "gross_leverage": { "type": "number", "description": "Proposed gross leverage (e.g. 1.0)" },
                    "current_drawdown_pct": { "type": "number", "description": "Current drawdown ratio (e.g. 0.05 for 5%)" },
                    "cash_reserve_pct": { "type": "number", "description": "Remaining cash reserve ratio (e.g. 0.15 for 15%)" },
                    "is_short": { "type": "boolean", "description": "Whether the proposed order is a short position" },
                    "max_position_weight": { "type": "number", "description": "Optional override max position weight" },
                    "max_leverage": { "type": "number", "description": "Optional override max leverage" },
                    "max_drawdown_pct": { "type": "number", "description": "Optional override max drawdown circuit-breaker" },
                    "min_cash_reserve_pct": { "type": "number", "description": "Optional override minimum cash reserve" },
                    "allow_short": { "type": "boolean", "description": "Optional override allowing short sales" }
                },
                "required": ["target_weight"]
            }
        }
    }));
    schemas.extend(super::quant_tools::tool_schemas());
    Value::Array(schemas)
}

fn execute_risk_policy_check(args: &Value) -> Result<Value, String> {
    let target_weight = args
        .get("target_weight")
        .and_then(Value::as_f64)
        .ok_or_else(|| "risk_policy_check requires numeric 'target_weight'".to_string())?;
    let gross_leverage = args
        .get("gross_leverage")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let current_drawdown_pct = args
        .get("current_drawdown_pct")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let cash_reserve_pct = args
        .get("cash_reserve_pct")
        .and_then(Value::as_f64)
        .unwrap_or(0.10);
    let is_short = args
        .get("is_short")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let base = super::risk_policy::RiskPolicy::default_policy("default");
    let mut override_policy = base.clone();
    override_policy.name = "request".to_string();
    if let Some(v) = args.get("max_position_weight").and_then(Value::as_f64) {
        override_policy.max_position_weight = v;
    }
    if let Some(v) = args.get("max_leverage").and_then(Value::as_f64) {
        override_policy.max_leverage = v;
    }
    if let Some(v) = args.get("max_drawdown_pct").and_then(Value::as_f64) {
        override_policy.max_drawdown_pct = v;
    }
    if let Some(v) = args.get("min_cash_reserve_pct").and_then(Value::as_f64) {
        override_policy.min_cash_reserve_pct = v;
    }
    if let Some(v) = args.get("allow_short").and_then(Value::as_bool) {
        override_policy.allow_short = v;
    }

    let effective = super::risk_policy::resolve_risk_policy("effective", &[base, override_policy]);
    let outcome = super::risk_policy::check_order_compliance(
        &effective,
        target_weight,
        gross_leverage,
        current_drawdown_pct,
        cash_reserve_pct,
        is_short,
    );
    Ok(json!({
        "allowed": outcome.allowed,
        "requires_approval": outcome.requires_approval,
        "violations": outcome.violations,
        "warnings": outcome.warnings,
        "effective_policy": {
            "name": outcome.effective_policy.name,
            "max_position_weight": outcome.effective_policy.max_position_weight,
            "max_leverage": outcome.effective_policy.max_leverage,
            "max_drawdown_pct": outcome.effective_policy.max_drawdown_pct,
            "approval_required_above_weight": outcome.effective_policy.approval_required_above_weight,
            "min_cash_reserve_pct": outcome.effective_policy.min_cash_reserve_pct,
            "allow_short": outcome.effective_policy.allow_short,
        }
    }))
}

fn global_process_manager() -> &'static std::sync::Mutex<super::processes::ProcessManager> {
    static MGR: std::sync::OnceLock<std::sync::Mutex<super::processes::ProcessManager>> =
        std::sync::OnceLock::new();
    MGR.get_or_init(|| std::sync::Mutex::new(super::processes::ProcessManager::new()))
}

fn execute_process_tool(
    workspace: &Path,
    args: &Value,
    allow_write: bool,
) -> Result<Value, String> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    let mut mgr = global_process_manager()
        .lock()
        .map_err(|_| "Process manager lock poisoned".to_owned())?;
    match action {
        "list" => Ok(json!({ "processes": mgr.list() })),
        "read" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            mgr.read_output(id)
        }
        "start" => {
            if !allow_write {
                return Err("Background process start denied: --allow-write is required".into());
            }
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            validate_command(cmd)?;
            let id = mgr.start(workspace, cmd)?;
            Ok(json!({ "id": id, "started": true }))
        }
        "write" => {
            if !allow_write {
                return Err("Background process write denied: --allow-write is required".into());
            }
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            let input = args.get("input").and_then(Value::as_str).unwrap_or("");
            mgr.write_input(id, input)?;
            Ok(json!({ "id": id, "written": true }))
        }
        "stop" => {
            if !allow_write {
                return Err("Background process stop denied: --allow-write is required".into());
            }
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            mgr.stop(id)
        }
        other => Err(format!("Unknown process action: {other}")),
    }
}

fn execute_lsp_tool(workspace: &Path, kind: &str, args: &Value) -> Result<Value, String> {
    let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
    let line = args.get("line").and_then(Value::as_u64).unwrap_or(0) as u32;
    let character = args.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
    let path = resolve_workspace_path(workspace, rel)?;
    let spec = super::lsp::server_for_path(&path)
        .ok_or_else(|| format!("No LSP server configured for `{rel}`"))?;
    let text = fs::read_to_string(&path).map_err(|e| format!("Failed to read `{rel}`: {e}"))?;
    super::lsp::with_pooled_client(workspace, &spec, |client| {
        client.sync_document(&path, spec.language_id, &text)?;
        match kind {
            "hover" => client.hover(&path, line, character),
            "definition" => client.definition(&path, line, character),
            "references" => client.references(&path, line, character),
            _ => Err(format!("Unknown LSP query: {kind}")),
        }
    })
}

fn run_checker(cwd: &Path, program: &str, args: &[&str], checker: &str) -> Option<Value> {
    let out = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()?;
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stdout}\n{stderr}");
    let items: Vec<String> = combined
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(40)
        .map(str::to_owned)
        .collect();
    Some(json!({
        "checker": checker,
        "exit_code": code,
        "clean": code == 0,
        "items": items,
    }))
}

fn execute_code_diagnostics(workspace: &Path, args: &Value) -> Result<Value, String> {
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".");
    let target = resolve_read_path(workspace, rel)?;
    let mut checks: Vec<Value> = Vec::new();
    let mut all_clean = true;

    if target.is_file() {
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let target_str = target.to_string_lossy().into_owned();
        match ext.as_str() {
            "py" => {
                let res = run_checker(workspace, "ruff", &["check", &target_str], "ruff")
                    .or_else(|| {
                        run_checker(
                            workspace,
                            "python3",
                            &["-m", "py_compile", &target_str],
                            "py_compile",
                        )
                    })
                    .ok_or_else(|| {
                        "No Python checker (ruff or python3) found on PATH".to_owned()
                    })?;
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
            "rs" => {
                let manifest_dir = target
                    .ancestors()
                    .find(|p| p.join("Cargo.toml").is_file())
                    .unwrap_or(workspace);
                let res = run_checker(
                    manifest_dir,
                    "cargo",
                    &["check", "--message-format=short"],
                    "cargo check",
                )
                .ok_or_else(|| "cargo not found on PATH".to_owned())?;
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
            "go" => {
                let dir = target.parent().unwrap_or(workspace);
                let res = run_checker(dir, "go", &["vet", "."], "go vet")
                    .ok_or_else(|| "go not found on PATH".to_owned())?;
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
            "ts" | "tsx" => {
                let dir = target
                    .ancestors()
                    .find(|p| p.join("tsconfig.json").is_file())
                    .unwrap_or(workspace);
                let res = run_checker(dir, "tsc", &["--noEmit"], "tsc")
                    .ok_or_else(|| "tsc not found on PATH".to_owned())?;
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
            other => {
                return Err(format!("No static checker configured for `.{other}`"));
            }
        }
    } else {
        let dir = &target;
        if dir.join("Cargo.toml").is_file() {
            if let Some(res) = run_checker(
                dir,
                "cargo",
                &["check", "--message-format=short"],
                "cargo check",
            ) {
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
        }
        if dir.join("go.mod").is_file() {
            if let Some(res) = run_checker(dir, "go", &["vet", "./..."], "go vet") {
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
        }
        if dir.join("tsconfig.json").is_file() {
            if let Some(res) = run_checker(dir, "tsc", &["--noEmit"], "tsc") {
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
        }
        if dir.join("pyproject.toml").is_file() || dir.join("ruff.toml").is_file() {
            if let Some(res) = run_checker(dir, "ruff", &["check", "."], "ruff") {
                all_clean &= res["clean"].as_bool().unwrap_or(false);
                checks.push(res);
            }
        }
        if checks.is_empty() {
            return Err(
                "No supported project manifest or checker found in target directory".into(),
            );
        }
    }

    Ok(json!({
        "path": target.to_string_lossy(),
        "clean": all_clean,
        "checks": checks,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportWriteMode {
    ReplaceWithCheckpoint,
    CreateNew,
}

fn persist_new_workbook(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or("XLSX output must have a parent directory")?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("Failed to stage new workbook: {e}"))?;
    pending
        .write_all(bytes)
        .map_err(|e| format!("Failed to stage new workbook: {e}"))?;
    pending
        .as_file()
        .sync_all()
        .map_err(|e| format!("Failed to sync new workbook: {e}"))?;
    pending
        .persist_noclobber(target)
        .map_err(|e| match e.error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "XLSX path already exists; choose a new file".to_owned()
            }
            _ => format!("Failed to publish new workbook: {}", e.error),
        })?;
    Ok(())
}

fn execute_office_export(
    workspace: &Path,
    kind: &str,
    args: &Value,
    allow_write: bool,
    mode: ExportWriteMode,
) -> Result<Value, String> {
    if !allow_write {
        return Err(format!(
            "export_{kind} denied: --allow-write is required for file modifications"
        ));
    }
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if rel.is_empty() {
        return Err(format!("export_{kind} requires `path`"));
    }
    let expected_ext = format!(".{kind}");
    if !rel.to_ascii_lowercase().ends_with(&expected_ext) {
        return Err(format!("export_{kind} path must end with {expected_ext}"));
    }
    let target = resolve_workspace_path(workspace, rel)?;
    if mode == ExportWriteMode::CreateNew && fs::symlink_metadata(&target).is_ok() {
        return Err("XLSX path already exists; choose a new file".into());
    }
    let (bytes, extra) = match kind {
        "xlsx" => {
            let (b, sheets, formulas) =
                super::office_write::build_xlsx_bytes(args, Some(workspace))?;
            (b, json!({ "sheets": sheets, "formulas": formulas }))
        }
        "docx" => {
            let b = super::office_write::build_docx_bytes(args, Some(workspace))?;
            (b, json!({}))
        }
        "pptx" => {
            let (b, slides) = super::office_write::build_pptx_bytes(args, Some(workspace))?;
            (b, json!({ "slides": slides }))
        }
        _ => return Err(format!("Unsupported office export: {kind}")),
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create parent dir: {e}"))?;
    }
    match mode {
        ExportWriteMode::CreateNew => persist_new_workbook(&target, &bytes)?,
        ExportWriteMode::ReplaceWithCheckpoint => {
            save_checkpoint(workspace, &target, rel);
            fs::write(&target, &bytes).map_err(|e| format!("Failed to write `{rel}`: {e}"))?;
        }
    }
    let mut out = json!({
        "path": target.to_string_lossy(),
        "bytes": bytes.len(),
    });
    if let (Some(obj), Some(ex)) = (out.as_object_mut(), extra.as_object()) {
        for (k, v) in ex {
            obj.insert(k.clone(), v.clone());
        }
    }
    Ok(out)
}

fn git_changed_files(workspace: &Path) -> Vec<String> {
    let Ok(out) = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(workspace)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let trimmed = line.get(3..)?.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        })
        .collect()
}

fn execute_verify_changes(workspace: &Path, args: &Value) -> Result<Value, String> {
    let mut targets: Vec<String> = args
        .get("paths")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if targets.is_empty() {
        targets = git_changed_files(workspace);
    }

    let (impact_summary, affected_tests) = if !targets.is_empty() {
        match aria_graph::project::compute_project_impact(workspace, &targets) {
            Ok(impact) => (impact.report_line, impact.tests),
            Err(_) => (String::new(), Vec::new()),
        }
    } else {
        (String::new(), Vec::new())
    };

    let py_tests: Vec<&str> = affected_tests
        .iter()
        .map(String::as_str)
        .filter(|t| t.ends_with(".py"))
        .collect();
    if !py_tests.is_empty() {
        let mut cmd_args = vec!["-m", "pytest", "-q"];
        cmd_args.extend(py_tests.iter().copied());
        for py in ["python3", "python"] {
            if let Ok(out) = Command::new(py)
                .args(&cmd_args)
                .current_dir(workspace)
                .output()
            {
                let code = out.status.code().unwrap_or(-1);
                let passed = code == 0;
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                return Ok(json!({
                    "targets": targets,
                    "impact_summary": impact_summary,
                    "affected_tests": affected_tests,
                    "runner": "pytest (targeted)",
                    "exit_code": code,
                    "passed": passed,
                    "output": combined.trim(),
                }));
            }
        }
    }

    let mut base = verify_workspace(workspace, py_tests.first().copied())?;
    if let Some(obj) = base.as_object_mut() {
        obj.insert("targets".into(), json!(targets));
        obj.insert("impact_summary".into(), json!(impact_summary));
        obj.insert("affected_tests".into(), json!(affected_tests));
    }
    Ok(base)
}

fn execute_simulate_action(workspace: &Path, args: &Value) -> Result<Value, String> {
    let mut targets: Vec<String> = Vec::new();
    if let Some(p) = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        targets.push(p.to_owned());
    }
    if let Some(arr) = args.get("paths").and_then(Value::as_array) {
        for item in arr {
            if let Some(p) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if !targets.iter().any(|t| t == p) {
                    targets.push(p.to_owned());
                }
            }
        }
    }
    if targets.is_empty() {
        return Err("simulate_action requires `path` or non-empty `paths`".into());
    }
    let impact = aria_graph::project::compute_project_impact(workspace, &targets)?;
    let fanout_count = impact.direct.len() + impact.indirect.len();
    let entries = super::world_model::load_world_transitions(&workspace.join(".aria"), 200);
    let stats = super::world_model::summarize_world_transitions(&entries);
    let code_stats = stats.get("code");
    let predicted_risk = super::world_model::predict_risk_tier(&targets, fanout_count, code_stats);
    let (empirical_success_rate, historical_samples) = code_stats
        .filter(|cs| cs.total > 0)
        .map(|cs| (cs.success_rate, cs.total))
        .unwrap_or((1.0, 0));
    Ok(json!({
        "targets": impact.targets,
        "unresolved": impact.unresolved,
        "direct": impact.direct,
        "indirect": impact.indirect,
        "tests": impact.tests,
        "services": impact.services,
        "breadth": impact.breadth,
        "report_line": impact.report_line,
        "fanout_count": fanout_count,
        "predicted_risk": predicted_risk,
        "empirical_success_rate": empirical_success_rate,
        "historical_samples": historical_samples,
    }))
}

fn execute_subagent_tool(
    workspace: &Path,
    args: &Value,
    allow_write: bool,
) -> Result<Value, String> {
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return Err("spawn_subagent requires a non-empty prompt".into());
    }
    let role = super::subagent::SubagentRole::from_str(
        args.get("role")
            .and_then(Value::as_str)
            .unwrap_or("research"),
    );
    let isolated_worktree = args
        .get("isolated_worktree")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if (role.allow_write() || isolated_worktree) && !allow_write {
        return Err("Subagent write/worktree mode denied: --allow-write is required".into());
    }
    let max_rounds = args.get("max_rounds").and_then(Value::as_u64).unwrap_or(4) as usize;
    let req = super::subagent::SubagentRequest {
        role,
        prompt: prompt.to_owned(),
        max_rounds,
        isolated_worktree,
    };
    let timeout = std::time::Duration::from_secs(60);
    let explicit_provider = args
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let provider_id = explicit_provider.clone().or_else(|| {
        std::env::var("ARIA_PROVIDER")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });
    if let Some(pid) = provider_id.as_deref() {
        if let Some(cloud_provider) = super::cloud::CloudProvider::from_id(pid) {
            if let Some(api_key) = cloud_provider.resolve_api_key() {
                let model = args
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        if explicit_provider.is_some() {
                            None
                        } else {
                            std::env::var("ARIA_MODEL")
                                .ok()
                                .filter(|s| !s.trim().is_empty())
                        }
                    })
                    .unwrap_or_else(|| cloud_provider.default_model().to_owned());
                let out = super::subagent::run_cloud_subagent(
                    cloud_provider,
                    &api_key,
                    &model,
                    workspace,
                    &req,
                    timeout,
                );
                return Ok(out.to_json());
            }
        }
    }

    let base_url = std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://localhost:11434".to_owned());
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("ARIA_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "qwen2.5-coder:7b".to_owned());
    let out = super::subagent::run_local_subagent(&base_url, &model, workspace, &req, timeout);
    Ok(out.to_json())
}

pub fn execute_tool(workspace: &Path, name: &str, args: &Value, allow_write: bool) -> Value {
    execute_tool_with_xlsx_write_mode(
        workspace,
        name,
        args,
        allow_write,
        ExportWriteMode::ReplaceWithCheckpoint,
    )
}

pub(super) fn execute_mcp_tool(
    workspace: &Path,
    name: &str,
    args: &Value,
    allow_write: bool,
) -> Value {
    execute_tool_with_xlsx_write_mode(
        workspace,
        name,
        args,
        allow_write,
        ExportWriteMode::CreateNew,
    )
}

fn execute_tool_with_xlsx_write_mode(
    workspace: &Path,
    name: &str,
    args: &Value,
    allow_write: bool,
    xlsx_write_mode: ExportWriteMode,
) -> Value {
    let started = std::time::Instant::now();
    match super::tool_policy::persistent_tool_policy_with_params(
        &workspace.join(".aria"),
        name,
        Some(args),
    ) {
        Ok(super::tool_policy::PolicyVerdict::Deny) => {
            return json!({ "ok": false, "error": format!("Tool `{name}` denied by tool_policy.json") });
        }
        Ok(super::tool_policy::PolicyVerdict::Ask) if !allow_write => {
            return json!({
                "ok": false,
                "error": format!("Tool `{name}` requires approval by tool_policy.json")
            });
        }
        Err(err) => {
            return json!({ "ok": false, "error": err });
        }
        _ => {}
    }
    let result = match name {
        "list_files" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or(".");
            list_files(workspace, rel, 200).map(|files| json!({ "files": files }))
        }
        "read_file" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let start = args.get("start_line").and_then(Value::as_u64).unwrap_or(1) as usize;
            let end = args.get("end_line").and_then(Value::as_u64).unwrap_or(0) as usize;
            read_file_slice(workspace, rel, start, end).map(|slice| {
                json!({
                    "content": slice.content,
                    "total_lines": slice.total_lines,
                    "truncated": slice.truncated,
                })
            })
        }
        "search_code" => {
            let query = args
                .get("query")
                .or_else(|| args.get("pattern"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let scope = args.get("path").and_then(Value::as_str);
            let glob = args.get("glob").and_then(Value::as_str);
            search_code(workspace, query, 50, scope, glob).map(|hits| json!({ "hits": hits }))
        }
        "write_file" => (|| -> Result<Value, String> {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            let mut result = write_file(workspace, rel, content, allow_write)?;
            let lower = rel.trim().to_ascii_lowercase();
            if [".obj", ".stl", ".gltf", ".glb"]
                .iter()
                .any(|ext| lower.ends_with(ext))
            {
                if let Ok(path) = resolve_read_path(workspace, rel) {
                    match aria_physical::asset_3d::inspect_3d_asset_json(&path) {
                        Ok(info) => {
                            let tris = info
                                .get("triangle_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            let watertight = info.get("is_watertight").and_then(Value::as_bool);
                            if tris == 0 {
                                result["mesh_warning"] = json!(
                                    "3D mesh has 0 triangles. For .obj files, faces must use 'f v1 v2 v3' with 1-based vertex indices (not 'e' or 0-based indices)."
                                );
                            } else if watertight == Some(false) {
                                result["mesh_warning"] = json!(format!(
                                    "3D mesh is not watertight (boundary_edges={}, non_manifold_edges={}). Repair winding/edges before 3D printing or volume estimation.",
                                    info.get("boundary_edge_count").and_then(Value::as_u64).unwrap_or(0),
                                    info.get("non_manifold_edge_count").and_then(Value::as_u64).unwrap_or(0)
                                ));
                            }
                            result["mesh_check"] = info;
                        }
                        Err(e) => {
                            result["mesh_warning"] =
                                json!(format!("3D mesh inspection failed: {e}"));
                        }
                    }
                }
            }
            if lower.ends_with(".html") || lower.ends_with(".htm") {
                let warnings = check_html_canvas_sanity(content);
                if !warnings.is_empty() {
                    result["html_warnings"] = json!(warnings);
                }
            }
            Ok(result)
        })(),
        "edit_file" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let old_s = args.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new_s = args.get("new_string").and_then(Value::as_str).unwrap_or("");
            let replace_all = args
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            edit_file(workspace, rel, old_s, new_s, allow_write, replace_all)
        }
        "multi_edit" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let edits = args
                .get("edits")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| {
                            (
                                item.get("old_string")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                item.get("new_string")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            multi_edit(workspace, rel, &edits, allow_write)
        }
        "run_command" => {
            let cmd = args.get("command").and_then(Value::as_str).unwrap_or("");
            run_command(workspace, cmd, allow_write)
        }
        "git_status" => git_status(workspace),
        "git_diff" => {
            let rel = args.get("path").and_then(Value::as_str);
            let staged = args.get("staged").and_then(Value::as_bool).unwrap_or(false);
            git_diff(workspace, rel, staged)
        }
        "glob" => {
            let pat = args.get("pattern").and_then(Value::as_str).unwrap_or("");
            glob_files(workspace, pat, 200).map(|files| json!({ "files": files }))
        }
        "project_scan" => project_scan(workspace),
        "git_log" => {
            let rel = args.get("path").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(15) as usize;
            git_log(workspace, rel, limit)
        }
        "find_symbol" => {
            let sym = args.get("symbol").and_then(Value::as_str).unwrap_or("");
            find_symbol(workspace, sym, 50).map(|hits| json!({ "hits": hits }))
        }
        "verify_workspace" => {
            let target = args.get("target").and_then(Value::as_str);
            verify_workspace(workspace, target)
        }
        "verify_changes" => execute_verify_changes(workspace, args),
        "repo_map" => {
            let max_files = args.get("max_files").and_then(Value::as_u64).unwrap_or(60) as usize;
            repo_map(workspace, max_files)
        }
        "restore_checkpoint" => restore_checkpoint(workspace),
        "list_checkpoints" => list_checkpoints(workspace),
        "git_worktree" => {
            let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
            let name = args.get("name").and_then(Value::as_str);
            git_worktree(workspace, action, name, allow_write)
        }
        "process" => execute_process_tool(workspace, args, allow_write),
        "lsp_hover" => execute_lsp_tool(workspace, "hover", args),
        "lsp_definition" => execute_lsp_tool(workspace, "definition", args),
        "lsp_references" => execute_lsp_tool(workspace, "references", args),
        "simulate_action" => execute_simulate_action(workspace, args),
        "solve_spatial_constraints" => aria_physical::spatial::solve_spatial_constraints(args),
        "inspect_3d_asset" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            if rel.trim().is_empty() {
                Err("inspect_3d_asset requires 'path' parameter".into())
            } else {
                resolve_read_path(workspace, rel)
                    .and_then(|path| aria_physical::asset_3d::inspect_3d_asset_json(&path))
            }
        }
        "smooth_trajectory" => (|| -> Result<Value, String> {
            let waypoints: Vec<[f64; 3]> =
                serde_json::from_value(args.get("waypoints").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|e| format!("invalid waypoints: {e}"))?;
            let limits: aria_physical::trajectory::KinematicLimits =
                serde_json::from_value(args.get("limits").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid limits: {e}"))?;
            let obstacles: Vec<aria_physical::safety::ObstacleCircle> =
                serde_json::from_value(args.get("obstacles").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|e| format!("invalid obstacles: {e}"))?;
            let report = aria_physical::trajectory::smooth_trajectory_kinematic(
                &waypoints, &limits, &obstacles,
            )?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        })(),
        "validate_velocity" => (|| -> Result<Value, String> {
            let pose: aria_physical::safety::Pose2D =
                serde_json::from_value(args.get("pose").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid pose: {e}"))?;
            let cmd: aria_physical::safety::Twist2D =
                serde_json::from_value(args.get("cmd").cloned().unwrap_or(Value::Null))
                    .map_err(|e| format!("invalid cmd: {e}"))?;
            let obstacles: Vec<aria_physical::safety::ObstacleCircle> =
                serde_json::from_value(args.get("obstacles").cloned().unwrap_or_else(|| json!([])))
                    .map_err(|e| format!("invalid obstacles: {e}"))?;
            let env: aria_physical::safety::SafetyEnvelope = match args.get("env") {
                Some(v) if !v.is_null() => {
                    serde_json::from_value(v.clone()).map_err(|e| format!("invalid env: {e}"))?
                }
                _ => aria_physical::safety::SafetyEnvelope::default(),
            };
            let verdict =
                aria_physical::safety::validate_velocity_command(pose, cmd, &obstacles, env);
            serde_json::to_value(verdict).map_err(|e| e.to_string())
        })(),
        "price_option" => super::quant_tools::execute_price_option(args),
        "optimize_portfolio" => super::quant_tools::execute_optimize_portfolio(args),
        "run_backtest" => super::quant_tools::execute_run_backtest(args),
        "dcf_valuation" => super::quant_tools::execute_dcf_valuation(args),
        "risk_metrics" => super::quant_tools::execute_risk_metrics(args),
        "wacc_valuation" => super::quant_tools::execute_wacc_valuation(args),
        "peer_comps" => super::quant_tools::execute_peer_comps(args),
        "risk_policy_check" => execute_risk_policy_check(args),
        "inspect_data" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            let max_rows = args
                .get("max_rows")
                .and_then(Value::as_u64)
                .unwrap_or(10_000) as usize;
            let head = args.get("head").and_then(Value::as_u64).unwrap_or(5) as usize;
            resolve_read_path(workspace, rel).and_then(|path| {
                super::data_inspect::inspect_data(workspace, &path, max_rows, head)
            })
        }
        "aggregate_data" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            resolve_read_path(workspace, rel)
                .and_then(|path| super::tabular_tool::aggregate_data_file(&path, args))
        }
        "export_xlsx" => {
            execute_office_export(workspace, "xlsx", args, allow_write, xlsx_write_mode)
        }
        "export_docx" => execute_office_export(
            workspace,
            "docx",
            args,
            allow_write,
            ExportWriteMode::ReplaceWithCheckpoint,
        ),
        "export_pptx" => execute_office_export(
            workspace,
            "pptx",
            args,
            allow_write,
            ExportWriteMode::ReplaceWithCheckpoint,
        ),
        "code_diagnostics" => execute_code_diagnostics(workspace, args),
        "spawn_subagent" => execute_subagent_tool(workspace, args, allow_write),
        "web_search" => execute_web_search(args),
        "web_fetch" => execute_web_fetch(args),
        "read_skill" => execute_read_skill(workspace, args),
        "compact" => {
            let mut messages = args
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .ok_or_else(|| "compact requires a messages array".to_owned());
            match messages {
                Ok(ref mut msgs) => {
                    let max_tokens = args
                        .get("max_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(16_384) as usize;
                    let keep_recent =
                        args.get("keep_recent").and_then(Value::as_u64).unwrap_or(8) as usize;
                    let compacted =
                        super::compact::compact_messages_if_needed(msgs, max_tokens, keep_recent);
                    Ok(json!({ "compacted": compacted, "messages": msgs }))
                }
                Err(e) => Err(e),
            }
        }
        other => Err(format!("Unknown native tool: {other}")),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if super::world_model::world_trajectories_enabled() {
        let (ok, exit_code, err_str) = match &result {
            Ok(data) => (
                true,
                data.get("exit_code").and_then(Value::as_i64),
                String::new(),
            ),
            Err(err) => (false, None, err.clone()),
        };
        super::world_model::record_world_transition(
            &workspace.join(".aria"),
            workspace,
            name,
            args.clone(),
            super::world_model::TransitionOutcome {
                ok,
                exit_code,
                error_summary: &err_str,
                elapsed_ms,
            },
        );
    }
    match result {
        Ok(data) => json!({ "ok": true, "data": data }),
        Err(err) => json!({ "ok": false, "error": err }),
    }
}

fn execute_read_skill(workspace: &Path, args: &Value) -> Result<Value, String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        let mut all = super::skills::discover_skills(workspace);
        for (builtin, _) in super::skills::builtin_ecosystem_skills() {
            if !all
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(&builtin.name))
            {
                all.push(builtin);
            }
        }
        let mut list: Vec<Value> = all
            .into_iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "scope": s.scope,
                    "path": s.path.to_string_lossy(),
                })
            })
            .collect();
        let mut mcp_reg = super::mcp::McpRegistry::load_from_workspace(workspace);
        for ms in mcp_reg.discover_mcp_skills() {
            list.push(json!({
                "name": ms.exposed_name,
                "description": ms.description,
                "scope": "mcp",
                "path": format!("mcp://{}/{}", ms.server, ms.name),
            }));
        }
        return Ok(json!({ "skills": list }));
    }
    let (info, content) = super::skills::load_skill_content(workspace, name)?;
    let allowed_tools = super::skills::read_skill_policy_tools(&info.path);
    Ok(json!({
        "name": info.name,
        "description": info.description,
        "scope": info.scope,
        "path": info.path.to_string_lossy(),
        "content": content,
        "allowed_tools": allowed_tools,
    }))
}

fn resolve_search_key(env_var: &str, provider: &str) -> Option<String> {
    if let Ok(v) = std::env::var(env_var) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if cfg!(test) {
        return None;
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    for dir in [".arthera", ".aria"] {
        let path = Path::new(&home).join(dir).join("providers.json");
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        for section in ["data", "llm"] {
            if let Some(entry) = val.get(section).and_then(|s| s.get(provider)) {
                if let Some(key) = entry
                    .get("api_key")
                    .and_then(Value::as_str)
                    .or_else(|| entry.as_str())
                {
                    if !key.trim().is_empty() {
                        return Some(key.trim().to_owned());
                    }
                }
            }
        }
    }
    None
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(12)))
        .build()
        .new_agent()
}

fn execute_web_search(args: &Value) -> Result<Value, String> {
    let query = args
        .get("query")
        .or_else(|| args.get("q"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if query.is_empty() {
        return Err("web_search requires a non-empty query".into());
    }
    let num = args
        .get("num_results")
        .or_else(|| args.get("max_results"))
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 10) as usize;
    let agent = http_agent();

    if let Some(key) = resolve_search_key("BRAVE_SEARCH_API_KEY", "brave") {
        let num_str = num.to_string();
        if let Ok(mut resp) = agent
            .get("https://api.search.brave.com/res/v1/web/search")
            .query("q", query)
            .query("count", &num_str)
            .header("Accept", "application/json")
            .header("X-Subscription-Token", &key)
            .call()
        {
            if let Ok(body) = resp.body_mut().read_to_string() {
                if let Ok(data) = serde_json::from_str::<Value>(&body) {
                    let results: Vec<Value> = data["web"]["results"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .take(num)
                                .map(|item| {
                                    json!({
                                        "title": item["title"].as_str().unwrap_or(""),
                                        "url": item["url"].as_str().unwrap_or(""),
                                        "snippet": item["description"].as_str().unwrap_or(""),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !results.is_empty() {
                        return Ok(
                            json!({ "query": query, "provider": "brave", "results": results }),
                        );
                    }
                }
            }
        }
    }

    if let Some(key) = resolve_search_key("TAVILY_API_KEY", "tavily") {
        let payload = json!({
            "api_key": key,
            "query": query,
            "max_results": num,
            "search_depth": "basic",
        })
        .to_string();
        if let Ok(mut resp) = agent
            .post("https://api.tavily.com/search")
            .header("Content-Type", "application/json")
            .send(payload)
        {
            if let Ok(body) = resp.body_mut().read_to_string() {
                if let Ok(data) = serde_json::from_str::<Value>(&body) {
                    let results: Vec<Value> = data["results"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .take(num)
                                .map(|item| {
                                    json!({
                                        "title": item["title"].as_str().unwrap_or(""),
                                        "url": item["url"].as_str().unwrap_or(""),
                                        "snippet": item["content"].as_str().unwrap_or("").chars().take(300).collect::<String>(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !results.is_empty() {
                        return Ok(
                            json!({ "query": query, "provider": "tavily", "results": results }),
                        );
                    }
                }
            }
        }
    }

    if let (Some(key), Some(cx)) = (
        resolve_search_key("GOOGLE_SEARCH_API_KEY", "google"),
        resolve_search_key("GOOGLE_SEARCH_ENGINE_ID", "google_cx"),
    ) {
        let num_str = num.to_string();
        if let Ok(mut resp) = agent
            .get("https://www.googleapis.com/customsearch/v1")
            .query("key", &key)
            .query("cx", &cx)
            .query("q", query)
            .query("num", &num_str)
            .call()
        {
            if let Ok(body) = resp.body_mut().read_to_string() {
                if let Ok(data) = serde_json::from_str::<Value>(&body) {
                    let results: Vec<Value> = data["items"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .take(num)
                                .map(|item| {
                                    json!({
                                        "title": item["title"].as_str().unwrap_or(""),
                                        "url": item["link"].as_str().unwrap_or(""),
                                        "snippet": item["snippet"].as_str().unwrap_or(""),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !results.is_empty() {
                        return Ok(
                            json!({ "query": query, "provider": "google", "results": results }),
                        );
                    }
                }
            }
        }
    }

    Err("No web search API key configured (set BRAVE_SEARCH_API_KEY, TAVILY_API_KEY, or GOOGLE_SEARCH_API_KEY + GOOGLE_SEARCH_ENGINE_ID).".into())
}

fn strip_html_to_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut skip_depth = 0usize;
    let lower = raw.to_ascii_lowercase();
    let bytes = raw.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if lower_bytes[i..].starts_with(b"<script") || lower_bytes[i..].starts_with(b"<style") {
            skip_depth = skip_depth.saturating_add(1);
            in_tag = true;
            i += 1;
            continue;
        }
        if lower_bytes[i..].starts_with(b"</script>") || lower_bytes[i..].starts_with(b"</style>") {
            skip_depth = skip_depth.saturating_sub(1);
        }
        let ch = raw[i..].chars().next().unwrap_or(' ');
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
            if skip_depth == 0 {
                out.push(' ');
            }
        } else if !in_tag && skip_depth == 0 {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn execute_web_fetch(args: &Value) -> Result<Value, String> {
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("web_fetch requires an http:// or https:// URL".into());
    }
    let max_chars = args
        .get("max_chars")
        .and_then(Value::as_u64)
        .unwrap_or(8000)
        .clamp(200, 32000) as usize;
    let agent = http_agent();
    let mut resp = agent
        .get(url)
        .header("User-Agent", "AriaCode/0.5")
        .call()
        .map_err(|e| format!("web_fetch failed: {e}"))?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Read body failed: {e}"))?;
    let text = if content_type.contains("html") || body.trim_start().starts_with('<') {
        strip_html_to_text(&body)
    } else {
        body
    };
    let truncated = text.chars().count() > max_chars;
    let snippet: String = text.chars().take(max_chars).collect();
    Ok(json!({
        "url": url,
        "status": status,
        "content_type": content_type,
        "truncated": truncated,
        "content": snippet,
    }))
}

fn check_html_canvas_sanity(content: &str) -> Vec<String> {
    let lower = content.to_ascii_lowercase();
    if !lower.contains("<canvas") {
        return Vec::new();
    }
    let mut warnings = Vec::new();
    if (lower.contains("function draw") || lower.contains("function render"))
        && !content.contains("requestAnimationFrame(")
    {
        warnings.push(
            "Canvas defines draw/render functions but never calls requestAnimationFrame().".into(),
        );
    }
    let mut rest = content;
    while let Some(pos) = rest.find("function ") {
        let after = &rest[pos + "function ".len()..];
        let name_end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        let name = &after[..name_end];
        if name.starts_with("update") && name.len() > "update".len() {
            let needle = format!("{name}(");
            if content.matches(&needle).count() < 2 {
                warnings.push(format!(
                    "Function `{name}()` is declared but never called in the animation loop."
                ));
            }
        }
        rest = &after[name_end..];
    }
    warnings
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_workbook_publication_never_clobbers_a_concurrent_winner() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("report.xlsx");
        let barrier = std::sync::Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| {
                barrier.wait();
                persist_new_workbook(&target, b"first")
            });
            let right = scope.spawn(|| {
                barrier.wait();
                persist_new_workbook(&target, b"second")
            });
            (left.join().unwrap(), right.join().unwrap())
        });
        let expected: &[u8] = match (left, right) {
            (Ok(()), Err(e)) => {
                assert!(e.contains("already exists"), "{e}");
                b"first"
            }
            (Err(e), Ok(())) => {
                assert!(e.contains("already exists"), "{e}");
                b"second"
            }
            outcomes => panic!("expected exactly one complete workbook: {outcomes:?}"),
        };
        assert_eq!(std::fs::read(&target).unwrap(), expected);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn xlsx_export_keeps_cached_formula_value_and_rejects_invalid_formula_before_writes() {
        let dir = tempfile::tempdir().unwrap();
        let workbook = |row: Value| {
            json!({
                "path": "reports/model.xlsx",
                "sheets": [{"name": "Model", "columns": ["Metric", "Value"], "rows": [["Total", row]]}]
            })
        };
        let bad = workbook(json!("=A1+#REF!"));
        let error = execute_office_export(
            dir.path(),
            "xlsx",
            &bad,
            true,
            ExportWriteMode::ReplaceWithCheckpoint,
        )
        .unwrap_err();
        assert!(
            error.contains("#REF!") && error.contains("row 1 col 2"),
            "{error}"
        );
        assert!(!dir.path().join("reports").exists());

        let good = workbook(json!({"formula": "=B2*2", "value": 1095.89}));
        execute_office_export(
            dir.path(),
            "xlsx",
            &good,
            true,
            ExportWriteMode::ReplaceWithCheckpoint,
        )
        .unwrap();
        let path = dir.path().join("reports/model.xlsx");
        let bytes = std::fs::read(&path).unwrap();
        let out = super::super::office_read::extract_office_text(&bytes, "xlsx").unwrap();
        assert!(out.contains("1095.89") && out.contains("B2*2"), "{out}");

        let bad_object = workbook(json!({"formula": "=SUM(1", "value": 1}));
        assert!(execute_office_export(
            dir.path(),
            "xlsx",
            &bad_object,
            true,
            ExportWriteMode::ReplaceWithCheckpoint
        )
        .unwrap_err()
        .contains("unbalanced parentheses"));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    use super::*;
    use tempfile::tempdir;

    #[test]
    fn confines_paths_inside_workspace() {
        let dir = tempdir().unwrap();
        assert!(resolve_workspace_path(dir.path(), "../../etc/passwd").is_err());
        assert!(resolve_workspace_path(dir.path(), "/etc/passwd").is_err());
        assert!(resolve_workspace_path(dir.path(), "src/main.rs").is_ok());
    }

    #[test]
    fn gates_writes_and_supports_read_search_edit() {
        let dir = tempdir().unwrap();
        let denied = write_file(dir.path(), "note.txt", "hello world", false);
        assert!(denied.is_err());

        assert!(write_file(dir.path(), "note.txt", "hello world", true).is_ok());
        assert!(edit_file(dir.path(), "note.txt", "world", "Aria", true, false).is_ok());
        let text = read_file(dir.path(), "note.txt", 1, 10).unwrap();
        assert!(text.contains("1: hello Aria"));

        let hits = search_code(dir.path(), "Aria", 10, None, None).unwrap();
        assert_eq!(hits, vec!["note.txt:1: hello Aria"]);
    }

    #[test]
    fn edit_requires_a_unique_match_and_multi_edit_is_atomic() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "note.txt", "alpha alpha\nbeta\n", true).unwrap();
        let ambiguous = edit_file(dir.path(), "note.txt", "alpha", "ALPHA", true, false);
        assert!(ambiguous.unwrap_err().contains("matched 2 times"));
        assert!(read_file(dir.path(), "note.txt", 1, 5)
            .unwrap()
            .contains("alpha alpha"));

        let replaced = edit_file(dir.path(), "note.txt", "alpha", "ALPHA", true, true).unwrap();
        assert_eq!(replaced["replacements"], 2);
        assert!(read_file(dir.path(), "note.txt", 1, 5)
            .unwrap()
            .contains("ALPHA ALPHA"));

        write_file(dir.path(), "note.txt", "alpha\nbeta\n", true).unwrap();
        let failed = multi_edit(
            dir.path(),
            "note.txt",
            &[
                ("alpha".into(), "ALPHA".into()),
                ("missing".into(), "x".into()),
            ],
            true,
        );
        assert!(failed.unwrap_err().contains("no changes written"));
        assert!(read_file(dir.path(), "note.txt", 1, 5)
            .unwrap()
            .contains("alpha"));

        let applied = multi_edit(
            dir.path(),
            "note.txt",
            &[
                ("alpha".into(), "ALPHA".into()),
                ("beta".into(), "BETA".into()),
            ],
            true,
        )
        .unwrap();
        assert_eq!(applied["replacements"], 2);
        let text = read_file(dir.path(), "note.txt", 1, 5).unwrap();
        assert!(text.contains("ALPHA"));
        assert!(text.contains("BETA"));
    }

    #[test]
    fn read_reports_truncation_and_search_is_scoped() {
        let dir = tempdir().unwrap();
        let body = (1..=250)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        write_file(dir.path(), "long.txt", &body, true).unwrap();
        let slice = read_file_slice(dir.path(), "long.txt", 1, 0).unwrap();
        assert!(slice.truncated);
        assert_eq!(slice.total_lines, 250);
        assert!(slice.content.contains("1: line 1"));
        assert!(!slice.content.contains("250: line 250"));

        for i in 0..520 {
            write_file(dir.path(), &format!("bulk/f{i:04}.txt"), "plain\n", true).unwrap();
        }
        write_file(
            dir.path(),
            "nested/hidden.rs",
            "fn unique_marker() {}\n",
            true,
        )
        .unwrap();
        let hits = search_code(dir.path(), "unique_marker", 10, None, None).unwrap();
        assert_eq!(hits.len(), 1);
        let missed = search_code(dir.path(), "unique_marker", 10, Some("bulk"), None).unwrap();
        assert!(missed.is_empty());
        let rust_only = search_code(dir.path(), "plain", 5, None, Some("*.rs")).unwrap();
        assert!(rust_only.is_empty());
    }

    #[test]
    fn enforces_command_policy_and_readonly_gating() {
        let dir = tempdir().unwrap();
        assert!(validate_command("/health").is_err());
        assert!(validate_command("rm -rf /").is_err());
        assert!(run_command(dir.path(), "echo hi", false).is_err());
        let ro = run_command(dir.path(), "pwd", false).unwrap();
        assert_eq!(ro["exit_code"], 0);
        let rw = run_command(dir.path(), "echo ok", true).unwrap();
        assert_eq!(rw["exit_code"], 0);
        assert_eq!(rw["stdout"].as_str().unwrap().trim(), "ok");
    }

    #[test]
    fn git_status_and_diff_work_in_git_repo() {
        let dir = tempdir().unwrap();
        assert!(Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());
        write_file(dir.path(), "a.txt", "hello\n", true).unwrap();
        let st = git_status(dir.path()).unwrap();
        assert!(st["status"].as_str().unwrap().contains("a.txt"));
        let df = git_diff(dir.path(), None, false).unwrap();
        assert!(df["diff"].as_str().is_some());
    }

    #[test]
    fn glob_matches_nested_and_basename_patterns() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "src/lib.rs", "pub fn x() {}", true).unwrap();
        write_file(dir.path(), "README.md", "# hi", true).unwrap();
        let rs = glob_files(dir.path(), "*.rs", 20).unwrap();
        assert_eq!(rs, vec!["src/lib.rs"]);
        let nested = glob_files(dir.path(), "src/*.rs", 20).unwrap();
        assert_eq!(nested, vec!["src/lib.rs"]);
        write_file(dir.path(), "root.rs", "fn main() {}", true).unwrap();
        let deep = glob_files(dir.path(), "**/*.rs", 20).unwrap();
        assert_eq!(deep, vec!["root.rs", "src/lib.rs"]);
    }

    #[test]
    fn project_scan_detects_manifests_and_counts_files() {
        let dir = tempdir().unwrap();
        write_file(
            dir.path(),
            "Cargo.toml",
            "[package]\nname = \"demo\"\n",
            true,
        )
        .unwrap();
        write_file(dir.path(), "src/main.rs", "fn main() {}\n", true).unwrap();
        let scan = project_scan(dir.path()).unwrap();
        assert_eq!(scan["project_types"], json!(["Rust"]));
        assert_eq!(scan["key_files"], json!(["Cargo.toml"]));
        assert_eq!(scan["sampled_files"], 2);
    }

    #[test]
    fn find_symbol_locates_rust_and_python_definitions() {
        let dir = tempdir().unwrap();
        write_file(
            dir.path(),
            "src/lib.rs",
            "pub struct AgentLoop;\npub fn run_agent() {}\n",
            true,
        )
        .unwrap();
        write_file(
            dir.path(),
            "app.py",
            "class AgentLoop:\n    pass\ndef run_agent_helper():\n    return run_agent()\n",
            true,
        )
        .unwrap();
        let structs = find_symbol(dir.path(), "AgentLoop", 10).unwrap();
        assert_eq!(structs.len(), 2);
        let funcs = find_symbol(dir.path(), "run_agent", 10).unwrap();
        assert_eq!(funcs.len(), 1);
        assert_eq!(
            funcs[0].replace('\\', "/"),
            "src/lib.rs:2: pub fn run_agent() {}"
        );
    }

    #[test]
    fn verify_workspace_reports_when_no_runner_exists() {
        let dir = tempdir().unwrap();
        let err = verify_workspace(dir.path(), None).unwrap_err();
        assert!(err.contains("No supported verification runner"));
    }

    #[test]
    fn checkpoint_and_repo_map_work_together() {
        let dir = tempdir().unwrap();
        write_file(dir.path(), "src/app.rs", "pub fn alpha() {}\n", true).unwrap();
        edit_file(dir.path(), "src/app.rs", "alpha", "beta", true, false).unwrap();
        assert!(read_file(dir.path(), "src/app.rs", 1, 5)
            .unwrap()
            .contains("beta"));

        let map = repo_map(dir.path(), 10).unwrap();
        let files = map["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["symbols"][0], "pub fn beta()");

        let restored = restore_checkpoint(dir.path()).unwrap();
        assert_eq!(restored["restored"], "src/app.rs");
        assert!(read_file(dir.path(), "src/app.rs", 1, 5)
            .unwrap()
            .contains("alpha"));
    }

    #[test]
    fn git_worktree_lists_creates_and_removes() {
        let dir = tempdir().unwrap();
        assert!(Command::new("git")
            .args(["init"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());
        assert!(Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());
        assert!(Command::new("git")
            .args(["config", "user.name", "Tester"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());
        write_file(dir.path(), "README.md", "# demo\n", true).unwrap();
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());
        assert!(Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(dir.path())
            .output()
            .unwrap()
            .status
            .success());

        assert!(git_worktree(dir.path(), "create", Some("feat1"), false).is_err());
        let created = git_worktree(dir.path(), "create", Some("feat1"), true).unwrap();
        assert_eq!(created["branch"], "aria-wt/feat1");
        let listed = git_worktree(dir.path(), "list", None, false).unwrap();
        assert!(listed["worktrees"].as_str().unwrap().contains("feat1"));
        let removed = git_worktree(dir.path(), "remove", Some("feat1"), true).unwrap();
        assert!(removed["removed"].as_str().unwrap().contains("feat1"));
    }

    #[test]
    fn exposes_process_and_lsp_tools_and_gates_process_start() {
        let schemas = tool_schemas();
        let names: Vec<&str> = schemas
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["function"]["name"].as_str())
            .collect();
        for expected in [
            "process",
            "lsp_hover",
            "lsp_definition",
            "lsp_references",
            "spawn_subagent",
            "web_search",
            "web_fetch",
        ] {
            assert!(names.contains(&expected), "missing schema for {expected}");
        }

        let dir = tempdir().unwrap();
        let ws_empty = execute_tool(dir.path(), "web_search", &json!({"query": ""}), false);
        assert_eq!(ws_empty["ok"], false);
        let wf_bad = execute_tool(
            dir.path(),
            "web_fetch",
            &json!({"url": "file:///etc/passwd"}),
            false,
        );
        assert_eq!(wf_bad["ok"], false);
        assert_eq!(
            strip_html_to_text("<html><style>body{}</style><body><h1>Hello</h1><script>x()</script><p>World</p></body></html>"),
            "Hello World"
        );
        let sub_denied = execute_tool(
            dir.path(),
            "spawn_subagent",
            &json!({"role": "coder", "prompt": "edit file"}),
            false,
        );
        assert_eq!(sub_denied["ok"], false);
        let denied = execute_tool(
            dir.path(),
            "process",
            &json!({"action": "start", "command": "echo hi"}),
            false,
        );
        assert_eq!(denied["ok"], false);

        let started = execute_tool(
            dir.path(),
            "process",
            &json!({"action": "start", "command": "echo hi_tool"}),
            true,
        );
        assert_eq!(started["ok"], true);
        let id = started["data"]["id"].as_str().unwrap().to_owned();
        let stopped = execute_tool(
            dir.path(),
            "process",
            &json!({"action": "stop", "id": id}),
            true,
        );
        assert_eq!(stopped["ok"], true);
    }

    #[test]
    fn read_skill_lists_and_loads_workspace_skills() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join(".claude").join("skills").join("release");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: release\ndescription: Release workflow\n---\nRun cargo test first.\n",
        )
        .unwrap();

        let listed = execute_tool(dir.path(), "read_skill", &json!({}), false);
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["data"]["skills"][0]["name"], "release");

        let loaded = execute_tool(dir.path(), "read_skill", &json!({"name": "release"}), false);
        assert_eq!(loaded["ok"], true);
        assert!(loaded["data"]["content"]
            .as_str()
            .unwrap()
            .contains("Run cargo test first."));
    }

    #[test]
    fn impact_structured_finds_importing_test_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pricing.py"), "def quote(): return 1\n").unwrap();
        fs::create_dir_all(dir.path().join("tests")).unwrap();
        fs::write(
            dir.path().join("tests/test_pricing.py"),
            "import pricing\ndef test_q(): assert pricing.quote() == 1\n",
        )
        .unwrap();

        let res = impact_structured(dir.path(), &["pricing.py".into()]).unwrap();
        let tests = res["tests"].as_array().unwrap();
        assert!(tests
            .iter()
            .any(|v| v.as_str() == Some("tests/test_pricing.py")));
        assert!(res["impact_summary"]
            .as_str()
            .unwrap()
            .contains("impact: 1 changed"));
    }

    #[test]
    fn restore_checkpoint_handles_b64_and_compact_tool_works() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let cp_dir = dir.path().join(".aria").join("checkpoints");
        fs::create_dir_all(&cp_dir).unwrap();
        let raw_bytes = b"line1\r\nline2\r\n";
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw_bytes);
        fs::write(
            cp_dir.join("history.json"),
            serde_json::to_string(
                &json!([{"path": "crlf.txt", "existed": true, "content_b64": b64}]),
            )
            .unwrap(),
        )
        .unwrap();
        fs::write(dir.path().join("crlf.txt"), "mutated").unwrap();

        let restored = restore_checkpoint(dir.path()).unwrap();
        assert_eq!(restored["restored"], "crlf.txt");
        assert_eq!(fs::read(dir.path().join("crlf.txt")).unwrap(), raw_bytes);

        let bin_path = dir.path().join("blob.bin");
        fs::write(&bin_path, [0xffu8, 0x00, 0xfe, 0x01]).unwrap();
        save_checkpoint(dir.path(), &bin_path, "blob.bin");
        fs::write(&bin_path, b"overwritten").unwrap();
        let listed = list_checkpoints(dir.path()).unwrap();
        assert_eq!(listed["count"], 1);
        assert_eq!(listed["checkpoints"][0]["kind"], "binary");
        let restored_bin = restore_checkpoint(dir.path()).unwrap();
        assert_eq!(restored_bin["restored"], "blob.bin");
        assert_eq!(fs::read(&bin_path).unwrap(), [0xffu8, 0x00, 0xfe, 0x01]);

        let mut msgs = Vec::new();
        for i in 0..12 {
            msgs.push(json!({"role": if i % 2 == 0 { "user" } else { "assistant" }, "content": "x".repeat(400)}));
        }
        let compacted = execute_tool(
            dir.path(),
            "compact",
            &json!({"messages": msgs, "max_tokens": 200, "keep_recent": 4}),
            false,
        );
        assert_eq!(compacted["ok"], true);
        assert_eq!(compacted["data"]["compacted"], true);
    }

    #[test]
    fn edit_file_tolerates_trailing_whitespace_only_when_unique() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.rs");
        fs::write(&file, "fn alpha() {   \n    let x = 1;\t\n}\n").unwrap();
        let ok = edit_file(
            dir.path(),
            "sample.rs",
            "fn alpha() {\n    let x = 1;\n}",
            "fn alpha() {\n    let x = 2;\n}",
            true,
            false,
        )
        .unwrap();
        assert_eq!(ok["replacements"], 1);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "fn alpha() {\n    let x = 2;\n}\n"
        );

        fs::write(&file, "let a = 1;  \nlet a = 1;\t\n").unwrap();
        let err = edit_file(
            dir.path(),
            "sample.rs",
            "let a = 1;",
            "let a = 2;",
            true,
            false,
        )
        .unwrap_err();
        assert!(err.contains("2 times"));
    }

    #[test]
    fn simulate_action_computes_cross_file_and_test_impact() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("core.py"),
            "def calc(x):\n    return x + 1\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("app.py"),
            "from core import calc\ndef run():\n    return calc(1)\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("test_app.py"),
            "from app import run\ndef test_run():\n    assert run() == 2\n",
        )
        .unwrap();

        let res = execute_tool(
            dir.path(),
            "simulate_action",
            &json!({"path": "core.py"}),
            false,
        );
        assert_eq!(res["ok"], true);
        let data = &res["data"];
        let direct = data["direct"].as_array().unwrap();
        let tests = data["tests"].as_array().unwrap();
        assert!(direct.iter().any(|v| v.as_str() == Some("app.py")));
        assert!(tests.iter().any(|v| v.as_str() == Some("test_app.py")));
        assert!(data["predicted_risk"].is_string());
        assert!(data["fanout_count"].is_u64());
    }

    #[test]
    fn code_diagnostics_reports_python_syntax_errors() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("broken.py");
        fs::write(&bad, "def broken(:\n    pass\n").unwrap();
        let res = execute_tool(
            dir.path(),
            "code_diagnostics",
            &json!({"path": "broken.py"}),
            false,
        );
        if res["ok"].as_bool() == Some(true) {
            assert_eq!(res["data"]["clean"], false);
        }
    }

    #[test]
    fn verify_changes_computes_affected_tests_for_targets() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("lib.py"),
            "def add(a, b):\n    return a + b\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("test_lib.py"),
            "from lib import add\ndef test_add():\n    assert add(1, 2) == 3\n",
        )
        .unwrap();
        let res = execute_tool(
            dir.path(),
            "verify_changes",
            &json!({"paths": ["lib.py"]}),
            false,
        );
        if res["ok"].as_bool() == Some(true) {
            let tests = res["data"]["affected_tests"].as_array().unwrap();
            assert!(tests.iter().any(|v| v.as_str() == Some("test_lib.py")));
        }
    }

    #[test]
    fn agent_finance_dispatch_preserves_method_and_provenance() {
        // A standalone aria-native build is allowed to omit the companion;
        // workspace and packaged runtime tests exercise the real binary.
        if super::super::quant_tools::find_quant_binary().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for (tool, method, input) in [
            (
                "dcf_valuation",
                "dcf",
                json!({"base_fcf": 100, "growth_rates": [0.08], "wacc": 0.10}),
            ),
            (
                "wacc_valuation",
                "wacc",
                json!({"risk_free_rate": 0.04, "beta": 1.2, "equity_risk_premium": 0.05,
                    "cost_of_debt": 0.06, "tax_rate": 0.25, "equity_value": 800}),
            ),
            (
                "peer_comps",
                "peer-comps",
                json!({"peers": [{"symbol": "A", "ev_ebitda": 12}], "target_ebitda": 80}),
            ),
            (
                "optimize_portfolio",
                "portfolio",
                json!({"assets": ["A", "B"], "returns": [0.08, 0.12],
                    "cov_matrix": [[0.04, 0.01], [0.01, 0.09]]}),
            ),
            (
                "risk_metrics",
                "risk-metrics",
                json!({"returns": [0.01, -0.02, 0.015, -0.005, 0.02]}),
            ),
        ] {
            let result = execute_tool(dir.path(), tool, &input, false);
            assert_eq!(result["ok"], true, "{tool}: {result}");
            assert_eq!(result["data"]["source"], "aria-quant");
            let provenance = &result["data"]["provenance"];
            assert_eq!(provenance["method"], method);
            assert_eq!(provenance["source"], "caller-supplied inputs");
            assert_eq!(provenance["market_quote"], false);
        }
    }

    #[test]
    fn agent_backtest_dispatch_keeps_fixture_output_and_provenance() {
        if super::super::quant_tools::find_quant_binary().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../quant/tests/fixtures/agent-backtest.json"
        ))
        .unwrap();
        for fixture in fixtures.as_array().unwrap() {
            let result = execute_tool(dir.path(), "run_backtest", &fixture["agent"], false);
            assert_eq!(result["ok"], true, "{}: {result}", fixture["name"]);
            let mut expected =
                super::super::quant_tools::run_native_quant_tool("backtest", &fixture["typed"])
                    .unwrap();
            let expected_fields = expected.as_object_mut().unwrap();
            let trades = expected_fields.remove("trades").unwrap();
            expected_fields.insert("recent_trades".into(), trades);
            expected_fields.insert("source".into(), json!("aria-quant"));
            assert_eq!(result["data"], expected, "{}", fixture["name"]);
        }
    }

    #[test]
    fn solve_spatial_constraints_tool_runs_via_execute_tool() {
        let dir = tempfile::tempdir().unwrap();
        let res = execute_tool(
            dir.path(),
            "solve_spatial_constraints",
            &json!({
                "operation": "inverse_kinematics_2d",
                "target": [0.5, 0.0],
                "link_lengths": [0.4, 0.4]
            }),
            false,
        );
        assert_eq!(res["ok"], true);
        assert_eq!(res["data"]["reachable"], true);
    }

    #[test]
    fn execute_tool_enforces_workspace_tool_policy_json() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".aria")).unwrap();
        fs::write(dir.path().join("secret.txt"), "top-secret").unwrap();
        fs::write(
            dir.path().join(".aria/tool_policy.json"),
            json!({ "denied": ["read_file(secret.txt)"] }).to_string(),
        )
        .unwrap();
        let denied = execute_tool(
            dir.path(),
            "read_file",
            &json!({"path": "secret.txt"}),
            true,
        );
        assert_eq!(denied["ok"], false);
        assert!(denied["error"].as_str().unwrap().contains("denied"));
    }

    #[test]
    fn risk_policy_check_tool_enforces_strictest_limits() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = execute_tool(
            dir.path(),
            "risk_policy_check",
            &json!({
                "target_weight": 0.30,
                "max_position_weight": 0.20,
                "is_short": true
            }),
            false,
        );
        assert_eq!(blocked["ok"], true);
        assert_eq!(blocked["data"]["allowed"], false);
        assert!(blocked["data"]["violations"].as_array().unwrap().len() >= 2);
    }

    #[test]
    fn detect_destructive_git_command_catches_direct_chained_and_shell_wrapped() {
        assert_eq!(
            detect_destructive_git_command("git reset --hard HEAD~1"),
            Some("git reset --hard")
        );
        assert_eq!(
            detect_destructive_git_command("git clean -fd"),
            Some("git clean")
        );
        assert_eq!(
            detect_destructive_git_command("git checkout -- src/main.rs"),
            Some("git checkout --")
        );
        assert_eq!(
            detect_destructive_git_command("git restore src/main.rs"),
            Some("git restore")
        );
        assert_eq!(
            detect_destructive_git_command("sh -c \"echo ok && git reset --hard\""),
            Some("git reset --hard")
        );
        assert_eq!(
            detect_destructive_git_command("bash -c 'git -C repo clean -fdx'"),
            Some("git clean")
        );
        // Safe git commands are not flagged.
        assert_eq!(detect_destructive_git_command("git status"), None);
        assert_eq!(detect_destructive_git_command("git clean -n"), None);
        assert_eq!(
            detect_destructive_git_command("git restore --staged foo.rs"),
            None
        );
        assert_eq!(
            detect_destructive_git_command("git checkout -b feat/new"),
            None
        );
    }

    #[test]
    fn managed_worktree_create_reuse_and_refuse_dirty_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        assert!(Command::new("git")
            .args(["init"])
            .current_dir(ws)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(ws)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(ws)
            .status()
            .unwrap()
            .success());
        fs::write(ws.join("README.md"), "hello\n").unwrap();
        assert!(Command::new("git")
            .args(["add", "."])
            .current_dir(ws)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(ws)
            .status()
            .unwrap()
            .success());

        let wt1 = ensure_managed_worktree(ws, Some("demo")).unwrap();
        assert!(!wt1.reused);
        assert_eq!(wt1.branch, "aria-wt/demo");
        assert!(wt1.path.is_dir());

        // Second call reuses existing worktree.
        let wt2 = ensure_managed_worktree(ws, Some("demo")).unwrap();
        assert!(wt2.reused);
        assert_eq!(wt2.path, wt1.path);

        // Dirty worktree refuses cleanup without force.
        fs::write(wt1.path.join("dirty.txt"), "uncommitted").unwrap();
        let err = remove_managed_worktree(ws, "demo", false).unwrap_err();
        assert!(err.contains("dirty"));

        // Clean worktree removes cleanly.
        fs::remove_file(wt1.path.join("dirty.txt")).unwrap();
        remove_managed_worktree(ws, "demo", false).unwrap();
        assert!(!wt1.path.exists());
    }

    #[test]
    fn check_html_canvas_sanity_catches_uncalled_updates_and_missing_raf() {
        let html = "<canvas id='c'></canvas><script>function draw(){ } function updateAvatar(){ } function updateWorker(){ } updateWorker();</script>";
        let warnings = check_html_canvas_sanity(html);
        assert!(warnings
            .iter()
            .any(|w| w.contains("requestAnimationFrame()")));
        assert!(warnings
            .iter()
            .any(|w| w.contains("updateAvatar()") && w.contains("never called")));
        assert!(!warnings.iter().any(|w| w.contains("updateWorker()")));
    }
}
