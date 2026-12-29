#![allow(dead_code)]

//! Sandboxed document conversion runner (`bwrap` on Linux, Seatbelt on macOS).
//!
//! Ported from `go/runtime/document_runner.go`. Enforces network-isolated,
//! scratch-confined execution for untrusted PDF/OCR conversion tools
//! (`pdftotext`, `pdftoppm`, `tesseract`).

use std::env;
use std::path::{Path, PathBuf};

/// Returns true if an OS-level document conversion sandbox is available.
pub fn document_sandbox_available() -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    if cfg!(target_os = "linux") {
        return look_path("bwrap").is_some();
    }
    false
}

/// Builds Bubblewrap (`bwrap`) CLI arguments for Linux document conversion.
pub fn linux_bwrap_args(
    dir: &Path,
    executable: &Path,
    data_dir: Option<&Path>,
    args: &[String],
) -> Result<Vec<String>, String> {
    let bwrap_path = look_path("bwrap").ok_or_else(|| "bwrap not found in PATH".to_string())?;
    let dir_str = dir.to_string_lossy().into_owned();
    let exe_str = executable.to_string_lossy().into_owned();

    let mut cmd_args = vec![
        bwrap_path.to_string_lossy().into_owned(),
        "--unshare-net".to_string(),
        "--new-session".to_string(),
        "--die-with-parent".to_string(),
        "--proc".to_string(),
        "/proc".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
        "--bind".to_string(),
        dir_str.clone(),
        dir_str.clone(),
        "--chdir".to_string(),
        dir_str,
    ];
    for ro in [
        "/usr",
        "/lib",
        "/lib64",
        "/bin",
        "/etc/ld.so.cache",
        "/etc/fonts",
        "/etc/poppler",
    ] {
        if Path::new(ro).exists() {
            cmd_args.push("--ro-bind".to_string());
            cmd_args.push(ro.to_string());
            cmd_args.push(ro.to_string());
        }
    }
    if let Some(data) = data_dir {
        let data_str = data.to_string_lossy().into_owned();
        if !data_str.is_empty() {
            cmd_args.push("--ro-bind".to_string());
            cmd_args.push(data_str.clone());
            cmd_args.push(data_str);
        }
    }
    cmd_args.push("--ro-bind".to_string());
    cmd_args.push(exe_str.clone());
    cmd_args.push(exe_str.clone());
    cmd_args.push(exe_str);
    cmd_args.extend(args.iter().cloned());
    Ok(cmd_args)
}

/// Builds a macOS Seatbelt profile that denies network, project/home reads,
/// and all writes outside the temporary scratch directory.
pub fn macos_seatbelt_profile(dir: &Path, executable: &Path, data_dir: Option<&Path>) -> String {
    let mut out = String::from(
        "(version 1)(deny default)(allow process-fork)(allow sysctl-read)(allow mach-lookup)(allow file-read-metadata)\n",
    );
    let exe_quoted = format!("{:?}", executable.to_string_lossy());
    out.push_str(&format!("(allow process-exec (literal {exe_quoted}))\n"));

    for p in [
        "/System",
        "/usr/lib",
        "/usr/share",
        "/opt/homebrew/Cellar",
        "/opt/homebrew/share",
        "/private/var/db/dyld",
    ] {
        out.push_str(&format!("(allow file-read* (subpath {p:?}))\n"));
    }
    for p in [
        executable.to_string_lossy().as_ref(),
        "/",
        "/dev/null",
        "/dev/urandom",
        "/dev/random",
    ] {
        out.push_str(&format!("(allow file-read* (literal {p:?}))\n"));
    }
    let dir_str = dir.to_string_lossy();
    out.push_str(&format!(
        "(allow file-read* file-write* (subpath {dir_str:?}))\n"
    ));
    if let Some(data) = data_dir {
        let data_str = data.to_string_lossy();
        if !data_str.is_empty() {
            out.push_str(&format!("(allow file-read* (subpath {data_str:?}))\n"));
        }
    }
    out
}

fn look_path(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seatbelt_profile_confines_writes_to_scratch_dir() {
        let profile = macos_seatbelt_profile(
            Path::new("/tmp/aria-doc-1"),
            Path::new("/opt/homebrew/bin/pdftotext"),
            Some(Path::new("/opt/homebrew/share/tessdata")),
        );
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains(r#"(allow process-exec (literal "/opt/homebrew/bin/pdftotext"))"#));
        assert!(profile.contains(r#"(allow file-read* file-write* (subpath "/tmp/aria-doc-1"))"#));
        assert!(profile.contains(r#"(allow file-read* (subpath "/opt/homebrew/share/tessdata"))"#));
        assert!(!profile.contains("allow network"));
    }
}
