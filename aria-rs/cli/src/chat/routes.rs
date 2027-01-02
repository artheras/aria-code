//! Slash-command routing and turn dispatch for the native interactive chat runtime.

use super::app::{self, App};
use super::model_routing::{
    model_check_note, model_provider_word, model_switch_message, ollama_base_url,
    split_model_selection, validate_native_model_provider,
};
use super::{
    build_native_doctor_report, collect_agent_history, format_mcp_probe_report,
    native_cloud_provider, persist_native_turn, restore_saved_session, sessions_root, NativeEvents,
    MODEL_CHECK_TTL,
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RewindTarget {
    Steps(usize),
    Turn,
    Preview,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum NativeRoute {
    Help,
    Clear,
    Status,
    Health,
    ModelList(Option<String>),
    ModelCheck(Option<String>, bool, bool),
    Sessions(Option<String>),
    Resume(Option<String>),
    Review(Option<String>),
    Diff(Option<String>),
    Log(usize),
    Scan,
    Map,
    Rewind(RewindTarget),
    Worktree(String, Option<String>),
    Mcp(String),
    Skills,
    InvokeSkill { skill: String, args: String },
    Init(bool),
    Doctor(String),
    Config,
    Permissions(String),
    Hooks(String),
    Sandbox,
    Compact,
    Context,
    Roi,
    Memory(String),
    Todo(String),
    Note(String),
    Workflow(String),
    Export(String),
    ExportReport(String),
    Plan(String),
    ApplyPlan(String),
    Artifacts(String),
    Canvas(String),
    Daemon(String),
    Login,
    Logout,
    Whoami,
    Privacy(String),
    Feedback(String),
    Ecosystem(String),
    Eval(String),
    Proof(String),
    Brief(String),
    Undo,
    Verify(Option<String>),
    WriteMode(Option<bool>),
    OllamaChat,
    OllamaAgent,
    CloudChat(crate::engine::cloud::CloudProvider),
    CustomCloudChat(crate::engine::cloud::CustomProviderConfig),
}

fn offline_live_data_notice(prompt: &str, zh: bool) -> Option<&'static str> {
    let low = prompt.to_ascii_lowercase();
    let wants_live = [
        "财报",
        "股价",
        "行情",
        "最新消息",
        "今天新闻",
        "earnings",
        "stock price",
        "share price",
        "market cap",
        "latest news",
        "sec filing",
        "10-k",
        "10-q",
    ]
    .iter()
    .any(|kw| prompt.contains(kw) || low.contains(kw));
    if !wants_live {
        return None;
    }
    Some(if zh {
        "提示：当前为离线本地模型（network off），无法获取实时财报/行情；如需实时数据，请接入 `financial-service` MCP 或切换到云端模型。"
    } else {
        "Note: running an offline local model (network off), so live earnings/market quotes are unavailable. Connect `financial-service` MCP or switch to a cloud model for live data."
    })
}

pub(super) fn classify_native_route(app: &App, request: &Value) -> Option<NativeRoute> {
    if request["type"].as_str() != Some("turn.submit") {
        return None;
    }
    let text = request["text"].as_str().unwrap_or("").trim();
    if text.is_empty() {
        return None;
    }
    let is_ollama = app.provider.eq_ignore_ascii_case("ollama");
    if text == "/help" {
        return Some(NativeRoute::Help);
    }
    if text == "/clear" || text == "/new" {
        return Some(NativeRoute::Clear);
    }
    if text == "/status" {
        return Some(NativeRoute::Status);
    }
    if text == "/health" && (is_ollama || app.provider.is_empty()) {
        return Some(NativeRoute::Health);
    }
    if is_ollama {
        let args: Vec<_> = text.split_whitespace().collect();
        if matches!(
            args.as_slice(),
            ["/health", "--model"]
                | ["/health", "--model", "--json"]
                | ["/health", "--model", "--tools"]
                | ["/health", "--model", "--tools", "--json"]
        ) {
            return Some(NativeRoute::ModelCheck(
                None,
                args.contains(&"--tools"),
                args.contains(&"--json"),
            ));
        }
    }
    if let Some(tag) = text.strip_prefix("/model check ").map(str::trim) {
        if !tag.is_empty() && tag.split_whitespace().count() == 1 {
            return Some(NativeRoute::ModelCheck(Some(tag.to_owned()), true, false));
        }
    }
    if text == "/scan" {
        return Some(NativeRoute::Scan);
    }
    if text == "/map" {
        return Some(NativeRoute::Map);
    }
    if text == "/rewind" || text.starts_with("/rewind ") {
        let rest = text.strip_prefix("/rewind").unwrap_or("").trim();
        let target = if rest.eq_ignore_ascii_case("turn") || rest.eq_ignore_ascii_case("last-turn")
        {
            RewindTarget::Turn
        } else if rest.eq_ignore_ascii_case("list") || rest.eq_ignore_ascii_case("preview") {
            RewindTarget::Preview
        } else if rest.is_empty() {
            RewindTarget::Steps(1)
        } else {
            RewindTarget::Steps(rest.parse::<usize>().ok().filter(|&n| n > 0).unwrap_or(1))
        };
        return Some(NativeRoute::Rewind(target));
    }
    if text == "/worktree" || text.starts_with("/worktree ") {
        let rest = text.strip_prefix("/worktree").unwrap_or("").trim();
        let mut parts = rest.split_whitespace();
        let action = parts.next().unwrap_or("list").to_owned();
        let name = parts.next().map(str::to_owned);
        return Some(NativeRoute::Worktree(action, name));
    }
    if text == "/mcp" || text.starts_with("/mcp ") {
        let arg = text.strip_prefix("/mcp").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Mcp(arg));
    }
    if text == "/skills" {
        return Some(NativeRoute::Skills);
    }
    if text == "/skill" || text.starts_with("/skill ") {
        let rest = text.strip_prefix("/skill").unwrap_or("").trim();
        if rest.is_empty() {
            return Some(NativeRoute::Skills);
        }
        let mut parts = rest.splitn(2, char::is_whitespace);
        let skill = parts.next().unwrap_or("").trim().to_owned();
        let args = parts.next().unwrap_or("").trim().to_owned();
        return Some(NativeRoute::InvokeSkill { skill, args });
    }
    if let Some(first_tok) = text.split_whitespace().next() {
        if let Some(spec) = first_tok.strip_prefix('/') {
            if spec.contains(':') && !spec.contains('/') {
                let args = text[first_tok.len()..].trim().to_owned();
                return Some(NativeRoute::InvokeSkill {
                    skill: spec.to_owned(),
                    args,
                });
            }
        }
    }
    if text == "/init" || text.starts_with("/init ") {
        let force = text
            .split_whitespace()
            .skip(1)
            .any(|tok| tok == "--force" || tok == "-f");
        return Some(NativeRoute::Init(force));
    }
    if text == "/doctor" || text.starts_with("/doctor ") {
        let arg = text.strip_prefix("/doctor").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Doctor(arg));
    }
    if text == "/config" {
        return Some(NativeRoute::Config);
    }
    if text == "/permissions" || text.starts_with("/permissions ") {
        let arg = text
            .strip_prefix("/permissions")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Permissions(arg));
    }
    if text == "/hooks" || text.starts_with("/hooks ") {
        let arg = text.strip_prefix("/hooks").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Hooks(arg));
    }
    if text == "/sandbox" {
        return Some(NativeRoute::Sandbox);
    }
    if text == "/compact" {
        return Some(NativeRoute::Compact);
    }
    if text == "/context" {
        return Some(NativeRoute::Context);
    }
    if text == "/roi" || text == "/cost" || text == "/usage" {
        return Some(NativeRoute::Roi);
    }
    if text == "/memory" || text.starts_with("/memory ") {
        let arg = text.strip_prefix("/memory").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Memory(arg));
    }
    if text == "/todo" || text.starts_with("/todo ") {
        let arg = text.strip_prefix("/todo").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Todo(arg));
    }
    if text == "/note" || text.starts_with("/note ") {
        let arg = text.strip_prefix("/note").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Note(arg));
    }
    if text == "/workflow" || text.starts_with("/workflow ") {
        let arg = text
            .strip_prefix("/workflow")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Workflow(arg));
    }
    if text == "/export" || text.starts_with("/export ") {
        let arg = text.strip_prefix("/export").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Export(arg));
    }
    if text == "/export-report" || text.starts_with("/export-report ") {
        let arg = text
            .strip_prefix("/export-report")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::ExportReport(arg));
    }
    if text == "/plan" || text.starts_with("/plan ") {
        let arg = text.strip_prefix("/plan").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Plan(arg));
    }
    if text == "/apply-plan" || text.starts_with("/apply-plan ") {
        let arg = text
            .strip_prefix("/apply-plan")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::ApplyPlan(arg));
    }
    if text == "/artifacts" || text.starts_with("/artifacts ") {
        let arg = text
            .strip_prefix("/artifacts")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Artifacts(arg));
    }
    if text == "/canvas" || text.starts_with("/canvas ") {
        let arg = text.strip_prefix("/canvas").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Canvas(arg));
    }
    if text == "/daemon" || text.starts_with("/daemon ") {
        let arg = text.strip_prefix("/daemon").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Daemon(arg));
    }
    if text == "/login" {
        return Some(NativeRoute::Login);
    }
    if text == "/logout" {
        return Some(NativeRoute::Logout);
    }
    if text == "/whoami" {
        return Some(NativeRoute::Whoami);
    }
    if text == "/privacy" || text.starts_with("/privacy ") {
        let arg = text
            .strip_prefix("/privacy")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Privacy(arg));
    }
    if text == "/feedback" || text.starts_with("/feedback ") {
        let arg = text
            .strip_prefix("/feedback")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Feedback(arg));
    }
    if text == "/ecosystem" || text.starts_with("/ecosystem ") {
        let arg = text
            .strip_prefix("/ecosystem")
            .unwrap_or("")
            .trim()
            .to_owned();
        return Some(NativeRoute::Ecosystem(arg));
    }
    if text == "/eval" || text.starts_with("/eval ") {
        let arg = text.strip_prefix("/eval").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Eval(arg));
    }
    if text == "/proof" || text.starts_with("/proof ") {
        let arg = text.strip_prefix("/proof").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Proof(arg));
    }
    if text == "/brief" || text.starts_with("/brief ") {
        let arg = text.strip_prefix("/brief").unwrap_or("").trim().to_owned();
        return Some(NativeRoute::Brief(arg));
    }
    if text == "/undo" && is_ollama {
        return Some(NativeRoute::Undo);
    }
    if text == "/diff" || text.starts_with("/diff ") {
        let target = text.strip_prefix("/diff").unwrap_or("").trim();
        return Some(NativeRoute::Diff(
            (!target.is_empty()).then(|| target.to_owned()),
        ));
    }
    if text == "/log" || text.starts_with("/log ") {
        let arg = text.strip_prefix("/log").unwrap_or("").trim();
        let limit = arg.parse::<usize>().unwrap_or(15).clamp(1, 50);
        return Some(NativeRoute::Log(limit));
    }
    if text == "/verify" || text.starts_with("/verify ") {
        let target = text.strip_prefix("/verify").unwrap_or("").trim();
        return Some(NativeRoute::Verify(
            (!target.is_empty()).then(|| target.to_owned()),
        ));
    }
    if text == "/write-mode"
        || text.starts_with("/write-mode ")
        || text == "/mode"
        || text.starts_with("/mode ")
    {
        let arg = text
            .strip_prefix("/write-mode")
            .or_else(|| text.strip_prefix("/mode"))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mode = match arg.as_str() {
            "on" | "1" | "true" | "enable" | "auto" | "plan" => Some(true),
            "off" | "0" | "false" | "disable" | "ask" => Some(false),
            _ => None,
        };
        return Some(NativeRoute::WriteMode(mode));
    }
    if text == "/resume" || text.starts_with("/resume ") {
        let target = text.strip_prefix("/resume").unwrap_or("").trim();
        return Some(NativeRoute::Resume(
            (!target.is_empty()).then(|| target.to_owned()),
        ));
    }
    if text == "/sessions" || text.starts_with("/sessions ") {
        let query = text.strip_prefix("/sessions").unwrap_or("").trim();
        return Some(NativeRoute::Sessions(
            (!query.is_empty()).then(|| query.to_owned()),
        ));
    }
    if text == "/review" || text.starts_with("/review ") {
        let target = text.strip_prefix("/review").unwrap_or("").trim();
        return Some(NativeRoute::Review(
            (!target.is_empty()).then(|| target.to_owned()),
        ));
    }
    if text == "/model" || text.starts_with("/model ") {
        let arg = text.strip_prefix("/model").unwrap_or("").trim();
        let target = if arg.is_empty() {
            None
        } else {
            Some(arg.to_owned())
        };
        return Some(NativeRoute::ModelList(target));
    }
    let is_slash_command = text.starts_with('/')
        && !text
            .split_whitespace()
            .next()
            .is_some_and(|tok| tok[1..].contains('/'));
    let is_native_session = app.native_local_only
        || app.session == "native"
        || app.session.starts_with("native-")
        || app.status == "Native ready"
        || app.status == "已完成"
        || app.status == "Completed";
    if !app.model.is_empty() {
        if crate::engine::policy::is_conversation_only_message(text)
            && (is_native_session || app.entries.iter().filter(|e| e.role == "user").count() <= 1)
        {
            if is_ollama {
                return Some(NativeRoute::OllamaChat);
            }
            if let Some(cloud) = native_cloud_provider(app) {
                if cloud.resolve_api_key().is_some() {
                    return Some(NativeRoute::CloudChat(cloud));
                }
            }
            if !app.native_local_only {
                let custom = crate::engine::cloud::load_custom_providers(Path::new(&app.workspace));
                if let Some(cfg) = custom.get(&app.provider.trim().to_ascii_lowercase()) {
                    return Some(NativeRoute::CustomCloudChat(cfg.clone()));
                }
            }
        } else if !is_slash_command && is_native_session {
            if is_ollama {
                return Some(NativeRoute::OllamaAgent);
            }
            if let Some(cloud) = native_cloud_provider(app) {
                if cloud.resolve_api_key().is_some() {
                    return Some(NativeRoute::CloudChat(cloud));
                }
            }
            if !app.native_local_only {
                let custom = crate::engine::cloud::load_custom_providers(Path::new(&app.workspace));
                if let Some(cfg) = custom.get(&app.provider.trim().to_ascii_lowercase()) {
                    return Some(NativeRoute::CustomCloudChat(cfg.clone()));
                }
            }
        }
    }
    None
}

fn make_tui_approval_context(
    ws_path: &Path,
    allow_write: bool,
    permission_label: &str,
    tx: &NativeEvents,
    cancel: &aria_core::execution::CancellationToken,
    session_grants: &crate::engine::approval::SessionGrants,
    pending_approvals: &super::PendingApprovals,
) -> crate::engine::approval::ApprovalContext {
    let mode = if allow_write {
        crate::engine::approval::ApprovalPolicyMode::AllowAll
    } else if permission_label == "read-only" {
        crate::engine::approval::ApprovalPolicyMode::Deny
    } else {
        crate::engine::approval::ApprovalPolicyMode::Ask
    };
    let policy = crate::engine::approval::EffectiveApprovalPolicy {
        mode,
        source: crate::engine::approval::ApprovalPolicySource::Default,
        tty: true,
        allow_tools: vec![],
    };
    let tx_cl = tx.clone();
    let cancel_cl = cancel.clone();
    let pending_cl = Arc::clone(pending_approvals);
    let _ws_owned = ws_path.to_path_buf();
    let prompt_fn: crate::engine::approval::ApprovalPromptFn = Arc::new(move |req| {
        let req_id = format!(
            "native-approval-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let (resp_tx, resp_rx) = std::sync::mpsc::channel::<i64>();
        if let Ok(mut map) = pending_cl.lock() {
            map.insert(req_id.clone(), resp_tx);
        }
        let choices = if req.allow_session_scope {
            json!([
                ["Allow once", ""],
                ["Allow for this session", req.target],
                ["Deny", ""]
            ])
        } else {
            json!([["Allow once", ""], ["Deny", ""]])
        };
        let _ = tx_cl.send(json!({
            "protocol": 1,
            "type": "approval.requested",
            "request_id": req_id,
            "title": req.title,
            "context": req.context,
            "risk": req.risk,
            "choices": choices,
            "selected": 0
        }));
        loop {
            if cancel_cl.is_cancelled() {
                if let Ok(mut map) = pending_cl.lock() {
                    map.remove(&req_id);
                }
                return crate::engine::approval::ApprovalOutcome::Deny;
            }
            match resp_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(0) => return crate::engine::approval::ApprovalOutcome::AllowOnce,
                Ok(1) if req.allow_session_scope => {
                    return crate::engine::approval::ApprovalOutcome::AllowSession;
                }
                Ok(_) => return crate::engine::approval::ApprovalOutcome::Deny,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return crate::engine::approval::ApprovalOutcome::Deny;
                }
            }
        }
    });
    crate::engine::approval::ApprovalContext {
        policy,
        session_grants: session_grants.clone(),
        prompt: Some(prompt_fn),
    }
}

fn prompt_workspace_config_trust_if_needed(
    ws_path: &Path,
    tx: &NativeEvents,
    cancel: &aria_core::execution::CancellationToken,
    pending_approvals: &super::PendingApprovals,
) {
    for kind in [
        crate::engine::trust::WorkspaceConfigKind::Hooks,
        crate::engine::trust::WorkspaceConfigKind::Mcp,
    ] {
        let state = crate::engine::trust::check_workspace_config_trust(ws_path, kind);
        if !matches!(
            state,
            crate::engine::trust::TrustState::Untrusted { .. }
                | crate::engine::trust::TrustState::Changed { .. }
        ) {
            continue;
        }
        let req_id = format!(
            "native-trust-{}-{}",
            kind.key(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let (resp_tx, resp_rx) = std::sync::mpsc::channel::<i64>();
        if let Ok(mut map) = pending_approvals.lock() {
            map.insert(req_id.clone(), resp_tx);
        }
        let summary = crate::engine::trust::summarize_workspace_config(ws_path, kind);
        let _ = tx.send(json!({
            "protocol": 1,
            "type": "approval.requested",
            "request_id": req_id,
            "title": format!("Trust workspace {}?", kind.label()),
            "context": format!(
                "{summary}\n\nState: {}. Untrusted workspace configs do not execute until trusted.",
                state.as_str()
            ),
            "choices": [
                ["Trust for this workspace", "Record current content hash"],
                ["Skip for now", "Do not execute workspace config"]
            ],
            "selected": 1
        }));
        loop {
            if cancel.is_cancelled() {
                if let Ok(mut map) = pending_approvals.lock() {
                    map.remove(&req_id);
                }
                break;
            }
            match resp_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(0) => {
                    let _ = crate::engine::trust::trust_workspace_config(ws_path, kind);
                    break;
                }
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    }
}

fn with_tui_mcp_progress<T>(
    tx: &NativeEvents,
    cancel: &aria_core::execution::CancellationToken,
    f: impl FnOnce() -> T,
) -> T {
    let tx_progress = tx.clone();
    let tx_subagent = tx.clone();
    let turn_id = crate::engine::tools::next_checkpoint_turn_id();
    crate::engine::tools::with_checkpoint_turn(&turn_id, || {
        crate::engine::tools::with_tool_cancel_flag(cancel.cancel_flag(), || {
            crate::engine::subagent::with_progress_sink(
                Arc::new(move |ev| {
                    let _ = tx_subagent.send(ev.to_protocol_event());
                }),
                || {
                    crate::engine::mcp::with_progress_sink(
                        Arc::new(move |ev| {
                            let _ = tx_progress.send(ev.to_protocol_event(None));
                        }),
                        f,
                    )
                },
            )
        })
    })
}

fn emit_compact_receipt_if_enabled(ws_path: &Path, tx: &NativeEvents, before_ts: u64) {
    if !crate::engine::receipt::receipts_enabled_in_config(ws_path) {
        return;
    }
    let Ok((_, doc)) = crate::engine::receipt::load_receipt(ws_path, Some("latest")) else {
        return;
    };
    let ts = doc["timestamp_ms"].as_u64().unwrap_or(0);
    if ts < before_ts {
        return;
    }
    let turn_id = doc["turn_id"].as_str().unwrap_or("latest");
    let files = doc["files_changed"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let cmds = doc["commands_run"].as_array().map(|a| a.len()).unwrap_or(0);
    let refusals = doc["contract_refusals"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let blocked = doc["blocked_calls"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let compacted = doc["compacted"].as_bool().unwrap_or(false);
    let mut parts = Vec::new();
    if files > 0 {
        parts.push(format!("{files} file(s)"));
    }
    if cmds > 0 {
        parts.push(format!("{cmds} cmd"));
    }
    if refusals > 0 {
        parts.push(format!("{refusals} contract refused"));
    }
    if blocked > 0 {
        parts.push(format!("{blocked} blocked"));
    }
    if compacted {
        parts.push("compacted".to_owned());
    }
    if !parts.is_empty() {
        let _ = tx.send(json!({
            "protocol": 1,
            "type": "answer.delta",
            "text": format!("\n\n[Receipt {turn_id}] {}", parts.join(" · "))
        }));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_dispatch_native_turn(
    app: &mut App,
    request: &Value,
    tx: &NativeEvents,
    cancel: &mut aria_core::execution::CancellationToken,
    steer: &Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    session_grants: &crate::engine::approval::SessionGrants,
    pending_approvals: &super::PendingApprovals,
    picker_models: &mut Vec<(String, String)>,
    allow_write_state: &mut bool,
    timeout: Duration,
) -> bool {
    let Some(route) = classify_native_route(app, request) else {
        return false;
    };
    let Some(id) = request["turn_id"].as_str() else {
        return false;
    };
    if app.turn.as_deref() != Some(id) {
        return false;
    }
    let Ok(tx) = tx.for_turn(Some(id)) else {
        return false;
    };
    if matches!(
        route,
        NativeRoute::OllamaChat
            | NativeRoute::OllamaAgent
            | NativeRoute::CloudChat(_)
            | NativeRoute::CustomCloudChat(_)
    ) {
        let ws_path = Path::new(&app.workspace);
        let hooks = crate::engine::hooks::HookRegistry::load(ws_path);
        let prompt = request["text"].as_str().unwrap_or("");
        let (outcome, _) = hooks.run_lifecycle_event(
            ws_path,
            crate::engine::hooks::HookEvent::UserPromptSubmit,
            json!({ "turn_id": id, "prompt": prompt }),
        );
        if !outcome.allowed {
            let reason = outcome
                .reason
                .unwrap_or_else(|| "blocked by UserPromptSubmit hook".to_owned());
            let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
            let _ = tx.send(json!({
                "protocol": 1,
                "type": "answer.delta",
                "text": format!("[hook blocked UserPromptSubmit: {reason}]")
            }));
            let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "failed"}));
            return true;
        }
    }
    cancel.cancel();
    *cancel = aria_core::execution::CancellationToken::default();
    if let Ok(mut q) = steer.lock() {
        q.clear();
    }
    if let NativeRoute::Resume(target) = route {
        let result = restore_saved_session(app, target.as_deref());
        let status = if result.is_ok() { "ok" } else { "failed" };
        let msg = match result {
            Ok((id, count)) => {
                if app.zh() {
                    format!("已恢复会话 `{id}`（共 {count} 条历史消息）。")
                } else {
                    format!("Resumed session `{id}` ({count} messages).")
                }
            }
            Err(err) => {
                if app.zh() {
                    format!("无法恢复会话：{err}")
                } else {
                    format!("Could not resume session: {err}")
                }
            }
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
        return true;
    }
    if let NativeRoute::WriteMode(requested) = route {
        let raw_text = request["text"].as_str().unwrap_or("").trim();
        let raw_arg = raw_text
            .strip_prefix("/write-mode")
            .or_else(|| raw_text.strip_prefix("/mode"))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let explicit_plan = raw_arg == "plan";
        let explicit_read_only = matches!(raw_arg.as_str(), "off" | "0" | "false" | "disable");
        let next = if explicit_plan {
            true
        } else {
            requested.unwrap_or(!*allow_write_state)
        };
        *allow_write_state = next;
        app.permission = if explicit_plan {
            "plan".into()
        } else if next {
            "write mode: on (no prompts)".into()
        } else if explicit_read_only {
            "read-only".into()
        } else {
            "ask".into()
        };
        app.status = if explicit_plan {
            app.tr("Plan mode (Markdown only)", "计划模式（仅允许写 .md）")
                .into()
        } else if next {
            app.tr(
                "write mode: on (no prompts)",
                "写入模式：已开启（跳过确认）",
            )
            .into()
        } else if explicit_read_only {
            app.tr("Read-only mode", "只读保护模式").into()
        } else {
            app.tr("Ask mode (per action)", "逐次审批模式").into()
        };
        let msg = if app.zh() {
            if explicit_plan {
                "已切换为计划模式（plan）：仅允许写入 .md / .markdown 计划文件，拦截所有源码与配置修改。"
            } else if next {
                "已开启写入模式（write mode: on (no prompts)）：除危险 git 命令与 .aria/settings.json ask 规则外将跳过弹窗确认。"
            } else if explicit_read_only {
                "已切换为只读模式（Write Mode OFF）：拒绝所有写入与非只读命令。"
            } else {
                "已切换为逐次审批模式（ask）：每次文件写入和命令执行前都会展示 diff 或命令并等待你确认。"
            }
        } else if explicit_plan {
            "Plan mode active: only Markdown (.md/.markdown) planning files may be written; source and config edits are blocked."
        } else if next {
            "write mode: on (no prompts) — file edits and commands run without prompting (destructive git and .aria/settings.json ask rules still prompt)."
        } else if explicit_read_only {
            "Write mode OFF: read-only safe mode (writes and non-readonly commands are denied)."
        } else {
            "Approval mode set to ask: every file write and non-readonly command prompts with a diff or command preview."
        };
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Status) {
        let local_url = ollama_base_url();
        let ws = Path::new(&app.workspace);
        let msg = crate::engine::cloud::format_endpoint_status_report(
            &app.model,
            &app.provider,
            &local_url,
            &app.permission,
            ws,
            app.zh(),
        );
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Clear) {
        session_grants.clear();
        app.entries.clear();
        app.scroll = 0;
        let msg = if app.zh() {
            "已清空当前对话，开启新会话。"
        } else {
            "Started a fresh conversation."
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Rewind(RewindTarget::Turn)) {
        let ws_path = Path::new(&app.workspace);
        let (file_summary, file_ok) = match crate::engine::tools::restore_last_turn_checkpoints(
            ws_path,
        ) {
            Ok(v) => {
                let count = v["count"].as_u64().unwrap_or(0);
                let remaining = v["remaining"].as_u64().unwrap_or(0);
                let turn_suffix = v["turn_id"]
                    .as_str()
                    .map(|tid| format!(" from turn `{tid}`"))
                    .unwrap_or_default();
                let paths: Vec<&str> = v["restored_items"]
                    .as_array()
                    .map(|items| items.iter().filter_map(|it| it["path"].as_str()).collect())
                    .unwrap_or_default();
                if count == 1 {
                    (
                        format!(
                            "Rewound `{}`{turn_suffix} (remaining checkpoints: {remaining})",
                            paths.first().copied().unwrap_or("?")
                        ),
                        true,
                    )
                } else {
                    (
                            format!(
                                "Rewound {count} edit(s){turn_suffix}: {} (remaining checkpoints: {remaining})",
                                paths.join(", ")
                            ),
                            true,
                        )
                }
            }
            Err(e) => (format!("file checkpoints: {e}"), false),
        };
        let mut removed = 0usize;
        for role in ["assistant", "user"] {
            if let Some(pos) = app.entries.iter().rposition(|e| e.role == role) {
                app.entries.remove(pos);
                removed += 1;
            }
        }
        let msg = format!(
            "{file_summary}; conversation history rewound ({removed} message(s) removed, {} remaining).",
            app.entries.len()
        );
        let status = if file_ok || removed > 0 {
            "ok"
        } else {
            "failed"
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
        return true;
    }
    if matches!(route, NativeRoute::Undo) {
        let mut removed = 0usize;
        // Remove the `/undo` user entry itself first if already pushed, then last assistant + user.
        for role in ["assistant", "user"] {
            if let Some(pos) = app.entries.iter().rposition(|e| e.role == role) {
                app.entries.remove(pos);
                removed += 1;
            }
        }
        let msg = if removed == 0 {
            if app.zh() {
                "当前没有可撤销的对话轮次。".to_owned()
            } else {
                "Nothing to undo.".to_owned()
            }
        } else if app.zh() {
            format!(
                "已撤销最近一轮对话（移除 {removed} 条消息，剩余 {} 条）。",
                app.entries.len()
            )
        } else {
            format!(
                "Undone last exchange ({removed} entries removed, {} remaining).",
                app.entries.len()
            )
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Context) {
        let ws = Path::new(&app.workspace);
        let history_snapshot = collect_agent_history(app, "/context");
        let msgs: Vec<Value> = history_snapshot
            .iter()
            .map(|(role, content)| json!({ "role": role, "content": content }))
            .collect();
        let (anchor, restored) = crate::engine::compact::build_session_anchor(ws, &msgs, &[]);
        let text = if anchor.is_empty() {
            "No active [Session Anchor] items yet (no open /plan steps, open /todo items, .aria/handoffs/latest.json, or user constraint lines).".to_owned()
        } else {
            format!(
                "Current compaction anchor (restored sections: {}):\n\n{anchor}",
                restored.join(", ")
            )
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Compact) {
        let ws = Path::new(&app.workspace);
        let history_snapshot = collect_agent_history(app, "/compact");
        let mut msgs: Vec<Value> = history_snapshot
            .iter()
            .map(|(role, content)| json!({ "role": role, "content": content }))
            .collect();
        let before_tokens = crate::engine::compact::estimate_messages_tokens(&msgs);
        let before_count = msgs.len();
        let report = crate::engine::compact::compact_messages_with_anchor(ws, &mut msgs, 1, 4, &[]);
        let after_tokens = crate::engine::compact::estimate_messages_tokens(&msgs);
        if report.is_some() {
            app.entries.clear();
            for m in &msgs {
                let role = m["role"].as_str().unwrap_or("assistant").to_owned();
                let content = m["content"].as_str().unwrap_or("").to_owned();
                app.entries.push_back(app::Entry {
                    role,
                    text: content,
                    detail: false,
                    action: None,
                });
            }
            app.scroll = 0;
        }
        let text = if let Some(rep) = report {
            let restored = if rep.restored_sections.is_empty() {
                String::new()
            } else {
                format!(
                    "\nRestored in [Session Anchor]: {}",
                    rep.restored_sections.join(", ")
                )
            };
            format!(
                "Context compacted & persisted: {before_count} -> {} messages (~{before_tokens} -> ~{after_tokens} tokens).{restored}\nAuto-compaction also runs automatically at 24,000 tokens.",
                msgs.len()
            )
        } else {
            format!(
                "Context is already compact ({before_count} messages, ~{before_tokens} tokens)."
            )
        };
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    let allow_write = *allow_write_state;
    let tx = tx.clone();
    let cancel = cancel.clone();
    let steer = Arc::clone(steer);
    let url = app
        .native_ollama_url
        .clone()
        .unwrap_or_else(ollama_base_url);
    let local_only = app.native_local_only;
    let model = app.model.clone();
    let session_id = app.session.clone();
    let workspace = app.workspace.clone();
    let zh = app.zh();
    let prompt = request["text"].as_str().unwrap_or("").trim().to_owned();
    let history = collect_agent_history(app, &prompt);
    let provider = app.provider.clone();

    let model_checks = Arc::clone(&app.native_model_checks);
    if matches!(route, NativeRoute::ModelList(None)) {
        let probe = crate::engine::ollama::probe_ollama(&url, Duration::from_secs(2));
        let mut choices: Vec<Value> = Vec::new();
        let mut groups: Vec<String> = Vec::new();
        picker_models.clear();
        for m in &probe.models {
            picker_models.push(("ollama".to_owned(), m.clone()));
            groups.push(if zh {
                "本地 Ollama".into()
            } else {
                "Local Ollama".into()
            });
            let checked = crate::engine::ollama::loopback_origin(&url)
                .ok()
                .and_then(|origin| {
                    let checks = model_checks.lock().ok()?;
                    checks.get(&(origin, m.clone())).and_then(|(at, report)| {
                        (at.elapsed() < MODEL_CHECK_TTL).then_some(*report)
                    })
                });
            let active = if *m == model && provider == "ollama" {
                if zh {
                    "当前 · "
                } else {
                    "active · "
                }
            } else {
                ""
            };
            let note = model_check_note(checked, zh);
            choices.push(json!([m, format!("{active}{note}")]));
        }
        let cloud_candidates = [
            ("arthera", "aria-pro", "Arthera Backend (API)"),
            ("openai", "gpt-4o", "OpenAI API"),
            ("anthropic", "claude-3-7-sonnet-latest", "Anthropic API"),
            ("google", "gemini-3.8-flash", "Google Gemini API"),
            ("deepseek", "deepseek-chat", "DeepSeek API"),
        ];
        for (prov, mdl, label) in cloud_candidates.into_iter().filter(|_| !local_only) {
            if let Some(cp) = crate::engine::cloud::CloudProvider::from_id(prov) {
                if cp.resolve_api_key().is_some() {
                    picker_models.push((prov.to_owned(), mdl.to_owned()));
                    groups.push(if zh {
                        "云端 API".into()
                    } else {
                        "Cloud API".into()
                    });
                    choices.push(json!([mdl, label]));
                }
            }
        }
        if !local_only {
            let custom = crate::engine::cloud::load_custom_providers(Path::new(&workspace));
            for cfg in custom.values() {
                let mdl = cfg.default_model.as_deref().unwrap_or(&cfg.id).to_owned();
                let active = if cfg.id == provider && mdl == model {
                    if zh {
                        "当前 · "
                    } else {
                        "active · "
                    }
                } else {
                    ""
                };
                let key_hint = match cfg.api_key_is_set() {
                    Some(true) => "key set",
                    Some(false) => "key missing",
                    None => "no key",
                };
                picker_models.push((cfg.id.clone(), mdl.clone()));
                groups.push(if zh {
                    "自定义 Provider".into()
                } else {
                    "Custom Providers".into()
                });
                choices.push(json!([
                    mdl,
                    format!("{active}{} · {} · {key_hint}", cfg.name, cfg.protocol)
                ]));
            }
        }
        if !choices.is_empty() {
            let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
            let selected = picker_models
                .iter()
                .position(|(candidate_provider, candidate_model)| {
                    candidate_provider == &provider && candidate_model == &model
                })
                .unwrap_or(0);
            let hint = if zh {
                "关闭后输入 /model check <标签> 实测"
            } else {
                "Close and run /model check <tag> to test"
            };
            let _ = tx.send(json!({
                "protocol": 1,
                "type": "input.requested",
                "request_id": "native-model-picker",
                "context": if probe.models.is_empty() { "" } else { hint },
                "title": if zh { "选择模型" } else { "Select a model" },
                "picker": true,
                "selected": selected,
                "groups": groups,
                "choices": choices,
            }));
            return true;
        }
    }

    let permission_label = app.permission.clone();
    let plan_mode_active = permission_label == "plan";
    let session_grants = session_grants.clone();
    let pending_approvals = Arc::clone(pending_approvals);
    thread::spawn(move || {
        crate::engine::plan::with_plan_mode_write_lock(plan_mode_active, || {
            crate::engine::tools::with_scoped_instructions_dedup(|| {
                let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
                match route {
                    NativeRoute::Clear
                    | NativeRoute::Status
                    | NativeRoute::Resume(_)
                    | NativeRoute::Rewind(RewindTarget::Turn) => {}
                    NativeRoute::Help => {
                        let text = if zh {
                            "**Aria Code 原生命令：**\n\
                     - `/help` — 查看命令帮助\n\
                     - `/clear` | `/new` — 清空当前对话并开启新会话\n\
                     - `/resume [id]` — 恢复最近或指定的历史会话\n\
                     - `/model [模型名]` — 列出或切换模型（`/model qwen2.5-coder:7b`、`/model ollama/qwen2.5-coder:7b` 或 `/model ollama qwen2.5-coder:7b`）\n\
                     - `/health` | `/doctor` — 检查服务与环境健康状态\n\
                     - `/config` | `/permissions [init]` — 查看运行配置与 `.aria/settings.json` 权限规则（含 MCP 参数级 `deny`/`ask` 与默认凭据路径保护）\n\
                     - `/hooks [init|trust]` | `/sandbox` — 管理生命周期 Hook、仓库配置信任门与 OS 沙箱\n\
                     - `/mcp [connect|connect --uvx|probe|trust]` | `/ecosystem [probe]` — 连接、信任或探测外部 MCP 服务（支持按需加载 schema 与长任务进度上报）\n\
                     - `/skills` | `/init [--force]` — 查看工作区技能或初始化 `ARIA.md`（自动联合读取 `AGENTS.md`，冲突以 `ARIA.md` 为准）\n\
                     - `/scan` | `/map` | `/diff` | `/log` | `/review` | `/verify` | `/eval [smoke|list]` — 代码检查、验证与评测\n\
                     - `/roi` | `/cost` | `/privacy` | `/feedback` — ROI 计分卡、本地隐私与反馈记录\n\
                     - `/memory` | `/todo` | `/note` — 项目记忆、待办清单与 `ARIA.md` 笔记\n\
                     - `/workflow [list|show|run]` | `/export [md|json]` | `/artifacts [stats|prune]` — 工作流、导出与产物管理\n\
                     - `/plan [list|add|rm|clear]` | `/apply-plan [--from N]` — 持久化执行计划与策略门控\n\
                     - `/undo` | `/rewind` | `/worktree` | `/write-mode ask|on|off` | `/compact` | `/context` | `/sessions` — 工作区与会话管理"
                        } else {
                            "**Aria Code Native Commands:**\n\
                     - `/help` — Show this command reference\n\
                     - `/clear` | `/new` — Clear history and start a fresh session\n\
                     - `/model [name]` — List or switch models (`/model qwen2.5-coder:7b`, `/model ollama/qwen2.5-coder:7b`, or `/model ollama qwen2.5-coder:7b`)\n\
                     - `/health` | `/doctor` — Check services and workspace diagnostics\n\
                     - `/config` | `/permissions [init]` — Inspect config and `.aria/settings.json` rules (incl. MCP arg-level `deny`/`ask` and default credential hiding)\n\
                     - `/hooks [init|trust]` | `/sandbox` — Manage lifecycle hooks, repo config trust gate, and OS sandbox\n\
                     - `/mcp [connect|connect --uvx|probe|trust]` | `/ecosystem [probe]` — Connect, trust, or probe MCP servers (with lazy schema loading and progress reporting)\n\
                     - `/skills` | `/init [--force]` — List workspace skills or initialize `ARIA.md` (auto-loads `AGENTS.md` alongside `ARIA.md`)\n\
                     - `/scan` | `/map` | `/diff` | `/log` | `/review` | `/verify` | `/eval [smoke|list]` — Inspection, verification, and evals\n\
                     - `/roi` | `/cost` | `/privacy` | `/feedback` — AI ROI scorecard, local-first privacy, and feedback\n\
                     - `/memory` | `/todo` | `/note` — Manage project memory, tasks, and `ARIA.md` notes\n\
                     - `/workflow [list|show|run]` | `/export [md|json]` | `/artifacts [stats|prune]` — Workflows, transcript export, and artifacts\n\
                     - `/plan [list|add|rm|clear]` | `/apply-plan [--from N]` — Persistent plan management and gated execution\n\
                     - `/undo` | `/rewind` | `/worktree` | `/write-mode ask|on|off` | `/compact` | `/context` | `/sessions` — Workspace and session controls"
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::ModelCheck(target, tools, json_output) => {
                        let run = || {
                            let origin = crate::engine::ollama::loopback_origin(&url)?;
                            let requested = target.as_deref().unwrap_or(&model);
                            let tag = crate::engine::ollama::verify_installed_model(
                                &origin,
                                requested,
                                Duration::from_secs(3),
                            )?;
                            let report = crate::engine::ollama::check_model(
                                &origin,
                                &tag,
                                tools,
                                Duration::from_secs(25),
                                || cancel.is_cancelled(),
                            );
                            if !cancel.is_cancelled() {
                                if let Ok(mut checks) = model_checks.lock() {
                                    checks.retain(|_, (at, _)| at.elapsed() < MODEL_CHECK_TTL);
                                    let key = (origin, tag.clone());
                                    if let Ok(report) = report {
                                        if checks.len() >= 128 {
                                            checks.clear();
                                        }
                                        checks.insert(key, (Instant::now(), report));
                                    } else {
                                        checks.remove(&key);
                                    }
                                }
                            }
                            Ok::<_, String>((tag, report?))
                        };
                        let (message, passed) = match run() {
                            Ok((tag, report)) => {
                                let message = if json_output {
                                    json!({"schema": "aria.native_model_check.v1", "provider": "ollama",
                                "route": "local", "model": tag, "text_verified": report.text,
                                "tools_verified": report.tools.unwrap_or(false),
                                "tools_tested": report.tools.is_some()})
                            .to_string()
                                } else {
                                    format!(
                                        "`{tag}`: {}. {}",
                                        model_check_note(Some(report), zh),
                                        if zh {
                                            "在 /model 中查看结果。"
                                        } else {
                                            "See the result in /model."
                                        }
                                    )
                                };
                                (
                                    message,
                                    report.text && (!tools || report.tools == Some(true)),
                                )
                            }
                            Err(error) => (error, false),
                        };
                        if !cancel.is_cancelled() {
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "answer.delta", "text": message}),
                            );
                            let _ = tx.send(json!({"protocol": 1, "type": "turn.completed",
                        "status": if passed { "ok" } else { "failed" }}));
                        }
                    }
                    NativeRoute::Health => {
                        let probe =
                            crate::engine::ollama::probe_ollama(&url, Duration::from_secs(5));
                        let cloud_line = if local_only {
                            "Cloud model checks are disabled in --local mode.".to_owned()
                        } else {
                            let (ok, ms, error) =
                                crate::engine::cloud::probe_arthera_backend(Duration::from_secs(3));
                            if ok {
                                format!("● **Arthera Backend**  connected ({ms} ms)")
                            } else {
                                let err = error.unwrap_or_else(|| "offline".to_owned());
                                format!("○ **Arthera Backend**  {err} ({ms} ms)")
                            }
                        };
                        let body = if probe.ok {
                            let models = if probe.models.is_empty() {
                                if zh {
                                    "暂无已拉取模型".to_owned()
                                } else {
                                    "no models pulled".to_owned()
                                }
                            } else {
                                probe
                                    .models
                                    .iter()
                                    .take(4)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            if local_only {
                                if zh {
                                    format!("● **Ollama** 已连接 · {models} ({} ms)\n{cloud_line}\n- 当前模型：`{model}`\n- 使用 `/model` 查看或切换模型。", probe.latency_ms)
                                } else {
                                    format!("● **Ollama** connected · {models} ({} ms)\n{cloud_line}\n- Active model: `{model}`\n- Use `/model` to list or switch installed models.", probe.latency_ms)
                                }
                            } else if zh {
                                format!(
                            "● **Ollama**  已连接 · {} ({} ms)\n{}\n- 当前模型：`{}`\n- 工作区：`{}`\n- 提示：输入 `/health --model` 可测试模型实时生成，`/model` 可切换模型。",
                            models, probe.latency_ms, cloud_line, model, workspace
                        )
                            } else {
                                format!(
                            "● **Ollama**  connected · {} ({} ms)\n{}\n- Active model: `{}`\n- Workspace: `{}`\n- Tip: run `/health --model` to test live generation, or `/model` to switch.",
                            models, probe.latency_ms, cloud_line, model, workspace
                        )
                            }
                        } else {
                            let err = probe.error.unwrap_or_else(|| "unreachable".to_owned());
                            if local_only {
                                format!("Ollama offline ({err}). Start the configured loopback Ollama server and retry /health. {cloud_line}")
                            } else if zh {
                                format!("● **Ollama**  未连接 ({err})\n{}\n- 请确认 Ollama 已启动 (`ollama serve`)，或输入 `/model` 切换云端模型。", cloud_line)
                            } else {
                                format!("● **Ollama**  offline ({err})\n{}\n- Start Ollama (`ollama serve`) or run `/model` to switch to a cloud model.", cloud_line)
                            }
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": body}));
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "turn.completed",
                            "status": if probe.ok { "ok" } else { "failed" }
                        }));
                    }
                    NativeRoute::ModelList(target) => {
                        let custom_providers =
                            crate::engine::cloud::load_custom_providers(Path::new(&workspace));
                        let custom_match = if local_only {
                            None
                        } else {
                            target.as_deref().and_then(|raw| {
                                let trimmed = raw.trim();
                                if let Some((head, rest)) = trimmed.split_once(char::is_whitespace)
                                {
                                    let key = head.trim().to_ascii_lowercase();
                                    return custom_providers
                                        .get(&key)
                                        .map(|cfg| (cfg.clone(), rest.trim().to_owned()));
                                }
                                if let Some((head, rest)) = trimmed.split_once('/') {
                                    let key = head.trim().to_ascii_lowercase();
                                    return custom_providers
                                        .get(&key)
                                        .map(|cfg| (cfg.clone(), rest.trim().to_owned()));
                                }
                                let key = trimmed.to_ascii_lowercase();
                                custom_providers.get(&key).map(|cfg| {
                                    let mdl =
                                        cfg.default_model.clone().unwrap_or_else(|| cfg.id.clone());
                                    (cfg.clone(), mdl)
                                })
                            })
                        };
                        if let Some((cfg, next_model)) = custom_match {
                            let msg = model_switch_message(&next_model, &cfg.id, true, zh);
                            let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "model.changed",
                                "model": next_model,
                                "provider": cfg.id,
                            }));
                            let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "answer.delta",
                                "text": msg,
                            }));
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": "ok"}),
                            );
                            return;
                        }
                        let selection = match target.as_deref() {
                            Some(raw) if local_only && !model_provider_word(raw) => {
                                match crate::local_model::explicit_selection("", raw, true) {
                                    Ok((provider, model)) => {
                                        Some(((!provider.is_empty()).then_some(provider), model))
                                    }
                                    Err(error) => {
                                        let _ = tx.send(
                                    json!({"protocol":1, "type":"answer.delta", "text":error}),
                                );
                                        let _ = tx.send(json!({"protocol":1, "type":"turn.completed", "status":"failed"}));
                                        return;
                                    }
                                }
                            }
                            raw => raw.map(split_model_selection),
                        };
                        let provider_name = selection.as_ref().and_then(|(provider, model)| {
                            provider
                                .as_deref()
                                .or_else(|| model_provider_word(model).then_some(model.as_str()))
                        });
                        if let Some(provider) = provider_name {
                            let provider = provider.to_ascii_lowercase();
                            if let Err(error) =
                                validate_native_model_provider(&provider, local_only)
                            {
                                let _ = tx.send(
                                    json!({"protocol":1, "type":"answer.delta", "text":error}),
                                );
                                let _ = tx.send(
                            json!({"protocol":1, "type":"turn.completed", "status":"failed"}),
                        );
                                return;
                            }
                        }
                        let probe =
                            crate::engine::ollama::probe_ollama(&url, Duration::from_secs(3));
                        let switch = match selection {
                            Some((provider, model))
                                if provider.is_some() || !model_provider_word(&model) =>
                            {
                                Some((provider.unwrap_or_else(|| "ollama".into()), model))
                            }
                            _ => None,
                        };
                        if let Some((provider, next_model)) = switch {
                            let local = matches!(provider.as_str(), "ollama" | "local");
                            let next_model = if local {
                                let selected = if probe.ok {
                                    crate::engine::ollama_models::require_ollama_model(
                                        &probe.models,
                                        &next_model,
                                    )
                                } else {
                                    Err("cannot verify installed Ollama models; start your local Ollama server and run ollama list".into())
                                };
                                match selected {
                                    Ok(model) => model,
                                    Err(error) => {
                                        let _ = tx.send(
                                    json!({"protocol":1, "type":"answer.delta", "text":error}),
                                );
                                        let _ = tx.send(json!({"protocol":1, "type":"turn.completed", "status":"failed"}));
                                        return;
                                    }
                                }
                            } else {
                                next_model
                            };
                            let keyed = crate::engine::cloud::CloudProvider::from_id(&provider)
                                .is_some_and(|cloud| cloud.resolve_api_key().is_some());
                            if !local && !keyed {
                                let guide = crate::engine::doctor::model_setup_guide();
                                let _ = tx.send(
                                    json!({"protocol": 1, "type": "answer.delta", "text": guide}),
                                );
                                let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": "failed"}),
                        );
                            } else {
                                let provider_id = if provider == "local" {
                                    "ollama".to_owned()
                                } else {
                                    provider
                                };
                                // --local is a session override, like using the picker.
                                // Neither startup nor /model should replace the user's
                                // default provider for later, ordinary invocations.
                                if !local_only {
                                    let _ =
                                        crate::state::save_model_route(&provider_id, &next_model);
                                }
                                let msg =
                                    model_switch_message(&next_model, &provider_id, local_only, zh);
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "session.model.changed",
                                    "model": next_model,
                                    "provider": provider_id
                                }));
                                let _ = tx.send(
                                    json!({"protocol": 1, "type": "answer.delta", "text": msg}),
                                );
                                let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                            }
                        } else {
                            let mut lines = Vec::new();
                            if probe.ok && !probe.models.is_empty() {
                                lines.push(if zh {
                                    "**本地 Ollama 可用模型：**".to_owned()
                                } else {
                                    "**Available local Ollama models:**".to_owned()
                                });
                                for m in &probe.models {
                                    let mark = if *m == model { " (当前)" } else { "" };
                                    lines.push(format!("- `{m}`{mark}"));
                                }
                            } else {
                                lines.push(if zh {
                                    "未检测到运行中的 Ollama 模型。".to_owned()
                                } else {
                                    "No local Ollama models detected.".to_owned()
                                });
                            }
                            lines.push(if zh {
                                "\n输入 `/model <模型名>` 即可切换模型。".to_owned()
                            } else {
                                "\nRun `/model <name>` to switch models.".to_owned()
                            });
                            let _ = tx.send(
                        json!({"protocol": 1, "type": "answer.delta", "text": lines.join("\n")}),
                    );
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": "ok"}),
                            );
                        }
                    }
                    NativeRoute::Sessions(query) => {
                        let mut lines: Vec<String> = Vec::new();
                        match sessions_root()
                            .and_then(|r| crate::sessions::list(&r, 12, query.as_deref()))
                        {
                            Ok(data) => {
                                let rows = data["sessions"].as_array().cloned().unwrap_or_default();
                                if rows.is_empty() {
                                    lines.push(if zh {
                                        "未找到匹配的历史会话。".to_owned()
                                    } else {
                                        "No saved sessions found.".to_owned()
                                    });
                                } else {
                                    lines.push(if zh {
                                        "最近会话（`aria sessions show <id>` 查看详情）："
                                            .to_owned()
                                    } else {
                                        "Recent sessions (`aria sessions show <id>` to inspect):"
                                            .to_owned()
                                    });
                                    for r in rows {
                                        let id = r["id"].as_str().unwrap_or("?");
                                        let msgs = r["messages"].as_u64().unwrap_or(0);
                                        let updated = r["updated"].as_str().unwrap_or("");
                                        let title = r["title"].as_str().unwrap_or("Untitled");
                                        lines.push(format!(
                                            "- `{id}` · {msgs} msgs · {updated} · {title}"
                                        ));
                                    }
                                }
                            }
                            Err(e) => lines.push(format!("[sessions error: {e}]")),
                        }
                        let _ = tx
                    .send(json!({"protocol": 1, "type": "answer.delta", "text": lines.join("\n")}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Scan => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let text = match crate::engine::tools::project_scan(&ws_path) {
                            Ok(scan) => {
                                let types = scan["project_types"]
                                    .as_array()
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(Value::as_str)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    })
                                    .unwrap_or_default();
                                let keys = scan["key_files"]
                                    .as_array()
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(Value::as_str)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    })
                                    .unwrap_or_default();
                                let sampled = scan["sampled_files"].as_u64().unwrap_or(0);
                                let git = scan["git_status"].as_str().unwrap_or("").trim();
                                format!(
                            "Workspace: `{workspace}`\nLanguages/Stacks: {}\nKey Manifests: {}\nSampled Files: {sampled}{}",
                            if types.is_empty() { "unknown" } else { &types },
                            if keys.is_empty() { "none" } else { &keys },
                            if git.is_empty() {
                                String::new()
                            } else {
                                format!("\n\nGit Status:\n```\n{git}\n```")
                            }
                        )
                            }
                            Err(e) => format!("[scan error: {e}]"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Diff(target) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let mut diff_out =
                            crate::engine::tools::git_diff(&ws_path, target.as_deref(), false)
                                .ok()
                                .and_then(|v| v["diff"].as_str().map(str::to_owned))
                                .unwrap_or_default();
                        if diff_out.trim().is_empty() {
                            diff_out =
                                crate::engine::tools::git_diff(&ws_path, target.as_deref(), true)
                                    .ok()
                                    .and_then(|v| v["diff"].as_str().map(str::to_owned))
                                    .unwrap_or_default();
                        }
                        let text = if diff_out.trim().is_empty() {
                            if zh {
                                "工作区干净，暂无未提交 diff。".to_owned()
                            } else {
                                "Working tree is clean — no uncommitted diff.".to_owned()
                            }
                        } else {
                            let trimmed = diff_out.trim();
                            let (added, removed) =
                                crate::engine::change_preview::diff_line_counts(trimmed);
                            format!("Diff summary: +{added} / -{removed}\n```diff\n{trimmed}\n```")
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Log(limit) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let text = match crate::engine::tools::git_log(&ws_path, None, limit) {
                            Ok(v) => {
                                let out = v["log"].as_str().unwrap_or("").trim();
                                if out.is_empty() {
                                    "No git commits found.".to_owned()
                                } else {
                                    format!("```\n{out}\n```")
                                }
                            }
                            Err(e) => format!("[git log error: {e}]"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::WriteMode(_) => {}
                    NativeRoute::Map => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let text = match crate::engine::tools::repo_map(&ws_path, 40) {
                            Ok(v) => {
                                let files = v["files"].as_array().cloned().unwrap_or_default();
                                if files.is_empty() {
                                    "No source symbols found.".to_owned()
                                } else {
                                    files
                                        .iter()
                                        .map(|f| {
                                            let p = f["path"].as_str().unwrap_or("?");
                                            let syms = f["symbols"]
                                                .as_array()
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(Value::as_str)
                                                        .collect::<Vec<_>>()
                                                        .join(", ")
                                                })
                                                .unwrap_or_default();
                                            format!("- `{p}`: {syms}")
                                        })
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                }
                            }
                            Err(e) => format!("[repo_map error: {e}]"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Rewind(target) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        if matches!(target, RewindTarget::Preview) {
                            let (text, status) = match crate::engine::tools::list_checkpoints(
                                &ws_path,
                            ) {
                                Ok(v) => {
                                    let items =
                                        v["checkpoints"].as_array().cloned().unwrap_or_default();
                                    if items.is_empty() {
                                        (
                                            if zh {
                                                "当前没有可回退的检查点。".to_owned()
                                            } else {
                                                "No checkpoints available to rewind.".to_owned()
                                            },
                                            "ok",
                                        )
                                    } else {
                                        let mut out = if zh {
                                            format!(
                                                "待回退检查点（{} 项，按最新优先）：\n",
                                                items.len()
                                            )
                                        } else {
                                            format!(
                                                "Checkpoints ({}, newest first):\n",
                                                items.len()
                                            )
                                        };
                                        for (i, item) in items.iter().take(10).enumerate() {
                                            let path = item["path"].as_str().unwrap_or("?");
                                            let action = if item["existed"].as_bool() == Some(true)
                                            {
                                                if zh {
                                                    "恢复"
                                                } else {
                                                    "restore"
                                                }
                                            } else if zh {
                                                "删除新建文件"
                                            } else {
                                                "delete"
                                            };
                                            let tid = item["turn_id"]
                                                .as_str()
                                                .map(|t| format!(" · turn `{t}`"))
                                                .unwrap_or_default();
                                            out.push_str(&format!(
                                                "- #{}: `{path}` ({action}){tid}\n",
                                                i + 1
                                            ));
                                        }
                                        if zh {
                                            out.push_str("\n使用 `/rewind 1`、`/rewind N` 或 `/rewind turn` 执行回退。");
                                        } else {
                                            out.push_str("\nRun `/rewind 1`, `/rewind N`, or `/rewind turn` to revert.");
                                        }
                                        (out, "ok")
                                    }
                                }
                                Err(e) => (format!("Rewind preview failed: {e}"), "failed"),
                            };
                            let _ = tx
                                .send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": status}),
                            );
                            return;
                        }
                        let result = match target {
                            RewindTarget::Steps(steps) => {
                                crate::engine::tools::restore_checkpoints(&ws_path, steps)
                            }
                            RewindTarget::Turn => {
                                crate::engine::tools::restore_last_turn_checkpoints(&ws_path)
                            }
                            RewindTarget::Preview => unreachable!(),
                        };
                        let (text, status) = match result {
                            Ok(v) => {
                                let count = v["count"].as_u64().unwrap_or(0);
                                let remaining = v["remaining"].as_u64().unwrap_or(0);
                                let turn_suffix = v["turn_id"]
                                    .as_str()
                                    .map(|tid| format!(" from turn `{tid}`"))
                                    .unwrap_or_default();
                                let paths: Vec<&str> = v["restored_items"]
                                    .as_array()
                                    .map(|items| {
                                        items.iter().filter_map(|it| it["path"].as_str()).collect()
                                    })
                                    .unwrap_or_default();
                                if count == 1 {
                                    (
                                format!(
                                    "Rewound `{}`{turn_suffix} (remaining checkpoints: {remaining}).",
                                    paths.first().copied().unwrap_or("?")
                                ),
                                "ok",
                            )
                                } else {
                                    (
                                format!(
                                    "Rewound {count} edit(s){turn_suffix}: {} (remaining checkpoints: {remaining}).",
                                    paths.join(", ")
                                ),
                                "ok",
                            )
                                }
                            }
                            Err(e) => (format!("[rewind: {e}]"), "failed"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Worktree(action, name) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = match crate::engine::tools::git_worktree(
                            &ws_path,
                            &action,
                            name.as_deref(),
                            allow_write,
                        ) {
                            Ok(v) => (
                                serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()),
                                "ok",
                            ),
                            Err(e) => (format!("[worktree: {e}]"), "failed"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Mcp(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let discovered =
                            crate::engine::mcp::discover_ecosystem_mcp_servers(&ws_path);
                        let lower = arg.to_ascii_lowercase();
                        let (text, status) = if lower == "connect --uvx" || lower == "uvx" {
                            let uvx_servers = crate::engine::mcp::ecosystem_uvx_mcp_configs();
                            match crate::engine::mcp::write_workspace_mcp_json(
                                &ws_path,
                                &uvx_servers,
                            ) {
                                Ok(n) => {
                                    let names: Vec<&str> =
                                        uvx_servers.iter().map(|s| s.name.as_str()).collect();
                                    (
                                format!(
                                    "Connected {n} zero-clone `uvx` ecosystem MCP server(s) in `.mcp.json`: `{}`.\nRun `/mcp probe` to verify connectivity.",
                                    names.join("`, `")
                                ),
                                "ok",
                            )
                                }
                                Err(e) => (format!("[mcp connect --uvx error: {e}]"), "failed"),
                            }
                        } else if lower == "connect" {
                            if discovered.is_empty() {
                                (
                            "No sibling ecosystem MCP servers detected (expected `../financial-service`, `../healthcare-service`, `../erp-service`, `../Arthera`, or `services/aria-bots`).\nTip: run `/mcp connect --uvx` to connect published ecosystem services without cloning them.".to_owned(),
                            "ok",
                        )
                            } else {
                                match crate::engine::mcp::write_workspace_mcp_json(
                                    &ws_path,
                                    &discovered,
                                ) {
                                    Ok(n) => {
                                        let names: Vec<&str> =
                                            discovered.iter().map(|s| s.name.as_str()).collect();
                                        (
                                    format!(
                                        "Connected {n} ecosystem MCP server(s) in `.mcp.json`: `{}`.",
                                        names.join("`, `")
                                    ),
                                    "ok",
                                )
                                    }
                                    Err(e) => (format!("[mcp connect error: {e}]"), "failed"),
                                }
                            }
                        } else if lower == "probe" || lower == "status" {
                            let results = crate::engine::mcp::probe_workspace_mcp_servers(&ws_path);
                            format_mcp_probe_report(&results)
                        } else {
                            let configured = crate::engine::mcp::load_mcp_server_configs(&ws_path);
                            let mut lines = Vec::new();
                            if configured.is_empty() {
                                lines.push("Configured MCP servers: (none)".to_owned());
                            } else {
                                lines.push(
                            "Configured MCP servers (run `/mcp probe` to test live connections):"
                                .to_owned(),
                        );
                                for s in &configured {
                                    lines.push(format!(
                                        "- `{}`: `{}` {}",
                                        s.name,
                                        s.command,
                                        s.args.join(" ")
                                    ));
                                }
                            }
                            if !discovered.is_empty() {
                                lines.push("\nDetected sibling ecosystem MCP servers (run `/mcp connect` to write `.mcp.json`):".to_owned());
                                for s in &discovered {
                                    lines.push(format!(
                                        "- `{}`: `{}` {}",
                                        s.name,
                                        s.command,
                                        s.args.join(" ")
                                    ));
                                }
                            }
                            (lines.join("\n"), "ok")
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Skills => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let mut skills = crate::engine::skills::discover_skills(&ws_path);
                        for (b, _) in crate::engine::skills::builtin_ecosystem_skills() {
                            if !skills.iter().any(|s| s.name.eq_ignore_ascii_case(&b.name)) {
                                skills.push(b);
                            }
                        }
                        let mut mcp_reg =
                            crate::engine::mcp::McpRegistry::load_from_workspace(&ws_path);
                        let mcp_skills = mcp_reg.discover_mcp_skills();
                        if !mcp_skills.is_empty() {
                            let cmds: Vec<Value> = mcp_skills
                                .iter()
                                .map(|e| {
                                    json!({
                                        "name": format!("/{}", e.exposed_name),
                                        "description": if e.description.is_empty() {
                                            format!("[MCP:{}] server skill", e.server)
                                        } else {
                                            format!("[MCP] {}", e.description)
                                        }
                                    })
                                })
                                .collect();
                            let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "commands.updated",
                                "commands": cmds
                            }));
                        }
                        let total = skills.len() + mcp_skills.len();
                        let text = if total == 0 {
                            "No skills found in `.aria/skills/` or `~/.aria/skills/`.".to_owned()
                        } else {
                            let mut lines = vec![format!("Discovered {total} skill(s):")];
                            for s in skills {
                                let desc = if s.description.is_empty() {
                                    String::new()
                                } else {
                                    format!(" — {}", s.description)
                                };
                                lines.push(format!("- `{}` [{}]{}", s.name, s.scope, desc));
                            }
                            for ms in mcp_skills {
                                let desc = if ms.description.is_empty() {
                                    String::new()
                                } else {
                                    format!(" — {}", ms.description)
                                };
                                lines.push(format!("- `/{}` [mcp]{}", ms.exposed_name, desc));
                            }
                            lines.join("\n")
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::InvokeSkill { skill, args } => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        match crate::engine::skills::load_skill_content(&ws_path, &skill) {
                            Err(err) => {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": format!("[skill error: {err}]")
                                }));
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "turn.completed",
                                    "status": "failed"
                                }));
                            }
                            Ok((info, body)) => {
                                let policy = crate::engine::skills::read_skill_policy(&info.path);
                                let effective_allow_write = allow_write && !policy.read_only;
                                let user_goal = if args.is_empty() {
                                    format!("Apply the `{}` skill workflow.", info.name)
                                } else {
                                    args
                                };
                                let combined_prompt = format!(
                                    "[Active Skill `{}` ({})]\n{}\n\n---\nUser request: {}",
                                    info.name, info.scope, body, user_goal
                                );
                                if provider.eq_ignore_ascii_case("ollama") && !model.is_empty() {
                                    let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "turn.phase",
                                "phase": "plan",
                                "label": format!("Running skill `{}` with {model}…", info.name)
                            }));
                                    let mut streamed = String::new();
                                    let res =
                                crate::engine::agent::run_native_agent_with_history_streaming_steerable(
                                    &url,
                                    &model,
                                    &ws_path,
                                    &history,
                                    &combined_prompt,
                                    effective_allow_write,
                                    local_only,
                                    6,
                                    timeout,
                                    || cancel.is_cancelled(),
                                    || {
                                        steer
                                            .lock()
                                            .map(|mut q| q.drain(..).collect())
                                            .unwrap_or_default()
                                    },
                                    |tool, targs| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.started",
                                            "tool": tool,
                                            "params": targs
                                        }));
                                    },
                                    |tool, _targs, result| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.completed",
                                            "tool": tool,
                                            "success": result["ok"].as_bool().unwrap_or(false),
                                            "output": result.to_string()
                                        }));
                                    },
                                    |delta| {
                                        streamed.push_str(delta);
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": delta
                                        }));
                                    },
                                );
                                    let status = match res {
                                        Ok(answer) => {
                                            if streamed.is_empty() {
                                                let _ = tx.send(json!({
                                                    "protocol": 1,
                                                    "type": "answer.delta",
                                                    "text": answer
                                                }));
                                            } else if let Some(tail) =
                                                answer.strip_prefix(&streamed)
                                            {
                                                if !tail.is_empty() {
                                                    let _ = tx.send(json!({
                                                        "protocol": 1,
                                                        "type": "answer.delta",
                                                        "text": tail
                                                    }));
                                                }
                                            }
                                            persist_native_turn(
                                                &tx,
                                                &session_id,
                                                &workspace,
                                                &model,
                                                &combined_prompt,
                                                &answer,
                                            );
                                            "ok"
                                        }
                                        Err(e) if e == "cancelled" => "cancelled",
                                        Err(e) => {
                                            let _ = tx.send(json!({
                                                "protocol": 1,
                                                "type": "answer.delta",
                                                "text": format!("[{e}]")
                                            }));
                                            "failed"
                                        }
                                    };
                                    let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": status}),
                            );
                                } else {
                                    let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "answer.delta",
                                "text": format!("Loaded skill `{}` [{}]:\n\n{}", info.name, info.scope, body)
                            }));
                                    let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": "ok"}),
                            );
                                }
                            }
                        }
                    }
                    NativeRoute::Init(force) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            match crate::engine::skills::generate_aria_md(&ws_path, force) {
                                Ok((path, true)) => (
                                    format!("Generated `{}` for this project.", path.display()),
                                    "ok",
                                ),
                                Ok((path, false)) => (
                                    format!(
                                        "`{}` already exists (pass `/init --force` to overwrite).",
                                        path.display()
                                    ),
                                    "ok",
                                ),
                                Err(e) => (format!("[init error: {e}]"), "failed"),
                            };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Doctor(arg) => {
                        if local_only {
                            let _ = tx.send(json!({"protocol":1, "type":"answer.delta", "text":"Use /health to check this --local session's Ollama server without cloud probes."}));
                            let _ = tx.send(
                                json!({"protocol":1, "type":"turn.completed", "status":"ok"}),
                            );
                            return;
                        }
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = if arg.is_empty() {
                            let legacy = build_native_doctor_report(&ws_path);
                            let (structured, st) =
                                crate::engine::doctor::handle_doctor_command(&ws_path, "", zh);
                            (format!("{structured}\n\n{legacy}"), st)
                        } else {
                            crate::engine::doctor::handle_doctor_command(&ws_path, &arg, zh)
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Config => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let mode = crate::engine::sandbox::SandboxMode::from_env();
                        let mode_str = mode.as_str();
                        let mcp_count = crate::engine::mcp::load_mcp_server_configs(&ws_path).len();
                        let hooks_count = crate::engine::hooks::HookRegistry::load(&ws_path)
                            .rules()
                            .len();
                        let text = format!(
                    "Native Configuration:\n- Provider / Model: `{}` / `{}`\n- Workspace: `{}`\n- Write mode: `{}` (toggle with `/write-mode on|off`)\n- Sandbox mode: `{mode_str}` (`ARIA_SANDBOX_MODE`)\n- MCP servers configured: {mcp_count} (`/mcp` · `/mcp probe`)\n- Lifecycle hooks: {hooks_count} (`/hooks` · `/hooks init`)",
                    if provider.is_empty() { "ollama" } else { &provider },
                    if model.is_empty() { "default" } else { &model },
                    ws_path.display(),
                    if allow_write { "enabled" } else { "read-only" },
                );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Permissions(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = if arg.eq_ignore_ascii_case("init") {
                            match crate::engine::permissions::write_default_settings_if_missing(&ws_path) {
                        Ok(path) => (
                            format!(
                                "Permission settings ready at `{}` (edit `permissions.allow` / `permissions.deny`).",
                                path.display()
                            ),
                            "ok",
                        ),
                        Err(e) => (format!("[permissions init error: {e}]"), "failed"),
                    }
                        } else {
                            let mode = crate::engine::sandbox::SandboxMode::from_env();
                            let mode_str = mode.as_str();
                            let hooks_count = crate::engine::hooks::HookRegistry::load(&ws_path)
                                .rules()
                                .len();
                            let policy =
                                crate::engine::permissions::PermissionPolicy::load(&ws_path);
                            let allow_summary = if policy.allow.is_empty() {
                                "none".to_owned()
                            } else {
                                policy.allow.join(", ")
                            };
                            let deny_summary = if policy.deny.is_empty() {
                                "none".to_owned()
                            } else {
                                policy.deny.join(", ")
                            };
                            let ask_summary = if policy.ask.is_empty() {
                                "none".to_owned()
                            } else {
                                policy.ask.join(", ")
                            };
                            let load_summary = if policy.load_errors.is_empty() {
                                "ok".to_owned()
                            } else {
                                policy.load_errors.join("; ")
                            };
                            (
                        format!(
                            "Permissions & Guardrails:\n- Declarative mode (`.aria/settings.json`): `{}` (run `/permissions init` to create starter rules)\n- Allow rules: {}\n- Ask rules: {}\n- Deny rules: {}\n- Shared surfaces: network (`web_fetch`/`web_search`/`WebFetch`/`WebSearch`/`Network`) and command (`run_command`/`Bash`/`process`) use the same deny > ask > allow evaluation\n- Settings JSON: {}\n- Workspace writes: `{}` (change with `/write-mode on` or `/write-mode off`)\n- OS shell sandbox: `{mode_str}` (set `ARIA_SANDBOX_MODE=workspace-write|read-only`)\n- Pre/Post/Stop hooks: {hooks_count} rule(s) loaded (manage with `/hooks` or `/hooks init`)",
                            policy.mode.as_str(),
                            allow_summary,
                            ask_summary,
                            deny_summary,
                            load_summary,
                            if allow_write { "allowed" } else { "read-only" },
                        ),
                        "ok",
                    )
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Hooks(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = if arg.eq_ignore_ascii_case("init") {
                            match crate::engine::hooks::write_default_hooks_if_missing(&ws_path) {
                                Ok((path, true)) => (
                                    format!(
                                        "Created starter lifecycle hooks at `{}`.",
                                        path.display()
                                    ),
                                    "ok",
                                ),
                                Ok((path, false)) => (
                                    format!(
                                        "`{}` already exists (left unchanged).",
                                        path.display()
                                    ),
                                    "ok",
                                ),
                                Err(e) => (format!("[hooks init error: {e}]"), "failed"),
                            }
                        } else if arg.eq_ignore_ascii_case("trust") {
                            match crate::engine::trust::trust_workspace_config(
                                &ws_path,
                                crate::engine::trust::WorkspaceConfigKind::Hooks,
                            ) {
                                Ok(hash) => (
                                    format!(
                                        "Trusted workspace `.aria/hooks.json` (sha256: `{}`).",
                                        &hash[..16.min(hash.len())]
                                    ),
                                    "ok",
                                ),
                                Err(e) => (format!("[hooks trust error: {e}]"), "failed"),
                            }
                        } else {
                            let trust = crate::engine::trust::check_workspace_config_trust(
                                &ws_path,
                                crate::engine::trust::WorkspaceConfigKind::Hooks,
                            );
                            let reg = crate::engine::hooks::HookRegistry::load(&ws_path);
                            let rules = reg.rules();
                            let mut lines = vec![format!(
                                "Workspace `.aria/hooks.json` trust state: `{}`",
                                trust.as_str()
                            )];
                            if let Some(reason) = reg.skipped_workspace_reason() {
                                lines.push(format!("- {reason}"));
                            }
                            if rules.is_empty() {
                                lines.push(
                            "No active lifecycle hooks loaded. Run `/hooks init` to create `.aria/hooks.json` or `/hooks trust` to trust an existing file.".to_owned(),
                        );
                            } else {
                                lines.push(format!("Active lifecycle hooks ({}):", rules.len()));
                                for r in rules {
                                    lines.push(format!(
                                        "- `{}` matcher=`{}` -> `{}`",
                                        r.event.as_str(),
                                        r.matcher,
                                        r.command
                                    ));
                                }
                            }
                            (lines.join("\n"), "ok")
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Sandbox => {
                        let mode = crate::engine::sandbox::SandboxMode::from_env();
                        let network = crate::engine::sandbox::SandboxNetworkMode::from_env();
                        let backend = crate::engine::sandbox::SandboxBackend::detect();
                        let text = format!(
                    "Sandbox mode: `{}` (network: `{}`, backend: `{}`).\nSet `ARIA_SANDBOX_MODE=workspace-write` or `read-only` to enforce OS-level shell isolation, and `ARIA_SANDBOX_NETWORK=deny` to disable outbound network access. Missing backends fail closed unless `ARIA_SANDBOX_ALLOW_UNSANDBOXED=1`.",
                    mode.as_str(),
                    network.as_str(),
                    backend.as_str(),
                );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Compact | NativeRoute::Context => {}
                    NativeRoute::Roi => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let text = crate::engine::roi::build_roi_scorecard(
                            &ws_path,
                            &provider,
                            &model,
                            allow_write,
                            &history,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    }
                    NativeRoute::Memory(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::memory::handle_memory_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Todo(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::memory::handle_todo_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Note(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            match crate::engine::memory::append_aria_note(&ws_path, &arg) {
                                Ok(path) => (format!("Saved note to `{}`.", path.display()), "ok"),
                                Err(e) => (e, "ok"),
                            };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Workflow(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::workflow::handle_workflow_command(
                            &ws_path,
                            &arg,
                            allow_write,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Export(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = match crate::sessions::export_transcript(
                            &ws_path, &model, &history, &arg,
                        ) {
                            Ok(path) => (
                                format!(
                                    "Exported {} messages to `{}`.",
                                    history.len(),
                                    path.display()
                                ),
                                "ok",
                            ),
                            Err(e) => (format!("[export error: {e}]"), "failed"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::ExportReport(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::report::handle_export_report_command(
                            &ws_path,
                            &arg,
                            allow_write,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Plan(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::plan::handle_plan_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::ApplyPlan(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::plan::handle_apply_plan_command(
                            &ws_path,
                            &arg,
                            allow_write,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Artifacts(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::artifacts::handle_artifacts_command(
                            &ws_path,
                            &arg,
                            allow_write,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Canvas(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::canvas::handle_canvas_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Daemon(arg) => {
                        let (text, status) = crate::engine::daemon::handle_daemon_command(&arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Login => {
                        let (text, status) = crate::engine::auth::handle_login_command(zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Logout => {
                        let (text, status) = crate::engine::auth::handle_logout_command(zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Whoami => {
                        let (text, status) = crate::engine::auth::handle_whoami_command(zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Privacy(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::privacy::handle_privacy_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Feedback(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::privacy::handle_feedback_command(
                            &ws_path, &model, &history, &arg,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Ecosystem(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) =
                            crate::engine::ecosystem::handle_ecosystem_command(&ws_path, &arg, zh);
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Eval(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = crate::engine::eval::handle_eval_command(
                            &ws_path,
                            &arg,
                            allow_write,
                            zh,
                        );
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Proof(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let target = if arg.is_empty() || arg == "latest" || arg == "--latest" {
                            ws_path.join(".aria/proofs/latest.json")
                        } else {
                            let p = std::path::PathBuf::from(&arg);
                            if p.is_absolute() {
                                p
                            } else {
                                ws_path.join(p)
                            }
                        };
                        let (text, status) =
                            match crate::engine::proof::verify_proof_file(&ws_path, &target) {
                                Ok(report) => {
                                    let raw = std::fs::read_to_string(&target).unwrap_or_default();
                                    let val: Value =
                                        serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
                                    let md = crate::engine::proof::render_proof_markdown_from_value(
                                        &val,
                                        Some(&report),
                                    );
                                    let st = if report.valid { "ok" } else { "failed" };
                                    (md, st)
                                }
                                Err(e) => {
                                    (format!("Proof verification unavailable: {e}"), "failed")
                                }
                            };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Brief(arg) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let mut parts = arg.split_whitespace();
                        let (text, status) = match parts.next() {
                            None | Some("list") => {
                                let slugs =
                                    crate::engine::research_brief::list_research_briefs(&ws_path);
                                if slugs.is_empty() {
                                    ("No research briefs saved yet. Use `research_brief` tool (action=save) to create one.".to_owned(), "ok")
                                } else {
                                    let body = slugs
                                        .into_iter()
                                        .map(|s| format!("- `{s}`"))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    (format!("Saved research briefs:\n{body}\n\nUse `/brief show <slug>` to load."), "ok")
                                }
                            }
                            Some("show") | Some("load") => match parts.next() {
                                Some(slug) => {
                                    match crate::engine::research_brief::load_research_brief(
                                        &ws_path, slug,
                                    ) {
                                        Ok(md) => (md, "ok"),
                                        Err(e) => (
                                            format!("Failed to load brief `{slug}`: {e}"),
                                            "failed",
                                        ),
                                    }
                                }
                                None => ("Usage: /brief [list | show <slug>]".to_owned(), "failed"),
                            },
                            Some(slug) => {
                                match crate::engine::research_brief::load_research_brief(
                                    &ws_path, slug,
                                ) {
                                    Ok(md) => (md, "ok"),
                                    Err(e) => {
                                        (format!("Failed to load brief `{slug}`: {e}"), "failed")
                                    }
                                }
                            }
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Undo => {}
                    NativeRoute::Verify(target) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let (text, status) = match crate::engine::tools::verify_workspace(
                            &ws_path,
                            target.as_deref(),
                        ) {
                            Ok(v) => {
                                let passed = v["passed"].as_bool().unwrap_or(false);
                                let cmd = v["command"].as_str().unwrap_or("");
                                let stdout = v["stdout"].as_str().unwrap_or("").trim();
                                let stderr = v["stderr"].as_str().unwrap_or("").trim();
                                let mut body = format!(
                                    "Verification `{cmd}`: **{}**",
                                    if passed { "PASSED" } else { "FAILED" }
                                );
                                if !stdout.is_empty() {
                                    body.push_str(&format!("\n```\n{stdout}\n```"));
                                }
                                if !stderr.is_empty() {
                                    body.push_str(&format!("\n```\n{stderr}\n```"));
                                }
                                (body, if passed { "ok" } else { "failed" })
                            }
                            Err(e) => (format!("[verify error: {e}]"), "failed"),
                        };
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::Review(target) => {
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let arg_str = target.as_deref().unwrap_or("");
                        if arg_str.contains("--json")
                            || arg_str.contains("--staged")
                            || arg_str.contains("--base")
                            || arg_str.contains("--commit")
                            || !provider.eq_ignore_ascii_case("ollama")
                        {
                            let (text, status) =
                                crate::engine::review::handle_review_command(&ws_path, arg_str, zh);
                            let _ = tx
                                .send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": status}),
                            );
                            return;
                        }
                        let status_out = crate::engine::tools::git_status(&ws_path)
                            .ok()
                            .and_then(|v| v["status"].as_str().map(str::to_owned))
                            .unwrap_or_default();
                        let mut diff_out =
                            crate::engine::tools::git_diff(&ws_path, target.as_deref(), false)
                                .ok()
                                .and_then(|v| v["diff"].as_str().map(str::to_owned))
                                .unwrap_or_default();
                        if diff_out.trim().is_empty() {
                            diff_out =
                                crate::engine::tools::git_diff(&ws_path, target.as_deref(), true)
                                    .ok()
                                    .and_then(|v| v["diff"].as_str().map(str::to_owned))
                                    .unwrap_or_default();
                        }
                        if status_out.trim().is_empty() && diff_out.trim().is_empty() {
                            let msg = if zh {
                                "工作区干净，暂无未提交改动需要审查。"
                            } else {
                                "Working tree is clean — nothing to review."
                            };
                            let _ = tx
                                .send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": "ok"}),
                            );
                            return;
                        }
                        let clipped_diff: String = diff_out.chars().take(12000).collect();
                        let review_prompt = format!(
                    "Review these uncommitted workspace changes for bugs, security issues, edge cases, and code quality. Be concise and actionable.\n\n## git status\n```\n{}\n```\n\n## git diff\n```diff\n{}\n```",
                    status_out.trim(),
                    clipped_diff.trim()
                );
                        let mut status = "ok";
                        if !model.is_empty() && provider.eq_ignore_ascii_case("ollama") {
                            let sys = format!(
                                "{}\nCurrent workspace path: `{}`.",
                                crate::engine::policy::general_system_prompt("today"),
                                workspace
                            );
                            match crate::engine::ollama::stream_chat_with_history_cancelable(
                                &url,
                                &model,
                                &sys,
                                &[],
                                &review_prompt,
                                local_only,
                                timeout,
                                || cancel.is_cancelled(),
                                |delta| {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": delta
                                    }));
                                },
                            ) {
                                Ok(_) => {}
                                Err(e) if e == "cancelled" => status = "cancelled",
                                Err(e) => {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": format!("\n[{e}]")
                                    }));
                                    status = "failed";
                                }
                            }
                        } else if !local_only && !model.is_empty() {
                            if let Some(cloud) =
                                crate::engine::cloud::CloudProvider::from_id(&provider)
                            {
                                if cloud.resolve_api_key().is_some() {
                                    let sys = format!(
                                        "{}\nCurrent workspace path: `{}`.",
                                        crate::engine::policy::general_system_prompt("today"),
                                        workspace
                                    );
                                    match crate::engine::cloud::stream_cloud_chat_cancelable(
                                        cloud,
                                        &model,
                                        &sys,
                                        &review_prompt,
                                        timeout,
                                        || cancel.is_cancelled(),
                                        |delta| {
                                            let _ = tx.send(json!({
                                                "protocol": 1,
                                                "type": "answer.delta",
                                                "text": delta
                                            }));
                                        },
                                    ) {
                                        Ok(_) => {}
                                        Err(e) if e == "cancelled" => status = "cancelled",
                                        Err(e) => {
                                            let _ = tx.send(json!({
                                                "protocol": 1,
                                                "type": "answer.delta",
                                                "text": format!("\n[{e}]")
                                            }));
                                            status = "failed";
                                        }
                                    }
                                } else {
                                    let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": review_prompt}));
                                }
                            } else {
                                let _ = tx.send(
                            json!({"protocol": 1, "type": "answer.delta", "text": review_prompt}),
                        );
                            }
                        } else {
                            let _ = tx.send(
                        json!({"protocol": 1, "type": "answer.delta", "text": review_prompt}),
                    );
                        }
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::OllamaAgent => {
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "turn.phase",
                            "phase": "plan",
                            "label": if zh {
                                format!("等待 {model}…")
                            } else {
                                format!("Waiting for {model}…")
                            }
                        }));
                        if let Some(notice) = offline_live_data_notice(&prompt, zh) {
                            let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "answer.delta",
                                "text": format!("{notice}\n\n")
                            }));
                        }
                        let ws_path = std::path::PathBuf::from(&workspace);
                        let turn_started_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0);
                        prompt_workspace_config_trust_if_needed(
                            &ws_path,
                            &tx,
                            &cancel,
                            &pending_approvals,
                        );
                        let approval_ctx = make_tui_approval_context(
                            &ws_path,
                            allow_write,
                            &permission_label,
                            &tx,
                            &cancel,
                            &session_grants,
                            &pending_approvals,
                        );
                        let mut streamed = String::new();
                        let res = with_tui_mcp_progress(&tx, &cancel, || {
                            crate::engine::approval::with_approval_scope(approval_ctx, || {
                                crate::engine::agent::run_native_agent_with_history_streaming_steerable(
                            &url,
                            &model,
                            &ws_path,
                            &history,
                            &prompt,
                            allow_write,
                            local_only,
                            6,
                            timeout,
                            || cancel.is_cancelled(),
                            || {
                                steer
                                    .lock()
                                    .map(|mut q| q.drain(..).collect())
                                    .unwrap_or_default()
                            },
                            |tool, args| {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "tool.started",
                                    "tool": tool,
                                    "params": args
                                }));
                            },
                            |tool, _args, result| {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "tool.completed",
                                    "tool": tool,
                                    "success": result["ok"].as_bool().unwrap_or(false),
                                    "output": result.to_string()
                                }));
                            },
                            |delta| {
                                streamed.push_str(delta);
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": delta
                                }));
                            },
                        )
                            })
                        });
                        let status = match res {
                            Ok(answer) => {
                                if streamed.is_empty() {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": answer
                                    }));
                                } else if let Some(tail) = answer.strip_prefix(&streamed) {
                                    if !tail.is_empty() {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": tail
                                        }));
                                    }
                                }
                                emit_compact_receipt_if_enabled(&ws_path, &tx, turn_started_ms);
                                persist_native_turn(
                                    &tx,
                                    &session_id,
                                    &workspace,
                                    &model,
                                    &prompt,
                                    &answer,
                                );
                                "ok"
                            }
                            Err(e) if e == "cancelled" => "cancelled",
                            Err(e) => {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": format!("[{e}]")
                                }));
                                "failed"
                            }
                        };
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::OllamaChat => {
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "turn.phase",
                            "phase": "plan",
                            "label": if zh {
                                format!("等待 {model} 响应…")
                            } else {
                                format!("Waiting for {model}…")
                            }
                        }));
                        let is_home = std::env::var_os("HOME")
                            .or_else(|| std::env::var_os("USERPROFILE"))
                            .map(std::path::PathBuf::from)
                            .is_some_and(|h| {
                                let ws = std::path::Path::new(&workspace);
                                h == ws || ws.canonicalize().ok() == h.canonicalize().ok()
                            });
                        let sys = format!(
                            "{}\nCurrent workspace path: `{}`{}.",
                            crate::engine::policy::general_system_prompt("today"),
                            workspace,
                            if is_home {
                                " (the user's home directory, not a single project root)"
                            } else {
                                ""
                            }
                        );
                        let mut reply = String::new();
                        let res = crate::engine::ollama::stream_chat_with_history_cancelable(
                            &url,
                            &model,
                            &sys,
                            &history,
                            &prompt,
                            local_only,
                            timeout,
                            || cancel.is_cancelled(),
                            |delta| {
                                reply.push_str(delta);
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": delta
                                }));
                            },
                        );
                        let status = match res {
                            Ok(_) => {
                                persist_native_turn(
                                    &tx,
                                    &session_id,
                                    &workspace,
                                    &model,
                                    &prompt,
                                    &reply,
                                );
                                "ok"
                            }
                            Err(e) if e == "cancelled" => "cancelled",
                            Err(e) => {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": format!("\n[{e}]")
                                }));
                                "failed"
                            }
                        };
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::CloudChat(cloud) => {
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "turn.phase",
                            "phase": "plan",
                            "label": if zh {
                                format!("等待 {model} 响应…")
                            } else {
                                format!("Waiting for {model}…")
                            }
                        }));
                        let use_agent =
                            !crate::engine::policy::is_conversation_only_message(&prompt);
                        if use_agent {
                            if let Some(api_key) = cloud.resolve_api_key() {
                                let ws_path = Path::new(&workspace).to_path_buf();
                                let turn_started_ms = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis() as u64)
                                    .unwrap_or(0);
                                prompt_workspace_config_trust_if_needed(
                                    &ws_path,
                                    &tx,
                                    &cancel,
                                    &pending_approvals,
                                );
                                let approval_ctx = make_tui_approval_context(
                                    &ws_path,
                                    allow_write,
                                    &permission_label,
                                    &tx,
                                    &cancel,
                                    &session_grants,
                                    &pending_approvals,
                                );
                                let res = with_tui_mcp_progress(&tx, &cancel, || {
                                    crate::engine::approval::with_approval_scope(
                                        approval_ctx,
                                        || {
                                            crate::engine::agent::run_cloud_agent_with_history_cancelable(
                                    cloud,
                                    &api_key,
                                    &model,
                                    &ws_path,
                                    &history,
                                    &prompt,
                                    allow_write,
                                    6,
                                    timeout,
                                    || cancel.is_cancelled(),
                                    |tool, args| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.started",
                                            "tool": tool,
                                            "params": args
                                        }));
                                    },
                                    |tool, _args, result| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.completed",
                                            "tool": tool,
                                            "success": result["ok"].as_bool().unwrap_or(false),
                                            "output": result.to_string()
                                        }));
                                    },
                                )
                                        },
                                    )
                                });
                                let status = match res {
                                    Ok(answer) => {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": answer
                                        }));
                                        emit_compact_receipt_if_enabled(
                                            &ws_path,
                                            &tx,
                                            turn_started_ms,
                                        );
                                        persist_native_turn(
                                            &tx,
                                            &session_id,
                                            &workspace,
                                            &model,
                                            &prompt,
                                            &answer,
                                        );
                                        "ok"
                                    }
                                    Err(e) if e == "cancelled" => "cancelled",
                                    Err(e) => {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": format!("\n[{e}]")
                                        }));
                                        "failed"
                                    }
                                };
                                let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                                return;
                            }
                        }
                        let sys = format!(
                            "{}\nCurrent workspace path: `{}`.",
                            crate::engine::policy::general_system_prompt("today"),
                            workspace
                        );
                        let res = crate::engine::cloud::stream_cloud_chat_cancelable(
                            cloud,
                            &model,
                            &sys,
                            &prompt,
                            timeout,
                            || cancel.is_cancelled(),
                            |delta| {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": delta
                                }));
                            },
                        );
                        let status = match res {
                            Ok(_) => "ok",
                            Err(e) if e == "cancelled" => "cancelled",
                            Err(e) => {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": format!("\n[{e}]")
                                }));
                                "failed"
                            }
                        };
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                    NativeRoute::CustomCloudChat(cfg) => {
                        if cfg.protocol == "ollama" {
                            let _ = tx.send(json!({
                                "protocol": 1,
                                "type": "turn.phase",
                                "phase": "plan",
                                "label": if zh {
                                    format!("等待 {model} 响应…")
                                } else {
                                    format!("Waiting for {model}…")
                                }
                            }));
                            let use_agent =
                                !crate::engine::policy::is_conversation_only_message(&prompt);
                            if use_agent {
                                let ws_path = Path::new(&workspace).to_path_buf();
                                let turn_started_ms = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_millis() as u64)
                                    .unwrap_or(0);
                                prompt_workspace_config_trust_if_needed(
                                    &ws_path,
                                    &tx,
                                    &cancel,
                                    &pending_approvals,
                                );
                                let approval_ctx = make_tui_approval_context(
                                    &ws_path,
                                    allow_write,
                                    &permission_label,
                                    &tx,
                                    &cancel,
                                    &session_grants,
                                    &pending_approvals,
                                );
                                let mut streamed = String::new();
                                let res = with_tui_mcp_progress(&tx, &cancel, || {
                                    crate::engine::approval::with_approval_scope(
                                        approval_ctx,
                                        || {
                                            crate::engine::agent::run_native_agent_with_history_streaming_steerable(
                                    &cfg.base_url,
                                    &model,
                                    &ws_path,
                                    &history,
                                    &prompt,
                                    allow_write,
                                    local_only,
                                    6,
                                    timeout,
                                    || cancel.is_cancelled(),
                                    || {
                                        steer
                                            .lock()
                                            .map(|mut q| q.drain(..).collect())
                                            .unwrap_or_default()
                                    },
                                    |tool, args| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.started",
                                            "tool": tool,
                                            "params": args
                                        }));
                                    },
                                    |tool, _args, result| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.completed",
                                            "tool": tool,
                                            "success": result["ok"].as_bool().unwrap_or(false),
                                            "output": result.to_string()
                                        }));
                                    },
                                    |delta| {
                                        streamed.push_str(delta);
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": delta
                                        }));
                                    },
                                )
                                        },
                                    )
                                });
                                let status = match res {
                                    Ok(answer) => {
                                        if streamed.is_empty() {
                                            let _ = tx.send(json!({
                                                "protocol": 1,
                                                "type": "answer.delta",
                                                "text": answer
                                            }));
                                        } else if let Some(tail) = answer.strip_prefix(&streamed) {
                                            if !tail.is_empty() {
                                                let _ = tx.send(json!({
                                                    "protocol": 1,
                                                    "type": "answer.delta",
                                                    "text": tail
                                                }));
                                            }
                                        }
                                        emit_compact_receipt_if_enabled(
                                            &ws_path,
                                            &tx,
                                            turn_started_ms,
                                        );
                                        persist_native_turn(
                                            &tx,
                                            &session_id,
                                            &workspace,
                                            &model,
                                            &prompt,
                                            &answer,
                                        );
                                        "ok"
                                    }
                                    Err(e) if e == "cancelled" => "cancelled",
                                    Err(e) => {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "answer.delta",
                                            "text": format!("[{e}]")
                                        }));
                                        "failed"
                                    }
                                };
                                let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                                return;
                            }
                            let sys = format!(
                                "{}\nCurrent workspace path: `{}`.",
                                crate::engine::policy::general_system_prompt("today"),
                                workspace
                            );
                            let mut reply = String::new();
                            let res = crate::engine::ollama::stream_chat_with_history_cancelable(
                                &cfg.base_url,
                                &model,
                                &sys,
                                &history,
                                &prompt,
                                local_only,
                                timeout,
                                || cancel.is_cancelled(),
                                |delta| {
                                    reply.push_str(delta);
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": delta
                                    }));
                                },
                            );
                            let status = match res {
                                Ok(_) => {
                                    persist_native_turn(
                                        &tx,
                                        &session_id,
                                        &workspace,
                                        &model,
                                        &prompt,
                                        &reply,
                                    );
                                    "ok"
                                }
                                Err(e) if e == "cancelled" => "cancelled",
                                Err(e) => {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": format!("\n[{e}]")
                                    }));
                                    "failed"
                                }
                            };
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": status}),
                            );
                            return;
                        }
                        let Some(cp) = cfg.cloud_provider() else {
                            let _ = tx.send(json!({
                        "protocol": 1,
                        "type": "answer.delta",
                        "text": format!(
                            "[Custom provider `{}` uses protocol `{}`; only openai/anthropic/gemini/ollama are routed here.]",
                            cfg.id, cfg.protocol
                        )
                    }));
                            let _ = tx
                        .send(json!({"protocol": 1, "type": "turn.completed", "status": "failed"}));
                            return;
                        };
                        if cfg.api_key_is_set() == Some(false) {
                            let env_name = cfg.api_key_env.as_deref().unwrap_or("");
                            let _ = tx.send(json!({
                        "protocol": 1,
                        "type": "answer.delta",
                        "text": format!("[Missing API key env var `{env_name}` for custom provider `{}`.]", cfg.id)
                    }));
                            let _ = tx
                        .send(json!({"protocol": 1, "type": "turn.completed", "status": "failed"}));
                            return;
                        }
                        let api_key = cfg.resolve_api_key().unwrap_or_else(|| "local".to_owned());
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "turn.phase",
                            "phase": "plan",
                            "label": if zh {
                                format!("等待 {model} 响应…")
                            } else {
                                format!("Waiting for {model}…")
                            }
                        }));
                        let use_agent =
                            !crate::engine::policy::is_conversation_only_message(&prompt);
                        if use_agent {
                            let endpoint =
                                cp.agent_endpoint_with_base(&cfg.base_url, &model, &api_key);
                            let ws_path = Path::new(&workspace).to_path_buf();
                            let res = with_tui_mcp_progress(&tx, &cancel, || {
                                crate::engine::agent::run_cloud_agent_at_custom_endpoint(
                                    cp,
                                    &endpoint,
                                    &api_key,
                                    &model,
                                    &ws_path,
                                    &history,
                                    &prompt,
                                    allow_write,
                                    6,
                                    timeout,
                                    || cancel.is_cancelled(),
                                    |tool, args| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.started",
                                            "tool": tool,
                                            "params": args
                                        }));
                                    },
                                    |tool, _args, result| {
                                        let _ = tx.send(json!({
                                            "protocol": 1,
                                            "type": "tool.completed",
                                            "tool": tool,
                                            "success": result["ok"].as_bool().unwrap_or(false),
                                            "output": result.to_string()
                                        }));
                                    },
                                )
                            });
                            let status = match res {
                                Ok(answer) => {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": answer
                                    }));
                                    persist_native_turn(
                                        &tx,
                                        &session_id,
                                        &workspace,
                                        &model,
                                        &prompt,
                                        &answer,
                                    );
                                    "ok"
                                }
                                Err(e) if e == "cancelled" => "cancelled",
                                Err(e) => {
                                    let _ = tx.send(json!({
                                        "protocol": 1,
                                        "type": "answer.delta",
                                        "text": format!("\n[{e}]")
                                    }));
                                    "failed"
                                }
                            };
                            let _ = tx.send(
                                json!({"protocol": 1, "type": "turn.completed", "status": status}),
                            );
                            return;
                        }
                        let endpoint = cp.endpoint_with_base(&cfg.base_url, &model, &api_key);
                        let sys = format!(
                            "{}\nCurrent workspace path: `{}`.",
                            crate::engine::policy::general_system_prompt("today"),
                            workspace
                        );
                        let res = crate::engine::cloud::stream_cloud_chat_at_endpoint_cancelable(
                            cp,
                            &endpoint,
                            &api_key,
                            &model,
                            &sys,
                            &prompt,
                            timeout,
                            || cancel.is_cancelled(),
                            |delta| {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": delta
                                }));
                            },
                        );
                        let status = match res {
                            Ok(_) => "ok",
                            Err(e) if e == "cancelled" => "cancelled",
                            Err(e) => {
                                let _ = tx.send(json!({
                                    "protocol": 1,
                                    "type": "answer.delta",
                                    "text": format!("\n[{e}]")
                                }));
                                "failed"
                            }
                        };
                        let _ = tx.send(
                            json!({"protocol": 1, "type": "turn.completed", "status": status}),
                        );
                    }
                }
            });
        });
    });
    true
}
