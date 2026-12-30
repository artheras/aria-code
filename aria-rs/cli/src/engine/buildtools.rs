//! Native release archive packing, safe extraction, and onedir layout checks.
//!
//! Migrated from `go/buildtools/archive.go` and `go/buildtools/main.go`.
#![allow(dead_code)]

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use tar::{Archive, Builder, EntryType};

pub const ARCHIVE_BYTE_LIMIT: u64 = 8 << 30;
pub const ARCHIVE_FILE_LIMIT: usize = 100_000;
pub const PLATFORM_KEYS: &[&str] = &[
    "darwin-arm64",
    "darwin-x64",
    "linux-x64",
    "linux-arm64",
    "win32-x64",
];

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
    unpack_tar_gz_opts(archive, dest_dir, false).map(|_| ())
}

fn copy_dir_deref(
    src: &Path,
    dst: &Path,
    root: &Path,
    files: &mut usize,
    bytes: &mut u64,
    active: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let real = src.canonicalize().map_err(|e| e.to_string())?;
    if !within(root, &real) {
        return Err(format!("symlink target escapes root: {}", src.display()));
    }
    if !active.insert(real.clone()) {
        return Err(format!("symlink cycle detected at {}", src.display()));
    }
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(&real).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let child_src = entry.path();
        let child_dst = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&child_src).map_err(|e| e.to_string())?;
        *files += 1;
        if *files > ARCHIVE_FILE_LIMIT {
            return Err(format!("dereference exceeds {ARCHIVE_FILE_LIMIT} entries"));
        }
        let resolved = child_src.canonicalize().map_err(|e| e.to_string())?;
        if !within(root, &resolved) {
            return Err(format!(
                "symlink target escapes root: {}",
                child_src.display()
            ));
        }
        if resolved.is_dir() {
            copy_dir_deref(&resolved, &child_dst, root, files, bytes, active)?;
        } else {
            let size = fs::metadata(&resolved).map_err(|e| e.to_string())?.len();
            *bytes = bytes.checked_add(size).ok_or("archive size overflow")?;
            if *bytes > ARCHIVE_BYTE_LIMIT {
                return Err("dereference exceeds 8 GiB limit".into());
            }
            if let Some(p) = child_dst.parent() {
                fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            if meta.file_type().is_symlink() || child_dst != resolved {
                fs::copy(&resolved, &child_dst).map_err(|e| e.to_string())?;
            }
        }
    }
    active.remove(&real);
    Ok(())
}

/// Extract a `.tar.gz` archive into `dest_dir`, returning the single root entry path inside `dest_dir`.
pub fn unpack_tar_gz_opts(
    archive: &Path,
    dest_dir: &Path,
    dereference: bool,
) -> Result<PathBuf, String> {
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
        let link_path = stage_root.join(rel);
        let resolved = link_path
            .canonicalize()
            .map_err(|_| format!("dangling or unreadable symlink: {}", rel.display()))?;
        if !within(&stage_root, &resolved) {
            return Err(format!("symlink escapes archive root: {}", rel.display()));
        }
        if dereference {
            let _ = fs::remove_file(&link_path);
            if resolved.is_dir() {
                let mut active = BTreeSet::new();
                copy_dir_deref(
                    &resolved,
                    &link_path,
                    &stage_root,
                    &mut file_count,
                    &mut byte_count,
                    &mut active,
                )?;
            } else {
                let size = fs::metadata(&resolved).map_err(|e| e.to_string())?.len();
                byte_count = byte_count
                    .checked_add(size)
                    .ok_or("archive size overflow")?;
                if byte_count > ARCHIVE_BYTE_LIMIT {
                    return Err("dereference exceeds 8 GiB limit".into());
                }
                fs::copy(&resolved, &link_path).map_err(|e| e.to_string())?;
            }
        }
    }

    let mut top_entries = Vec::new();
    for entry in fs::read_dir(stage.path()).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        top_entries.push(entry.file_name());
    }
    let root_name = if top_entries.len() == 1 {
        Some(top_entries[0].clone())
    } else {
        None
    };

    // Atomically swap into dest_dir.
    if dest_dir.exists() {
        fs::remove_dir_all(dest_dir).map_err(|e| e.to_string())?;
    }
    let persisted = stage.keep();
    fs::rename(&persisted, dest_dir).map_err(|e| e.to_string())?;
    Ok(match root_name {
        Some(name) => dest_dir.join(name),
        None => dest_dir.to_path_buf(),
    })
}

fn build_single_platform_package(
    key: &str,
    version: &str,
    archive: &Path,
    output_dir: &Path,
    mcp: bool,
) -> Result<PathBuf, String> {
    let (platform, arch) = key
        .split_once('-')
        .ok_or_else(|| format!("invalid platform key: {key}"))?;
    let (suffix, name, kind) = if mcp {
        (format!("mcp-{key}"), "aria-code-mcp-bin", "MCP server")
    } else {
        (key.to_owned(), "aria-code-bin", "CLI")
    };
    let pkg = output_dir.join(format!("aria-code-{suffix}"));
    let bin_dir = pkg.join("bin");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    let app = unpack_tar_gz_opts(archive, &bin_dir, true)?;
    let app_base = app.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if app_base != name {
        return Err(format!("archive root {app_base}; expected {name}"));
    }
    let exe = if platform == "win32" {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    let target = app.join(&exe);
    if !target.is_file() {
        return Err(format!("expected executable file: {}", target.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::metadata(&target)
            .map_err(|e| e.to_string())?
            .permissions();
        fs::set_permissions(&target, fs::Permissions::from_mode(perms.mode() | 0o111))
            .map_err(|e| e.to_string())?;
    }
    let meta = json!({
        "name": format!("@artheras/aria-code-{suffix}"),
        "version": version,
        "description": format!("aria-code {kind} binary for {key}"),
        "license": "Apache-2.0",
        "os": [platform],
        "cpu": [arch],
        "files": ["bin/"],
    });
    let mut formatted = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
    formatted.push('\n');
    fs::write(pkg.join("package.json"), formatted).map_err(|e| e.to_string())?;
    Ok(pkg)
}

/// Build `@artheras/aria-code-*` npm platform packages from matching CLI and MCP archive maps.
pub fn build_platform_packages(
    version: &str,
    cli: &BTreeMap<String, PathBuf>,
    mcp: &BTreeMap<String, PathBuf>,
    output_dir: &Path,
) -> Result<usize, String> {
    if version.trim().is_empty() || cli.is_empty() || cli.len() != mcp.len() {
        return Err("version and matching nonempty CLI/MCP platform sets are required".into());
    }
    for key in cli.keys() {
        if !PLATFORM_KEYS.contains(&key.as_str()) {
            return Err(format!("unknown platform key: {key}"));
        }
        if !mcp.contains_key(key) {
            return Err("CLI and MCP platform sets must match".into());
        }
    }
    fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    let staging = tempfile::Builder::new()
        .prefix(".aria-packages-")
        .tempdir_in(output_dir)
        .map_err(|e| e.to_string())?;
    let mut prepared = Vec::new();
    for key in cli.keys() {
        prepared.push(build_single_platform_package(
            key,
            version,
            &cli[key],
            staging.path(),
            false,
        )?);
        prepared.push(build_single_platform_package(
            key,
            version,
            &mcp[key],
            staging.path(),
            true,
        )?);
    }
    for pkg in &prepared {
        let name = pkg.file_name().ok_or("invalid staged package name")?;
        let dest = output_dir.join(name);
        if dest.exists() {
            fs::remove_dir_all(&dest).map_err(|e| e.to_string())?;
        }
        fs::rename(pkg, &dest).map_err(|e| e.to_string())?;
    }
    Ok(prepared.len())
}

pub fn run_buildtools_cli(args: &[String]) -> Result<String, String> {
    match args {
        [sub, src, out] if sub == "pack" => {
            let path = pack_tar_gz(Path::new(src), Path::new(out))?;
            Ok(path.display().to_string())
        }
        [sub, flag, archive, dest] if sub == "unpack" && flag == "--dereference" => {
            let root = unpack_tar_gz_opts(Path::new(archive), Path::new(dest), true)?;
            Ok(root.display().to_string())
        }
        [sub, archive, dest] if sub == "unpack" => {
            let root = unpack_tar_gz_opts(Path::new(archive), Path::new(dest), false)?;
            Ok(root.display().to_string())
        }
        [sub, onedir] if sub == "verify" => verify_onedir(Path::new(onedir)),
        [sub, rest @ ..] if sub == "packages" => {
            let mut version = String::new();
            let mut out = PathBuf::new();
            let mut cli = BTreeMap::new();
            let mut mcp = BTreeMap::new();
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--version" if i + 1 < rest.len() => {
                        version = rest[i + 1].clone();
                        i += 2;
                    }
                    "--out" if i + 1 < rest.len() => {
                        out = PathBuf::from(&rest[i + 1]);
                        i += 2;
                    }
                    "--binary" if i + 1 < rest.len() => {
                        let (k, v) = rest[i + 1]
                            .split_once('=')
                            .ok_or("expected platform=archive for --binary")?;
                        cli.insert(k.to_owned(), PathBuf::from(v));
                        i += 2;
                    }
                    "--mcp" if i + 1 < rest.len() => {
                        let (k, v) = rest[i + 1]
                            .split_once('=')
                            .ok_or("expected platform=archive for --mcp")?;
                        mcp.insert(k.to_owned(), PathBuf::from(v));
                        i += 2;
                    }
                    other => return Err(format!("unexpected packages argument: {other}")),
                }
            }
            if out.as_os_str().is_empty() {
                return Err("packages requires --out DIR".into());
            }
            let count = build_platform_packages(&version, &cli, &mcp, &out)?;
            Ok(format!("Built {count} platform package(s) in {}", out.display()))
        }
        _ => Err("Usage: buildtools <pack SOURCE OUT | unpack [--dereference] ARCHIVE DEST | verify ONEDIR | packages --version V --out DIR --binary P=A --mcp P=A>".into()),
    }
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

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

/// Build an isolated environment for release smoke-testing without leaking host state.
pub fn verification_env(temp: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            !(up.starts_with("ARIA_")
                || up == "PYTHONPATH"
                || up == "PYTHONHOME"
                || up == "HOME"
                || up == "USERPROFILE"
                || up == "XDG_CONFIG_HOME"
                || up == "XDG_DATA_HOME"
                || up == "APPDATA"
                || up == "LOCALAPPDATA")
        })
        .collect();
    let temp_str = temp.display().to_string();
    let state_str = temp.join("state").display().to_string();
    for (k, v) in [
        ("ARIA_HOME", state_str),
        ("HOME", temp_str.clone()),
        ("USERPROFILE", temp_str.clone()),
        ("XDG_CONFIG_HOME", temp_str.clone()),
        ("XDG_DATA_HOME", temp_str.clone()),
        ("APPDATA", temp_str.clone()),
        ("LOCALAPPDATA", temp_str),
        ("ARIA_OFFLINE", "1".to_owned()),
        ("ARIA_THEME", "dark".to_owned()),
    ] {
        env.push((k.to_owned(), v));
    }
    env
}

fn run_verification_cmd(
    cwd: &Path,
    env: &[(String, String)],
    binary: &Path,
    args: &[&str],
) -> Result<String, String> {
    let mut cmd = std::process::Command::new(binary);
    cmd.args(args).current_dir(cwd).env_clear();
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("{} {args:?}: {e}", binary.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{} {args:?}: exited with {}: {}",
            binary.display(),
            output.status,
            stderr.trim()
        ));
    }
    if output.stdout.len() > (1 << 20) {
        return Err(format!(
            "{} exceeded smoke-test output limit",
            binary.display()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Smoke-test a packaged onedir distribution in an isolated temporary state directory.
pub fn verify_onedir(directory: &Path) -> Result<String, String> {
    let root = directory
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", directory.display()))?;
    let frontend = root.join(exe_name("aria-code-bin"));
    let worker = root.join(exe_name("aria-code-worker"));
    let base_helper = contents_dir(&root).join(exe_name("aria-native"));
    let engine = root.join(exe_name("aria-runtime"));
    for path in [&frontend, &worker, &base_helper, &engine] {
        if !path.is_file() {
            return Err(format!("expected a regular file: {}", path.display()));
        }
    }

    let temp = tempfile::Builder::new()
        .prefix("aria-frozen-smoke-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let state = temp.path().join("state");
    fs::create_dir_all(&state).map_err(|e| e.to_string())?;
    fs::write(
        state.join("config.json"),
        br#"{"model":"gemini-3.8-flash","local_provider":"google","check_for_update_on_startup":false,"auto_save_sessions":true,"task_isolation":"off"}"#,
    )
    .map_err(|e| e.to_string())?;

    let env = verification_env(temp.path());
    let version = run_verification_cmd(temp.path(), &env, &frontend, &["--version"])?;
    if !version.starts_with("aria-code ") || version.len() == "aria-code ".len() {
        return Err(format!("invalid frontend version: {version:?}"));
    }
    let worker_version = run_verification_cmd(
        temp.path(),
        &env,
        &worker,
        &["--aria-worker", "cli", "--version"],
    )?;
    if worker_version != version {
        return Err(format!(
            "frontend/worker version mismatch: {version:?} != {worker_version:?}"
        ));
    }
    let engine_version = run_verification_cmd(temp.path(), &env, &engine, &["--version"])?;
    let normalized_engine = format!(
        "aria-code {}",
        engine_version.trim_start_matches("aria-runtime ")
    );
    if normalized_engine != version {
        return Err(format!(
            "frontend/engine version mismatch: {version:?} != {engine_version:?}"
        ));
    }

    #[cfg(unix)]
    let helper = {
        let aliases = temp.path().join("bin");
        fs::create_dir_all(&aliases).map_err(|e| e.to_string())?;
        for name in ["aria", "aria-code"] {
            let alias = aliases.join(name);
            std::os::unix::fs::symlink(&frontend, &alias).map_err(|e| e.to_string())?;
            let got = run_verification_cmd(temp.path(), &env, &alias, &["--version"])?;
            if got != version {
                return Err(format!("{name} version mismatch"));
            }
            let help = run_verification_cmd(temp.path(), &env, &alias, &["--help"])?;
            if help.is_empty() || help.contains("aria-native —") {
                return Err(format!("{name} did not route to product help"));
            }
        }
        let native_alias = aliases.join("aria-native");
        std::os::unix::fs::symlink(&base_helper, &native_alias).map_err(|e| e.to_string())?;
        native_alias
    };
    #[cfg(not(unix))]
    let helper = base_helper;

    const MARKER: &str = "bundled runtime file access";
    fs::write(temp.path().join("note.txt"), MARKER).map_err(|e| e.to_string())?;
    let tool_out = run_verification_cmd(
        temp.path(),
        &env,
        &helper,
        &["tool", "read_file", r#"{"path":"note.txt"}"#],
    )?;
    file_tool_returned_marker(&tool_out, MARKER)?;

    Ok(format!(
        "{version}: Rust frontend, Go engine, frozen worker, file tool and layout passed"
    ))
}

/// Accept the current Rust `{ok, data}` contract and the legacy JSON-RPC
/// `{result:{success, data}}` envelope used when `ARIA_ENGINE=python`.
fn file_tool_returned_marker(tool_out: &str, marker: &str) -> Result<(), String> {
    let parsed: serde_json::Value =
        serde_json::from_str(tool_out).map_err(|e| format!("invalid tool JSON: {e}"))?;
    if let Some(ok) = parsed.get("ok").and_then(serde_json::Value::as_bool) {
        if ok && parsed["data"].to_string().contains(marker) {
            return Ok(());
        }
        return Err(format!(
            "bundled file tool did not return the fixture contents: {tool_out}"
        ));
    }
    let ok = parsed["result"]["success"].as_bool() == Some(true)
        && parsed["result"]["data"].to_string().contains(marker);
    if ok {
        Ok(())
    } else {
        Err(format!(
            "bundled file tool did not return the fixture contents: {tool_out}"
        ))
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

    #[test]
    fn builds_npm_platform_packages_and_dereferences_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let cli_src = dir.path().join("aria-code-bin");
        let mcp_src = dir.path().join("aria-code-mcp-bin");
        fs::create_dir_all(&cli_src).unwrap();
        fs::create_dir_all(&mcp_src).unwrap();
        fs::write(cli_src.join("aria-code-bin"), b"cli").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("aria-code-bin", cli_src.join("aria")).unwrap();
        fs::write(mcp_src.join("aria-code-mcp-bin"), b"mcp").unwrap();

        let archives = dir.path().join("archives");
        let cli_tar = pack_tar_gz(&cli_src, &archives).unwrap();
        let mcp_tar = pack_tar_gz(&mcp_src, &archives).unwrap();

        let out = dir.path().join("platforms");
        let msg = run_buildtools_cli(&[
            "packages".into(),
            "--version".into(),
            "0.5.0".into(),
            "--out".into(),
            out.display().to_string(),
            "--binary".into(),
            format!("darwin-arm64={}", cli_tar.display()),
            "--mcp".into(),
            format!("darwin-arm64={}", mcp_tar.display()),
        ])
        .unwrap();
        assert!(msg.contains("Built 2 platform package(s)"));
        let pkg_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(out.join("aria-code-darwin-arm64/package.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(pkg_json["name"], "@artheras/aria-code-darwin-arm64");
        #[cfg(unix)]
        assert!(
            !fs::symlink_metadata(out.join("aria-code-darwin-arm64/bin/aria-code-bin/aria"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn verify_env_isolates_host_vars_and_rejects_incomplete_onedir() {
        let dir = tempfile::tempdir().unwrap();
        let env = verification_env(dir.path());
        assert!(env.iter().any(|(k, v)| k == "ARIA_OFFLINE" && v == "1"));
        assert!(env.iter().any(|(k, v)| k == "ARIA_THEME" && v == "dark"));
        assert!(verify_onedir(dir.path()).is_err());
    }

    #[test]
    fn file_tool_smoke_accepts_ok_data_and_legacy_rpc() {
        const MARKER: &str = "bundled runtime file access";
        assert!(file_tool_returned_marker(
            r#"{"ok":true,"data":{"content":"1: bundled runtime file access"}}"#,
            MARKER
        )
        .is_ok());
        assert!(file_tool_returned_marker(
            r#"{"result":{"success":true,"data":{"content":"bundled runtime file access"}}}"#,
            MARKER
        )
        .is_ok());
        for payload in [
            r#"{"ok":false,"error":"denied"}"#,
            r#"{"ok":true,"data":{"content":"wrong file"}}"#,
            r#"{"result":{"success":false,"data":{"content":"bundled runtime file access"}}}"#,
            r#"{"success":true}"#,
            "not json",
        ] {
            assert!(
                file_tool_returned_marker(payload, MARKER).is_err(),
                "accepted failing payload {payload}"
            );
        }
    }
}
