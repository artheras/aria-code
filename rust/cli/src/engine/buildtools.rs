//! Native release archive packing, safe extraction, and onedir layout checks.
//!
//! Migrated from `go/buildtools/archive.go` and `go/buildtools/main.go`.
#![allow(dead_code)]

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tar::{Archive, Builder, EntryType};

pub const ARCHIVE_BYTE_LIMIT: u64 = 8 << 30;
pub const ARCHIVE_FILE_LIMIT: usize = 100_000;

fn normalize_archive_rel(path: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(p) => clean.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe archive path: {}", path.display()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("empty archive path".into());
    }
    Ok(clean)
}

fn within(parent: &Path, child: &Path) -> bool {
    child == parent || child.starts_with(parent)
}

/// Pack `source` directory into `<output_dir>/<source_name>.tar.gz` atomically.
pub fn pack_tar_gz(source: &Path, output_dir: &Path) -> Result<PathBuf, String> {
    let source = source
        .canonicalize()
        .map_err(|e| format!("cannot resolve source {}: {e}", source.display()))?;
    if !source.is_dir() {
        return Err(format!("not a build directory: {}", source.display()));
    }
    fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    let output_abs = output_dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve output {}: {e}", output_dir.display()))?;
    if within(&source, &output_abs) {
        return Err("archive output must be outside source".into());
    }

    let dir_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .ok_or("invalid source directory name")?;
    let final_path = output_abs.join(format!("{dir_name}.tar.gz"));

    let tmp_file = tempfile::Builder::new()
        .prefix(".aria-archive-")
        .tempfile_in(&output_abs)
        .map_err(|e| e.to_string())?;
    {
        let gz = GzEncoder::new(tmp_file.as_file(), Compression::default());
        let mut builder = Builder::new(gz);
        builder.follow_symlinks(false);
        builder
            .append_dir_all(dir_name, &source)
            .map_err(|e| format!("tar pack failed: {e}"))?;
        let gz = builder.into_inner().map_err(|e| e.to_string())?;
        gz.finish().map_err(|e| e.to_string())?;
    }

    tmp_file
        .persist(&final_path)
        .map_err(|e| format!("persist archive failed: {}", e.error))?;
    Ok(final_path)
}

/// Extract a `.tar.gz` archive into `dest_dir` using atomic staging and safety limits.
pub fn unpack_tar_gz(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    let dest_parent = dest_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dest_parent).map_err(|e| e.to_string())?;

    let stage = tempfile::Builder::new()
        .prefix(".aria-unpack-")
        .tempdir_in(dest_parent)
        .map_err(|e| e.to_string())?;

    let file = File::open(archive).map_err(|e| e.to_string())?;
    let gz = GzDecoder::new(file);
    let mut tar = Archive::new(gz);
    tar.set_preserve_permissions(true);

    let mut seen_paths = BTreeSet::new();
    let mut file_count: usize = 0;
    let mut byte_count: u64 = 0;
    let mut symlinks: Vec<(PathBuf, PathBuf)> = Vec::new();

    for entry_res in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        file_count += 1;
        if file_count > ARCHIVE_FILE_LIMIT {
            return Err(format!("archive exceeds {ARCHIVE_FILE_LIMIT} entry limit"));
        }

        let raw_rel = entry.path().map_err(|e| e.to_string())?.into_owned();
        let rel = normalize_archive_rel(&raw_rel)?;
        if !seen_paths.insert(rel.clone()) {
            return Err(format!("duplicate archive entry: {}", rel.display()));
        }

        let target = stage.path().join(&rel);
        let entry_type = entry.header().entry_type();
        match entry_type {
            EntryType::Directory => {
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            }
            EntryType::Regular => {
                let size = entry.header().size().map_err(|e| e.to_string())?;
                byte_count = byte_count
                    .checked_add(size)
                    .ok_or("archive size overflow")?;
                if byte_count > ARCHIVE_BYTE_LIMIT {
                    return Err("archive exceeds 8 GiB extraction limit".into());
                }
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                let mut out = File::create(&target).map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
                    if n == 0 {
                        break;
                    }
                    use std::io::Write;
                    out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                }
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777));
                }
            }
            EntryType::Symlink => {
                let link_target = entry
                    .link_name()
                    .map_err(|e| e.to_string())?
                    .ok_or("symlink missing link target")?
                    .into_owned();
                if link_target.is_absolute() {
                    return Err(format!(
                        "absolute symlink rejected: {}",
                        link_target.display()
                    ));
                }
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                #[cfg(unix)]
                std::os::unix::fs::symlink(&link_target, &target).map_err(|e| e.to_string())?;
                symlinks.push((rel, link_target));
            }
            other => {
                return Err(format!("unsupported archive entry type: {other:?}"));
            }
        }
    }

    // Validate all symlinks resolve strictly within the staged tree (no dangling/external escape).
    let stage_root = stage.path().canonicalize().map_err(|e| e.to_string())?;
    for (rel, _) in &symlinks {
        let resolved = stage_root
            .join(rel)
            .canonicalize()
            .map_err(|_| format!("dangling or unreadable symlink: {}", rel.display()))?;
        if !within(&stage_root, &resolved) {
            return Err(format!("symlink escapes archive root: {}", rel.display()));
        }
    }

    // Atomically swap into dest_dir.
    if dest_dir.exists() {
        fs::remove_dir_all(dest_dir).map_err(|e| e.to_string())?;
    }
    let persisted = stage.keep();
    fs::rename(&persisted, dest_dir).map_err(|e| e.to_string())?;
    Ok(())
}

/// Resolve the PyInstaller `_internal` contents directory or fallback to `onedir`.
pub fn contents_dir(onedir: &Path) -> PathBuf {
    let internal = onedir.join("_internal");
    if internal.is_dir() {
        internal
    } else {
        onedir.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_and_unpacks_tar_gz_preserving_files_and_rejecting_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dist_app");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(src.join("bin/hello.txt"), b"aria-release-ok").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("hello.txt", src.join("bin/link.txt")).unwrap();

        let out_dir = dir.path().join("release");
        let archive = pack_tar_gz(&src, &out_dir).unwrap();
        assert!(archive.is_file());

        let dest = dir.path().join("unpacked");
        unpack_tar_gz(&archive, &dest).unwrap();
        let extracted = dest.join("dist_app/bin/hello.txt");
        assert_eq!(fs::read(&extracted).unwrap(), b"aria-release-ok");
        #[cfg(unix)]
        assert_eq!(
            fs::read(dest.join("dist_app/bin/link.txt")).unwrap(),
            b"aria-release-ok"
        );

        assert!(normalize_archive_rel(Path::new("../escape")).is_err());
        assert!(normalize_archive_rel(Path::new("/etc/passwd")).is_err());
    }
}
