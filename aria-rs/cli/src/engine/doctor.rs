//! Native Rust `/doctor` installation, provider, workspace, and MCP ecosystem diagnostics.
//!
//! Runs directly inside `aria-native` with zero Python interpreter startup.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{json, Value};

use crate::engine::mcp::discover_ecosystem_mcp_servers;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Err,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Err => "err",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Ok => "✓",
            Self::Warn => "!",
            Self::Err => "✗",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DoctorCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    pub suggestion: String,
}

#[derive(Debug, Clone)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
    pub approval_policy: Value,
}

impl DoctorReport {
    pub fn passed(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Ok)
            .count()
    }

    pub fn warnings(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warn)
            .count()
    }

    pub fn errors(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Err)
            .count()
    }

    pub fn overall_status(&self) -> &'static str {
        if self.errors() > 0 {
            "err"
        } else if self.warnings() > 0 {
            "warn"
        } else {
            "ok"
        }
    }

    pub fn to_json(&self) -> Value {
        let items: Vec<Value> = self
            .checks
            .iter()
            .map(|c| {
                json!({
                    "name": c.name,
                    "status": c.status.as_str(),
                    "detail": c.detail,
                    "suggestion": c.suggestion,
                })
            })
            .collect();
        json!({
            "status": self.overall_status(),
            "passed": self.passed(),
            "warnings": self.warnings(),
            "errors": self.errors(),
            "approval_policy": self.approval_policy,
            "checks": items,
        })
    }
}

fn which_version(bin: &str, flag: &str) -> Option<String> {
    let out = Command::new(bin).arg(flag).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        Some(err.lines().next().unwrap_or("installed").trim().to_owned())
    } else {
        Some(first.to_owned())
    }
}

fn dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".aria-doctor-probe-{}", std::process::id()));
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn aria_home_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("ARIA_HOME") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".arthera"))
}

pub fn model_setup_guide() -> String {
    "Aria Code has no usable credentials for the default Google model (gemini-3.8-flash). Set GEMINI_API_KEY, or configure Vertex AI with a Google Cloud project and Application Default Credentials (`gcloud auth application-default login` and GOOGLE_CLOUD_PROJECT). To stay local instead: install Ollama, run `ollama pull qwen2.5-coder:7b`, start with `aria-code --local`, then select it with `/model qwen2.5-coder:7b` or `/model ollama/qwen2.5-coder:7b`.".into()
}

pub fn google_auth_present() -> bool {
    for key in ["GEMINI_API_KEY", "GOOGLE_API_KEY"] {
        if std::env::var(key)
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
        {
            return true;
        }
    }
    if let Some(path) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        if Path::new(path.trim()).is_file() {
            return true;
        }
    }
    let folder = std::env::var("CLOUDSDK_CONFIG")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".config").join("gcloud"))
        });
    let Some(folder) = folder else {
        return false;
    };
    folder
        .join("application_default_credentials.json")
        .is_file()
        || folder.join("credentials.db").is_file()
}

pub fn saved_provider_model() -> (String, String) {
    let mut provider = "google".to_string();
    let mut model = "gemini-3.8-flash".to_string();
    let Ok(root) = crate::state::root() else {
        return (provider, model);
    };
    let Ok(text) = fs::read_to_string(root.join("config.json")) else {
        return (provider, model);
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return (provider, model);
    };
    if let Some(saved) = value
        .get("local_provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        provider = saved.to_string();
    }
    if let Some(saved) = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        model = saved.to_string();
    } else if provider.eq_ignore_ascii_case("ollama") {
        model = "qwen2.5-coder:7b".into();
    }
    (provider, model)
}

pub fn assess_default_route(
    provider: &str,
    model: &str,
    cloud_auth: bool,
    ollama_ok: bool,
) -> DoctorCheck {
    let name = provider.trim().to_ascii_lowercase();
    let local = matches!(
        name.as_str(),
        "ollama" | "local" | "lmstudio" | "vllm" | "llamacpp"
    );
    if local {
        if name != "ollama" || ollama_ok {
            return DoctorCheck {
                name: "default_route".into(),
                status: CheckStatus::Ok,
                detail: format!("{provider} / {model}"),
                suggestion: String::new(),
            };
        }
        return DoctorCheck {
            name: "default_route".into(),
            status: CheckStatus::Err,
            detail: format!("local model {model} is selected, but Ollama is not reachable"),
            suggestion: "Start Ollama (`ollama serve`), run `ollama pull qwen2.5-coder:7b`, then `/model qwen2.5-coder:7b`.".into(),
        };
    }
    let google = name.is_empty()
        || matches!(
            name.as_str(),
            "google" | "gemini" | "vertexai" | "vertex-ai" | "gcp" | "google-genai"
        );
    if google && !cloud_auth {
        return DoctorCheck {
            name: "default_route".into(),
            status: CheckStatus::Err,
            detail: format!("default model {provider}/{model} has no credentials"),
            suggestion: model_setup_guide(),
        };
    }
    DoctorCheck {
        name: "default_route".into(),
        status: CheckStatus::Ok,
        detail: format!("{provider} / {model}"),
        suggestion: String::new(),
    }
}

fn check_providers() -> DoctorCheck {
    let keys = [
        ("Arthera", "ARIA_API_KEY"),
        ("Arthera", "ARTHERA_API_KEY"),
        ("Anthropic", "ANTHROPIC_API_KEY"),
        ("OpenAI", "OPENAI_API_KEY"),
        ("Gemini", "GEMINI_API_KEY"),
        ("Google", "GOOGLE_API_KEY"),
        ("DeepSeek", "DEEPSEEK_API_KEY"),
        ("OpenRouter", "OPENROUTER_API_KEY"),
        ("xAI / Grok", "XAI_API_KEY"),
    ];
    let mut configured: Vec<&str> = Vec::new();
    for (label, env_key) in keys {
        if std::env::var(env_key)
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            && !configured.contains(&label)
        {
            configured.push(label);
        }
    }
    if std::env::var("OLLAMA_HOST")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        configured.push("Ollama");
    }
    if configured.is_empty() {
        DoctorCheck {
            name: "providers".into(),
            status: CheckStatus::Warn,
            detail: "no LLM provider API key detected in environment".into(),
            suggestion:
                "Set GEMINI_API_KEY / ANTHROPIC_API_KEY / OPENAI_API_KEY / XAI_API_KEY or configure Ollama".into(),
        }
    } else {
        DoctorCheck {
            name: "providers".into(),
            status: CheckStatus::Ok,
            detail: format!("configured via env: {}", configured.join(", ")),
            suggestion: String::new(),
        }
    }
}

fn check_lsp_servers() -> DoctorCheck {
    let candidates = [
        "rust-analyzer",
        "pyright-langserver",
        "typescript-language-server",
        "gopls",
    ];
    let available: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|bin| which_version(bin, "--version").is_some())
        .collect();
    if available.is_empty() {
        DoctorCheck {
            name: "lsp_servers".into(),
            status: CheckStatus::Warn,
            detail: "no native LSP servers detected on PATH".into(),
            suggestion: "Install rust-analyzer, pyright, typescript-language-server, or gopls for live hover/definition/diagnostics".into(),
        }
    } else {
        DoctorCheck {
            name: "lsp_servers".into(),
            status: CheckStatus::Ok,
            detail: format!("available: {}", available.join(", ")),
            suggestion: String::new(),
        }
    }
}

fn check_permission_settings(workspace: &Path) -> DoctorCheck {
    let policy = crate::engine::permissions::PermissionPolicy::load(workspace);
    let tool_policy_path = workspace.join(".aria").join("tool_policy.json");
    let mut errors = policy.load_errors.clone();
    if tool_policy_path.is_file() {
        match fs::read_to_string(&tool_policy_path) {
            Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                Ok(val) => {
                    if let Err(err) =
                        crate::engine::permission_control::validate_tool_policy_document(&val)
                    {
                        errors.push(format!("{}: {err}", tool_policy_path.display()));
                    }
                }
                Err(err) => errors.push(format!(
                    "invalid JSON in {}: {err}",
                    tool_policy_path.display()
                )),
            },
            Err(err) => errors.push(format!("Cannot read {}: {err}", tool_policy_path.display())),
        }
    }
    if errors.is_empty() {
        DoctorCheck {
            name: "permission_settings".into(),
            status: CheckStatus::Ok,
            detail: format!(
                "settings JSON valid (mode {}, {} allow / {} ask / {} deny)",
                policy.mode.as_str(),
                policy.allow.len(),
                policy.ask.len(),
                policy.deny.len()
            ),
            suggestion: String::new(),
        }
    } else {
        DoctorCheck {
            name: "permission_settings".into(),
            status: CheckStatus::Err,
            detail: errors.join("; "),
            suggestion: "Fix JSON syntax and permission schema in `.aria/settings.json` and `.aria/tool_policy.json`. Network and command tools fail closed until the documents parse.".into(),
        }
    }
}

fn check_mcp_config(home: Option<&Path>) -> DoctorCheck {
    let Some(home_dir) = home else {
        return DoctorCheck {
            name: "mcp_config".into(),
            status: CheckStatus::Warn,
            detail: "HOME directory not resolved".into(),
            suggestion: "Set HOME or ARIA_HOME".into(),
        };
    };
    let path = home_dir.join("mcp_servers.json");
    if !path.is_file() {
        return DoctorCheck {
            name: "mcp_config".into(),
            status: CheckStatus::Ok,
            detail: "no custom mcp_servers.json (using auto-discovery)".into(),
            suggestion: String::new(),
        };
    }
    match fs::read_to_string(&path).and_then(|s| {
        serde_json::from_str::<Value>(&s)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }) {
        Ok(val) => {
            let count = val
                .get("servers")
                .and_then(|v| v.as_object())
                .map(|m| m.len())
                .or_else(|| val.as_object().map(|m| m.len()))
                .unwrap_or(0);
            DoctorCheck {
                name: "mcp_config".into(),
                status: CheckStatus::Ok,
                detail: format!("{} valid ({count} entries)", path.display()),
                suggestion: String::new(),
            }
        }
        Err(err) => DoctorCheck {
            name: "mcp_config".into(),
            status: CheckStatus::Err,
            detail: format!("invalid JSON in {}: {err}", path.display()),
            suggestion: "Fix JSON syntax in ~/.arthera/mcp_servers.json".into(),
        },
    }
}

fn extract_toml_version(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("version") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let v = val.trim().trim_matches('"').trim_matches('\'').trim();
                if !v.is_empty() {
                    return Some(v.to_owned());
                }
            }
        }
    }
    None
}

fn check_release_version_parity(workspace: &Path) -> Option<DoctorCheck> {
    let py_path = workspace.join("pyproject.toml");
    let pkg_path = if workspace.join("npm/package.json").is_file() {
        workspace.join("npm/package.json")
    } else {
        workspace.join("package.json")
    };
    if !py_path.is_file() || !pkg_path.is_file() {
        return None;
    }
    let py_ver = fs::read_to_string(&py_path)
        .ok()
        .and_then(|s| extract_toml_version(&s));
    let npm_ver = fs::read_to_string(&pkg_path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_owned));
    match (py_ver, npm_ver) {
        (Some(py), Some(npm)) if py == npm => {
            let changelog_note = workspace
                .join("CHANGELOG.md")
                .is_file()
                .then(|| fs::read_to_string(workspace.join("CHANGELOG.md")).ok())
                .flatten()
                .map(|c| {
                    if c.contains(&format!("## [{py}]")) || c.contains(&format!("## [v{py}]")) {
                        if c.contains("## [Unreleased]") {
                            " + CHANGELOG.md ([Unreleased] + current)"
                        } else {
                            " + CHANGELOG.md"
                        }
                    } else {
                        " (missing current version section in CHANGELOG.md)"
                    }
                })
                .unwrap_or("");
            Some(DoctorCheck {
                name: "release_version_parity".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "pyproject.toml and npm/package.json aligned at v{py}{changelog_note}"
                ),
                suggestion: String::new(),
            })
        }
        (Some(py), Some(npm)) => Some(DoctorCheck {
            name: "release_version_parity".into(),
            status: CheckStatus::Warn,
            detail: format!("pyproject.toml={py} vs npm/package.json={npm}"),
            suggestion:
                "Align npm/package.json and pyproject.toml versions before tagging a release".into(),
        }),
        _ => None,
    }
}

fn probe_local_ollama() -> DoctorCheck {
    let host = std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned());
    let url = format!("{}/api/tags", host.trim_end_matches('/'));
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .new_agent();
    match agent.get(&url).call() {
        Ok(resp) if resp.status() == 200 => DoctorCheck {
            name: "ollama_network".into(),
            status: CheckStatus::Ok,
            detail: format!("reachable at {host}"),
            suggestion: String::new(),
        },
        Ok(resp) => DoctorCheck {
            name: "ollama_network".into(),
            status: CheckStatus::Warn,
            detail: format!("{host} returned HTTP {}", resp.status()),
            suggestion: "Ensure `ollama serve` is running".into(),
        },
        Err(_) => DoctorCheck {
            name: "ollama_network".into(),
            status: CheckStatus::Warn,
            detail: format!("not reachable at {host}"),
            suggestion: "Start Ollama (`ollama serve`) if using local models".into(),
        },
    }
}

fn check_go_runtime(workspace: &Path) -> DoctorCheck {
    let bin_name = if cfg!(windows) {
        "aria-runtime.exe"
    } else {
        "aria-runtime"
    };
    if let Some(env_path) = std::env::var_os("ARIA_RUNTIME").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(&env_path);
        if candidate.is_file() {
            return DoctorCheck {
                name: "go_runtime".into(),
                status: CheckStatus::Ok,
                detail: format!("ARIA_RUNTIME={}", candidate.display()),
                suggestion: String::new(),
            };
        }
    }
    let local_candidate = workspace.join("go").join("runtime").join(bin_name);
    if local_candidate.is_file() {
        return DoctorCheck {
            name: "go_runtime".into(),
            status: CheckStatus::Ok,
            detail: format!("local binary {}", local_candidate.display()),
            suggestion: String::new(),
        };
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return DoctorCheck {
                    name: "go_runtime".into(),
                    status: CheckStatus::Ok,
                    detail: format!("PATH binary {}", candidate.display()),
                    suggestion: String::new(),
                };
            }
        }
    }
    DoctorCheck {
        name: "go_runtime".into(),
        status: CheckStatus::Ok,
        detail: "optional legacy aria-runtime not installed (aria-native handles native modes)"
            .into(),
        suggestion: String::new(),
    }
}

pub fn run_doctor(workspace: &Path, check_network: bool) -> DoctorReport {
    let mut checks = Vec::new();

    // 1. Native Rust CLI version
    checks.push(DoctorCheck {
        name: "rust_cli".into(),
        status: CheckStatus::Ok,
        detail: format!("aria v{}", env!("CARGO_PKG_VERSION")),
        suggestion: String::new(),
    });

    // 1b. OS sandbox availability and active isolation policy
    {
        let mode = crate::engine::sandbox::SandboxMode::from_env();
        let network = crate::engine::sandbox::SandboxNetworkMode::from_env();
        let backend = crate::engine::sandbox::SandboxBackend::detect();
        let isolation_requested = mode != crate::engine::sandbox::SandboxMode::Off
            || network != crate::engine::sandbox::SandboxNetworkMode::Allow;
        let allow_domains = crate::engine::sandbox::allowed_domains_from_env();
        let (status, suggestion) = if isolation_requested
            && backend == crate::engine::sandbox::SandboxBackend::None
            && !crate::engine::sandbox::allow_unsandboxed_fallback_from_env()
        {
            (
                CheckStatus::Warn,
                "Install bubblewrap (`bwrap`) on Linux, use macOS Seatbelt, or set ARIA_SANDBOX_ALLOW_UNSANDBOXED=1".into(),
            )
        } else {
            (CheckStatus::Ok, String::new())
        };
        let domain_note = if allow_domains.is_empty() {
            String::new()
        } else {
            format!(", allow_domains={}", allow_domains.len())
        };
        let secret_strip = if crate::engine::sandbox::inherit_secrets_from_env() {
            "off"
        } else {
            "on"
        };
        checks.push(DoctorCheck {
            name: "sandbox".into(),
            status,
            detail: format!(
                "mode={}, network={}, backend={}{domain_note}, secret_strip={secret_strip}, redact=on",
                mode.as_str(),
                network.as_str(),
                backend.as_str()
            ),
            suggestion,
        });
    }

    // 2. Workspace writable
    checks.push(if dir_writable(workspace) {
        DoctorCheck {
            name: "workspace".into(),
            status: CheckStatus::Ok,
            detail: format!("{} (writable)", workspace.display()),
            suggestion: String::new(),
        }
    } else {
        DoctorCheck {
            name: "workspace".into(),
            status: CheckStatus::Err,
            detail: format!("{} is not writable", workspace.display()),
            suggestion: "Check directory permissions on the active workspace".into(),
        }
    });

    // 3. Toolchains: git, node (for TS Computer Use MCP)
    checks.push(match which_version("git", "--version") {
        Some(ver) => DoctorCheck {
            name: "git".into(),
            status: CheckStatus::Ok,
            detail: ver,
            suggestion: String::new(),
        },
        None => DoctorCheck {
            name: "git".into(),
            status: CheckStatus::Warn,
            detail: "git not found on PATH".into(),
            suggestion: "Install git for diff, worktree, and checkpoint features".into(),
        },
    });

    checks.push(match which_version("node", "--version") {
        Some(ver) => DoctorCheck {
            name: "node_runtime".into(),
            status: CheckStatus::Ok,
            detail: format!("Node.js {ver} (for aria-computer-use MCP)"),
            suggestion: String::new(),
        },
        None => DoctorCheck {
            name: "node_runtime".into(),
            status: CheckStatus::Warn,
            detail: "node not found on PATH".into(),
            suggestion: "Install Node.js >= 20 to run aria-computer-use".into(),
        },
    });
    checks.push(check_go_runtime(workspace));
    checks.push(check_lsp_servers());

    // 4. Providers, the default route, and MCP config
    checks.push(check_providers());
    let (provider, model) = saved_provider_model();
    let ollama_ok = if provider.eq_ignore_ascii_case("ollama") {
        probe_local_ollama().status == CheckStatus::Ok
    } else {
        false
    };
    checks.push(assess_default_route(
        &provider,
        &model,
        google_auth_present(),
        ollama_ok,
    ));
    let home = if cfg!(test) { None } else { aria_home_dir() };
    checks.push(check_mcp_config(home.as_deref()));
    checks.push(check_permission_settings(workspace));
    if let Some(ver_check) = check_release_version_parity(workspace) {
        checks.push(ver_check);
    }

    // 5. Auto-discovered ecosystem MCP services
    let discovered = discover_ecosystem_mcp_servers(workspace);
    let names: Vec<String> = discovered.iter().map(|s| s.name.clone()).collect();
    checks.push(DoctorCheck {
        name: "ecosystem_mcp".into(),
        status: CheckStatus::Ok,
        detail: if names.is_empty() {
            "0 local ecosystem MCP services discovered".into()
        } else {
            format!("{} discovered: {}", names.len(), names.join(", "))
        },
        suggestion: String::new(),
    });

    // 5b. Tier-2 Document Studio visual QA binaries (soffice + pdftoppm)
    let soffice = which_version("soffice", "--version");
    let pdftoppm = which_version("pdftoppm", "-v");
    checks.push(match (soffice, pdftoppm) {
        (Some(so), Some(_)) => DoctorCheck {
            name: "document_studio_qa".into(),
            status: CheckStatus::Ok,
            detail: format!("LibreOffice ({so}) and pdftoppm ready for Tier-2 visual QA"),
            suggestion: String::new(),
        },
        (so, pdf) => {
            let mut missing = Vec::new();
            if so.is_none() {
                missing.push("soffice");
            }
            if pdf.is_none() {
                missing.push("pdftoppm");
            }
            DoctorCheck {
                name: "document_studio_qa".into(),
                status: CheckStatus::Warn,
                detail: format!("missing {} (Tier-1 Go OOXML still works)", missing.join(", ")),
                suggestion: "Install LibreOffice + poppler-utils or run services/arthera-doc-studio via Docker".into(),
            }
        }
    });

    // 5c. Optional 3D modeling toolchain (OpenSCAD / Blender)
    let openscad = which_version("openscad", "--version");
    let blender = which_version("blender", "--version");
    checks.push(match (openscad, blender) {
        (None, None) => DoctorCheck {
            name: "modeling_3d".into(),
            status: CheckStatus::Warn,
            detail: "openscad and blender not installed (Three.js HTML preview still works)".into(),
            suggestion: "Install OpenSCAD and/or Blender for local STL/GLB export, or run /skill 3d-modeling".into(),
        },
        (scad, bl) => {
            let mut found = Vec::new();
            if let Some(v) = scad {
                found.push(format!("openscad ({v})"));
            }
            if let Some(v) = bl {
                found.push(format!("blender ({v})"));
            }
            DoctorCheck {
                name: "modeling_3d".into(),
                status: CheckStatus::Ok,
                detail: format!("ready: {}", found.join(", ")),
                suggestion: String::new(),
            }
        }
    });

    // 5d. Local relay bridge script availability
    checks.push(check_relay_bridge(workspace));

    // 5d. Effective approval policy (P1-3)
    let is_tty = std::io::IsTerminal::is_terminal(&std::io::stdin());
    let eff_policy = crate::engine::approval::resolve_effective_approval_policy(
        None,
        false,
        &[],
        is_tty,
        workspace,
    )
    .unwrap_or(crate::engine::approval::EffectiveApprovalPolicy {
        mode: crate::engine::approval::ApprovalPolicyMode::Deny,
        source: crate::engine::approval::ApprovalPolicySource::Default,
        tty: is_tty,
        allow_tools: vec![],
    });
    let approval_policy_json = eff_policy.to_json();
    checks.push(DoctorCheck {
        name: "approval_policy".into(),
        status: CheckStatus::Ok,
        detail: format!(
            "mode={} (source={}, tty={})",
            eff_policy.mode.as_str(),
            eff_policy.source.as_str(),
            eff_policy.tty
        ),
        suggestion: String::new(),
    });

    // 5e. Workspace config trust gate (P1-1)
    let hooks_trust = crate::engine::trust::check_workspace_config_trust(
        workspace,
        crate::engine::trust::WorkspaceConfigKind::Hooks,
    );
    let mcp_trust = crate::engine::trust::check_workspace_config_trust(
        workspace,
        crate::engine::trust::WorkspaceConfigKind::Mcp,
    );
    let trust_warn = matches!(
        hooks_trust,
        crate::engine::trust::TrustState::Untrusted { .. }
            | crate::engine::trust::TrustState::Changed { .. }
    ) || matches!(
        mcp_trust,
        crate::engine::trust::TrustState::Untrusted { .. }
            | crate::engine::trust::TrustState::Changed { .. }
    );
    checks.push(DoctorCheck {
        name: "workspace_config_trust".into(),
        status: if trust_warn {
            CheckStatus::Warn
        } else {
            CheckStatus::Ok
        },
        detail: format!(
            ".aria/hooks.json={}, .mcp.json={}",
            hooks_trust.as_str(),
            mcp_trust.as_str()
        ),
        suggestion: if trust_warn {
            "Run '/hooks trust' or '/mcp trust' interactively, or pass '--trust-workspace-config' in CI".into()
        } else {
            String::new()
        },
    });

    // 6. Optional live network probe
    if check_network {
        checks.push(probe_local_ollama());
        checks.push(probe_physical_service());
    }

    DoctorReport {
        checks,
        approval_policy: approval_policy_json,
    }
}

fn check_relay_bridge(workspace: &Path) -> DoctorCheck {
    let script = workspace.join("scripts").join("relay_bridge.py");
    if script.is_file() {
        DoctorCheck {
            name: "relay_bridge".into(),
            status: CheckStatus::Ok,
            detail: format!("found {}", script.display()),
            suggestion: String::new(),
        }
    } else {
        DoctorCheck {
            name: "relay_bridge".into(),
            status: CheckStatus::Warn,
            detail: "scripts/relay_bridge.py not found in workspace".into(),
            suggestion: "Run from repo root or restore scripts/relay_bridge.py for Arthera iOS/API device bridging".into(),
        }
    }
}

fn probe_physical_service() -> DoctorCheck {
    let url = std::env::var("ARIA_PHYSICAL_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8765/health".to_owned());
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_millis(600)))
        .build()
        .new_agent();
    match agent.get(&url).call() {
        Ok(resp) if resp.status().as_u16() == 200 => DoctorCheck {
            name: "physical_service".into(),
            status: CheckStatus::Ok,
            detail: format!("aria-physical reachable at {url}"),
            suggestion: String::new(),
        },
        _ => DoctorCheck {
            name: "physical_service".into(),
            status: CheckStatus::Warn,
            detail: format!("aria-physical not running at {url}"),
            suggestion: "Start with `aria-native physical serve --listen 127.0.0.1:8765` when using Physical AI supervision".into(),
        },
    }
}

pub fn format_doctor_report(report: &DoctorReport, zh: bool) -> String {
    let mut lines = Vec::new();
    lines.push(if zh {
        format!(
            "### Aria Code 原生诊断 (`/doctor`) — 状态: **{}**（通过 {} · 警告 {} · 错误 {}）",
            report.overall_status(),
            report.passed(),
            report.warnings(),
            report.errors()
        )
    } else {
        format!(
            "### Aria Code Native Doctor (`/doctor`) — status: **{}** ({} ok · {} warn · {} err)",
            report.overall_status(),
            report.passed(),
            report.warnings(),
            report.errors()
        )
    });
    for c in &report.checks {
        lines.push(format!(
            "- `{}` **{}**: {}",
            c.status.icon(),
            c.name,
            c.detail
        ));
        if !c.suggestion.is_empty() {
            lines.push(format!("  - ↳ {}", c.suggestion));
        }
    }
    lines.push(if zh {
        "\n> 💡 **可核对**：`/review` 让独立审查者审查未提交的改动，`/verify` 先运行检查再审查；用到带 provenance 信封的工具（如 financial-service）时，回答末尾会附上“可核对的来源”。".to_owned()
    } else {
        "\n> 💡 **Numbers you can check**: `/review` has an independent reviewer read the uncommitted change, and `/verify` runs the checks first, then the review. When a turn used a tool that returns a provenance envelope (for example financial-service), the answer ends with a \"Sources you can check\" note.".to_owned()
    });
    lines.push(if zh {
        "\n> 💡 **跨平台抗上下文腐化**：运行 `aria-native proxy` 可为 Claude Code / Cline / Cursor 提供透明压缩与防重复污染网关；运行 `aria-native mcp-serve --allow-write` 可暴露 `save_context_handoff` / `get_clean_handoff` 跨平台清零交接工具。".to_owned()
    } else {
        "\n> 💡 **Cross-platform Context Hygiene**: Run `aria-native proxy` to guard Claude Code / Cline / OpenAI clients against context rot, or `aria-native mcp-serve --allow-write` to expose `save_context_handoff` / `get_clean_handoff` over MCP.".to_owned()
    });
    lines.join("\n")
}

pub fn handle_doctor_command(workspace: &Path, arg: &str, zh: bool) -> (String, &'static str) {
    let tokens: Vec<&str> = arg.split_whitespace().collect();
    let want_json = tokens.contains(&"--json");
    let check_network = tokens.contains(&"--network");

    let report = run_doctor(workspace, check_network);
    let text = if want_json {
        serde_json::to_string_pretty(&report.to_json()).unwrap_or_else(|_| "{}".to_owned())
    } else {
        format_doctor_report(&report, zh)
    };
    let status = if report.errors() > 0 {
        "failed"
    } else {
        "completed"
    };
    (text, status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_doctor_reports_workspace_toolchain_and_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let report = run_doctor(dir.path(), false);
        assert!(report.passed() >= 2);
        assert!(
            report
                .checks
                .iter()
                .filter(|c| c.status == CheckStatus::Err && c.name != "default_route")
                .count()
                == 0
        );
        assert!(report.checks.iter().any(|c| c.name == "default_route"));
        assert!(report.checks.iter().any(|c| c.name == "rust_cli"));
        assert!(report.checks.iter().any(|c| c.name == "workspace"));
        assert!(report.checks.iter().any(|c| c.name == "go_runtime"));
        assert!(report.checks.iter().any(|c| c.name == "ecosystem_mcp"));
        assert!(report.checks.iter().any(|c| c.name == "relay_bridge"));

        let present_ws = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(present_ws.path().join("scripts")).unwrap();
        fs::write(present_ws.path().join("scripts/relay_bridge.py"), b"# stub").unwrap();
        assert_eq!(
            check_relay_bridge(present_ws.path()).status,
            CheckStatus::Ok
        );

        let (json_out, status) = handle_doctor_command(dir.path(), "--json", false);
        let route_blocks = report
            .checks
            .iter()
            .any(|c| c.name == "default_route" && c.status == CheckStatus::Err);
        assert_eq!(status, if route_blocks { "failed" } else { "completed" });
        let parsed: Value = serde_json::from_str(&json_out).expect("valid json");
        assert!(parsed["checks"].as_array().is_some());
        if route_blocks {
            assert!(
                json_out.contains("aria-code --local") || json_out.contains("ollama serve"),
                "expected actionable setup guidance in json_out: {json_out}"
            );
            assert!(!json_out.contains("could not find default credentials"));
        }
    }

    #[test]
    fn check_go_runtime_detects_local_workspace_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt_dir = dir.path().join("go").join("runtime");
        fs::create_dir_all(&rt_dir).expect("mkdir");
        let bin_name = if cfg!(windows) {
            "aria-runtime.exe"
        } else {
            "aria-runtime"
        };
        fs::write(rt_dir.join(bin_name), b"stub").expect("write stub");
        let check = check_go_runtime(dir.path());
        assert_eq!(check.name, "go_runtime");
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.detail.contains("local binary"));
    }

    #[test]
    fn missing_default_google_auth_is_a_setup_error_not_an_adc_dump() {
        let check = assess_default_route("google", "gemini-3.8-flash", false, true);
        assert_eq!(check.status, CheckStatus::Err);
        assert!(check.detail.contains("gemini-3.8-flash"));
        assert!(check.suggestion.contains("aria-code --local"));
        assert!(check.suggestion.contains("/model qwen2.5-coder:7b"));
        assert!(!check
            .suggestion
            .contains("could not find default credentials"));
        assert_eq!(
            assess_default_route("google", "gemini-3.8-flash", true, false).status,
            CheckStatus::Ok
        );
        assert_eq!(
            assess_default_route("ollama", "qwen2.5-coder:7b", false, true).status,
            CheckStatus::Ok
        );
        assert_eq!(
            assess_default_route("ollama", "qwen2.5-coder:7b", false, false).status,
            CheckStatus::Err
        );
    }
}
