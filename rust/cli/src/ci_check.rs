//! Read-only verification of one explicitly selected GitHub Actions attempt.
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const API: &str = "https://api.github.com";
const MAX: u64 = 8 * 1024 * 1024;
const HELP: &str = "Usage: aria-code ci-check --target FILE [--text]\n\nVerify results from one historical GitHub Actions attempt using local gh login. Read only.";

struct Target<'a> {
    repo: &'a str,
    sha: &'a str,
    run: u64,
    attempt: u64,
    job: &'a str,
    step: &'a str,
    format: &'a str,
    command: &'a str,
}

impl<'a> Target<'a> {
    fn parse(v: &'a Value) -> Option<Self> {
        let s = |key: &str| v.get(key)?.as_str().filter(|s| !s.trim().is_empty());
        let n = |key: &str| v.get(key)?.as_u64().filter(|n| *n > 0);
        let t = Self {
            repo: s("repo")?,
            sha: s("sha")?,
            run: n("run")?,
            attempt: n("attempt")?,
            job: s("job")?,
            step: s("step")?,
            format: s("format")?,
            command: s("command")?,
        };
        if matches!(t.format, "tap" | "pytest" | "vitest")
            && is_repo_slug(t.repo)
            && is_commit_sha(t.sha)
        {
            Some(t)
        } else {
            None
        }
    }
}

pub(crate) fn is_repo_slug(value: &str) -> bool {
    rx(r"\A[A-Za-z0-9_-][A-Za-z0-9_.-]*/[A-Za-z0-9_-][A-Za-z0-9_.-]*\z").is_match(value)
}

pub(crate) fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static CI regex")
}

#[derive(Clone, Copy)]
struct FetchError {
    reason: &'static str,
    http: Option<u16>,
}

impl From<&'static str> for FetchError {
    fn from(reason: &'static str) -> Self {
        Self { reason, http: None }
    }
}

fn api_http_error(stderr: &[u8]) -> Option<u16> {
    // Only use an exit diagnostic emitted by gh. Never display the raw stderr.
    if stderr.len() > 16_384 {
        return None;
    }
    let diagnostic = String::from_utf8_lossy(stderr);
    let re = rx(r"(?m)^gh: [^\r\n]{1,512} \(HTTP ([45]\d\d)\)\r?$");
    let mut matches = re.captures_iter(&diagnostic);
    let code = matches.next()?.get(1)?.as_str().parse::<u16>().ok()?;
    matches.next().is_none().then_some(code)
}

fn gh(args: &[&str], timeout: Duration) -> Result<Vec<u8>, FetchError> {
    let mut child = Command::new("gh")
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env_remove("GH_DEBUG")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "github_cli_missing"
            } else {
                "github_cli_read_failed"
            }
        })?;
    let diagnostic = child.stderr.take().expect("piped gh stderr");
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        diagnostic
            .take(16_385)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    let output = child.stdout.take().expect("piped gh output");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        output.take(MAX + 1).read_to_end(&mut bytes).map(|_| bytes)
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if reader.is_finished() && stderr_reader.is_finished() => {
                let bytes = reader
                    .join()
                    .map_err(|_| "github_cli_read_failed")?
                    .map_err(|_| "github_cli_read_failed")?;
                let stderr = stderr_reader
                    .join()
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                if bytes.len() as u64 > MAX {
                    return Err("response_too_large".into());
                }
                return if status.success() {
                    Ok(bytes)
                } else {
                    Err(FetchError {
                        reason: "github_cli_read_failed",
                        http: if args.first() == Some(&"api") {
                            api_http_error(&stderr)
                        } else {
                            None
                        },
                    })
                };
            }
            Ok(_) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("github_cli_timeout".into());
            }
        }
    }
}

fn gh_get(path: &str, log: bool) -> Result<Vec<u8>, FetchError> {
    let result = gh(
        &["api", "--hostname", "github.com", "--method", "GET", path],
        Duration::from_secs(25),
    );
    result.map_err(|mut error| {
        error.reason = match (log, error.reason) {
            (true, "github_cli_timeout") => "job_log_timeout",
            (true, "response_too_large") => "job_log_unusable",
            (true, "github_cli_read_failed") => "github_cli_job_log_unavailable",
            (false, "response_too_large") => "github_response_too_large",
            _ => error.reason,
        };
        error
    })
}

fn hold(reason: &str, outcome: &str) -> Value {
    json!({"status":"unverified", "reason":reason, "outcome":outcome, "passed":null, "skipped":null})
}

fn fetch_failure(error: FetchError, outcome: &str) -> Value {
    let mut out = hold(error.reason, outcome);
    if let Some(http) = error.http {
        out["http"] = json!(http);
    }
    out
}

fn mismatch(reason: &str) -> Value {
    hold(reason, "evidence_mismatch")
}

fn state(
    v: &Value,
    reason: &str,
    scope: &str,
    source: String,
    target: &Target,
    job: Option<u64>,
) -> Value {
    let outcome = if v["status"] == "completed" && v["conclusion"] == "failure" {
        "ci_failed"
    } else {
        "ci_not_completed"
    };
    let mut row = hold(reason, outcome);
    row["scope"] = json!(scope);
    row["source"] = json!(source);
    row["github_status"] = v["status"].clone();
    row["github_conclusion"] = v["conclusion"].clone();
    row["run"] = json!(target.run);
    row["attempt"] = json!(target.attempt);
    if let Some(id) = job {
        row["job"] = json!(id);
    }
    row
}

fn success(v: &Value) -> bool {
    v["status"] == "completed" && v["conclusion"] == "success"
}

fn collect(target: &Target, fetch: impl Fn(&str, bool) -> Result<Vec<u8>, FetchError>) -> Value {
    let metadata = |path: &str| -> Result<Value, FetchError> {
        serde_json::from_slice(&fetch(path, false)?).map_err(|_| "github_response_invalid".into())
    };
    let base = format!("repos/{}/actions", target.repo);
    let pin = format!("{base}/runs/{}/attempts/{}", target.run, target.attempt);
    let run = match metadata(&pin) {
        Ok(v) => v,
        Err(r) => return fetch_failure(r, "github_unavailable"),
    };
    if run["id"].as_u64() != Some(target.run)
        || run["run_attempt"].as_u64() != Some(target.attempt)
        || run["head_sha"].as_str() != Some(target.sha)
    {
        return mismatch("wrong_run_attempt_or_commit");
    }
    if run["jobs_url"].as_str() != Some(format!("{API}/{pin}/jobs").as_str()) {
        return mismatch("wrong_attempt_jobs_url");
    }
    if !success(&run) {
        return state(
            &run,
            "run_attempt_not_successful",
            "run",
            format!(
                "https://github.com/{}/actions/runs/{}/attempts/{}",
                target.repo, target.run, target.attempt
            ),
            target,
            None,
        );
    }
    let mut jobs = Vec::new();
    let mut total = None;
    let mut ids = HashSet::new();
    for page in 1..=10 {
        let query = if page == 1 {
            String::new()
        } else {
            format!("&page={page}")
        };
        let data = match metadata(&format!("{pin}/jobs?per_page=100{query}")) {
            Ok(v) => v,
            Err(r) => return fetch_failure(r, "github_unavailable"),
        };
        let (Some(n), Some(group)) = (data["total_count"].as_u64(), data["jobs"].as_array()) else {
            return mismatch("attempt_jobs_incomplete");
        };
        if total.is_some_and(|old| old != n) || n > 1000 {
            return mismatch("attempt_jobs_incomplete");
        }
        total = Some(n);
        for job in group {
            let Some(id) = job["id"].as_u64().filter(|id| *id > 0) else {
                return mismatch("attempt_jobs_incomplete");
            };
            if !ids.insert(id) {
                return mismatch("attempt_jobs_incomplete");
            }
            jobs.push(job.clone());
        }
        if jobs.len() as u64 == n {
            break;
        }
        if jobs.len() as u64 > n || group.is_empty() {
            return mismatch("attempt_jobs_incomplete");
        }
    }
    if Some(jobs.len() as u64) != total {
        return mismatch("attempt_jobs_incomplete");
    }
    let mut matching = jobs
        .iter()
        .filter(|j| j["name"].as_str() == Some(target.job));
    let Some(job) = matching.next().filter(|_| matching.next().is_none()) else {
        return mismatch("job_missing_or_ambiguous");
    };
    let id = job["id"].as_u64().expect("validated job ID");
    if job["run_id"].as_u64() != Some(target.run)
        || job["run_attempt"].as_u64() != Some(target.attempt)
        || job["head_sha"].as_str() != Some(target.sha)
        || job["url"].as_str() != Some(format!("{API}/{base}/jobs/{id}").as_str())
    {
        return mismatch("job_not_bound_to_attempt");
    }
    let source = format!(
        "https://github.com/{}/actions/runs/{}/job/{id}",
        target.repo, target.run
    );
    if !success(job) {
        return state(job, "job_not_successful", "job", source, target, Some(id));
    }
    let mut matches = job["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["name"].as_str() == Some(target.step));
    let Some(step) = matches.next().filter(|_| matches.next().is_none()) else {
        return mismatch("test_step_missing_or_ambiguous");
    };
    if !success(step) {
        return state(
            step,
            "test_step_not_successful",
            "step",
            source,
            target,
            Some(id),
        );
    }
    let log = match fetch(&format!("{base}/jobs/{id}/logs"), true) {
        Ok(v) => v,
        Err(r) => {
            let mut out = fetch_failure(r, "logs_unavailable");
            out["run"] = json!(target.run);
            out["attempt"] = json!(target.attempt);
            out["job"] = json!(id);
            out["source"] = json!(source);
            return out;
        }
    };
    let lines = match evidence(&String::from_utf8_lossy(&log), target) {
        Some(lines) => lines,
        None => return mismatch("wrong_checkout_or_command"),
    };
    let Some((passed, skipped)) = counts(target.format, &lines).filter(|(p, _)| *p > 0) else {
        return mismatch("test_counts_not_verified");
    };
    json!({"status":"verified", "outcome":"verified","repo":target.repo,"commit":target.sha,
           "run":target.run,"attempt":target.attempt,"job":id,"step":target.step,
           "passed":passed,"skipped":skipped,"source":source})
}

const WORKSPACE_PYTEST: &str = r#"cd -- "$GITHUB_WORKSPACE" && pwd -P && pytest"#;
const CHECKOUT: &str = "Syncing repository: ";

fn checkout_path<'a>(lines: &'a [String]) -> Option<&'a str> {
    let mut paths = lines.iter().filter_map(|line| {
        line.strip_prefix("Working directory is '")
            .and_then(|s| s.strip_suffix('\''))
    });
    let path = paths.next()?;
    let rel = path.strip_prefix('/')?;
    (paths.next().is_none() && rel.split('/').all(|p| !matches!(p, "" | "." | "..")))
        .then_some(path)
}

fn evidence(log: &str, t: &Target) -> Option<Vec<String>> {
    let ansi = rx(r"\x1b\[[0-9;]*m");
    let stamp = rx(r"^\d{4}-\d\d-\d\dT\S+\s");
    let lines: Vec<_> = log
        .lines()
        .map(|l| stamp.replace(&ansi.replace_all(l, ""), "").into_owned())
        .collect();
    let names = format!("Syncing repository: {}", t.repo);
    let mut matches = lines.iter().enumerate().filter(|(_, l)| **l == names);
    let (left, _) = matches.next().filter(|_| matches.next().is_none())?;
    let right = (left + 1..lines.len())
        .find(|&i| lines[i].starts_with("Syncing repository: "))
        .unwrap_or(lines.len());
    let mut rev = (left + 1..right.saturating_sub(1)).filter(|&i| {
        lines[i].starts_with("[command]") && lines[i].ends_with("git log -1 --format=%H")
    });
    let r = rev.next().filter(|_| rev.next().is_none())?;
    if lines[r + 1] != t.sha {
        return None;
    }
    let marker = format!("##[group]Run {}", t.command);
    let mut starts = lines.iter().enumerate().filter(|(_, l)| **l == marker);
    let (start, _) = starts.next().filter(|_| starts.next().is_none())?;
    if start <= r + 1 {
        return None;
    }
    let mut end = (start + 1..lines.len())
        .find(|&i| lines[i].starts_with("##[group]") || lines[i].starts_with(CHECKOUT))
        .unwrap_or(lines.len());
    let mut summary_start = start + 1;
    if start >= right {
        // A dependency checkout does not prove which directory runs the tests.
        // Require an explicit workspace command and its physical path on stdout.
        let argv = t.command.strip_prefix(WORKSPACE_PYTEST)?;
        if !rx(r"\A(?: [A-Za-z0-9_./=:-]+)*\z").is_match(argv) {
            return None;
        }
        let root = checkout_path(&lines[left + 1..right])?;
        let prefix = format!("{root}/");
        let bounds: Vec<_> = (right..start)
            .filter(|&i| lines[i].starts_with(CHECKOUT))
            .chain(std::iter::once(start))
            .collect();
        for pair in bounds.windows(2) {
            if !checkout_path(&lines[pair[0] + 1..pair[1]])?.starts_with(&prefix) {
                return None;
            }
        }
        let header_end = (start + 1..end).find(|&i| lines[i] == "##[endgroup]")?;
        if header_end + 1 >= end || lines[header_end + 1] != root {
            return None;
        }
        summary_start = header_end + 2;
    } else {
        end = end.min(right);
    }
    let summaries = rx(r"^\d+ passed|^\s*Tests\s+\d+|^# (tests|pass|fail|skipped) \d+$");
    Some(
        lines[summary_start..end]
            .iter()
            .filter(|l| summaries.is_match(l))
            .cloned()
            .collect(),
    )
}

fn counts(kind: &str, lines: &[String]) -> Option<(u64, u64)> {
    if lines.len() > 20 || lines.iter().any(|s| s.len() > 512) {
        return None;
    }
    match (kind, lines) {
        ("pytest", [line]) => {
            let re = rx(
                r"\A(\d+) passed(?:, (\d+) skipped)?(?:, \d+ subtests passed)? in [0-9.]+s(?: \([0-9:]+\))?\z",
            );
            let c = re.captures(line)?;
            Some((
                c[1].parse().ok()?,
                c.get(2).map_or("0", |m| m.as_str()).parse().ok()?,
            ))
        }
        ("vitest", [line]) => {
            let re = rx(r"\A\s*Tests\s+(\d+) passed(?:\s*\|\s*(\d+) skipped)?\s*\((\d+)\)\s*\z");
            let c = re.captures(line)?;
            let pass: u64 = c[1].parse().ok()?;
            let skip: u64 = c.get(2).map_or("0", |m| m.as_str()).parse().ok()?;
            (pass.checked_add(skip)? == c[3].parse::<u64>().ok()?).then_some((pass, skip))
        }
        ("tap", [_, _, _, _]) => {
            let re = rx(r"\A# (tests|pass|fail|skipped) (\d+)\z");
            let mut stats = HashMap::new();
            for l in lines {
                let c = re.captures(l)?;
                if stats
                    .insert(c.get(1)?.as_str(), c[2].parse::<u64>().ok()?)
                    .is_some()
                {
                    return None;
                }
            }
            let (pass, skip) = (*stats.get("pass")?, *stats.get("skipped")?);
            (*stats.get("fail")? == 0 && *stats.get("tests")? == pass.checked_add(skip)?)
                .then_some((pass, skip))
        }
        _ => None,
    }
}

fn wording(outcome: &str) -> (&'static str, &'static str) {
    match outcome {
        "ci_failed" => ("CI 已失败", "查看对应的 GitHub 运行、作业或测试步骤。"),
        "logs_unavailable" => (
            "日志无法读取",
            "检查该作业日志的访问权限或保留期限；没有日志不代表测试失败。",
        ),
        "evidence_mismatch" => (
            "证据对不上",
            "核对提交、运行批次、作业、测试命令和日志摘要。",
        ),
        "ci_not_completed" => (
            "CI 未得到可验收结果",
            "检查运行是否仍在进行、被取消或跳过。",
        ),
        "github_unavailable" => (
            "GitHub 记录无法读取",
            "检查运行编号、访问权限和连接；未读取到记录不代表 CI 失败。",
        ),
        "invalid_target" => (
            "验证目标无效",
            "检查目标文件中的仓库、提交、运行批次和测试配置。",
        ),
        _ => ("测试结果已核实", "通过与跳过分别统计。"),
    }
}

fn apply_wording(out: &mut Value) {
    let outcome = out["outcome"].as_str().unwrap_or_default();
    let (message, next) = wording(outcome);
    let log = outcome == "logs_unavailable";
    let subject = if log {
        "GitHub 作业日志"
    } else {
        "GitHub 记录"
    };
    let detail = match out["http"].as_u64() {
        Some(401) => Some((
            "authentication_required",
            format!("{subject}需要重新认证（401）"),
            "检查本机 GitHub CLI 登录；没有可核实的测试计数。",
        )),
        Some(403) => Some((
            "access_denied_or_limited",
            format!("{subject}访问被拒或受限（403）"),
            "检查 Actions 读取权限和 API 限制，不要把它当作 CI 失败。",
        )),
        Some(404) => Some((
            "not_found_or_hidden",
            format!("{subject}不存在或当前账号不可见（404）"),
            "核对指定运行批次及访问权限；不会改用其他批次。",
        )),
        Some(429) => Some((
            "rate_limited",
            format!("{subject}请求被限流（429）"),
            "等限制解除后再读同一条记录；无需重跑 CI。",
        )),
        Some(code @ 500..=599) => Some((
            "server_error",
            format!("{subject}服务暂不可用（{code}）"),
            "稍后重试同一条只读请求；无需重跑 CI。",
        )),
        _ if matches!(
            out["reason"].as_str(),
            Some("github_cli_timeout" | "job_log_timeout")
        ) =>
        {
            Some((
                "timeout",
                format!("{subject}读取超时"),
                "检查连接后重试同一条记录；不会自动重跑 CI。",
            ))
        }
        _ => None,
    };
    if let Some((kind, text, hint)) = detail {
        out["read_failure"] = json!(kind);
        out["message"] = json!(text);
        out["next_action"] = json!(hint);
    } else {
        out["message"] = json!(message);
        out["next_action"] = json!(next);
    }
}

fn verify_live(t: &Target<'_>) -> Value {
    match gh(
        &["auth", "status", "--hostname", "github.com"],
        Duration::from_secs(15),
    ) {
        Err(error) if error.reason == "github_cli_read_failed" => {
            hold("github_cli_auth_unavailable", "github_unavailable")
        }
        Err(error) => fetch_failure(error, "github_unavailable"),
        Ok(_) => collect(t, gh_get),
    }
}

fn verify_target(
    value: Option<&Value>,
    delivery_commit: Option<&str>,
    delivery_repo: Option<&str>,
    live: impl FnOnce(&Target<'_>) -> Value,
) -> Value {
    let target = value.and_then(Target::parse);
    let input_match = delivery_commit
        .zip(target.as_ref())
        .map(|(expected, t)| expected == t.sha);
    let repo_match = delivery_repo
        .zip(target.as_ref())
        .map(|(expected, t)| expected.eq_ignore_ascii_case(t.repo));
    let mut out = match target.as_ref() {
        None => hold("malformed_target", "invalid_target"),
        Some(_) if repo_match == Some(false) => mismatch("delivery_repo_mismatch"),
        Some(_) if input_match == Some(false) => mismatch("delivery_commit_mismatch"),
        Some(t) => live(t),
    };
    if let Some(t) = target {
        out["selected_target"] = json!({
            "repo": t.repo, "commit": t.sha, "run": t.run,
            "attempt": t.attempt, "job": t.job, "step": t.step,
        });
    }
    if let Some(expected) = delivery_commit {
        out["delivery_commit"] = json!(expected);
        out["input_commit_match"] = json!(input_match);
    }
    if let Some(expected) = delivery_repo {
        out["delivery_repo"] = json!(expected);
        out["input_repo_match"] = json!(repo_match);
    }
    apply_wording(&mut out);
    if repo_match == Some(false) {
        out["message"] = json!("CI 目标仓库与待交付仓库不一致，未请求 GitHub");
        out["next_action"] =
            json!("选择待交付仓库自己的 CI；即使提交 SHA 相同，也不采用其它仓库的测试结果。");
    } else if input_match == Some(false) {
        out["message"] = json!("CI 目标提交与待交付提交不一致，未请求 GitHub");
        out["next_action"] = json!("选择与待交付提交匹配的 CI 批次；不会使用其它提交的测试成绩。");
    }
    out
}

pub(crate) fn check_target_file(
    file: &std::path::Path,
    delivery_commit: Option<&str>,
    delivery_repo: Option<&str>,
) -> Value {
    let value = std::fs::File::open(file).ok().and_then(|f| {
        let mut bytes = Vec::new();
        f.take(65537).read_to_end(&mut bytes).ok()?;
        (bytes.len() <= 65536)
            .then(|| serde_json::from_slice::<Value>(&bytes).ok())
            .flatten()
    });
    verify_target(value.as_ref(), delivery_commit, delivery_repo, verify_live)
}

pub fn entry(args: &[OsString]) -> i32 {
    let mut text = false;
    let mut target = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{HELP}");
                return 0;
            }
            Some("--text") if !text => text = true,
            Some("--target") if target.is_none() => target = it.next(),
            _ => {
                eprintln!("{HELP}");
                return 2;
            }
        }
    }
    let Some(file) = target else {
        eprintln!("{HELP}");
        return 2;
    };
    let out = check_target_file(std::path::Path::new(file), None, None);
    let verified = out["outcome"] == "verified";
    let message = out["message"].as_str().unwrap_or_default();
    let next = out["next_action"].as_str().unwrap_or_default();
    if text {
        println!("{message}");
        if verified {
            println!("通过 {} 项，跳过 {} 项。", out["passed"], out["skipped"]);
        }
        if let Some(url) = out["source"].as_str() {
            println!("{url}");
        }
        if !verified {
            println!("{next}");
        }
    } else {
        println!("{out}");
    }
    if verified {
        0
    } else {
        3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: &str = include_str!("../../../tests/fixtures/ci_check/target.json");

    #[test]
    fn api_errors_only_expose_a_single_known_status_line() {
        assert_eq!(api_http_error(b"gh: Not Found (HTTP 404)\n"), Some(404));
        assert_eq!(api_http_error(b"gh: Forbidden (HTTP 403)\r\n"), Some(403));
        assert_eq!(api_http_error(b"stdout (HTTP 404)\n"), None);
        assert_eq!(
            api_http_error(b"gh: One (HTTP 404)\ngh: Two (HTTP 403)\n"),
            None
        );
        assert_eq!(api_http_error(&vec![b'x'; 16_385]), None);
    }

    #[test]
    fn unreadable_states_preserve_null_counts_and_category() {
        for (http, reason, outcome, expected) in [
            (
                Some(404),
                "github_cli_read_failed",
                "github_unavailable",
                "not_found_or_hidden",
            ),
            (
                Some(403),
                "github_cli_job_log_unavailable",
                "logs_unavailable",
                "access_denied_or_limited",
            ),
            (
                Some(429),
                "github_cli_job_log_unavailable",
                "logs_unavailable",
                "rate_limited",
            ),
            (
                Some(503),
                "github_cli_read_failed",
                "github_unavailable",
                "server_error",
            ),
            (
                Some(401),
                "github_cli_read_failed",
                "github_unavailable",
                "authentication_required",
            ),
            (None, "job_log_timeout", "logs_unavailable", "timeout"),
        ] {
            let mut out = fetch_failure(FetchError { reason, http }, outcome);
            apply_wording(&mut out);
            assert_eq!(out["outcome"], outcome);
            assert_eq!(out["reason"], reason);
            assert_eq!(out["read_failure"], expected);
            assert_eq!(out["http"].as_u64(), http.map(u64::from));
            assert!(out["passed"].is_null());
            assert!(out["skipped"].is_null());
        }
    }

    #[test]
    fn same_commit_in_another_repo_never_calls_transport() {
        let target: Value = serde_json::from_str(TARGET).unwrap();
        let sha = target["sha"].as_str().unwrap();
        let row = verify_target(Some(&target), Some(sha), Some("example/Orbfolk"), |_| {
            panic!("must not check the wrong repository")
        });
        assert_eq!(row["reason"], "delivery_repo_mismatch");
        assert_eq!(row["input_commit_match"], true);
        assert_eq!(row["input_repo_match"], false);
        assert!(row["source"].is_null() && row["passed"].is_null());
    }

    #[test]
    fn repo_name_case_does_not_change_the_input_identity() {
        let target: Value = serde_json::from_str(TARGET).unwrap();
        let sha = target["sha"].as_str().unwrap();
        let row = verify_target(Some(&target), Some(sha), Some("cinsoul/orbfolk"), |_| {
            hold("github_cli_missing", "github_unavailable")
        });
        assert_eq!(row["input_repo_match"], true);
        assert_eq!(row["status"], "unverified");
        assert!(row["passed"].is_null());
    }

    #[test]
    fn delivery_commit_mismatch_blocks_transport() {
        let value: Value = serde_json::from_str(TARGET).unwrap();
        let zero = "0".repeat(40);
        let row = verify_target(Some(&value), Some(&zero), None, |_| {
            panic!("must not call transport")
        });
        assert_eq!(row["reason"], "delivery_commit_mismatch");
        assert_eq!(row["input_commit_match"], false);
        assert!(row["source"].is_null() && row["passed"].is_null());
    }

    #[test]
    fn delivery_commit_match_is_not_itself_ci_verification() {
        let value: Value = serde_json::from_str(TARGET).unwrap();
        let sha = value["sha"].as_str().unwrap();
        let row = verify_target(Some(&value), Some(sha), None, |_| {
            hold("github_cli_missing", "github_unavailable")
        });
        assert_eq!(row["input_commit_match"], true);
        assert_eq!(row["status"], "unverified");
        assert!(row["passed"].is_null());
        let row = verify_target(None, Some(sha), None, |_| panic!("must not call transport"));
        assert_eq!(row["outcome"], "invalid_target");
        assert!(row["input_commit_match"].is_null());
    }

    #[test]
    fn verifies_three_summary_formats() {
        let parse = |kind, data: &[&str]| {
            counts(
                kind,
                &data.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            parse("pytest", &["564 passed, 315 skipped in 11.50s"]),
            Some((564, 315))
        );
        assert_eq!(
            parse("vitest", &["      Tests  1518 passed | 5 skipped (1523)"]),
            Some((1518, 5))
        );
        assert_eq!(
            parse(
                "tap",
                &["# tests 242", "# pass 242", "# fail 0", "# skipped 0"]
            ),
            Some((242, 0))
        );
        assert_eq!(
            parse(
                "tap",
                &["# tests 242", "# pass 241", "# fail 1", "# skipped 0"]
            ),
            None
        );
        assert_eq!(
            parse("vitest", &["Tests 1518 passed | 5 skipped (1518)"]),
            None
        );
    }

    #[test]
    fn checkout_and_command_are_pinned() {
        let v: Value = serde_json::from_str(TARGET).unwrap();
        let t = Target::parse(&v).unwrap();
        let checkout = format!(
            "Syncing repository: {}\n[command]/usr/bin/git log -1 --format=%H\n{}\n",
            t.repo, t.sha
        );
        let test = "##[group]Run npm test\n# tests 242\n# pass 242\n# fail 0\n# skipped 0\n";
        assert_eq!(
            counts("tap", &evidence(&format!("{checkout}{test}"), &t).unwrap()),
            Some((242, 0))
        );
        assert!(evidence(
            &format!("{checkout}Syncing repository: other/repo\n{test}"),
            &t
        )
        .is_none());
        assert!(evidence(&format!("{checkout}{test}{test}"), &t).is_none());
    }

    #[test]
    fn nested_checkout_requires_explicit_physical_workspace() {
        let mut v: Value = serde_json::from_str(TARGET).unwrap();
        v["command"] = json!(format!("{WORKSPACE_PYTEST} -q"));
        v["format"] = json!("pytest");
        let t = Target::parse(&v).unwrap();
        let root = "/home/runner/work/repo/repo";
        let log = format!(
            "Syncing repository: {}\nWorking directory is '{root}'\n[command]/usr/bin/git log -1 --format=%H\n{}\nSyncing repository: other/project\nWorking directory is '{root}/vendor/dep'\n##[group]Run {}\n##[endgroup]\n{root}\n586 passed, 315 skipped, 282 subtests passed in 120.81s (0:02:00)\n",
            t.repo, t.sha, t.command
        );
        assert_eq!(
            counts("pytest", &evidence(&log, &t).unwrap()),
            Some((586, 315))
        );
        for bad in [
            log.replace(&format!("{root}/vendor/dep"), root),
            log.replace(&format!("{root}/vendor/dep"), &format!("{root}-other/dep")),
            log.replace("vendor/dep", "vendor/../dep"),
            log.replace(&format!("\n{root}\n"), &format!("\n{root}/vendor/dep\n")),
            log.replace(&format!("\n{root}\n"), "\n"),
            log.replace(t.sha, &"0".repeat(40)),
            log.replace("other/project", t.repo),
            log.replace("##[endgroup]", "##[group]Run other"),
        ] {
            assert!(evidence(&bad, &t).is_none());
        }
    }

    #[test]
    fn failed_and_unreadable_are_not_interchangeable() {
        let v: Value = serde_json::from_str(TARGET).unwrap();
        let t = Target::parse(&v).unwrap();
        let run = json!({"id":t.run,"run_attempt":t.attempt,"head_sha":t.sha,
          "jobs_url":format!("{API}/repos/{}/actions/runs/{}/attempts/{}/jobs",t.repo,t.run,t.attempt),
          "status":"completed","conclusion":"failure"});
        let result = collect(&t, |_, log| {
            assert!(!log);
            Ok(serde_json::to_vec(&run).unwrap())
        });
        assert_eq!(result["outcome"], "ci_failed");
        assert!(result["passed"].is_null());
        let bad = collect(&t, |_, _| Err("github_cli_read_failed".into()));
        assert_eq!(bad["outcome"], "github_unavailable");
        let mut wrong = run;
        wrong["head_sha"] = json!("different");
        assert_eq!(
            collect(&t, |_, _| Ok(serde_json::to_vec(&wrong).unwrap()))["outcome"],
            "evidence_mismatch"
        );
    }
}
