#![allow(dead_code)]

//! Content fingerprints for the acceptance gate.
//!
//! Ported from `go/runtime/acceptance_revision.go`. A passing command is not
//! evidence that it ran against the bytes still on disk. The snapshot is a
//! SHA-256 of each regular file, or a recorded absence.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const REVISION_MAX_PATHS: usize = 64;
pub const REVISION_MAX_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionEntry {
    pub path: String,
    pub state: String,
    pub sha256: String,
}

pub fn revision_input_list(value: Option<&Value>) -> Option<Vec<String>> {
    let Some(val) = value else {
        return Some(Vec::new());
    };
    let items = val.as_array()?;
    if items.len() > REVISION_MAX_PATHS {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str()?;
        if text.is_empty() || text.len() > 512 {
            return None;
        }
        out.push(text.to_string());
    }
    Some(out)
}

pub fn bound_revision_paths(paths: &[String], inputs: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(paths.len() + inputs.len());
    for p in paths.iter().chain(inputs.iter()) {
        if seen.insert(p.clone()) {
            out.push(p.clone());
        }
    }
    out
}

pub fn same_revision(a: &[RevisionEntry], b: &[RevisionEntry]) -> bool {
    a == b
}

pub fn fingerprint_paths(root: &Path, paths: &[String]) -> Option<Vec<RevisionEntry>> {
    if paths.is_empty() || paths.len() > REVISION_MAX_PATHS {
        return None;
    }
    let resolved_root = fs::canonicalize(root).ok()?;
    let mut out = Vec::with_capacity(paths.len());
    for value in paths {
        let rel = workspace_relative(&resolved_root, value)?;
        let entry = fingerprint_file(&resolved_root, &rel)?;
        out.push(entry);
    }
    Some(out)
}

pub fn workspace_relative(resolved_root: &Path, raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 512 {
        return None;
    }
    let candidate_str: String = if Path::new(raw).is_absolute() {
        let abs = fs::canonicalize(raw).ok()?;
        let rel = abs.strip_prefix(resolved_root).ok()?;
        rel.components()
            .filter_map(|c| match c {
                Component::Normal(os) => os.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/")
    } else {
        raw.to_string()
    };

    if candidate_str.contains('\\') || candidate_str.contains(':') {
        return None;
    }
    let parts: Vec<&str> = candidate_str.split('/').collect();
    if parts.is_empty() || parts.len() > 32 {
        return None;
    }
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return None;
        }
    }
    Some(parts.join("/"))
}

pub fn fingerprint_file(resolved_root: &Path, name: &str) -> Option<RevisionEntry> {
    let parts: Vec<&str> = name.split('/').collect();
    let mut current = resolved_root.to_path_buf();
    let mut last_meta = None;
    for (i, part) in parts.iter().enumerate() {
        current = current.join(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return None;
                }
                if i == parts.len() - 1 && !meta.file_type().is_file() {
                    return None;
                }
                if i < parts.len() - 1 && !meta.file_type().is_dir() {
                    return None;
                }
                last_meta = Some(meta);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Some(RevisionEntry {
                    path: name.to_string(),
                    state: "absent".to_string(),
                    sha256: String::new(),
                });
            }
            Err(_) => return None,
        }
    }
    let info = last_meta?;
    if info.len() > REVISION_MAX_BYTES {
        return None;
    }
    let mut file = fs::File::open(&current).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.file_type().is_file()
        || opened.len() != info.len()
        || opened.len() > REVISION_MAX_BYTES
    {
        return None;
    }
    let mut buf = Vec::with_capacity(info.len() as usize);
    (&mut file)
        .take(REVISION_MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > REVISION_MAX_BYTES || buf.len() as u64 != info.len() {
        return None;
    }
    let digest = Sha256::digest(&buf);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    Some(RevisionEntry {
        path: name.to_string(),
        state: "file".to_string(),
        sha256: hex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn fingerprints_regular_and_absent_files_and_rejects_escape() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), b"hello").expect("write a");
        let paths = vec!["a.txt".to_string(), "missing.txt".to_string()];
        let fp1 = fingerprint_paths(dir.path(), &paths).expect("fp1");
        let fp2 = fingerprint_paths(dir.path(), &paths).expect("fp2");
        assert!(same_revision(&fp1, &fp2));
        assert_eq!(fp1[0].state, "file");
        assert_eq!(fp1[1].state, "absent");

        fs::write(dir.path().join("a.txt"), b"changed").expect("rewrite a");
        let fp3 = fingerprint_paths(dir.path(), &paths).expect("fp3");
        assert!(!same_revision(&fp1, &fp3));

        assert!(fingerprint_paths(dir.path(), &["../secret.txt".to_string()]).is_none());
    }

    #[test]
    fn revision_input_list_validates_bounds() {
        assert_eq!(revision_input_list(None), Some(Vec::new()));
        assert_eq!(
            revision_input_list(Some(&json!(["a.rs", "b.rs"]))),
            Some(vec!["a.rs".to_string(), "b.rs".to_string()])
        );
        assert!(revision_input_list(Some(&json!([""]))).is_none());
    }
}
