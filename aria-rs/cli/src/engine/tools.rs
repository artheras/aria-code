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

std::thread_local! {
    static CURRENT_CHECKPOINT_TURN: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static CURRENT_TOOL_CANCEL: std::cell::RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
        const { std::cell::RefCell::new(None) };
}

struct CheckpointTurnGuard(Option<String>);

impl Drop for CheckpointTurnGuard {
    fn drop(&mut self) {
        CURRENT_CHECKPOINT_TURN.with(|cell| {
            *cell.borrow_mut() = self.0.take();
        });
    }
}

struct ToolCancelGuard(Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

impl Drop for ToolCancelGuard {
    fn drop(&mut self) {
        CURRENT_TOOL_CANCEL.with(|cell| {
            *cell.borrow_mut() = self.0.take();
        });
    }
}

/// Generate a unique turn identifier for grouping checkpoints within one user turn.
pub fn next_checkpoint_turn_id() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("turn-{}-{seq}", std::process::id())
}

/// Bind an active turn cancellation flag so parallel subagents stop when the turn is cancelled.
pub fn with_tool_cancel_flag<R>(
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    f: impl FnOnce() -> R,
) -> R {
    let prev = CURRENT_TOOL_CANCEL.with(|cell| cell.borrow_mut().replace(flag));
    let _guard = ToolCancelGuard(prev);
    f()
}

fn current_tool_cancel_flag() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    CURRENT_TOOL_CANCEL
        .with(|cell| cell.borrow().clone())
        .unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)))
}

/// Tag all checkpoints saved inside `f` with `turn_id` so `/rewind turn` can revert them together.
#[allow(dead_code)]
pub fn with_checkpoint_turn<R>(turn_id: &str, f: impl FnOnce() -> R) -> R {
    let trimmed = turn_id.trim();
    let prev = CURRENT_CHECKPOINT_TURN.with(|cell| {
        cell.borrow_mut().replace(if trimmed.is_empty() {
            return None;
        } else {
            trimmed.to_owned()
        })
    });
    let _guard = CheckpointTurnGuard(prev);
    f()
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
    if let Some(tid) = CURRENT_CHECKPOINT_TURN.with(|cell| cell.borrow().clone()) {
        entry.insert("turn_id".into(), json!(tid));
    }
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
                "turn_id": entry.get("turn_id").cloned().unwrap_or(Value::Null),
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
    let multi = restore_checkpoints(workspace, 1)?;
    let first = multi["restored_items"]
        .as_array()
        .and_then(|a| a.first())
        .cloned()
        .ok_or_else(|| "No checkpoints available to rewind.".to_owned())?;
    Ok(json!({
        "restored": first["path"],
        "existed": first["existed"],
        "remaining": multi["remaining"],
    }))
}

/// Restore up to `steps` recent file edits/writes saved in `.aria/checkpoints/history.json`.
pub fn restore_checkpoints(workspace: &Path, steps: usize) -> Result<Value, String> {
    if steps == 0 {
        return Err("steps must be at least 1".into());
    }
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let history_path = base.join(".aria").join("checkpoints").join("history.json");
    let raw = fs::read_to_string(&history_path)
        .map_err(|_| "No checkpoints available to rewind.".to_owned())?;
    let mut stack: Vec<Value> = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if stack.is_empty() {
        return Err("No checkpoints available to rewind.".into());
    }
    let to_restore = steps.min(stack.len());
    let mut restored_items = Vec::with_capacity(to_restore);
    for _ in 0..to_restore {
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
        restored_items.push(json!({ "path": rel, "existed": existed }));
    }
    let _ = fs::write(
        &history_path,
        serde_json::to_string(&stack).unwrap_or_else(|_| "[]".into()),
    );
    Ok(json!({
        "count": restored_items.len(),
        "restored_items": restored_items,
        "remaining": stack.len(),
    }))
}

/// Restore all contiguous checkpoints belonging to the most recent `turn_id`.
/// Falls back to restoring 1 edit if the latest checkpoint has no `turn_id`.
pub fn restore_last_turn_checkpoints(workspace: &Path) -> Result<Value, String> {
    let base = workspace
        .canonicalize()
        .map_err(|e| format!("Invalid workspace: {e}"))?;
    let history_path = base.join(".aria").join("checkpoints").join("history.json");
    let raw = fs::read_to_string(&history_path)
        .map_err(|_| "No checkpoints available to rewind.".to_owned())?;
    let stack: Vec<Value> = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let last = stack
        .last()
        .ok_or_else(|| "No checkpoints available to rewind.".to_owned())?;
    let turn_id = last
        .get("turn_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let steps = if let Some(ref tid) = turn_id {
        stack
            .iter()
            .rev()
            .take_while(|entry| entry.get("turn_id").and_then(Value::as_str) == Some(tid.as_str()))
            .count()
    } else {
        1
    };
    let mut out = restore_checkpoints(workspace, steps)?;
    if let Value::Object(ref mut map) = out {
        map.insert("turn_id".into(), json!(turn_id));
    }
    Ok(out)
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

fn closest_match_hint(content: &str, old_text: &str, rel: &str) -> String {
    let needle_trimmed: Vec<&str> = old_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if needle_trimmed.is_empty() {
        return "Target text not found in file".into();
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut best_score = 0usize;
    let mut best_idx = 0usize;
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t == needle_trimmed[0] {
            let mut score = 1usize;
            for (offset, n) in needle_trimmed.iter().enumerate().skip(1) {
                if lines
                    .get(idx + offset)
                    .is_some_and(|cand| cand.trim() == *n)
                {
                    score += 1;
                }
            }
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }
    }
    let mut notes = Vec::new();
    if content.contains("\r\n") != old_text.contains("\r\n") {
        notes.push("line endings differ (CRLF vs LF)");
    }
    if best_score > 0 {
        let start = best_idx.saturating_sub(1);
        let end = (best_idx + needle_trimmed.len() + 1).min(lines.len());
        let snippet: String = lines[start..end]
            .iter()
            .enumerate()
            .map(|(i, l)| format!("{}: {l}", start + i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        let suffix = if notes.is_empty() {
            "indentation or whitespace may differ".to_owned()
        } else {
            notes.join("; ")
        };
        return format!(
            "Target text not found in {rel} ({suffix}). Closest lines {start_one}..={end}:\n{snippet}",
            start_one = start + 1
        );
    }
    if !notes.is_empty() {
        return format!("Target text not found in {rel} ({})", notes.join("; "));
    }
    "Target text not found in file".into()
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
        return Err(closest_match_hint(content, old_text, rel));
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
        0 => Err(closest_match_hint(content, old_text, rel)),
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
    let mut result = json!({
        "message": format!("Updated {rel}"),
        "replacements": count,
        "diff": change_preview(&content, &updated),
    });
    let suggested = super::auto_verify::plan_targeted_verification(&[rel]);
    if !suggested.is_empty() {
        result["suggested_verify"] = json!(suggested);
    }
    Ok(result)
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
    let mut result = json!({
        "message": format!("Applied {} edits to {rel}", edits.len()),
        "replacements": edits.len(),
        "diff": change_preview(&original, &updated),
    });
    let suggested = super::auto_verify::plan_targeted_verification(&[rel]);
    if !suggested.is_empty() {
        result["suggested_verify"] = json!(suggested);
    }
    Ok(result)
}

/// True when the workspace has a runner `verify_workspace` knows how to start.
pub fn has_verifier(workspace: &Path) -> bool {
    let Ok(base) = workspace.canonicalize() else {
        return false;
    };
    base.join("Cargo.toml").is_file()
        || base.join("aria-rs/Cargo.toml").is_file()
        || base.join("rust/Cargo.toml").is_file()
        || base.join("pyproject.toml").is_file()
        || base.join("pytest.ini").is_file()
        || base.join("tests").is_dir()
        || base.join("package.json").is_file()
        || base.join("go.mod").is_file()
        || base.join("pom.xml").is_file()
        || base.join("build.gradle").is_file()
        || base.join("build.gradle.kts").is_file()
        || base.join("Package.swift").is_file()
        || base.join("CMakeLists.txt").is_file()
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
    let network = super::sandbox::SandboxNetworkMode::from_env();
    let mut shell = super::sandbox::try_build_sandboxed_shell_command(&base, cmd, mode, network)?;
    let _allowlist_proxy = if network == super::sandbox::SandboxNetworkMode::Allowlist {
        let domains = super::sandbox::allowed_domains_from_env();
        if domains.is_empty() {
            return Err(
                "ARIA_SANDBOX_NETWORK=allowlist requires non-empty ARIA_SANDBOX_ALLOW_DOMAINS"
                    .into(),
            );
        }
        let proxy = super::sandbox_proxy::AllowlistProxy::start(domains)
            .map_err(|e| format!("Failed to start sandbox allowlist proxy: {e}"))?;
        let url = proxy.proxy_url();
        shell
            .env("HTTP_PROXY", &url)
            .env("HTTPS_PROXY", &url)
            .env("ALL_PROXY", &url)
            .env("http_proxy", &url)
            .env("https_proxy", &url)
            .env("all_proxy", &url)
            .env_remove("NO_PROXY")
            .env_remove("no_proxy");
        Some(proxy)
    } else {
        None
    };
    let output = shell.output().map_err(|e| format!("Spawn failed: {e}"))?;

    let cap = |bytes: &[u8]| -> String {
        let s = truncate_utf8(bytes, 16_384);
        super::redact::redact_secrets(&s)
    };
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = cap(&output.stdout);
    let stderr = cap(&output.stderr);
    let mut result = json!({
        "exit_code": exit_code,
        "stdout": stdout,
        "stderr": stderr,
    });
    if exit_code != 0 {
        let combined = if stderr.is_empty() {
            stdout.clone()
        } else if stdout.is_empty() {
            stderr.clone()
        } else {
            format!("{stdout}\n{stderr}")
        };
        let diags: Vec<Value> = super::auto_verify::parse_failure_diagnostics(&combined)
            .into_iter()
            .take(10)
            .map(|d| {
                json!({
                    "file": d.file,
                    "line": d.line,
                    "code": d.code,
                    "message": d.message,
                })
            })
            .collect();
        if !diags.is_empty() {
            result["diagnostics"] = Value::Array(diags);
        }
    }
    Ok(result)
}

pub(super) fn truncate_utf8(bytes: &[u8], limit: usize) -> String {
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

/// Run the workspace's detected test/verification command (Cargo, pytest, npm, Go, Maven, Gradle, Swift, or CMake/CTest).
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
    } else if base.join("aria-rs/Cargo.toml").is_file() {
        let mut a = vec![
            "test".into(),
            "--manifest-path".into(),
            "aria-rs/Cargo.toml".into(),
            "--quiet".into(),
        ];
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
    } else if base.join("pom.xml").is_file() {
        ("maven", "mvn", vec!["-q".into(), "test".into()])
    } else if base.join("build.gradle").is_file() || base.join("build.gradle.kts").is_file() {
        let prog = if base.join("gradlew").is_file() {
            "./gradlew"
        } else {
            "gradle"
        };
        ("gradle", prog, vec!["test".into(), "-q".into()])
    } else if base.join("Package.swift").is_file() {
        ("swift", "swift", vec!["test".into()])
    } else if base.join("CMakeLists.txt").is_file() {
        ("ctest", "ctest", vec!["--output-on-failure".into()])
    } else {
        return Err(
            "No supported verification runner detected (Cargo.toml, pyproject.toml/tests, package.json, go.mod, pom.xml, build.gradle(.kts), Package.swift, CMakeLists.txt)".into(),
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

#[cfg(test)]
use super::worktree::remove_managed_worktree;
pub use super::worktree::{ensure_managed_worktree, git_worktree};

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

pub use super::tool_schemas::tool_schemas;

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

fn run_single_subagent(
    workspace: &Path,
    req: &super::subagent::SubagentRequest,
    args: &Value,
    timeout: std::time::Duration,
) -> super::subagent::SubagentOutcome {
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
                return super::subagent::run_cloud_subagent(
                    cloud_provider,
                    &api_key,
                    &model,
                    workspace,
                    req,
                    timeout,
                );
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
    super::subagent::run_local_subagent(&base_url, &model, workspace, req, timeout)
}

fn execute_subagent_tool(
    workspace: &Path,
    args: &Value,
    allow_write: bool,
) -> Result<Value, String> {
    let timeout = std::time::Duration::from_secs(60);
    if let Some(tasks_val) = args.get("tasks") {
        let arr = tasks_val
            .as_array()
            .ok_or_else(|| "spawn_subagent 'tasks' must be an array".to_owned())?;
        if arr.is_empty() {
            return Err("spawn_subagent 'tasks' must not be empty".into());
        }
        if arr.len() > 8 {
            return Err("spawn_subagent supports at most 8 parallel tasks".into());
        }
        let mut reqs = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            let prompt = item
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if prompt.is_empty() {
                return Err(format!(
                    "spawn_subagent tasks[{idx}] requires a non-empty prompt"
                ));
            }
            let role = super::subagent::SubagentRole::from_str(
                item.get("role")
                    .or_else(|| args.get("role"))
                    .and_then(Value::as_str)
                    .unwrap_or("research"),
            );
            let isolated_worktree = item
                .get("isolated_worktree")
                .or_else(|| args.get("isolated_worktree"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if (role.allow_write() || isolated_worktree) && !allow_write {
                return Err(format!(
                    "Subagent write/worktree mode denied for tasks[{idx}]: --allow-write is required"
                ));
            }
            let max_rounds = item
                .get("max_rounds")
                .or_else(|| args.get("max_rounds"))
                .and_then(Value::as_u64)
                .unwrap_or(4) as usize;
            reqs.push(super::subagent::SubagentRequest {
                role,
                prompt: prompt.to_owned(),
                max_rounds,
                isolated_worktree,
            });
        }
        let max_concurrency = args
            .get("max_concurrency")
            .and_then(Value::as_u64)
            .unwrap_or(4) as usize;
        let cancel = current_tool_cancel_flag();
        let outcomes =
            super::subagent::run_subagents_parallel(&reqs, max_concurrency, cancel, |req, _| {
                run_single_subagent(workspace, req, args, timeout)
            });
        let results: Vec<Value> = outcomes.iter().map(|o| o.to_json()).collect();
        let summaries: Vec<String> = outcomes
            .iter()
            .map(|o| o.summary_for_parent(1200))
            .collect();
        return Ok(json!({
            "count": outcomes.len(),
            "results": results,
            "summaries": summaries,
        }));
    }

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
    let out = run_single_subagent(workspace, &req, args, timeout);
    Ok(out.to_json())
}

fn ensure_plan_mode_writable(rel: &str) -> Result<(), String> {
    if super::plan::is_plan_mode_write_locked() && !super::plan::is_plan_mode_writable_path(rel) {
        return Err(format!(
            "Plan Mode only allows writing Markdown files (.md/.markdown); blocked `{rel}`"
        ));
    }
    Ok(())
}

std::thread_local! {
    static SEEN_SCOPED_INSTRUCTIONS: std::cell::RefCell<Option<std::collections::HashSet<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

/// Enable per-turn/session deduplication for subdirectory instruction files (`ARIA.md` /
/// `AGENTS.override.md` / `AGENTS.md`) so reading multiple files in the same directory
/// only injects each instruction file once.
pub fn with_scoped_instructions_dedup<R>(f: impl FnOnce() -> R) -> R {
    let prev =
        SEEN_SCOPED_INSTRUCTIONS.with(|cell| cell.replace(Some(std::collections::HashSet::new())));
    struct Restore(Option<std::collections::HashSet<PathBuf>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SEEN_SCOPED_INSTRUCTIONS.with(|cell| {
                cell.replace(self.0.take());
            });
        }
    }
    let _restore = Restore(prev);
    f()
}

fn attach_scoped_instructions(workspace: &Path, rel: &str, out: &mut Value) {
    if rel.trim().is_empty() {
        return;
    }
    let scoped = super::skills::load_scoped_instructions(workspace, Path::new(rel));
    if scoped.is_empty() {
        return;
    }
    let ws_canon = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let items: Vec<Value> = scoped
        .into_iter()
        .filter(|(path, _)| {
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            SEEN_SCOPED_INSTRUCTIONS.with(|cell| {
                if let Some(seen) = cell.borrow_mut().as_mut() {
                    seen.insert(canon)
                } else {
                    true
                }
            })
        })
        .map(|(path, content)| {
            let display = path
                .strip_prefix(&ws_canon)
                .or_else(|_| path.strip_prefix(workspace))
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            json!({
                "path": display,
                "content": content,
            })
        })
        .collect();
    if items.is_empty() {
        return;
    }
    if let Some(obj) = out.as_object_mut() {
        obj.insert("scoped_instructions".into(), Value::Array(items));
    }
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
                let mut out = json!({
                    "content": slice.content,
                    "total_lines": slice.total_lines,
                    "truncated": slice.truncated,
                });
                attach_scoped_instructions(workspace, rel, &mut out);
                out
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
            ensure_plan_mode_writable(rel)?;
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            let mut result = write_file(workspace, rel, content, allow_write)?;
            let resolved = resolve_read_path(workspace, rel).ok();
            super::physical_tools::attach_post_write_asset_checks(
                rel,
                content,
                resolved.as_deref(),
                &mut result,
            );
            Ok(result)
        })(),
        "edit_file" => (|| -> Result<Value, String> {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            ensure_plan_mode_writable(rel)?;
            let old_s = args.get("old_string").and_then(Value::as_str).unwrap_or("");
            let new_s = args.get("new_string").and_then(Value::as_str).unwrap_or("");
            let replace_all = args
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut result = edit_file(workspace, rel, old_s, new_s, allow_write, replace_all)?;
            if let Ok(resolved) = resolve_read_path(workspace, rel) {
                if let Ok(updated) = fs::read_to_string(&resolved) {
                    super::physical_tools::attach_post_write_asset_checks(
                        rel,
                        &updated,
                        Some(&resolved),
                        &mut result,
                    );
                }
            }
            attach_scoped_instructions(workspace, rel, &mut result);
            Ok(result)
        })(),
        "multi_edit" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            if let Err(err) = ensure_plan_mode_writable(rel) {
                return json!({ "ok": false, "error": err });
            }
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
        "restore_checkpoint" => {
            if args.get("scope").and_then(Value::as_str) == Some("turn") {
                restore_last_turn_checkpoints(workspace)
            } else {
                let steps = args.get("steps").and_then(Value::as_u64).unwrap_or(1) as usize;
                if steps <= 1 {
                    restore_checkpoint(workspace)
                } else {
                    restore_checkpoints(workspace, steps)
                }
            }
        }
        "list_checkpoints" => list_checkpoints(workspace),
        "research_brief" => (|| -> Result<Value, String> {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .trim()
                .to_ascii_lowercase();
            match action.as_str() {
                "list" => Ok(json!({
                    "briefs": super::research_brief::list_research_briefs(workspace),
                })),
                "load" => {
                    let slug = args.get("slug").and_then(Value::as_str).unwrap_or("");
                    let content = super::research_brief::load_research_brief(workspace, slug)?;
                    Ok(json!({ "slug": slug, "content": content }))
                }
                "save" => {
                    if !allow_write {
                        return Err("research_brief save denied: --allow-write is required".into());
                    }
                    let str_list = |key: &str| -> Vec<String> {
                        args.get(key)
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    let brief = super::research_brief::ResearchBrief {
                        slug: args
                            .get("slug")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        title: args
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        goal: args
                            .get("goal")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        findings: str_list("findings"),
                        sources: str_list("sources"),
                        open_questions: str_list("open_questions"),
                        decision: args
                            .get("decision")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    };
                    let path = super::research_brief::save_research_brief(workspace, &brief)?;
                    Ok(json!({
                        "saved": path.to_string_lossy(),
                        "slug": super::research_brief::sanitize_slug(&brief.slug)?,
                    }))
                }
                other => Err(format!(
                    "Unknown research_brief action `{other}` (expected list, load, save)"
                )),
            }
        })(),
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
        "solve_spatial_constraints" => {
            super::physical_tools::execute_solve_spatial_constraints(args)
        }
        "inspect_3d_asset" => {
            let rel = args.get("path").and_then(Value::as_str).unwrap_or("");
            if rel.trim().is_empty() {
                Err("inspect_3d_asset requires 'path' parameter".into())
            } else {
                resolve_read_path(workspace, rel)
                    .and_then(|path| super::physical_tools::execute_inspect_3d_asset(&path))
            }
        }
        "generate_primitive_mesh" => {
            let rel = args
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match rel {
                Some(r) => resolve_workspace_path(workspace, r).and_then(|p| {
                    super::physical_tools::execute_generate_primitive_mesh(
                        args,
                        Some(&p),
                        allow_write,
                    )
                }),
                None => {
                    super::physical_tools::execute_generate_primitive_mesh(args, None, allow_write)
                }
            }
        }
        "smooth_trajectory" => super::physical_tools::execute_smooth_trajectory(args),
        "validate_velocity" => super::physical_tools::execute_validate_velocity(args),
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
    let mut out = match result {
        Ok(data) => json!({ "ok": true, "data": data }),
        Err(err) => json!({ "ok": false, "error": err }),
    };
    if let Some(hint) = recovery_hint_for_tool(name, &out) {
        out["hint"] = json!(hint);
    }
    out
}

fn recovery_hint_for_tool(name: &str, out: &Value) -> Option<&'static str> {
    let ok = out.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok && matches!(name, "edit_file" | "multi_edit") {
        let err = out
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if err.contains("not unique") || err.contains("multiple") || err.contains("occurrences") {
            return Some(
                "Target text matched multiple locations. Re-read with read_file and include more surrounding context lines, or use multi_edit.",
            );
        }
        if err.contains("not found") || err.contains("did not match") || err.contains("no match") {
            return Some(
                "Target text did not match the current file. Re-read the target region with read_file to verify exact whitespace and indentation before retrying.",
            );
        }
    }
    if name == "run_command" {
        let exit_code = out
            .pointer("/data/exit_code")
            .and_then(Value::as_i64)
            .or_else(|| out.get("exit_code").and_then(Value::as_i64));
        if exit_code.is_some_and(|code| code != 0) {
            return Some(
                "Command exited non-zero. Fix the first reported error before making speculative edits, then re-run only the narrowest failing check first.",
            );
        }
    }
    None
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

#[cfg(test)]
use super::web_tools::strip_html_to_text;
use super::web_tools::{execute_web_fetch, execute_web_search};

#[cfg(test)]
mod tests;
