#![allow(dead_code)]

//! Headless browser screenshot and OS screen capture command helpers.
//!
//! Ported from `go/runtime/capture.go`. Validates HTTP(S) URLs, locates a
//! Chromium-family browser binary (`ARIA_BROWSER` or system PATH/install dirs),
//! and constructs platform-specific screen capture commands.

use std::env;
use std::path::{Path, PathBuf};

/// Validates that `raw` is an `http://` or `https://` URL with a non-empty host.
pub fn validate_browser_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("only http and https URLs can be opened".to_string());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("only http and https URLs can be opened".to_string());
    }
    Ok(trimmed.to_string())
}

/// Returns `ARIA_BROWSER` or the first Chrome-family browser found on PATH or
/// standard macOS/Windows install locations.
pub fn browser_binary() -> Option<String> {
    if let Ok(path) = env::var("ARIA_BROWSER") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    for name in [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "chrome",
        "msedge",
    ] {
        if let Some(found) = look_path(name) {
            return Some(found.to_string_lossy().into_owned());
        }
    }
    for candidate in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    ] {
        if Path::new(candidate).exists() {
            return Some(candidate.to_string());
        }
    }
    None
}

/// Builds headless Chromium screenshot CLI arguments.
pub fn build_headless_screenshot_args(shot_path: &Path, url: &str) -> Vec<String> {
    vec![
        "--headless=new".to_string(),
        "--disable-gpu".to_string(),
        "--hide-scrollbars".to_string(),
        "--window-size=1280,900".to_string(),
        format!("--screenshot={}", shot_path.display()),
        url.to_string(),
    ]
}

/// Returns the operating system's native screen capture command line for `path`.
pub fn screen_capture_command(path: &Path) -> Result<String, String> {
    let raw = path.to_string_lossy();
    let quoted = shell_quote(&raw);
    if cfg!(target_os = "macos") {
        return Ok(format!("screencapture -x {quoted}"));
    }
    if cfg!(target_os = "windows") {
        let escaped = raw.replace('\'', "''");
        return Ok(format!(
            r#"powershell -NoProfile -Command "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; $b=[System.Windows.Forms.SystemInformation]::VirtualScreen; $i=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($i); $g.CopyFromScreen($b.Left,$b.Top,0,0,$i.Size); $i.Save('{escaped}')""#
        ));
    }
    for (bin, args) in [
        ("grim", ""),
        ("gnome-screenshot", "-f"),
        ("spectacle", "-b -n -o"),
        ("scrot", ""),
        ("import", "-window root"),
    ] {
        if look_path(bin).is_some() {
            let prefix = if args.is_empty() {
                bin.to_string()
            } else {
                format!("{bin} {args}")
            };
            return Ok(format!("{prefix} {quoted}"));
        }
    }
    Err(
        "no screen capture tool found (grim, gnome-screenshot, spectacle, scrot or ImageMagick import)"
            .to_string(),
    )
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

fn shell_quote(s: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_http_and_https_urls_only() {
        assert_eq!(
            validate_browser_url("https://example.com/a?b=1").expect("valid https"),
            "https://example.com/a?b=1"
        );
        assert!(validate_browser_url("file:///etc/passwd").is_err());
        assert!(validate_browser_url("https://").is_err());
    }

    #[test]
    fn builds_headless_screenshot_args() {
        let args =
            build_headless_screenshot_args(Path::new("/tmp/page.png"), "http://localhost:8080");
        assert_eq!(args[0], "--headless=new");
        assert_eq!(args[4], "--screenshot=/tmp/page.png");
        assert_eq!(args[5], "http://localhost:8080");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_screen_capture_uses_screencapture() {
        let cmd = screen_capture_command(Path::new("/tmp/screen.png")).expect("cmd");
        assert_eq!(cmd, "screencapture -x '/tmp/screen.png'");
    }
}
