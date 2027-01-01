//! Native bounded subagent delegation for isolated coding and research subtasks.
//!
//! Replaces Python `runtime/subagent.py` with a structured Rust task spec & worktree runner.

#![allow(dead_code)]

use super::{agent, tools};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

fn next_worktree_branch_name() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("aria-subagent-{}-{seq}", std::process::id())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentRole {
    Research,
    Coder,
    Reviewer,
}

impl SubagentRole {
    pub fn allow_write(&self) -> bool {
        matches!(self, Self::Coder)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Coder => "coder",
            Self::Reviewer => "reviewer",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "coder" | "implement" | "edit" => Self::Coder,
            "reviewer" | "review" => Self::Reviewer,
            _ => Self::Research,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SubagentRequest {
    pub role: SubagentRole,
    pub prompt: String,
    pub max_rounds: usize,
    pub isolated_worktree: bool,
}

#[derive(Debug, Clone)]
pub struct SubagentOutcome {
    pub role: String,
    pub ok: bool,
    pub answer: String,
    pub tool_calls: usize,
    pub worktree_path: Option<String>,
    pub duration_ms: u64,
    pub cancelled: bool,
}

impl SubagentOutcome {
    pub fn to_json(&self) -> Value {
        json!({
            "role": self.role,
            "ok": self.ok,
            "answer": self.answer,
            "tool_calls": self.tool_calls,
            "worktree_path": self.worktree_path,
            "duration_ms": self.duration_ms,
            "cancelled": self.cancelled,
        })
    }

    /// Compact summary suitable for returning into a parent agent's context window.
    pub fn summary_for_parent(&self, max_chars: usize) -> String {
        let status = if self.cancelled {
            "cancelled"
        } else if self.ok {
            "ok"
        } else {
            "failed"
        };
        let body = self.answer.trim();
        let clipped = if max_chars > 0 && body.chars().count() > max_chars {
            let prefix: String = body.chars().take(max_chars).collect();
            format!("{prefix}… [truncated]")
        } else {
            body.to_owned()
        };
        format!(
            "[subagent:{} status={} tool_calls={} duration_ms={}]\n{}",
            self.role, status, self.tool_calls, self.duration_ms, clipped
        )
    }
}

fn prepare_subagent_workspace(
    workspace: &Path,
    req: &SubagentRequest,
) -> Result<(std::path::PathBuf, Option<std::path::PathBuf>), String> {
    if req.isolated_worktree && req.role.allow_write() {
        let name = next_worktree_branch_name();
        let created = tools::execute_tool(
            workspace,
            "git_worktree",
            &json!({
                "action": "create",
                "name": name,
            }),
            true,
        );
        if created.get("ok").and_then(Value::as_bool) != Some(true) {
            let detail = created
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown git_worktree error");
            return Err(format!(
                "isolated worktree creation failed (refusing to run on main workspace): {detail}"
            ));
        }
        let rel = created
            .get("data")
            .and_then(|d| d.get("created"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                "isolated worktree creation failed (refusing to run on main workspace): missing created path".to_owned()
            })?;
        let target = workspace.join(rel);
        if !target.exists() {
            return Err(format!(
                "isolated worktree creation failed (refusing to run on main workspace): {} does not exist",
                target.display()
            ));
        }
        return Ok((target.clone(), Some(target)));
    }
    Ok((workspace.to_path_buf(), None))
}

fn build_subagent_outcome(
    req: &SubagentRequest,
    res: Result<String, String>,
    tool_calls: usize,
    worktree_dir: Option<std::path::PathBuf>,
    duration_ms: u64,
    cancelled: bool,
) -> SubagentOutcome {
    let worktree_path = worktree_dir.map(|p| p.to_string_lossy().into_owned());
    match res {
        Ok(answer) => SubagentOutcome {
            role: req.role.as_str().to_owned(),
            ok: !cancelled,
            answer,
            tool_calls,
            worktree_path,
            duration_ms,
            cancelled,
        },
        Err(err) => SubagentOutcome {
            role: req.role.as_str().to_owned(),
            ok: false,
            answer: err,
            tool_calls,
            worktree_path,
            duration_ms,
            cancelled,
        },
    }
}

#[derive(Debug, Clone)]
pub struct SubagentProgressEvent {
    pub index: usize,
    pub total: usize,
    pub role: String,
    pub phase: &'static str,
    pub tool_calls: usize,
    pub duration_ms: u64,
}

impl SubagentProgressEvent {
    pub fn to_protocol_event(&self) -> Value {
        json!({
            "protocol": 1,
            "type": "subagent.progress",
            "index": self.index,
            "total": self.total,
            "role": self.role,
            "phase": self.phase,
            "tool_calls": self.tool_calls,
            "duration_ms": self.duration_ms,
        })
    }
}

pub type SubagentProgressSink = Arc<dyn Fn(&SubagentProgressEvent) + Send + Sync>;

std::thread_local! {
    static CURRENT_PROGRESS_SINK: std::cell::RefCell<Option<SubagentProgressSink>> =
        const { std::cell::RefCell::new(None) };
}

struct ProgressSinkGuard(Option<SubagentProgressSink>);

impl Drop for ProgressSinkGuard {
    fn drop(&mut self) {
        CURRENT_PROGRESS_SINK.with(|cell| {
            *cell.borrow_mut() = self.0.take();
        });
    }
}

/// Bind a progress sink on the current thread so parallel subagents spawned inside `f`
/// emit live `start`/`complete`/`cancel`/`fail` events back to the TUI or desktop client.
pub fn with_progress_sink<T>(sink: SubagentProgressSink, f: impl FnOnce() -> T) -> T {
    let prev = CURRENT_PROGRESS_SINK.with(|cell| cell.borrow_mut().replace(sink));
    let _guard = ProgressSinkGuard(prev);
    f()
}

fn current_progress_sink() -> Option<SubagentProgressSink> {
    CURRENT_PROGRESS_SINK.with(|cell| cell.borrow().clone())
}

/// Default upper bound on tasks accepted in a single parallel subagent fan-out.
pub const DEFAULT_MAX_PARALLEL_TASKS: usize = 8;

/// Resolve the maximum parallel subagent task batch size from `ARIA_SUBAGENT_MAX_TASKS` (1..=16).
pub fn max_parallel_tasks_from_env() -> usize {
    std::env::var("ARIA_SUBAGENT_MAX_TASKS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, 16))
        .unwrap_or(DEFAULT_MAX_PARALLEL_TASKS)
}

/// Run multiple independent subagent requests concurrently with a bounded concurrency cap
/// and shared cancellation flag, preserving input order in the returned vector.
pub fn run_subagents_parallel<F>(
    requests: &[SubagentRequest],
    max_concurrency: usize,
    cancel: Arc<AtomicBool>,
    runner: F,
) -> Vec<SubagentOutcome>
where
    F: Fn(&SubagentRequest, &AtomicBool) -> SubagentOutcome + Sync,
{
    run_subagents_parallel_with_limit(
        requests,
        max_concurrency,
        max_parallel_tasks_from_env(),
        cancel,
        runner,
    )
}

pub fn run_subagents_parallel_with_limit<F>(
    requests: &[SubagentRequest],
    max_concurrency: usize,
    max_tasks: usize,
    cancel: Arc<AtomicBool>,
    runner: F,
) -> Vec<SubagentOutcome>
where
    F: Fn(&SubagentRequest, &AtomicBool) -> SubagentOutcome + Sync,
{
    if requests.is_empty() {
        return Vec::new();
    }
    let total = requests.len();
    let allowed = total.min(max_tasks.max(1));
    let workers = max_concurrency.clamp(1, 8).min(allowed);
    let next = AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<SubagentOutcome>>> =
        (0..total).map(|_| std::sync::Mutex::new(None)).collect();
    let sink = current_progress_sink();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let next_ref = &next;
            let slots_ref = &slots;
            let cancel_ref = &cancel;
            let runner_ref = &runner;
            let sink_ref = &sink;
            scope.spawn(move || loop {
                let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                if idx >= allowed {
                    break;
                }
                let req = &requests[idx];
                let outcome = if cancel_ref.load(Ordering::Relaxed) {
                    if let Some(s) = sink_ref {
                        s(&SubagentProgressEvent {
                            index: idx,
                            total,
                            role: req.role.as_str().to_owned(),
                            phase: "cancelled",
                            tool_calls: 0,
                            duration_ms: 0,
                        });
                    }
                    build_subagent_outcome(
                        req,
                        Err("cancelled before start".to_owned()),
                        0,
                        None,
                        0,
                        true,
                    )
                } else {
                    if let Some(s) = sink_ref {
                        s(&SubagentProgressEvent {
                            index: idx,
                            total,
                            role: req.role.as_str().to_owned(),
                            phase: "started",
                            tool_calls: 0,
                            duration_ms: 0,
                        });
                    }
                    let started = Instant::now();
                    let mut out = runner_ref(req, cancel_ref);
                    if out.duration_ms == 0 {
                        out.duration_ms = started.elapsed().as_millis() as u64;
                    }
                    if let Some(s) = sink_ref {
                        let phase = if out.cancelled {
                            "cancelled"
                        } else if out.ok {
                            "completed"
                        } else {
                            "failed"
                        };
                        s(&SubagentProgressEvent {
                            index: idx,
                            total,
                            role: out.role.clone(),
                            phase,
                            tool_calls: out.tool_calls,
                            duration_ms: out.duration_ms,
                        });
                    }
                    out
                };
                if let Ok(mut guard) = slots_ref[idx].lock() {
                    *guard = Some(outcome);
                }
            });
        }
    });

    slots
        .into_iter()
        .enumerate()
        .map(|(idx, slot)| {
            slot.into_inner().ok().flatten().unwrap_or_else(|| {
                if idx >= allowed {
                    build_subagent_outcome(
                        &requests[idx],
                        Err(format!(
                            "subagent task rejected by parallel budget cap (limit={allowed}, total={total}; adjust ARIA_SUBAGENT_MAX_TASKS)"
                        )),
                        0,
                        None,
                        0,
                        false,
                    )
                } else {
                    build_subagent_outcome(
                        &requests[idx],
                        Err("subagent worker did not produce an outcome".to_owned()),
                        0,
                        None,
                        0,
                        false,
                    )
                }
            })
        })
        .collect()
}

/// Execute a bounded subagent turn against an Ollama endpoint, optionally inside a fresh git worktree.
pub fn run_local_subagent(
    base_url: &str,
    model: &str,
    workspace: &Path,
    req: &SubagentRequest,
    timeout: Duration,
) -> SubagentOutcome {
    let (effective_ws, worktree_dir) = match prepare_subagent_workspace(workspace, req) {
        Ok(pair) => pair,
        Err(err) => return build_subagent_outcome(req, Err(err), 0, None, 0, false),
    };
    let prefixed_prompt = format!(
        "[Subagent role: {}]\n{}",
        req.role.as_str(),
        req.prompt.trim()
    );
    let started = Instant::now();
    let mut count = 0usize;
    let res = agent::run_native_agent(
        base_url,
        model,
        &effective_ws,
        &prefixed_prompt,
        req.role.allow_write(),
        req.max_rounds.clamp(1, 8),
        timeout,
        |_, _, _| count += 1,
    );
    build_subagent_outcome(
        req,
        res,
        count,
        worktree_dir,
        started.elapsed().as_millis() as u64,
        false,
    )
}

/// Execute a bounded subagent turn against a configured CloudProvider, optionally inside a fresh git worktree.
pub fn run_cloud_subagent(
    provider: super::cloud::CloudProvider,
    api_key: &str,
    model: &str,
    workspace: &Path,
    req: &SubagentRequest,
    timeout: Duration,
) -> SubagentOutcome {
    let (effective_ws, worktree_dir) = match prepare_subagent_workspace(workspace, req) {
        Ok(pair) => pair,
        Err(err) => return build_subagent_outcome(req, Err(err), 0, None, 0, false),
    };
    let prefixed_prompt = format!(
        "[Subagent role: {}]\n{}",
        req.role.as_str(),
        req.prompt.trim()
    );
    let mapped_role = super::role_router::AgentRole::parse(req.role.as_str())
        .unwrap_or(super::role_router::AgentRole::Researcher);
    let target = super::agent::resolve_role_target("", model, workspace, mapped_role);
    let effective_provider = super::cloud::CloudProvider::from_id(&target.provider)
        .filter(|p| p.resolve_api_key().is_some())
        .unwrap_or(provider);
    let effective_key = if effective_provider == provider {
        api_key.to_string()
    } else {
        effective_provider
            .resolve_api_key()
            .unwrap_or_else(|| api_key.to_string())
    };
    let effective_model = if target.is_override && !target.model.is_empty() {
        target.model.as_str()
    } else {
        model
    };

    let started = Instant::now();
    let mut count = 0usize;
    let res = agent::run_cloud_agent(
        effective_provider,
        &effective_key,
        effective_model,
        &effective_ws,
        &prefixed_prompt,
        req.role.allow_write(),
        req.max_rounds.clamp(1, 8),
        timeout,
        |_, _, _| count += 1,
    );
    build_subagent_outcome(
        req,
        res,
        count,
        worktree_dir,
        started.elapsed().as_millis() as u64,
        false,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalAgentBackend {
    Claude,
    Codex,
}

impl ExternalAgentBackend {
    pub fn from_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    pub fn binary(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn args(self, prompt: &str) -> Vec<String> {
        match self {
            Self::Claude => vec![
                "-p".to_owned(),
                prompt.to_owned(),
                "--output-format".to_owned(),
                "json".to_owned(),
            ],
            Self::Codex => vec!["exec".to_owned(), prompt.to_owned(), "--json".to_owned()],
        }
    }
}

pub fn extract_json_result(raw: &str, keys: &[&str]) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "(no output)".to_owned();
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
        for k in keys {
            if let Some(s) = map
                .get(*k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return s.to_owned();
            }
        }
    }
    trimmed.to_owned()
}

/// Delegate a prompt to an external headless coding CLI (`claude -p` or `codex exec`).
/// Replaces legacy Python `external_agent_runner.py`.
pub fn run_external_agent(
    backend: ExternalAgentBackend,
    prompt: &str,
    workspace: &Path,
) -> Result<String, String> {
    let bin = backend.binary();
    let args = backend.args(prompt);
    let out = std::process::Command::new(bin)
        .args(&args)
        .current_dir(workspace)
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{bin} CLI not found on PATH. Install it first.")
            } else {
                format!("Failed to launch {bin}: {e}")
            }
        })?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = if stderr.trim().is_empty() {
            stdout.chars().take(500).collect::<String>()
        } else {
            stderr.chars().take(500).collect::<String>()
        };
        return Err(format!("{bin} CLI exited {}: {detail}", out.status));
    }
    let keys: &[&str] = match backend {
        ExternalAgentBackend::Claude => &["result", "response"],
        ExternalAgentBackend::Codex => &["result", "message", "output"],
    };
    Ok(extract_json_result(&stdout, keys))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_roles_and_write_permissions() {
        assert!(!SubagentRole::from_str("research").allow_write());
        assert!(!SubagentRole::from_str("reviewer").allow_write());
        assert!(SubagentRole::from_str("coder").allow_write());
        assert_eq!(SubagentRole::from_str("implement"), SubagentRole::Coder);
    }

    #[test]
    fn serializes_subagent_outcome() {
        let out = SubagentOutcome {
            role: "research".into(),
            ok: true,
            answer: "found 3 callers".into(),
            tool_calls: 2,
            worktree_path: None,
            duration_ms: 42,
            cancelled: false,
        };
        let v = out.to_json();
        assert_eq!(v["role"], "research");
        assert_eq!(v["ok"], true);
        assert_eq!(v["tool_calls"], 2);
        assert_eq!(v["duration_ms"], 42);
        assert_eq!(v["cancelled"], false);
    }

    #[test]
    fn runs_parallel_subagents_in_order_and_respects_cancel() {
        let reqs: Vec<SubagentRequest> = ["a", "b", "c", "d"]
            .iter()
            .map(|p| SubagentRequest {
                role: SubagentRole::Research,
                prompt: (*p).to_owned(),
                max_rounds: 2,
                isolated_worktree: false,
            })
            .collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let results = run_subagents_parallel(&reqs, 2, cancel, |req, _| SubagentOutcome {
            role: req.role.as_str().to_owned(),
            ok: true,
            answer: format!("done:{}", req.prompt),
            tool_calls: 1,
            worktree_path: None,
            duration_ms: 5,
            cancelled: false,
        });
        assert_eq!(results.len(), 4);
        assert_eq!(
            results
                .iter()
                .map(|r| r.answer.as_str())
                .collect::<Vec<_>>(),
            vec!["done:a", "done:b", "done:c", "done:d"]
        );

        let pre_cancelled = Arc::new(AtomicBool::new(true));
        let cancelled = run_subagents_parallel(&reqs, 2, pre_cancelled, |_, _| {
            panic!("runner must not execute when cancelled before start");
        });
        assert!(cancelled.iter().all(|r| !r.ok && r.cancelled));
    }

    #[test]
    fn summary_for_parent_clips_long_answers() {
        let out = SubagentOutcome {
            role: "reviewer".into(),
            ok: true,
            answer: "abcdefghij".into(),
            tool_calls: 1,
            worktree_path: None,
            duration_ms: 12,
            cancelled: false,
        };
        let summary = out.summary_for_parent(4);
        assert!(summary.contains("[subagent:reviewer status=ok tool_calls=1 duration_ms=12]"));
        assert!(summary.contains("abcd… [truncated]"));
    }

    #[test]
    fn parallel_subagents_emit_live_progress_events() {
        let reqs = vec![
            SubagentRequest {
                role: SubagentRole::Research,
                prompt: "one".into(),
                max_rounds: 1,
                isolated_worktree: false,
            },
            SubagentRequest {
                role: SubagentRole::Reviewer,
                prompt: "two".into(),
                max_rounds: 1,
                isolated_worktree: false,
            },
        ];
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let events_sink = Arc::clone(&events);
        let cancel = Arc::new(AtomicBool::new(false));
        let results = with_progress_sink(
            Arc::new(move |ev| {
                events_sink.lock().unwrap().push(ev.to_protocol_event());
            }),
            || {
                run_subagents_parallel(&reqs, 2, cancel, |req, _| SubagentOutcome {
                    role: req.role.as_str().to_owned(),
                    ok: true,
                    answer: "ok".into(),
                    tool_calls: 2,
                    worktree_path: None,
                    duration_ms: 7,
                    cancelled: false,
                })
            },
        );
        assert_eq!(results.len(), 2);
        let captured = events.lock().unwrap();
        assert_eq!(captured.len(), 4);
        assert!(captured.iter().all(|e| e["type"] == "subagent.progress"));
        assert_eq!(
            captured.iter().filter(|e| e["phase"] == "started").count(),
            2
        );
        assert_eq!(
            captured
                .iter()
                .filter(|e| e["phase"] == "completed")
                .count(),
            2
        );
    }

    #[test]
    fn generates_unique_worktree_branch_names_within_same_process() {
        let a = next_worktree_branch_name();
        let b = next_worktree_branch_name();
        assert_ne!(a, b);
        assert!(a.starts_with("aria-subagent-"));
        assert!(b.starts_with("aria-subagent-"));
    }

    #[test]
    fn external_agent_parses_backends_and_json_results() {
        assert_eq!(
            ExternalAgentBackend::from_str("claude"),
            Some(ExternalAgentBackend::Claude)
        );
        assert_eq!(
            ExternalAgentBackend::from_str("codex"),
            Some(ExternalAgentBackend::Codex)
        );
        assert_eq!(ExternalAgentBackend::from_str("unknown"), None);
        assert_eq!(
            extract_json_result(r#"{"result":"done"}"#, &["result", "response"]),
            "done"
        );
        assert_eq!(extract_json_result("plain text", &["result"]), "plain text");
    }

    #[test]
    fn prepare_subagent_workspace_fails_closed_when_not_a_git_repo() {
        let dir = tempfile::tempdir().unwrap();
        let req = SubagentRequest {
            role: SubagentRole::Coder,
            prompt: "edit".into(),
            max_rounds: 2,
            isolated_worktree: true,
        };
        let err = prepare_subagent_workspace(dir.path(), &req).unwrap_err();
        assert!(err.contains("refusing to run on main workspace"));
    }

    #[test]
    fn prepare_subagent_workspace_creates_real_isolated_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::process::Command::new("git")
            .args(["init"])
            .current_dir(ws)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["config", "user.email", "aria@example.com"])
            .current_dir(ws)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["config", "user.name", "Aria"])
            .current_dir(ws)
            .output()
            .unwrap();
        std::fs::write(ws.join("README.md"), "init\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(ws)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(ws)
            .output()
            .unwrap();

        let req = SubagentRequest {
            role: SubagentRole::Coder,
            prompt: "isolated edit".into(),
            max_rounds: 2,
            isolated_worktree: true,
        };
        let (effective_ws, wt) = prepare_subagent_workspace(ws, &req).unwrap();
        let wt_path = wt.expect("expected isolated worktree path");
        assert_eq!(effective_ws, wt_path);
        assert_ne!(effective_ws, ws);
        assert!(wt_path.exists());
        assert!(wt_path
            .to_string_lossy()
            .replace('\\', "/")
            .contains(".aria/worktrees/aria-subagent-"));

        let wt_name = wt_path.file_name().unwrap().to_string_lossy().into_owned();
        let _ = tools::execute_tool(
            ws,
            "git_worktree",
            &json!({ "action": "discard", "name": wt_name }),
            true,
        );
    }

    #[test]
    fn parallel_subagent_runner_enforces_task_budget_cap() {
        let reqs: Vec<SubagentRequest> = (0..4)
            .map(|i| SubagentRequest {
                role: SubagentRole::Research,
                prompt: format!("task {i}"),
                max_rounds: 1,
                isolated_worktree: false,
            })
            .collect();
        let ran = AtomicUsize::new(0);
        let outcomes = run_subagents_parallel_with_limit(
            &reqs,
            4,
            2,
            Arc::new(AtomicBool::new(false)),
            |req, _| {
                ran.fetch_add(1, Ordering::Relaxed);
                build_subagent_outcome(req, Ok("done".into()), 1, None, 5, false)
            },
        );
        assert_eq!(ran.load(Ordering::Relaxed), 2);
        assert_eq!(outcomes.len(), 4);
        assert!(outcomes[0].ok);
        assert!(outcomes[1].ok);
        assert!(!outcomes[2].ok);
        assert!(outcomes[2].answer.contains("budget cap"));
        assert!(!outcomes[3].ok);
        assert!(outcomes[3].answer.contains("budget cap"));
    }
}
