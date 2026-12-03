//! Risk assessment for agent commands and tool calls (`aria-native risk`).

use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub(crate) const LEVEL_NAMES: [&str; 5] = ["none", "low", "medium", "high", "critical"];
const BASE_SCORE: [i64; 5] = [5, 20, 40, 65, 85];

#[derive(Debug, Clone)]
struct RiskDraft {
    level: usize,
    capabilities: BTreeSet<String>,
    reversible: bool,
    reasons: Vec<String>,
    hosts: Vec<String>,
    files: Vec<String>,
    systems: Vec<String>,
    summary: String,
}

impl RiskDraft {
    fn new() -> Self {
        Self {
            level: 0,
            capabilities: BTreeSet::new(),
            reversible: true,
            reasons: Vec::new(),
            hosts: Vec::new(),
            files: Vec::new(),
            systems: Vec::new(),
            summary: String::new(),
        }
    }

    fn add(&mut self, caps: &[&str]) {
        for &c in caps {
            self.capabilities.insert(c.to_string());
        }
    }

    fn append_new(list: &mut Vec<String>, item: String) {
        if !list.contains(&item) {
            list.push(item);
        }
    }

    fn raise_to(&mut self, level: usize, reason: &str, irreversible: bool) {
        if level > self.level {
            self.level = level;
        }
        if !reason.is_empty() {
            Self::append_new(&mut self.reasons, reason.to_string());
        }
        if irreversible {
            self.reversible = false;
        }
    }

    fn merge(&mut self, other: RiskDraft) {
        if other.level > self.level {
            self.level = other.level;
        }
        for c in other.capabilities {
            self.capabilities.insert(c);
        }
        self.reversible = self.reversible && other.reversible;
        for r in other.reasons {
            Self::append_new(&mut self.reasons, r);
        }
        for h in other.hosts {
            Self::append_new(&mut self.hosts, h);
        }
        for f in other.files {
            Self::append_new(&mut self.files, f);
        }
        for s in other.systems {
            Self::append_new(&mut self.systems, s);
        }
        if self.summary.is_empty() {
            self.summary = other.summary;
        }
    }

    fn freeze(self, extra: i64) -> Value {
        let mut score = BASE_SCORE[self.level.min(4)] + extra;
        if !self.reversible {
            score += 8;
        }
        if self.capabilities.contains("network.write") || self.capabilities.contains("network.read")
        {
            score += 3;
        }
        score = score.clamp(0, 100);
        let caps: Vec<String> = self.capabilities.into_iter().collect();
        json!({
            "level": self.level,
            "name": LEVEL_NAMES[self.level.min(4)],
            "score": score,
            "capabilities": caps,
            "reversible": self.reversible,
            "reasons": self.reasons,
            "hosts": self.hosts,
            "files": self.files,
            "systems": self.systems,
            "summary": self.summary,
        })
    }
}

fn normalize_command(command: &str) -> String {
    let raw = command.trim();
    if let Some((head, rest)) = raw.split_once(' ') {
        let alias = match head {
            "python" => "python3",
            "pip" => "pip3",
            _ => head,
        };
        format!("{alias} {rest}")
    } else {
        match raw {
            "python" => "python3".to_string(),
            "pip" => "pip3".to_string(),
            _ => raw.to_string(),
        }
    }
}

fn shell_control_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[|;&<>`\n]|\$\(").unwrap())
}

fn trim_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\s+2>&1)?(\s*\|\s*(tail|head)(\s+-n)?\s+-?\d+)?\s*$").unwrap())
}

fn device_redirect_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r">\s*/dev/").unwrap())
}

fn risk_segments_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\|\||&&|[|;&\n]").unwrap())
}

fn env_assignment_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\w+=").unwrap())
}

fn sed_in_place_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s-i\b").unwrap())
}

fn redirect_to_file_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r">>?\s*[^&\s]").unwrap())
}

fn url_pattern_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s'"]+"#).unwrap())
}

fn pipe_to_shell_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(curl|wget)\b[^|;&]*\|\s*(sudo\s+)?(ba|z|da)?sh\b").unwrap())
}

fn http_write_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\s-X\s*(POST|PUT|PATCH|DELETE)\b|\s--data\b|\s-d\s|\s--data-\w+|\s-F\s|\s--form\b)").unwrap()
    })
}

fn sql_write_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(insert|update|delete|drop|alter|truncate|create)\b").unwrap()
    })
}

fn secret_path_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(^|[\s/'"])(\.env(\.[\w-]+)?|\.npmrc|\.pypirc|\.netrc|id_rsa|id_ed25519|[\w.-]+\.pem|[\w.-]+\.key|credentials(\.json)?|\.aws/credentials|\.ssh/)(\s|$|['"])"#).unwrap()
    })
}

fn deploy_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        [
            r"^vercel\b.*--prod",
            r"^(fly|flyctl) deploy\b",
            r"^netlify deploy\b.*--prod",
            r"^firebase deploy\b",
            r"^gcloud (app|run|functions) deploy\b",
            r"^terraform (apply|destroy)\b",
            r"^pulumi (up|destroy)\b",
            r"^kubectl (apply|delete|rollout|scale)\b",
            r"^helm (install|upgrade|uninstall)\b",
            r"^docker push\b",
            r"^(npm|pnpm|yarn) publish\b",
            r"^twine upload\b",
            r"^cargo publish\b",
            r"^aws .*\b(deploy|update-function-code|s3 (rm|sync|cp))\b",
            r"^serverless deploy\b",
            r"^sls deploy\b",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    })
}

fn migration_res() -> &'static [Regex] {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        [
            r"\bmigrate\b",
            r"\balembic (upgrade|downgrade)\b",
            r"\bprisma (migrate|db push)\b",
            r"\bdb:(migrate|rollback|drop|reset)\b",
            r"\bknex migrate\b",
            r"\bflyway migrate\b",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    })
}

fn openocd_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(program|flash write_image)\b").unwrap())
}

fn avrdude_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"flash:w").unwrap())
}

fn key_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\s+]+").unwrap())
}

fn patch_target_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\+\+\+ (?:b/)?(\S+)").unwrap())
}

fn writes_a_device(command: &str) -> bool {
    for m in device_redirect_re().find_iter(command) {
        let after = &command[m.end()..];
        let mut allowed = false;
        for name in ["null", "stdout", "stderr", "tty"] {
            if let Some(rest) = after.strip_prefix(name) {
                let next_is_word = rest
                    .chars()
                    .next()
                    .is_some_and(|c| c == '_' || c.is_alphanumeric());
                if !next_is_word {
                    allowed = true;
                    break;
                }
            }
        }
        if !allowed && !after.starts_with("fd/") {
            return true;
        }
    }
    false
}

fn is_verification_command(command: &str) -> bool {
    let mut lowered = command.trim().to_lowercase();
    if let Some(m) = trim_suffix_re().find(&lowered) {
        lowered = format!("{}{}", &lowered[..m.start()], &lowered[m.end()..]);
    }
    if shell_control_re().is_match(&lowered) {
        return false;
    }
    const PREFIXES: [&str; 18] = [
        "python3 -m py_compile",
        "python -m py_compile",
        "python3 -m pytest",
        "python -m pytest",
        "pytest",
        "python3 -m unittest",
        "python -m unittest",
        "npm test",
        "npm run test",
        "yarn test",
        "pnpm test",
        "npm run build",
        "npx tsc --noemit",
        "tsc --noemit",
        "go test",
        "cargo test",
        "mypy",
        "ruff check",
    ];
    PREFIXES.iter().any(|p| lowered.starts_with(p))
}

fn classify_command_risk(command: &str) -> &'static str {
    let normalized = format!(" {} ", command.trim().to_lowercase());
    let stripped = normalized.trim();
    const HIGH: [&str; 20] = [
        " rm ",
        " rm -",
        "chmod ",
        "chown ",
        "mkfs",
        "dd if=",
        "docker ",
        "kubectl ",
        "shutdown",
        "reboot",
        "systemctl ",
        "launchctl ",
        "passwd",
        "sudo ",
        "git push",
        "git reset --hard",
        "git checkout --",
        "mv ",
        ":(){ :",
        "fork bomb",
    ];
    if HIGH.iter().any(|p| normalized.contains(p)) || writes_a_device(&normalized) {
        return "high";
    }
    if shell_control_re().is_match(stripped) {
        return "medium";
    }
    const LOW: [&str; 18] = [
        "ls",
        "pwd",
        "echo",
        "cat ",
        "head ",
        "tail ",
        "rg ",
        "find ",
        "git status",
        "git diff",
        "git log",
        "which ",
        "whoami",
        "date",
        "uname ",
        "env",
        "python3 --version",
        "node --version",
    ];
    if LOW.iter().any(|p| stripped.starts_with(p)) || stripped.starts_with("npm --version") {
        return "low";
    }
    "medium"
}

fn posix_split(s: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' | '\r' | '\n' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\\' => {
                if i + 1 >= chars.len() {
                    return None;
                }
                i += 1;
                word.push(chars[i]);
                in_word = true;
            }
            '\'' => {
                in_word = true;
                let mut closed = false;
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        closed = true;
                        break;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    return None;
                }
            }
            '"' => {
                in_word = true;
                let mut closed = false;
                i += 1;
                while i < chars.len() {
                    if chars[i] == '"' {
                        closed = true;
                        break;
                    }
                    if chars[i] == '\\'
                        && i + 1 < chars.len()
                        && (chars[i + 1] == '"' || chars[i + 1] == '\\')
                    {
                        i += 1;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                if !closed {
                    return None;
                }
            }
            _ => {
                word.push(c);
                in_word = true;
            }
        }
        i += 1;
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

fn shell_words(segment: &str) -> Vec<String> {
    if let Some(w) = posix_split(segment) {
        return w;
    }
    segment
        .split(|c: char| c.is_whitespace() || ('\u{001c}'..='\u{001f}').contains(&c))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn path_name(p: &str) -> String {
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if last == "." {
        String::new()
    } else {
        last.to_string()
    }
}

fn url_hosts(segment: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for m in url_pattern_re().find_iter(segment) {
        let raw = m.as_str();
        let after_scheme = raw
            .strip_prefix("https://")
            .or_else(|| raw.strip_prefix("http://"))
            .unwrap_or(raw);
        let authority = after_scheme.split('/').next().unwrap_or("");
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = if host_port.starts_with('[') {
            host_port
                .strip_prefix('[')
                .and_then(|s| s.split(']').next())
                .unwrap_or("")
        } else {
            host_port.split(':').next().unwrap_or("")
        };
        let lower = host.to_lowercase();
        if !lower.is_empty() && !hosts.contains(&lower) {
            hosts.push(lower);
        }
    }
    hosts
}

fn targets(words: &[String]) -> Vec<String> {
    words[1..]
        .iter()
        .filter(|w| !w.starts_with('-'))
        .cloned()
        .collect()
}

fn writes_firmware(head: &str, words: &[String], lowered: &str) -> bool {
    if head == "openocd" {
        return openocd_re().is_match(lowered);
    }
    if head == "avrdude" {
        return avrdude_re().is_match(lowered);
    }
    let verbs: &[&str] = match head {
        "esptool" | "esptool.py" => &[
            "write_flash",
            "write-flash",
            "erase_flash",
            "erase-flash",
            "erase_region",
            "erase-region",
        ],
        "dfu-util" => &["-D", "--download"],
        "st-flash" => &["write", "erase"],
        "stm32flash" => &["-w"],
        "nrfjprog" => &["--program", "--eraseall", "--recover"],
        "picotool" => &["load", "erase"],
        "fastboot" => &["flash", "flashall", "erase", "update"],
        "arduino-cli" | "pio" | "platformio" => &["upload"],
        "idf.py" => &["flash", "erase-flash", "erase_flash"],
        "west" => &["flash"],
        _ => return false,
    };
    words[1..].iter().any(|w| verbs.contains(&w.as_str()))
}

fn is_read_command(head: &str) -> bool {
    matches!(
        head,
        "ls" | "pwd"
            | "echo"
            | "cat"
            | "head"
            | "tail"
            | "less"
            | "more"
            | "wc"
            | "rg"
            | "grep"
            | "find"
            | "fd"
            | "tree"
            | "which"
            | "whoami"
            | "date"
            | "uname"
            | "file"
            | "stat"
            | "du"
            | "df"
            | "diff"
            | "sort"
            | "uniq"
            | "cut"
            | "awk"
            | "sed"
            | "jq"
            | "true"
            | "false"
            | "test"
            | "basename"
            | "dirname"
    )
}

fn installer_spec(head: &str, sub: &str) -> Option<(&'static str, &'static [&'static str])> {
    match head {
        "npm"
            if matches!(
                sub,
                "install" | "i" | "add" | "ci" | "update" | "uninstall" | "remove"
            ) =>
        {
            Some(("registry.npmjs.org", &["package.json", "package-lock.json"]))
        }
        "pnpm" if matches!(sub, "install" | "i" | "add" | "update" | "remove") => {
            Some(("registry.npmjs.org", &["package.json", "pnpm-lock.yaml"]))
        }
        "yarn" if matches!(sub, "install" | "add" | "upgrade" | "remove" | "") => {
            Some(("registry.yarnpkg.com", &["package.json", "yarn.lock"]))
        }
        "bun" if matches!(sub, "install" | "add" | "i" | "remove") => {
            Some(("registry.npmjs.org", &["package.json", "bun.lockb"]))
        }
        "pip" | "pip3" if matches!(sub, "install" | "uninstall") => Some(("pypi.org", &[])),
        "uv" if matches!(sub, "add" | "pip" | "sync" | "remove") => {
            Some(("pypi.org", &["pyproject.toml", "uv.lock"]))
        }
        "poetry" if matches!(sub, "add" | "install" | "update" | "remove") => {
            Some(("pypi.org", &["pyproject.toml", "poetry.lock"]))
        }
        "cargo" if matches!(sub, "add" | "install" | "update" | "remove") => {
            Some(("crates.io", &["Cargo.toml", "Cargo.lock"]))
        }
        "go" if matches!(sub, "get" | "install") => {
            Some(("proxy.golang.org", &["go.mod", "go.sum"]))
        }
        "gem" if matches!(sub, "install" | "uninstall") => Some(("rubygems.org", &[])),
        "bundle" if matches!(sub, "install" | "add" | "update") => {
            Some(("rubygems.org", &["Gemfile", "Gemfile.lock"]))
        }
        "brew" if matches!(sub, "install" | "uninstall" | "upgrade") => {
            Some(("formulae.brew.sh", &[]))
        }
        "apt" | "apt-get" if matches!(sub, "install" | "remove") => Some(("deb.debian.org", &[])),
        _ => None,
    }
}

fn assess_git(words: &[String], mut d: RiskDraft) -> RiskDraft {
    let args: Vec<&str> = words[1..]
        .iter()
        .filter(|w| !w.starts_with("-C"))
        .map(String::as_str)
        .collect();
    let sub = args
        .iter()
        .find(|w| !w.starts_with('-'))
        .copied()
        .unwrap_or("");
    match sub {
        "status" | "diff" | "log" | "show" | "blame" | "branch" | "rev-parse" | "ls-files"
        | "remote" | "describe" | "shortlog" | "grep" | "config" => {
            d.add(&["filesystem.read"]);
            d.summary = "Inspect repository".to_string();
        }
        "fetch" | "pull" | "clone" => {
            if sub == "clone" {
                d.add(&["network.read", "filesystem.write"]);
            } else {
                d.add(&["network.read", "git.history"]);
            }
            d.raise_to(2, &format!("git {sub} reaches a remote"), false);
            d.summary = format!("git {sub}");
        }
        "add" | "rm" | "mv" | "restore" | "stash" | "switch" | "checkout" | "worktree" => {
            d.add(&["git.stage"]);
            d.raise_to(
                1,
                &format!("git {sub} changes the working tree or index"),
                false,
            );
            if (sub == "checkout" && words.iter().any(|w| w == "--"))
                || (sub == "restore" && !words.iter().any(|w| w == "--staged"))
            {
                d.raise_to(4, "Discards uncommitted changes", true);
            }
            d.summary = format!("git {sub}");
        }
        "commit" | "merge" | "rebase" | "cherry-pick" | "revert" | "tag" | "am" => {
            d.add(&["git.commit"]);
            d.raise_to(3, &format!("git {sub} writes repository history"), false);
            d.summary = format!("git {sub}");
        }
        "push" => {
            d.add(&["git.push", "network.write"]);
            d.hosts.push("git remote".to_string());
            let mut force = words.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "--force" | "-f" | "--force-with-lease" | "--mirror" | "--delete" | "-d"
                )
            });
            if args.len() > 1 && args[1..].iter().any(|w| w.starts_with('+')) {
                force = true;
            }
            if force {
                d.raise_to(4, "Rewrites or deletes history on the remote", true);
                d.summary = "Force push".to_string();
            } else {
                d.raise_to(3, "Publishes commits to the remote", true);
                d.summary = "git push".to_string();
            }
        }
        "reset" | "clean" => {
            d.add(&["git.history"]);
            if words.iter().any(|w| w == "--hard") || sub == "clean" {
                d.raise_to(4, "Discards uncommitted work", true);
            } else {
                d.raise_to(1, "Moves the index", false);
            }
            d.summary = format!("git {sub}");
        }
        _ => {
            d.add(&["git.history"]);
            let label = if sub.is_empty() { "command" } else { sub };
            d.raise_to(1, &format!("git {label}"), false);
            d.summary = format!("git {sub}").trim().to_string();
        }
    }
    d
}

fn assess_gh(words: &[String], mut d: RiskDraft) -> RiskDraft {
    let sub = words.get(1).map(String::as_str).unwrap_or("");
    let action = words.get(2).map(String::as_str).unwrap_or("");
    d.hosts.push("github.com".to_string());
    if sub == "pr"
        && matches!(
            action,
            "create" | "merge" | "close" | "edit" | "comment" | "review" | "ready"
        )
    {
        d.add(&["github.pr", "network.write"]);
        let level = if action == "merge" { 4 } else { 3 };
        d.raise_to(
            level,
            &format!("gh pr {action} acts on GitHub"),
            action == "merge",
        );
        d.summary = format!("gh pr {action}");
    } else if matches!(sub, "release" | "repo" | "secret" | "workflow" | "api")
        && !matches!(action, "view" | "list" | "status" | "")
    {
        d.add(&["network.write"]);
        let level = if matches!(sub, "secret" | "release" | "repo") {
            4
        } else {
            3
        };
        d.raise_to(level, &format!("gh {sub} {action} changes GitHub"), true);
        d.summary = format!("gh {sub} {action}");
    } else {
        d.add(&["network.read"]);
        d.raise_to(2, "Reads from GitHub", false);
        d.summary = format!("gh {sub}").trim().to_string();
    }
    d
}

fn assess_segment(segment: &str) -> RiskDraft {
    let mut d = RiskDraft::new();
    let all_words = shell_words(segment);
    if all_words.is_empty() {
        return d;
    }
    let mut idx = 0;
    while idx < all_words.len() && env_assignment_re().is_match(&all_words[idx]) {
        idx += 1;
    }
    if idx < all_words.len() && all_words[idx] == "sudo" {
        d.add(&["system.admin"]);
        d.raise_to(4, "Runs with administrator privileges", true);
        d.systems.push("Operating system".to_string());
        idx += 1;
    }
    while idx + 1 < all_words.len()
        && matches!(all_words[idx].as_str(), "time" | "nice" | "nohup" | "env")
    {
        idx += 1;
    }
    if idx >= all_words.len() {
        return d;
    }
    let words = &all_words[idx..];
    let head = path_name(&words[0]);
    let sub = words.get(1).map(String::as_str).unwrap_or("");
    let lowered = segment.trim().to_lowercase();
    d.add(&["process.execute"]);

    let padded = format!(" {segment} ");
    if secret_path_re().is_match(&padded)
        && (is_read_command(&head) || head == "source" || head == ".")
    {
        d.add(&["secret.read"]);
        d.raise_to(4, "Reads a credentials or secrets file", true);
        d.summary = "Read secrets".to_string();
        return d;
    }
    if head == "env" || head == "printenv" {
        d.add(&["secret.read"]);
        d.raise_to(
            3,
            "Prints environment variables, which may hold secrets",
            false,
        );
        d.summary = "Print environment".to_string();
        return d;
    }
    if head == "git" {
        return assess_git(words, d);
    }
    if head == "gh" {
        return assess_gh(words, d);
    }
    if let Some((host, files)) = installer_spec(&head, sub) {
        d.add(&["package.install", "network.read"]);
        let reason = format!("Changes installed dependencies ({head} {sub})")
            .trim()
            .to_string();
        d.raise_to(2, &reason, false);
        d.hosts.push(host.to_string());
        for &f in files {
            d.files.push(f.to_string());
        }
        if files.is_empty() {
            if head.starts_with("pip") {
                d.systems.push("Python environment".to_string());
            } else if matches!(head.as_str(), "brew" | "apt" | "apt-get") {
                d.systems.push("System packages".to_string());
            } else {
                d.systems.push(format!("{head} environment"));
            }
        }
        d.summary = "Install dependency".to_string();
        return d;
    }
    if writes_firmware(&head, words, &lowered) {
        d.add(&["hardware.flash"]);
        d.raise_to(
            4,
            "Writes firmware to a device; a bad image can leave it unusable",
            true,
        );
        d.systems.push("Device firmware".to_string());
        d.summary = "Flash firmware".to_string();
        return d;
    }
    if head == "ros2"
        && words.len() >= 3
        && matches!(
            (words[1].as_str(), words[2].as_str()),
            ("topic", "pub")
                | ("service", "call")
                | ("action", "send_goal")
                | ("param", "set")
                | ("lifecycle", "set")
        )
    {
        d.add(&["actuator.command"]);
        d.raise_to(
            4,
            &format!(
                "Sends a command to a running robot (ros2 {} {}); it may move hardware",
                words[1], words[2]
            ),
            true,
        );
        d.systems.push("Robot / actuators".to_string());
        d.summary = "Command a robot".to_string();
        return d;
    }
    if deploy_res().iter().any(|re| re.is_match(&lowered)) {
        d.add(&["cloud.deploy", "network.write"]);
        d.raise_to(4, "Deploys or publishes outside this machine", true);
        d.systems
            .push("Production / remote environment".to_string());
        d.summary = "Deploy or publish".to_string();
        return d;
    }
    if migration_res().iter().any(|re| re.is_match(&lowered)) {
        d.add(&["database.write"]);
        d.raise_to(4, "Runs a database migration", true);
        d.systems.push("Database schema".to_string());
        d.summary = "Database migration".to_string();
        return d;
    }
    if matches!(
        head.as_str(),
        "psql" | "mysql" | "sqlite3" | "mongosh" | "mongo" | "redis-cli" | "cqlsh"
    ) {
        if sql_write_re().is_match(segment) {
            d.add(&["database.write"]);
            d.raise_to(4, "Writes to a database", true);
            d.systems.push("Database".to_string());
            d.summary = "Database write".to_string();
        } else {
            d.add(&["database.read"]);
            d.raise_to(2, "Connects to a database", false);
            d.systems.push("Database".to_string());
            d.summary = "Database query".to_string();
        }
        return d;
    }
    match head.as_str() {
        "curl" | "wget" | "http" | "https" | "httpie" | "xh" => {
            d.hosts.extend(url_hosts(segment));
            if head != "wget" && http_write_re().is_match(&padded) {
                d.add(&["network.write"]);
                d.raise_to(3, "Sends data to a remote server", true);
                d.summary = "Network write".to_string();
            } else {
                d.add(&["network.read"]);
                d.raise_to(2, "Fetches from the network", false);
                d.summary = "Network request".to_string();
            }
            return d;
        }
        "rm" | "rmdir" | "shred" | "unlink" => {
            d.add(&["filesystem.delete"]);
            let ts = targets(words);
            d.files.extend(ts.clone());
            d.raise_to(4, "Deletes files without a checkpoint", true);
            for t in ts {
                if matches!(t.as_str(), "/" | "~" | "*" | "." | "..")
                    || t.starts_with('/')
                    || t.starts_with('~')
                {
                    d.raise_to(4, "Deletes outside the workspace or a whole tree", false);
                    break;
                }
            }
            d.summary = "Delete files".to_string();
            return d;
        }
        "mv" | "cp" | "touch" | "mkdir" | "ln" | "tee" => {
            d.add(&["filesystem.write"]);
            let ts = targets(words);
            if let Some(last) = ts.last() {
                d.files.push(last.clone());
            }
            d.raise_to(1, "Changes files in the workspace", false);
            d.summary = "Change files".to_string();
            return d;
        }
        "chmod" | "chown" | "mkfs" | "dd" | "shutdown" | "reboot" | "systemctl" | "launchctl"
        | "passwd" | "kill" | "killall" | "pkill" | "docker" | "kubectl" => {
            d.add(&["system.admin"]);
            let level = if matches!(head.as_str(), "kill" | "pkill" | "killall" | "docker") {
                3
            } else {
                4
            };
            d.raise_to(level, "Changes system state outside the workspace", true);
            d.systems.push("Operating system".to_string());
            d.summary = "System change".to_string();
            return d;
        }
        _ => {}
    }
    if is_verification_command(segment) {
        d.add(&["filesystem.read"]);
        d.summary = "Verify".to_string();
        return d;
    }
    if is_read_command(&head) {
        if head == "sed" && sed_in_place_re().is_match(segment) {
            d.add(&["filesystem.write"]);
            d.raise_to(1, "Edits files in place", false);
            let ts = targets(words);
            if let Some(last) = ts.last() {
                d.files.push(last.clone());
            }
            d.summary = "Change files".to_string();
        } else {
            d.add(&["filesystem.read"]);
            d.summary = "Inspect".to_string();
        }
        return d;
    }
    d.add(&["filesystem.write"]);
    d.raise_to(
        1,
        &format!("Runs {head}, which may change files in the workspace"),
        false,
    );
    d.summary = format!("Run {head}");
    d
}

pub fn assess_command(command: &str) -> Value {
    let normalized = normalize_command(command);
    if normalized.is_empty() {
        return RiskDraft::new().freeze(0);
    }
    let mut d = RiskDraft::new();
    let mut segments: Vec<&str> = risk_segments_re()
        .split(&normalized)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        segments.push(&normalized);
    }
    let multi = segments.len() > 1;
    for seg in &segments {
        d.merge(assess_segment(seg));
    }
    if multi && d.summary.is_empty() {
        d.summary = "Compound command".to_string();
    }
    if pipe_to_shell_re().is_match(&normalized) {
        d.add(&["network.read"]);
        d.raise_to(4, "Runs a downloaded script without reading it", true);
        d.summary = "Download and run".to_string();
    }
    if writes_a_device(&normalized) {
        d.add(&["system.admin"]);
        d.raise_to(4, "Writes to a device", true);
    }
    if redirect_to_file_re().is_match(&normalized) && !d.capabilities.contains("filesystem.write") {
        d.add(&["filesystem.write"]);
        d.raise_to(1, "Redirects output into a file", false);
    }
    let legacy = classify_command_risk(&normalized);
    if legacy == "high" && d.level < 3 {
        d.raise_to(3, "Classified high-risk by the command policy", false);
    }
    if legacy == "medium" && d.level == 0 && !is_verification_command(&normalized) {
        d.raise_to(1, "", false);
    }
    let extra = if shell_control_re().is_match(&normalized) && multi {
        4
    } else {
        0
    };
    d.freeze(extra)
}

fn value_as_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn key_parts(key: Option<&Value>) -> HashSet<String> {
    let raw = value_as_str(key).to_lowercase();
    let mut out = HashSet::new();
    for p in key_split_re().split(&raw) {
        if p.is_empty() {
            continue;
        }
        let mapped = match p {
            "command" => "cmd",
            "option" | "opt" => "alt",
            "control" => "ctrl",
            "del" => "delete",
            "return" => "enter",
            "escape" => "esc",
            other => other,
        };
        out.insert(mapped.to_string());
    }
    out
}

fn assess_desktop(name: &str, params: &serde_json::Map<String, Value>) -> Value {
    let mut d = RiskDraft::new();
    d.systems.push("This computer's screen".to_string());
    if name == "computer_screenshot" {
        d.add(&["screen.capture"]);
        d.raise_to(
            3,
            "Captures everything visible on screen, which may include private content",
            false,
        );
        d.summary = "Capture the screen".to_string();
        return d.freeze(0);
    }
    let action = value_as_str(params.get("action")).trim().to_lowercase();
    d.add(&["desktop.control"]);
    if action == "move" || action == "scroll" {
        d.raise_to(2, "Moves the pointer or scrolls on the live desktop", false);
        d.summary = format!("Desktop {action}");
        return d.freeze(0);
    }
    d.raise_to(3, "Drives the mouse or keyboard of the live desktop", true);
    let label = if action.is_empty() {
        "input"
    } else {
        action.as_str()
    };
    d.summary = format!("Desktop {label}");
    if action == "type" {
        let text = value_as_str(params.get("text"));
        if text.contains('\n') || text.contains('\r') {
            d.raise_to(
                4,
                "Types a line break, which submits or runs whatever is focused",
                true,
            );
        }
    } else if action == "key" {
        let parts = key_parts(params.get("key"));
        const DESTRUCTIVE: [&[&str]; 11] = [
            &["cmd", "q"],
            &["cmd", "alt", "q"],
            &["cmd", "shift", "q"],
            &["alt", "f4"],
            &["ctrl", "alt", "delete"],
            &["cmd", "alt", "esc"],
            &["cmd", "delete"],
            &["cmd", "backspace"],
            &["ctrl", "shift", "delete"],
            &["cmd", "shift", "delete"],
            &["ctrl", "shift", "q"],
        ];
        if DESTRUCTIVE
            .iter()
            .any(|combo| combo.iter().all(|k| parts.contains(*k)))
        {
            d.raise_to(4, "Key combination that quits, closes or deletes", true);
        }
    }
    d.freeze(0)
}

pub(crate) fn tool_paths(params: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut paths = Vec::new();
    for key in ["path", "file_path", "filename", "target", "notebook_path"] {
        if let Some(Value::String(s)) = params.get(key) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                paths.push(trimmed.to_string());
            }
        }
    }
    if let Some(Value::String(patch)) = params.get("patch") {
        for caps in patch_target_re().captures_iter(patch) {
            if let Some(m) = caps.get(1) {
                if m.as_str() != "/dev/null" {
                    paths.push(m.as_str().to_string());
                }
            }
        }
    }
    paths
}

pub(crate) fn expand_user(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let rest = p.strip_prefix('~').unwrap_or("").trim_start_matches('/');
            if rest.is_empty() {
                return home;
            }
            return PathBuf::from(home).join(rest).to_string_lossy().to_string();
        }
    }
    p.to_string()
}

fn clean_abs(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn resolve_loose(p: &str) -> PathBuf {
    let abs = clean_abs(Path::new(p));
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut current = abs.clone();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(&current) {
            let mut out = resolved;
            for seg in rest.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        let Some(parent) = current.parent() else {
            return abs;
        };
        if parent == current {
            return abs;
        }
        if let Some(name) = current.file_name() {
            rest.push(name.to_os_string());
        }
        current = parent.to_path_buf();
    }
}

fn inside_root(path: &str, root: &str) -> bool {
    if root.is_empty() {
        return true;
    }
    let expanded = expand_user(path);
    let candidate = if Path::new(&expanded).is_absolute() {
        PathBuf::from(&expanded)
    } else {
        Path::new(root).join(&expanded)
    };
    let res_root = resolve_loose(root);
    let res_cand = resolve_loose(&candidate.to_string_lossy());
    res_cand.starts_with(&res_root)
}

fn assess_subagent(params: &serde_json::Map<String, Value>) -> Value {
    let role = params
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let mut d = RiskDraft::new();
    if role == "implementer" {
        d.add(&["filesystem.write"]);
        d.raise_to(
            1,
            "Edits an isolated git worktree and returns the diff",
            false,
        );
        d.summary = "Implement in a worktree".to_string();
        return d.freeze(0);
    }
    d.add(&["filesystem.read"]);
    let label = if role.is_empty() {
        "researcher"
    } else {
        role.as_str()
    };
    d.summary = format!("Delegate a {label}");
    d.freeze(0)
}

pub fn assess_tool(
    tool: &str,
    params: Option<&serde_json::Map<String, Value>>,
    root: &str,
) -> Value {
    let name = tool.trim();
    let empty = serde_json::Map::new();
    let params = params.unwrap_or(&empty);
    let root_expanded = if root.is_empty() {
        String::new()
    } else {
        expand_user(root)
    };
    if name == "run_command" {
        let cmd = params.get("command").and_then(|v| v.as_str()).unwrap_or("");
        return assess_command(cmd);
    }
    if name == "spawn_subagent" {
        return assess_subagent(params);
    }
    let mut d = RiskDraft::new();
    if matches!(
        name,
        "read_file"
            | "list_files"
            | "search_code"
            | "glob"
            | "project_context"
            | "git_status"
            | "git_diff"
            | "repo_map"
            | "find_symbol"
            | "code_diagnostics"
            | "analyze_file"
            | "notebook_read"
            | "update_todos"
    ) {
        d.add(&["filesystem.read"]);
        d.summary = "Inspect".to_string();
    } else if matches!(
        name,
        "write_file"
            | "edit_file"
            | "multi_edit"
            | "apply_change"
            | "apply_patch"
            | "notebook_edit"
    ) {
        let paths = tool_paths(params);
        d.add(&["filesystem.write"]);
        d.files.extend(paths.clone());
        d.raise_to(1, "Edits files in the workspace (checkpointed)", false);
        let mut outside = Vec::new();
        let mut secrets = Vec::new();
        for p in paths {
            if !inside_root(&p, &root_expanded) {
                outside.push(p.clone());
            }
            if secret_path_re().is_match(&format!(" {p} ")) {
                secrets.push(p);
            }
        }
        if !outside.is_empty() {
            d.raise_to(
                3,
                &format!("Writes outside the workspace: {}", outside.join(", ")),
                false,
            );
        }
        if !secrets.is_empty() {
            d.add(&["secret.read"]);
            d.raise_to(4, "Writes a credentials or secrets file", false);
        }
        d.summary = "Edit files".to_string();
    } else if matches!(name, "computer_action" | "computer_screenshot") {
        return assess_desktop(name, params);
    } else if matches!(
        name,
        "web_fetch"
            | "web_search"
            | "get_market_data"
            | "get_market_history"
            | "browser_navigate"
            | "browser_screenshot"
    ) {
        d.add(&["network.read"]);
        if let Some(Value::String(u)) = params.get("url") {
            d.hosts.extend(url_hosts(u));
        }
        d.raise_to(2, "Fetches from the network", false);
        d.summary = "Network request".to_string();
    } else if name == "github" {
        let action = params
            .get("action")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| params.get("command").and_then(|v| v.as_str()))
            .unwrap_or("");
        if !action.is_empty() {
            return assess_command(&format!("gh {action}"));
        }
        d.add(&["network.read"]);
        d.hosts.push("github.com".to_string());
        d.summary = "Read GitHub".to_string();
        d.raise_to(2, "Reads from GitHub", false);
    } else if name == "broker_order" {
        d.add(&["network.write"]);
        d.raise_to(4, "Places an order with a broker", true);
        d.systems.push("Brokerage account".to_string());
        d.summary = "Broker order".to_string();
    } else {
        d.add(&["process.execute"]);
        let label = if name.is_empty() { "unknown" } else { name };
        d.raise_to(1, &format!("Runs the {label} tool"), false);
        d.summary = if name.is_empty() {
            "Unknown tool".to_string()
        } else {
            format!("Run {name}")
        };
    }
    d.freeze(0)
}

pub fn handle_risk_cli(raw: &str) -> Result<String, String> {
    let val: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid risk JSON: {e}"))?;
    if let Some(arr) = val.as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            out.push(assess_request_value(item));
        }
        serde_json::to_string(&out).map_err(|e| e.to_string())
    } else {
        let res = assess_request_value(&val);
        serde_json::to_string(&res).map_err(|e| e.to_string())
    }
}

pub fn risk_card(a: &Value) -> Vec<String> {
    let level = a.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
    let name = a.get("name").and_then(|v| v.as_str()).unwrap_or("none");
    let score = a.get("score").and_then(|v| v.as_i64()).unwrap_or(0);
    let reversible = if a
        .get("reversible")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        "reversible"
    } else {
        "not reversible"
    };
    let mut lines = vec![format!(
        "Risk     L{level} {name} · {score}/100 · {reversible}"
    )];

    let mut push_row = |label: &str, key: &str, max_items: usize, show_more: bool| {
        let shown: Vec<&str> = a
            .get(key)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if shown.is_empty() {
            return;
        }
        let mut text = shown[..shown.len().min(max_items)].join(", ");
        if show_more && shown.len() > max_items {
            text.push_str(&format!(" +{}", shown.len() - max_items));
        }
        let pad = 9usize.saturating_sub(label.len());
        lines.push(format!("{label}{}{text}", " ".repeat(pad)));
    };
    push_row("Network", "hosts", 4, true);
    push_row("Files", "files", 4, true);
    push_row("Affects", "systems", 4, true);
    push_row("Why", "reasons", 2, false);
    lines
}

fn assess_request_value(item: &Value) -> Value {
    if item.get("op").and_then(|v| v.as_str()) == Some("card") {
        let assessment = item.get("assessment").unwrap_or(&Value::Null);
        return json!({ "card": risk_card(assessment) });
    }
    let mut res = if let Some(cmd) = item.get("command").and_then(|v| v.as_str()) {
        assess_command(cmd)
    } else {
        let tool = item.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        let params = item.get("params").and_then(|v| v.as_object());
        let root = item.get("root").and_then(|v| v.as_str()).unwrap_or("");
        assess_tool(tool, params, root)
    };
    if item
        .get("with_card")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let card = risk_card(&res);
        if let Some(obj) = res.as_object_mut() {
            obj.insert("card".to_string(), json!(card));
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_assess_command_levels() {
        let ls = assess_command("ls -la");
        assert_eq!(ls["level"], 0);
        let rm = assess_command("rm -rf /");
        assert_eq!(rm["level"], 4);
        let npm = assess_command("npm install");
        assert_eq!(npm["level"], 2);
        let dev_null = assess_command("echo x > /dev/null");
        assert!(!dev_null["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "system.admin"));
    }

    #[test]
    fn test_assess_tool_subagent() {
        let rev = assess_tool(
            "spawn_subagent",
            json!({"role": "reviewer"}).as_object(),
            "/tmp",
        );
        assert_eq!(rev["level"], 0);
        let imp = assess_tool(
            "spawn_subagent",
            json!({"role": "implementer"}).as_object(),
            "/tmp",
        );
        assert_eq!(imp["level"], 1);
    }

    #[test]
    fn test_risk_card() {
        let card = risk_card(&json!({
            "level": 3,
            "name": "high",
            "score": 65,
            "reversible": false,
            "hosts": ["a.com", "b.com", "c.com", "d.com", "e.com"],
            "files": ["foo.txt"],
            "systems": ["Git"],
            "reasons": ["r1", "r2", "r3"],
        }));
        assert_eq!(card[0], "Risk     L3 high · 65/100 · not reversible");
        assert_eq!(card[1], "Network  a.com, b.com, c.com, d.com +1");
        assert_eq!(card[2], "Files    foo.txt");
        assert_eq!(card[3], "Affects  Git");
        assert_eq!(card[4], "Why      r1, r2");
    }
}
