//! OS-level sandboxing helpers (macOS Seatbelt `sandbox-exec`, Linux `bwrap`)
//! for native shell command execution.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxMode {
    Off,
    ReadOnly,
    WorkspaceWrite,
}

impl SandboxMode {
    pub fn from_env() -> Self {
        match std::env::var("ARIA_SANDBOX_MODE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "read-only" | "readonly" | "ro" => Self::ReadOnly,
            "workspace-write" | "workspace" | "rw" => Self::WorkspaceWrite,
            _ => Self::Off,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxNetworkMode {
    Allow,
    Allowlist,
    Deny,
}

impl SandboxNetworkMode {
    pub fn from_env() -> Self {
        let raw = std::env::var("ARIA_SANDBOX_NETWORK").unwrap_or_default();
        let parsed = Self::parse(&raw);
        if raw.trim().is_empty() && !allowed_domains_from_env().is_empty() {
            return Self::Allowlist;
        }
        parsed
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deny" | "off" | "none" | "disabled" => Self::Deny,
            "allowlist" | "restricted" | "proxy" => Self::Allowlist,
            _ => Self::Allow,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Allowlist => "allowlist",
            Self::Deny => "deny",
        }
    }
}

/// Parse comma/whitespace-separated domain rules from `ARIA_SANDBOX_ALLOW_DOMAINS`.
/// Normalizes casing, strips URL schemes/paths, converts `*.example.com` to `.example.com`,
/// and deduplicates entries while preserving order.
pub fn parse_allowed_domains(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let mut s = token.trim().to_ascii_lowercase();
        if s.is_empty() {
            continue;
        }
        if let Some(rest) = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))
        {
            s = rest.to_owned();
        }
        if let Some((host, _)) = s.split_once('/') {
            s = host.to_owned();
        }
        if let Some(rest) = s.strip_prefix("*.") {
            s = format!(".{rest}");
        }
        let s = s.trim_end_matches('.');
        if !s.is_empty() && !out.iter().any(|existing: &String| existing == s) {
            out.push(s.to_owned());
        }
    }
    out
}

pub fn allowed_domains_from_env() -> Vec<String> {
    parse_allowed_domains(&std::env::var("ARIA_SANDBOX_ALLOW_DOMAINS").unwrap_or_default())
}

/// Check whether `host` (optionally with `:port`) matches an allowlist rule.
/// Rules starting with `.` match subdomains and the apex domain (e.g. `.github.com` matches
/// `api.github.com` and `github.com`, but rejects `notgithub.com`).
#[allow(dead_code)]
pub fn is_domain_allowed(host: &str, allowlist: &[String]) -> bool {
    let raw = host.trim().to_ascii_lowercase();
    let bare = raw
        .strip_prefix('[')
        .and_then(|s| s.split_once(']').map(|(ip, _)| ip))
        .unwrap_or_else(|| raw.split_once(':').map(|(h, _)| h).unwrap_or(&raw))
        .trim_end_matches('.');
    if bare.is_empty() {
        return false;
    }
    allowlist.iter().any(|rule| {
        let r = rule.trim().to_ascii_lowercase();
        if let Some(suffix) = r.strip_prefix('.') {
            bare == suffix || bare.ends_with(&format!(".{suffix}"))
        } else {
            bare == r
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SandboxBackend {
    Seatbelt,
    Bubblewrap,
    None,
}

impl SandboxBackend {
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        {
            if Path::new("/usr/bin/sandbox-exec").is_file() {
                return Self::Seatbelt;
            }
        }
        #[cfg(target_os = "linux")]
        {
            if which_exists("bwrap") {
                return Self::Bubblewrap;
            }
        }
        Self::None
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seatbelt => "macos-seatbelt",
            Self::Bubblewrap => "linux-bwrap",
            Self::None => "none",
        }
    }
}

/// Returns true only when the user explicitly opts out of fail-closed sandbox enforcement.
pub fn allow_unsandboxed_fallback_from_env() -> bool {
    matches!(
        std::env::var("ARIA_SANDBOX_ALLOW_UNSANDBOXED")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes"
    )
}

/// Generate a macOS Seatbelt (SBPL) profile that restricts writes to `workspace` (and `/tmp`),
/// optionally denies outbound network access, and hides local credential paths (`~/.ssh`, `~/.aws`, etc.)
/// unless allowlisted in `.aria/settings.json`.
#[allow(dead_code)]
pub fn build_macos_seatbelt_profile(workspace: &Path, mode: SandboxMode) -> String {
    build_macos_seatbelt_profile_with_network(workspace, mode, SandboxNetworkMode::Allow)
}

#[allow(dead_code)]
/// Protected workspace config files that sandboxed shell commands must never modify or create.
pub const PROTECTED_ARIA_CONFIG_FILES: &[&str] = &[
    ".aria/hooks.json",
    ".aria/settings.json",
    ".aria/config.json",
    ".aria/permissions.json",
];

/// Credential and API key environment variables stripped from sandboxed/hook subprocesses by default.
pub const SENSITIVE_ENV_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "XAI_API_KEY",
    "DEEPSEEK_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "TOGETHER_API_KEY",
    "MISTRAL_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "COHERE_API_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "ARIA_API_KEY",
    "ARIA_AUTH_TOKEN",
];

/// Returns true only when the user explicitly opts into passing secret env vars to subprocesses.
pub fn inherit_secrets_from_env() -> bool {
    matches!(
        std::env::var("ARIA_SANDBOX_INHERIT_SECRETS")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1") | Some("true") | Some("yes")
    )
}

/// Remove sensitive model and cloud credential environment variables from a child command.
pub fn strip_sensitive_env(cmd: &mut Command) {
    for key in SENSITIVE_ENV_VARS {
        cmd.env_remove(key);
    }
}

pub fn build_macos_seatbelt_profile_with_network(
    workspace: &Path,
    mode: SandboxMode,
    network: SandboxNetworkMode,
) -> String {
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let ws_str = ws.to_string_lossy().replace('"', "\\\"");
    let policy = super::permissions::PermissionPolicy::load(workspace);
    let mut extra_denies = String::new();
    match network {
        SandboxNetworkMode::Allow => {}
        SandboxNetworkMode::Deny => {
            extra_denies.push_str("(deny network*)\n");
        }
        SandboxNetworkMode::Allowlist => {
            extra_denies.push_str(
                "(deny network*)\n\
(allow network-outbound (remote ip \"localhost:*\"))\n\
(allow network-bind (local ip \"localhost:*\"))\n",
            );
        }
    }
    if mode != SandboxMode::Off {
        for p in policy.hidden_credential_paths_for_sandbox() {
            let escaped = p.to_string_lossy().replace('"', "\\\"");
            extra_denies.push_str(&format!(
                "(deny file-read* (subpath \"{escaped}\"))\n(deny file-read* (literal \"{escaped}\"))\n"
            ));
        }
    }
    match mode {
        SandboxMode::Off => format!("(version 1)\n(allow default)\n{extra_denies}"),
        SandboxMode::ReadOnly => format!(
            "(version 1)\n\
(allow default)\n\
(deny file-write*)\n\
(allow file-write* (subpath \"/dev/null\"))\n\
{extra_denies}"
        ),
        SandboxMode::WorkspaceWrite => {
            let mut protected = format!(
                "  (subpath \"{ws_str}/.git/hooks\")\n\
  (literal \"{ws_str}/.git/config\")"
            );
            for rel in PROTECTED_ARIA_CONFIG_FILES {
                protected.push_str(&format!("\n  (literal \"{ws_str}/{rel}\")"));
            }
            format!(
                "(version 1)\n\
(allow default)\n\
(deny file-write*)\n\
(allow file-write*\n\
  (subpath \"{ws_str}\")\n\
  (subpath \"/tmp\")\n\
  (subpath \"/private/tmp\")\n\
  (subpath \"/dev/null\"))\n\
(deny file-write*\n\
{protected})\n\
{extra_denies}"
            )
        }
    }
}

/// Build a shell `Command` wrapped in an OS sandbox.
///
/// Fails closed when `mode != SandboxMode::Off` or `network == SandboxNetworkMode::Deny`
/// and no OS sandbox backend is available, unless `allow_unsandboxed` is explicitly true.
pub fn try_build_sandboxed_shell_command(
    workspace: &Path,
    command: &str,
    mode: SandboxMode,
    network: SandboxNetworkMode,
) -> Result<Command, String> {
    try_build_sandboxed_shell_command_with_backend(
        workspace,
        command,
        mode,
        network,
        SandboxBackend::detect(),
        allow_unsandboxed_fallback_from_env(),
    )
}

pub fn try_build_sandboxed_shell_command_with_backend(
    workspace: &Path,
    command: &str,
    mode: SandboxMode,
    network: SandboxNetworkMode,
    backend: SandboxBackend,
    allow_unsandboxed: bool,
) -> Result<Command, String> {
    let isolation_requested = mode != SandboxMode::Off || network != SandboxNetworkMode::Allow;
    if isolation_requested {
        match backend {
            SandboxBackend::Seatbelt => {
                let profile = build_macos_seatbelt_profile_with_network(workspace, mode, network);
                let mut cmd = Command::new("/usr/bin/sandbox-exec");
                cmd.args(["-p", &profile, "/bin/sh", "-c", command]);
                if mode != SandboxMode::Off && !inherit_secrets_from_env() {
                    strip_sensitive_env(&mut cmd);
                }
                cmd.current_dir(workspace);
                return Ok(cmd);
            }
            SandboxBackend::Bubblewrap => {
                let ws = workspace
                    .canonicalize()
                    .unwrap_or_else(|_| workspace.to_path_buf());
                let ws_str = ws.to_string_lossy().into_owned();
                let mut cmd = Command::new("bwrap");
                cmd.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
                if mode == SandboxMode::WorkspaceWrite || mode == SandboxMode::Off {
                    cmd.args(["--bind", &ws_str, &ws_str]);
                }
                if mode == SandboxMode::WorkspaceWrite {
                    let git_hooks = ws.join(".git").join("hooks");
                    if git_hooks.is_dir() {
                        let p = git_hooks.to_string_lossy().into_owned();
                        cmd.args(["--ro-bind", &p, &p]);
                    }
                    let git_config = ws.join(".git").join("config");
                    if git_config.is_file() {
                        let p = git_config.to_string_lossy().into_owned();
                        cmd.args(["--ro-bind", &p, &p]);
                    }
                    for rel in PROTECTED_ARIA_CONFIG_FILES {
                        let cfg = ws.join(rel);
                        if cfg.is_file() {
                            let p = cfg.to_string_lossy().into_owned();
                            cmd.args(["--ro-bind", &p, &p]);
                        }
                    }
                }
                if network != SandboxNetworkMode::Allow {
                    cmd.arg("--unshare-net");
                }
                if mode != SandboxMode::Off {
                    let policy = super::permissions::PermissionPolicy::load(workspace);
                    for cred in policy.hidden_credential_paths_for_sandbox() {
                        if cred.is_dir() {
                            cmd.args(["--tmpfs", &cred.to_string_lossy()]);
                        } else if cred.is_file() {
                            cmd.args(["--ro-bind", "/dev/null", &cred.to_string_lossy()]);
                        }
                    }
                    if !inherit_secrets_from_env() {
                        strip_sensitive_env(&mut cmd);
                    }
                }
                cmd.args(["--chdir", &ws_str, "/bin/sh", "-c", command]);
                return Ok(cmd);
            }
            SandboxBackend::None => {
                if !allow_unsandboxed {
                    return Err(format!(
                        "Sandbox isolation requested (mode={}, network={}, backend={}), but no OS sandbox backend is available. Install bubblewrap (`bwrap`) on Linux, use macOS Seatbelt (`/usr/bin/sandbox-exec`), or explicitly set ARIA_SANDBOX_ALLOW_UNSANDBOXED=1 to bypass.",
                        mode.as_str(),
                        network.as_str(),
                        backend.as_str(),
                    ));
                }
            }
        }
    }

    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", command]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    cmd.current_dir(workspace);
    Ok(cmd)
}

/// Legacy infallible wrapper retained for tests/compatibility.
#[allow(dead_code)]
pub fn build_sandboxed_shell_command(
    workspace: &Path,
    command: &str,
    mode: SandboxMode,
) -> Command {
    try_build_sandboxed_shell_command_with_backend(
        workspace,
        command,
        mode,
        SandboxNetworkMode::from_env(),
        SandboxBackend::detect(),
        true,
    )
    .expect("unsandboxed fallback enabled")
}

#[cfg(target_os = "linux")]
fn which_exists(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|dir| dir.join(bin).is_file()))
        .unwrap_or(false)
}

/// Verify that `candidate` resolves inside `workspace` (prevents `..` traversal escapes).
#[allow(dead_code)]
pub fn ensure_within_workspace(workspace: &Path, candidate: &Path) -> Result<PathBuf, String> {
    let root = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let resolved = if let Ok(c) = joined.canonicalize() {
        c
    } else {
        // Canonicalize the nearest existing ancestor so symlinks like `/var` -> `/private/var`
        // match `root` even when the target file does not exist yet.
        let mut suffix = Vec::new();
        let mut cursor = joined.as_path();
        while !cursor.exists() {
            if let Some(name) = cursor.file_name() {
                suffix.push(name.to_os_string());
            } else {
                break;
            }
            match cursor.parent() {
                Some(p) => cursor = p,
                None => break,
            }
        }
        let mut base = cursor
            .canonicalize()
            .unwrap_or_else(|_| cursor.to_path_buf());
        for part in suffix.into_iter().rev() {
            base.push(part);
        }
        base
    };
    if resolved.starts_with(&root) {
        Ok(resolved)
    } else {
        Err(format!(
            "Path escapes workspace root: {}",
            candidate.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_workspace_write_seatbelt_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = build_macos_seatbelt_profile(tmp.path(), SandboxMode::WorkspaceWrite);
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains("(allow file-write*"));
        assert!(profile.contains("/tmp"));
    }

    #[test]
    fn blocks_workspace_escape_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let inside = tmp.path().join("src").join("main.rs");
        assert!(ensure_within_workspace(tmp.path(), &inside).is_ok());

        let outside = PathBuf::from("/etc/passwd");
        assert!(ensure_within_workspace(tmp.path(), &outside).is_err());
    }

    #[test]
    fn seatbelt_profile_hides_credentials_unless_allowlisted() {
        let dir = tempfile::tempdir().unwrap();
        let profile = build_macos_seatbelt_profile(dir.path(), SandboxMode::WorkspaceWrite);
        if crate::engine::permissions::user_home_dir().is_some() {
            assert!(profile.contains(".ssh"));
            assert!(profile.contains(".aws"));
        }

        std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria").join("settings.json"),
            r#"{"permissions":{"allowCredentialPaths":[".ssh"]}}"#,
        )
        .unwrap();
        let profile2 = build_macos_seatbelt_profile(dir.path(), SandboxMode::WorkspaceWrite);
        assert!(!profile2.contains("/.ssh\""));
        if crate::engine::permissions::user_home_dir().is_some() {
            assert!(profile2.contains(".aws"));
        }
    }

    #[test]
    fn seatbelt_profile_denies_network_when_requested() {
        let dir = tempfile::tempdir().unwrap();
        let allow = build_macos_seatbelt_profile_with_network(
            dir.path(),
            SandboxMode::WorkspaceWrite,
            SandboxNetworkMode::Allow,
        );
        assert!(!allow.contains("(deny network*)"));

        let deny = build_macos_seatbelt_profile_with_network(
            dir.path(),
            SandboxMode::WorkspaceWrite,
            SandboxNetworkMode::Deny,
        );
        assert!(deny.contains("(deny network*)"));
    }

    #[test]
    fn fails_closed_when_sandbox_backend_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let err = try_build_sandboxed_shell_command_with_backend(
            dir.path(),
            "echo hi",
            SandboxMode::ReadOnly,
            SandboxNetworkMode::Allow,
            SandboxBackend::None,
            false,
        )
        .unwrap_err();
        assert!(err.contains("no OS sandbox backend is available"));
        assert!(err.contains("ARIA_SANDBOX_ALLOW_UNSANDBOXED=1"));

        let net_err = try_build_sandboxed_shell_command_with_backend(
            dir.path(),
            "echo hi",
            SandboxMode::Off,
            SandboxNetworkMode::Deny,
            SandboxBackend::None,
            false,
        )
        .unwrap_err();
        assert!(net_err.contains("network=deny"));

        assert!(try_build_sandboxed_shell_command_with_backend(
            dir.path(),
            "echo hi",
            SandboxMode::ReadOnly,
            SandboxNetworkMode::Deny,
            SandboxBackend::None,
            true,
        )
        .is_ok());

        assert!(try_build_sandboxed_shell_command_with_backend(
            dir.path(),
            "echo hi",
            SandboxMode::Off,
            SandboxNetworkMode::Allow,
            SandboxBackend::None,
            false,
        )
        .is_ok());
    }

    #[test]
    fn parses_network_mode_and_formats_sandbox_mode() {
        assert_eq!(SandboxMode::Off.as_str(), "off");
        assert_eq!(SandboxMode::ReadOnly.as_str(), "read-only");
        assert_eq!(SandboxMode::WorkspaceWrite.as_str(), "workspace-write");
        assert_eq!(SandboxNetworkMode::parse("deny"), SandboxNetworkMode::Deny);
        assert_eq!(SandboxNetworkMode::parse("OFF"), SandboxNetworkMode::Deny);
        assert_eq!(SandboxNetworkMode::parse("none"), SandboxNetworkMode::Deny);
        assert_eq!(
            SandboxNetworkMode::parse("allow"),
            SandboxNetworkMode::Allow
        );
        assert_eq!(
            SandboxNetworkMode::parse("allowlist"),
            SandboxNetworkMode::Allowlist
        );
        assert_eq!(SandboxNetworkMode::parse(""), SandboxNetworkMode::Allow);
    }

    #[test]
    fn allowlist_domain_matching_rejects_suffix_spoofing() {
        let rules = parse_allowed_domains("https://PyPI.org/simple, *.github.com, pypi.org");
        assert_eq!(rules, vec!["pypi.org", ".github.com"]);
        assert!(is_domain_allowed("pypi.org", &rules));
        assert!(is_domain_allowed("api.github.com:443", &rules));
        assert!(is_domain_allowed("github.com", &rules));
        assert!(!is_domain_allowed("notgithub.com", &rules));
        assert!(!is_domain_allowed("evil.pypi.org", &rules));
    }

    #[test]
    fn seatbelt_allowlist_profile_blocks_general_net_and_allows_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let profile = build_macos_seatbelt_profile_with_network(
            dir.path(),
            SandboxMode::WorkspaceWrite,
            SandboxNetworkMode::Allowlist,
        );
        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains("localhost:*"));
    }

    #[test]
    fn seatbelt_workspace_write_protects_git_hooks_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let profile = build_macos_seatbelt_profile(dir.path(), SandboxMode::WorkspaceWrite);
        assert!(profile.contains("/.git/hooks\""));
        assert!(profile.contains("/.git/config\""));
        for rel in PROTECTED_ARIA_CONFIG_FILES {
            assert!(
                profile.contains(&format!("/{rel}\"")),
                "missing Seatbelt protection for {rel}"
            );
        }
    }

    #[test]
    fn strip_sensitive_env_removes_api_keys_from_child_command() {
        let mut cmd = Command::new("sh");
        strip_sensitive_env(&mut cmd);
        let removed: Vec<&str> = cmd
            .get_envs()
            .filter_map(|(k, v)| if v.is_none() { k.to_str() } else { None })
            .collect();
        assert!(removed.contains(&"OPENAI_API_KEY"));
        assert!(removed.contains(&"ANTHROPIC_API_KEY"));
        assert!(removed.contains(&"AWS_SECRET_ACCESS_KEY"));
        assert!(removed.contains(&"ARIA_API_KEY"));
        assert!(!removed.contains(&"PATH"));
    }
}
