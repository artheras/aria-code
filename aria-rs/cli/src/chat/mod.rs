mod app;
mod dialogs;
mod editor;
mod format;
mod hang;
mod keys;
mod labels;
mod mark;
mod markdown;
mod model_routing;
mod phase;
mod robot;
mod routes;
mod theme;
mod transport;
mod ui;
mod ui_sections;

use app::App;
#[cfg(test)]
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, MouseEventKind,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
    },
};
use keys::key_request;
pub(crate) use keys::osc52;
use model_routing::{
    choose_local_ollama_model, model_switch_message, native_start_model, ollama_base_url,
};
#[cfg(test)]
use model_routing::{model_check_note, split_model_selection, validate_native_model_provider};
use routes::try_dispatch_native_turn;
#[cfg(test)]
use routes::{classify_native_route, NativeRoute};

pub(super) type PendingApprovals =
    Arc<std::sync::Mutex<std::collections::HashMap<String, mpsc::Sender<i64>>>>;
use ratatui::{backend::CrosstermBackend, Terminal};
use serde_json::{json, Value};
use std::{
    ffi::{OsStr, OsString},
    io::{self, BufReader, IsTerminal, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use transport::Session;

struct NativeEvent {
    owner: Option<aria_protocol::TurnOwner>,
    value: Value,
}

#[derive(Clone)]
struct NativeEvents {
    sender: mpsc::Sender<NativeEvent>,
    owner: Option<aria_protocol::TurnOwner>,
}

impl NativeEvents {
    fn channel() -> (Self, mpsc::Receiver<NativeEvent>) {
        let (sender, receiver) = mpsc::channel();
        (
            Self {
                sender,
                owner: None,
            },
            receiver,
        )
    }

    fn for_turn(&self, id: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            sender: self.sender.clone(),
            owner: id.map(aria_protocol::TurnOwner::new).transpose()?,
        })
    }

    fn send(&self, value: Value) -> Result<(), String> {
        let value = if let Some(owner) = &self.owner {
            owner.stamp(value)?
        } else {
            if aria_protocol::EnvelopeRef::parse(&value)?.scope() == aria_protocol::Scope::Turn {
                return Err("Native turn event has no producer owner".into());
            }
            value
        };
        self.sender
            .send(NativeEvent {
                owner: self.owner.clone(),
                value,
            })
            .map_err(|_| "Native event receiver disconnected".into())
    }
}

/// Retired workers cannot mutate a newer turn, even through session-scoped
/// notices. Global discovery events remain independent of turn ownership.
fn apply_native_event(app: &mut App, event: NativeEvent) -> Result<Option<String>, String> {
    if event
        .owner
        .as_ref()
        .is_some_and(|owner| !owner.matches(app.turn.as_deref()))
    {
        return Ok(None);
    }
    let kind = aria_protocol::EnvelopeRef::parse(&event.value)?
        .kind()
        .to_owned();
    app.event(event.value)?;
    Ok(Some(kind))
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            LeaveAlternateScreen,
            SetTitle(""),
            crossterm::cursor::Show
        );
    }
}

pub fn run(
    python: &OsStr,
    workspace: &Path,
    args: &[OsString],
    timeout: Duration,
    jsonl: bool,
) -> Result<i32, String> {
    if !jsonl && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        return Err(
            "chat requires a terminal; use chat --jsonl for the application protocol".into(),
        );
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = cancelled.clone();
    ctrlc::set_handler(move || signal.store(true, Ordering::SeqCst)).map_err(|e| e.to_string())?;
    let with_python = args.iter().any(|a| a == "--with-python")
        || std::env::args_os().any(|a| a == "--python")
        || std::env::var_os("ARIA_PYTHON").is_some_and(|v| !v.is_empty());
    let has_external_runtime = std::env::var_os("ARIA_RUNTIME").is_some_and(|v| !v.is_empty());
    let native_host = !jsonl && !with_python && !has_external_runtime;
    let lmstudio_worker = if native_host {
        let options = parse_native_cli_extras(args);
        options.local
            && crate::local_model::explicit_selection(
                options.provider.as_deref().unwrap_or(""),
                options.model.as_deref().unwrap_or(""),
                false,
            )?
            .0 == "lmstudio"
    } else {
        false
    };
    let native_only = native_host && !lmstudio_worker;
    let mut session = if native_only {
        None
    } else if lmstudio_worker {
        // Use the packaged transport that already verifies OpenAI-compatible
        // local model IDs. A missing native runtime is not a Python fallback.
        let backend = crate::runtime::engine(python, "app", false);
        if !crate::runtime::is_native(&backend) {
            return Err("LM Studio in the terminal requires the bundled aria-runtime; reinstall the native Aria Code package".into());
        }
        Some(Session::spawn(&backend, workspace, args)?)
    } else {
        Some(Session::spawn(python, workspace, args)?)
    };
    if jsonl {
        let mut s = session.ok_or("--jsonl requires runtime session")?;
        return machine(&mut s, timeout, &cancelled);
    }
    // Validate backend and model before putting the terminal in raw mode.
    let native_options = if native_only {
        let opts = parse_native_cli_extras(args);
        let base = opts.url.clone().unwrap_or_else(ollama_base_url);
        let base = if opts.local {
            crate::engine::ollama::loopback_origin(&base)?
        } else {
            base
        };
        let stored_model = std::env::var("ARIA_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let explicit = if opts.local && opts.provider.is_some() {
            let (_, model) = crate::local_model::explicit_selection(
                opts.provider.as_deref().unwrap_or(""),
                opts.model.as_deref().unwrap_or(""),
                true,
            )?;
            if model.is_empty() {
                native_start_model(None, stored_model.as_deref(), true)?
            } else {
                Some(model)
            }
        } else {
            native_start_model(opts.model.as_deref(), stored_model.as_deref(), opts.local)?
        };
        let probe = crate::engine::ollama::probe_ollama(&base, Duration::from_secs(2));
        let selected = if opts.local {
            choose_local_ollama_model(explicit.as_deref(), opts.model.is_some(), &probe)?
        } else {
            explicit
                .or_else(|| probe.models.first().cloned())
                .unwrap_or_else(|| "qwen2.5:7b".to_owned())
        };
        Some((opts, base, selected, probe.ok))
    } else {
        None
    };
    let _screen = Screen;
    enable_raw_mode().map_err(|e| e.to_string())?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture
    )
    .map_err(|e| e.to_string())?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| e.to_string())?;
    let mut app = App {
        status: if native_only {
            "Native ready".into()
        } else {
            "Starting Aria runtime…".into()
        },
        ..App::default()
    };
    if let Some((opts, base, default_model, reachable)) = native_options {
        crate::engine::tools::set_extra_dirs(opts.add_dirs, opts.read_dirs);
        let ws = workspace
            .canonicalize()
            .unwrap_or_else(|_| workspace.to_path_buf())
            .to_string_lossy()
            .into_owned();
        app.native_local_only = opts.local;
        app.native_ollama_url = Some(base);
        let startup_notice = if opts.local && !reachable {
            Some(
                "Ollama is not reachable. Start it, then use /model to select an installed tag. --local will not use a cloud provider."
                    .to_owned(),
            )
        } else if !opts.local && !reachable && !crate::engine::doctor::google_auth_present() {
            Some(crate::engine::doctor::model_setup_guide())
        } else {
            None
        };
        let init_allow_write = std::env::var("ARIA_ALLOW_WRITE")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let mut ready = json!({
            "protocol": 1,
            "type": "session.ready",
            "session_id": new_native_session_id(),
            "version": env!("ARIA_PRODUCT_VERSION"),
            "model": default_model,
            "provider": "ollama",
            "workspace": ws,
            "permission": if init_allow_write {
                "write mode: on (no prompts)"
            } else {
                "ask"
            },
            "ui_theme": "auto",
            "robot": { "design": "cream-block-v2" },
            "reference_completion": true,
            "commands": native_commands_json()
        });
        if let Some(notice) = startup_notice {
            ready["startup_notice"] = json!(notice);
        }
        app.event(ready)?;
        if let Some(resume_target) = opts.resume {
            if restore_saved_session(&mut app, resume_target.as_deref()).is_err() {
                app.add(
                    "system",
                    "Could not resume the saved session; history was not changed.",
                    false,
                );
            }
        }
        app.status = "Native ready".into();
    }
    let mut native_allow_write = std::env::var("ARIA_ALLOW_WRITE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut deadline = if native_only {
        None
    } else {
        Some(Instant::now() + timeout)
    };
    let mut shutting_down = false;
    let mut external_signal = false;
    let mut dirty = true;
    let mut tick = Instant::now();
    let (native_tx, native_rx) = NativeEvents::channel();
    if native_only {
        spawn_mcp_skill_discovery(workspace.to_path_buf(), native_tx.clone());
    }
    let mut native_active = false;
    let mut native_cancel = aria_core::execution::CancellationToken::default();
    let native_steer: Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
        Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let native_session_grants = crate::engine::approval::SessionGrants::new();
    let native_pending_approvals: PendingApprovals =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut native_picker_models: Vec<(String, String)> = Vec::new();
    let mut last_title = String::new();
    loop {
        if let Some(ref mut sess) = session {
            for _ in 0..128 {
                match sess.events.try_recv() {
                    Ok(Ok(Some(value))) => {
                        dirty = true;
                        let kind = value["type"].as_str().unwrap_or("").to_owned();
                        app.event(value)?;
                        if !shutting_down
                            && matches!(
                                kind.as_str(),
                                "session.ready"
                                    | "turn.completed"
                                    | "approval.requested"
                                    | "input.requested"
                            )
                        {
                            deadline = None;
                        } else if !shutting_down && kind == "dialog.closed" {
                            deadline = Some(Instant::now() + timeout);
                        }
                    }
                    Ok(Ok(None)) => {
                        if !app.closed {
                            return Err("Application runtime disconnected unexpectedly".into());
                        }
                        break;
                    }
                    Ok(Err(error)) => return Err(error),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(_) => return Err("Application reader disconnected".into()),
                }
            }
        }
        for _ in 0..128 {
            match native_rx.try_recv() {
                Ok(event) => {
                    let Some(kind) = apply_native_event(&mut app, event)? else {
                        continue;
                    };
                    dirty = true;
                    if kind == "approval.requested" && !shutting_down {
                        deadline = None;
                    } else if kind == "turn.completed" {
                        native_active = false;
                        if !shutting_down {
                            deadline = None;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        // A message queued while the last turn ran goes out as soon as that
        // turn has completed, in the order it was sent.
        if !shutting_down {
            if let Some(request) = app.next_queued() {
                dirty = true;
                deadline = Some(Instant::now() + timeout);
                if !lmstudio_worker
                    && try_dispatch_native_turn(
                        &mut app,
                        &request,
                        &native_tx,
                        &mut native_cancel,
                        &native_steer,
                        &native_session_grants,
                        &native_pending_approvals,
                        &mut native_picker_models,
                        &mut native_allow_write,
                        timeout,
                    )
                {
                    native_active = true;
                } else if let Some(ref mut sess) = session {
                    sess.send(request)?;
                } else {
                    let native_tx = native_tx.for_turn(request["turn_id"].as_str())?;
                    let text = request["text"].as_str().unwrap_or("").trim();
                    let msg = if text.starts_with('/') {
                        let cmd = text.split_whitespace().next().unwrap_or(text);
                        if app.zh() {
                            format!("未知命令 `{cmd}`，输入 `/help` 查看可用命令。")
                        } else {
                            format!(
                                "Unknown command `{cmd}`. Type `/help` to see available commands."
                            )
                        }
                    } else if app.zh() {
                        "当前未配置可用模型，请先使用 `/model` 选择或配置模型。".to_owned()
                    } else {
                        "No active model configured. Use `/model` to select or configure a model."
                            .to_owned()
                    };
                    let _ =
                        native_tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
                    let _ = native_tx
                        .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                }
            }
        }
        if tick.elapsed() >= Duration::from_millis(250) {
            app.anim_tick = app.anim_tick.wrapping_add(1);
            if app.turn.is_some() || app.robot_design {
                dirty = true;
            }
            tick = Instant::now();
        }
        if dirty {
            let next_title = if app.dialog.is_some() {
                "! Aria Code · Approval".to_owned()
            } else if app.turn.is_some() {
                let frame = mark::BREATH[(app.anim_tick as usize) % mark::BREATH.len()];
                format!("{frame} Aria Code")
            } else {
                format!("{} Aria Code", mark::RESTING)
            };
            if next_title != last_title {
                let _ = execute!(io::stdout(), SetTitle(&next_title));
                last_title = next_title;
            }
            terminal
                .draw(|frame| ui::draw(frame, &app))
                .map_err(|e| e.to_string())?;
            dirty = false;
        }
        if app.closed {
            if app.failed {
                return Err(app
                    .entries
                    .iter()
                    .rev()
                    .find(|e| e.role == "error")
                    .map(|e| e.text.clone())
                    .unwrap_or_else(|| "Application runtime failed".into()));
            }
            break;
        }
        if cancelled.swap(false, Ordering::SeqCst) {
            native_cancel.cancel();
            external_signal = true;
            shutting_down = true;
            if let Some(ref mut sess) = session {
                sess.send(json!({"type":"shutdown","protocol":1}))?;
                deadline = Some(Instant::now() + Duration::from_secs(2));
            } else {
                app.closed = true;
                break;
            }
        }
        if deadline.is_some_and(|end| Instant::now() >= end) {
            native_cancel.cancel();
            if shutting_down {
                return Ok(if external_signal { 130 } else { 0 });
            }
            return Err(
                "Application runtime timed out; worker and child processes were stopped".into(),
            );
        }
        if let Some(ref mut sess) = session {
            if let Some(status) = sess.worker.child.try_wait().map_err(|e| e.to_string())? {
                // During a normal shutdown, the child can exit between a
                // nonblocking read and its final session.closed event.
                if !shutting_down || !status.success() {
                    return Err(format!("Application runtime exited with {status}"));
                }
            }
        }
        if let Some(text) = app.clipboard.take() {
            let mut out = io::stdout();
            let _ = out
                .write_all(osc52(&text).as_bytes())
                .and_then(|_| out.flush());
        }
        if event::poll(Duration::from_millis(25)).map_err(|e| e.to_string())? {
            dirty = true;
            let request = match event::read().map_err(|e| e.to_string())? {
                Event::Key(key) if key.kind != KeyEventKind::Release => key_request(&mut app, key),
                Event::Paste(text) => {
                    if let Some(d) = &mut app.dialog {
                        if d.choices.is_empty() {
                            d.editor.insert(&text);
                        }
                    } else {
                        app.editor.insert(&text);
                    }
                    None
                }
                Event::Mouse(mouse) => {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => app.scroll = app.scroll.saturating_add(3),
                        MouseEventKind::ScrollDown => app.scroll = app.scroll.saturating_sub(3),
                        _ => (),
                    }
                    None
                }
                _ => None,
            };
            if let Some(request) = request {
                let native_tx = native_tx.for_turn(request["turn_id"].as_str())?;
                let kind = request["type"].as_str().unwrap_or("");
                if kind == "shutdown" {
                    shutting_down = true;
                }
                if kind == "dialog.respond"
                    && request["request_id"].as_str() == Some("native-model-picker")
                {
                    let idx = request["choice"].as_i64().unwrap_or(-1);
                    let _ = native_tx.send(json!({
                        "protocol": 1,
                        "type": "dialog.closed",
                        "request_id": "native-model-picker"
                    }));
                    if idx >= 0 {
                        if let Some((prov, mdl)) = native_picker_models.get(idx as usize) {
                            let _ = native_tx.send(json!({
                                "protocol": 1,
                                "type": "session.model.changed",
                                "model": mdl,
                                "provider": prov
                            }));
                            let msg =
                                model_switch_message(mdl, prov, app.native_local_only, app.zh());
                            let _ = native_tx
                                .send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
                        }
                    }
                    let _ = native_tx
                        .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                    native_picker_models.clear();
                    deadline = None;
                } else if kind == "dialog.respond" {
                    let req_id = request["request_id"].as_str().unwrap_or("").to_owned();
                    let responder = native_pending_approvals
                        .lock()
                        .ok()
                        .and_then(|mut map| map.remove(&req_id));
                    if let Some(resp_tx) = responder {
                        let choice = request["choice"].as_i64().unwrap_or(-1);
                        let _ = resp_tx.send(choice);
                        let _ = native_tx.send(json!({
                            "protocol": 1,
                            "type": "dialog.closed",
                            "request_id": req_id
                        }));
                        deadline = Some(Instant::now() + timeout);
                    } else if let Some(ref mut sess) = session {
                        sess.send(request)?;
                    }
                } else if kind == "turn.cancel" && native_active {
                    native_cancel.cancel();
                    deadline = Some(Instant::now() + Duration::from_secs(2));
                } else if kind == "turn.steer" {
                    if native_active {
                        if let Some(msg) = request["text"].as_str() {
                            if let Ok(mut q) = native_steer.lock() {
                                q.push_back(msg.to_owned());
                            }
                        }
                    } else if let Some(ref mut sess) = session {
                        sess.send(request)?;
                    }
                } else if kind == "completion.request" && session.is_none() {
                    let draft = request["text"].as_str().unwrap_or("");
                    let candidates = native_file_completions(&app.workspace, draft);
                    let _ = native_tx.send(json!({
                        "protocol": 1,
                        "type": "completion.result",
                        "session_id": app.session,
                        "text": draft,
                        "candidates": candidates
                    }));
                } else {
                    deadline = Some(
                        Instant::now()
                            + if kind == "turn.cancel" || shutting_down {
                                Duration::from_secs(2)
                            } else {
                                timeout
                            },
                    );
                    if kind == "session.new" && session.is_none() {
                        native_cancel.cancel();
                        native_active = false;
                        native_session_grants.clear();
                        app.entries.clear();
                        app.scroll = 0;
                        app.turn = None;
                        let _ = native_tx.send(json!({
                            "protocol": 1,
                            "type": "session.ready",
                            "session_id": new_native_session_id(),
                            "version": env!("ARIA_PRODUCT_VERSION"),
                            "model": app.model,
                            "provider": app.provider,
                            "workspace": app.workspace,
                            "permission": if native_allow_write {
                                "write mode: on (no prompts)"
                            } else {
                                "ask"
                            },
                            "ui_theme": app.theme,
                            "robot": { "design": "cream-block-v2" },
                            "reference_completion": true,
                            "commands": native_commands_json()
                        }));
                        deadline = None;
                    } else if kind == "turn.submit"
                        && request["text"].as_str().map(str::trim) == Some("/help")
                        && session.is_none()
                    {
                        app.help = true;
                        let turn_tx = native_tx
                            .for_turn(request["turn_id"].as_str())
                            .unwrap_or_else(|_| native_tx.clone());
                        let _ = turn_tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                        deadline = None;
                    } else if !lmstudio_worker
                        && try_dispatch_native_turn(
                            &mut app,
                            &request,
                            &native_tx,
                            &mut native_cancel,
                            &native_steer,
                            &native_session_grants,
                            &native_pending_approvals,
                            &mut native_picker_models,
                            &mut native_allow_write,
                            timeout,
                        )
                    {
                        native_active = true;
                    } else if let Some(ref mut sess) = session {
                        sess.send(request)?;
                    } else if kind == "shutdown" {
                        native_cancel.cancel();
                        app.closed = true;
                        break;
                    } else {
                        if kind == "turn.submit" {
                            if let Ok(turn_tx) = native_tx.for_turn(request["turn_id"].as_str()) {
                                let _ = turn_tx.send(json!({
                                    "protocol": 1,
                                    "type": "turn.completed",
                                    "status": "ok"
                                }));
                            }
                        }
                    }
                }
            }
        }
    }
    let Some(mut sess) = session else {
        return Ok(if external_signal { 130 } else { 0 });
    };
    // A closed event is not sufficient to report success if Python exits 1.
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = sess.worker.child.try_wait().map_err(|e| e.to_string())? {
            return Ok(if external_signal {
                130
            } else if app.failed || !status.success() {
                status.code().filter(|c| *c != 0).unwrap_or(1)
            } else {
                0
            });
        }
        if Instant::now() >= end {
            return Err("Application did not exit after session.closed".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn native_commands_json() -> Value {
    json!([
        {"name": "/help", "description": "Show help"},
        {"name": "/model", "description": "Choose or list models"},
        {"name": "/resume", "description": "Resume a saved session (/resume [id])"},
        {"name": "/steer", "description": "Steer an active turn live (/steer <instruction>)"},
        {"name": "/health", "description": "Check configured services"},
        {"name": "/status", "description": "Show active model, endpoint URL, protocol, and custom providers"},
        {"name": "/sessions", "description": "List saved sessions"},
        {"name": "/review", "description": "Review uncommitted git changes"},
        {"name": "/scan", "description": "Scan workspace structure and languages"},
        {"name": "/diff", "description": "Show uncommitted git diff"},
        {"name": "/log", "description": "Show recent git commit log"},
        {"name": "/verify", "description": "Run workspace test/verification suite"},
        {"name": "/map", "description": "Show workspace symbol map"},
        {"name": "/rewind", "description": "Preview or rewind file edits (/rewind [list|preview|N|turn])"},
        {"name": "/worktree", "description": "Manage isolated git worktrees (list|create|diff|merge|discard|remove)"},
        {"name": "/mcp", "description": "List, connect, or probe ecosystem MCP servers (/mcp [connect [--uvx]|probe])"},
        {"name": "/skills", "description": "List discovered project, builtin, and MCP server:skill skills"},
        {"name": "/skill", "description": "Run a local, builtin, or MCP server:skill workflow (/skill <name> [prompt])"},
        {"name": "/init", "description": "Generate ARIA.md for the current project (/init [--force])"},
        {"name": "/doctor", "description": "Run native runtime, provider, MCP, hook, and sandbox diagnostics"},
        {"name": "/config", "description": "Show native runtime configuration (provider, model, sandbox, MCP)"},
        {"name": "/permissions", "description": "Inspect write permission, OS sandbox, and lifecycle hook policy"},
        {"name": "/context", "description": "Inspect the post-compaction [Session Anchor] (plan, todos, handoff, constraints)"},
        {"name": "/hooks", "description": "Inspect, initialize, or trust workspace lifecycle hooks (/hooks [init|trust])"},
        {"name": "/mode", "description": "Switch execution mode (plan|ask|auto|on|off)"},
        {"name": "/write-mode", "description": "Set write approval mode (plan|ask|on|off)"},
        {"name": "/new", "description": "Start a new session"}
    ])
}

fn spawn_mcp_skill_discovery(workspace: std::path::PathBuf, tx: NativeEvents) {
    if crate::engine::mcp::load_mcp_server_configs(&workspace).is_empty() {
        return;
    }
    thread::spawn(move || {
        let mut reg = crate::engine::mcp::McpRegistry::load_from_workspace(&workspace);
        let entries = reg.discover_mcp_skills();
        if entries.is_empty() {
            return;
        }
        let cmds: Vec<Value> = entries
            .into_iter()
            .map(|e| {
                let desc = if e.description.is_empty() {
                    format!("[MCP:{}] server skill", e.server)
                } else {
                    format!("[MCP] {}", e.description)
                };
                json!({
                    "name": format!("/{}", e.exposed_name),
                    "description": desc,
                })
            })
            .collect();
        let _ = tx.send(json!({
            "protocol": 1,
            "type": "commands.updated",
            "commands": cmds,
        }));
    });
}

fn format_mcp_probe_report(
    results: &[crate::engine::mcp::McpServerHealth],
) -> (String, &'static str) {
    if results.is_empty() {
        return (
            "No configured MCP servers found to probe (run `/mcp connect` first if sibling services are present).".to_owned(),
            "ok",
        );
    }
    let mut lines = Vec::with_capacity(results.len() + 1);
    let mut all_ok = true;
    lines.push("MCP server live probe:".to_owned());
    for h in results {
        if h.connected {
            let preview = if h.tool_names.is_empty() {
                "no tools".to_owned()
            } else if h.tool_names.len() <= 6 {
                h.tool_names.join(", ")
            } else {
                format!(
                    "{}, +{} more",
                    h.tool_names[..6].join(", "),
                    h.tool_names.len() - 6
                )
            };
            lines.push(format!(
                "- `{}`: ok ({} tools, {} read-only, {} ms) — `{}`",
                h.name, h.tool_count, h.read_only_count, h.latency_ms, preview
            ));
        } else {
            all_ok = false;
            lines.push(format!(
                "- `{}`: failed ({} ms) — {}",
                h.name,
                h.latency_ms,
                h.error.as_deref().unwrap_or("unknown error")
            ));
        }
    }
    (lines.join("\n"), if all_ok { "ok" } else { "failed" })
}

fn build_native_doctor_report(workspace: &std::path::Path) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Aria Code Native Doctor (v{})",
        env!("CARGO_PKG_VERSION")
    ));
    lines.push(format!("- Workspace: `{}`", workspace.display()));
    let instructions = crate::engine::skills::load_all_project_instructions(workspace);
    if instructions.is_empty() {
        lines.push("- Project instructions: none (run `/init` to generate `ARIA.md`)".to_owned());
    } else {
        let listed: Vec<String> = instructions
            .iter()
            .map(|(p, _)| format!("`{}`", p.display()))
            .collect();
        let suffix = if instructions.len() > 1 {
            " (ARIA.md takes precedence on conflicts)"
        } else {
            ""
        };
        lines.push(format!(
            "- Project instructions: {}{}",
            listed.join(", "),
            suffix
        ));
    }
    let skills = crate::engine::skills::discover_skills(workspace);
    lines.push(format!("- Skills discovered: {}", skills.len()));
    let hooks = crate::engine::hooks::HookRegistry::load(workspace);
    lines.push(format!(
        "- Lifecycle hooks: {} rule(s) (run `/hooks init` to scaffold `.aria/hooks.json`)",
        hooks.rules().len()
    ));
    let mode = crate::engine::sandbox::SandboxMode::from_env();
    let mode_str = mode.as_str();
    let net_str = crate::engine::sandbox::SandboxNetworkMode::from_env().as_str();
    lines.push(format!(
        "- Sandbox mode: `{mode_str}` (network: `{net_str}`)"
    ));
    let configured_mcp = crate::engine::mcp::load_mcp_server_configs(workspace);
    let sibling_mcp = crate::engine::mcp::discover_ecosystem_mcp_servers(workspace);
    lines.push(format!(
        "- MCP servers: {} configured, {} sibling ecosystem detected (run `/mcp probe` to verify)",
        configured_mcp.len(),
        sibling_mcp.len()
    ));
    let mut providers = Vec::new();
    for (label, env_key) in [
        ("OpenAI", "OPENAI_API_KEY"),
        ("Anthropic", "ANTHROPIC_API_KEY"),
        ("Gemini", "GEMINI_API_KEY"),
        ("Google", "GOOGLE_API_KEY"),
    ] {
        if std::env::var(env_key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
        {
            providers.push(label);
        }
    }
    let provider_line = if providers.is_empty() {
        "none in env (using local Ollama or saved config)".to_owned()
    } else {
        providers.join(", ")
    };
    lines.push(format!("- Cloud LLM env keys: {provider_line}"));
    lines.join("\n")
}

fn native_cloud_provider(app: &App) -> Option<crate::engine::cloud::CloudProvider> {
    if app.native_local_only {
        return None;
    }
    crate::engine::cloud::CloudProvider::from_id(&app.provider)
}

fn sessions_root() -> Result<std::path::PathBuf, String> {
    crate::sessions::root()
}

fn new_native_session_id() -> String {
    use std::sync::atomic::AtomicU64;
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "native-{nanos:x}-{:x}-{:x}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Default)]
struct NativeCliExtras {
    add_dirs: Vec<std::path::PathBuf>,
    read_dirs: Vec<std::path::PathBuf>,
    resume: Option<Option<String>>,
    local: bool,
    provider: Option<String>,
    model: Option<String>,
    url: Option<String>,
}

fn parse_native_cli_extras(args: &[OsString]) -> NativeCliExtras {
    let mut options = NativeCliExtras::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some((flag, value)) = arg.to_str().and_then(|raw| raw.split_once('=')) {
            let slot = match flag {
                "--model" => Some(&mut options.model),
                "--provider" => Some(&mut options.provider),
                "--url" => Some(&mut options.url),
                _ => None,
            };
            if let Some(slot) = slot {
                *slot = Some(value.trim().to_owned());
                continue;
            }
        }
        match arg.to_str() {
            Some("--add-dir") => {
                if let Some(dir) = iter.next() {
                    options.add_dirs.push(std::path::PathBuf::from(dir));
                }
            }
            Some("--read-dir") => {
                if let Some(dir) = iter.next() {
                    options.read_dirs.push(std::path::PathBuf::from(dir));
                }
            }
            Some("--resume-last") => options.resume = Some(None),
            Some("--resume") => {
                if let Some(id) = iter.next().and_then(|s| s.to_str()) {
                    options.resume = Some(Some(id.to_owned()));
                }
            }
            Some("--local") => options.local = true,
            Some(flag @ ("--model" | "--provider" | "--url")) => {
                if let Some(value) = iter.next().and_then(|s| s.to_str()) {
                    let value = value.trim();
                    if !value.is_empty() {
                        let slot = match flag {
                            "--model" => &mut options.model,
                            "--provider" => &mut options.provider,
                            _ => &mut options.url,
                        };
                        *slot = Some(value.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    options
}

fn restore_saved_session(
    app: &mut App,
    requested_id: Option<&str>,
) -> Result<(String, usize), String> {
    restore_saved_session_at(app, requested_id, &sessions_root()?)
}

fn restore_saved_session_at(
    app: &mut App,
    requested_id: Option<&str>,
    root: &Path,
) -> Result<(String, usize), String> {
    let matches_workspace = |data: &Value| {
        data.pointer("/metadata/workspace").and_then(Value::as_str).is_none_or(|saved| {
            let saved = Path::new(saved);
            let current = Path::new(&app.workspace);
            saved == current || matches!((saved.canonicalize(), current.canonicalize()), (Ok(a), Ok(b)) if a == b)
        })
    };
    let id = match requested_id {
        Some(explicit) => explicit.to_owned(),
        None => {
            let listed = crate::sessions::list(root, 1000, None)?;
            listed["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["id"].as_str())
                .find(|id| {
                    crate::sessions::show(root, id, true).is_ok_and(|data| matches_workspace(&data))
                })
                .map(str::to_owned)
                .ok_or_else(|| "No resumable sessions found for this workspace".to_owned())?
        }
    };
    let data = crate::sessions::show(root, &id, true)?;
    if !matches_workspace(&data) {
        return Err(
            "Saved session belongs to another workspace; open that workspace before resuming"
                .into(),
        );
    }
    let messages = data["messages"]
        .as_array()
        .ok_or("Saved session has no messages")?;
    app.entries.clear();
    app.scroll = 0;
    let mut restored = 0usize;
    for item in messages {
        let role = item["role"].as_str().unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = match &item["content"] {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if !text.trim().is_empty() {
            app.add(role, &text, false);
            restored += 1;
        }
    }
    app.session = id.clone();
    Ok((id, restored))
}

fn native_file_completions(workspace: &str, draft: &str) -> Vec<String> {
    let Some(at) = draft.rfind('@') else {
        return Vec::new();
    };
    let before_ok = at == 0 || draft[..at].ends_with(char::is_whitespace);
    let rest = &draft[at + 1..];
    if !before_ok || rest.contains('\n') {
        return Vec::new();
    }
    let query = rest
        .trim_start_matches("file:")
        .trim_matches('"')
        .to_lowercase();
    let prefix = &draft[..at];
    let Ok(files) = crate::engine::tools::list_files(Path::new(workspace), ".", 400) else {
        return Vec::new();
    };
    let mut matches: Vec<(bool, String)> = files
        .into_iter()
        .filter_map(|rel| {
            let rel = rel.replace('\\', "/");
            let lower = rel.to_lowercase();
            let base = lower.rsplit('/').next().unwrap_or(&lower);
            if query.is_empty() || lower.contains(&query) {
                let starts = lower.starts_with(&query) || base.starts_with(&query);
                Some((!starts, rel))
            } else {
                None
            }
        })
        .collect();
    matches.sort();
    matches
        .into_iter()
        .take(20)
        .map(|(_, rel)| {
            if rel.contains(char::is_whitespace) {
                format!("{prefix}@\"{rel}\" ")
            } else {
                format!("{prefix}@{rel} ")
            }
        })
        .collect()
}

fn persist_native_turn(
    tx: &NativeEvents,
    session_id: &str,
    workspace: &str,
    model: &str,
    prompt: &str,
    answer: &str,
) {
    if prompt.trim().is_empty() || answer.trim().is_empty() {
        return;
    }
    let result = sessions_root().and_then(|root| {
        crate::sessions::save_native_turn(&root, session_id, workspace, model, prompt, answer)
    });
    report_session_save(tx, result);
}

fn report_session_save(tx: &NativeEvents, result: Result<(), String>) {
    if result.is_err() {
        let _ = tx.send(json!({"protocol":1,"type":"state.warning",
            "text":"Session save could not be confirmed. Your response is still visible; keep a copy before closing and check local storage."}));
    }
}

fn collect_agent_history(app: &App, current_prompt: &str) -> Vec<(String, String)> {
    let mut history: Vec<(String, String)> = app
        .entries
        .iter()
        .filter(|e| (e.role == "user" || e.role == "assistant") && !e.text.trim().is_empty())
        .map(|e| (e.role.clone(), e.text.clone()))
        .collect();
    if let Some((role, text)) = history.last() {
        if role == "user" && text.trim() == current_prompt.trim() {
            history.pop();
        }
    }
    if history.len() > 10 {
        history.drain(..history.len() - 10);
    }
    history
}

const MODEL_CHECK_TTL: Duration = Duration::from_secs(300);
type ModelChecks = Arc<
    std::sync::Mutex<
        std::collections::HashMap<(String, String), (Instant, crate::engine::ollama::ModelCheck)>,
    >,
>;

fn machine(
    session: &mut Session,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<i32, String> {
    let (tx, requests) = mpsc::sync_channel(32);
    thread::spawn(move || {
        let mut reader = BufReader::new(io::stdin());
        loop {
            let result = crate::render::read_event(&mut reader).and_then(|v| {
                v.map(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string()))
                    .transpose()
            });
            let done = !matches!(result, Ok(Some(_)));
            if tx.send(result).is_err() || done {
                break;
            }
        }
    });
    let (out_tx, out_rx) = mpsc::sync_channel::<Value>(32);
    let (written_tx, written_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut out = io::stdout().lock();
        let result = (|| {
            while let Ok(value) = out_rx.recv() {
                serde_json::to_writer(&mut out, &value).map_err(|e| e.to_string())?;
                out.write_all(b"\n")
                    .and_then(|_| out.flush())
                    .map_err(|e| e.to_string())?;
            }
            Ok::<_, String>(())
        })();
        let _ = written_tx.send(result);
    });
    let mut deadline = Some(Instant::now() + timeout);
    let mut eof = false;
    let mut closed = false;
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err("Cancelled".into());
        }
        if deadline.is_some_and(|t| Instant::now() >= t) {
            return Err("Application runtime timed out".into());
        }
        match session.events.recv_timeout(Duration::from_millis(10)) {
            Ok(Ok(Some(value))) => {
                let envelope = aria_protocol::EnvelopeRef::parse(&value)
                    .map_err(|_| "Invalid application event")?;
                match envelope.kind() {
                    "session.ready" | "turn.completed" if !eof => deadline = None,
                    "approval.requested" | "input.requested" if !eof => deadline = None,
                    "dialog.closed" => deadline = Some(Instant::now() + timeout),
                    "session.closed" => {
                        closed = true;
                        deadline = Some(Instant::now() + Duration::from_secs(2));
                    }
                    _ => (),
                }
                out_tx
                    .try_send(value)
                    .map_err(|_| "Application output queue is full or closed")?;
            }
            Ok(Ok(None)) => {
                if !closed {
                    return Err("Application runtime disconnected unexpectedly".into());
                }
                break;
            }
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return Err("Application event reader disconnected".into()),
        }
        if !eof {
            match requests.try_recv() {
                Ok(Ok(Some(request))) => {
                    match request["type"].as_str() {
                        Some(
                            "turn.submit" | "dialog.respond" | "session.resume" | "session.new",
                        ) => deadline = Some(Instant::now() + timeout),
                        Some("shutdown" | "turn.cancel") => {
                            if request["type"] == "shutdown" {
                                eof = true;
                            }
                            deadline = Some(Instant::now() + Duration::from_secs(2))
                        }
                        _ => (),
                    }
                    session.send(request)?;
                }
                Ok(Ok(None)) => {
                    eof = true;
                    session.send(aria_protocol::Request::Shutdown.into_value())?;
                    deadline = Some(Instant::now() + Duration::from_secs(2));
                }
                Ok(Err(error)) => return Err(error),
                Err(mpsc::TryRecvError::Empty) => (),
                Err(_) => eof = true,
            }
        }
    }
    drop(out_tx);
    written_rx
        .recv_timeout(timeout)
        .map_err(|_| "Application output could not be flushed")??;
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = session.worker.child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status.code().unwrap_or(1));
        }
        if Instant::now() >= end {
            return Err("Application did not exit after session.closed".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_native_producer_cannot_mutate_the_next_turn() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        let (tx, rx) = NativeEvents::channel();
        app.editor.insert("first");
        let first = app.submit().unwrap();
        let old = tx.for_turn(first["turn_id"].as_str()).unwrap();
        old.send(json!({"protocol":1,"type":"turn.completed","status":"cancelled"}))
            .unwrap();
        assert_eq!(
            apply_native_event(&mut app, rx.recv().unwrap())
                .unwrap()
                .as_deref(),
            Some("turn.completed")
        );
        app.editor.insert("second");
        let second = app.submit().unwrap();
        let current = tx.for_turn(second["turn_id"].as_str()).unwrap();
        current
            .send(json!({"protocol":1,"type":"answer.delta","text":"CURRENT"}))
            .unwrap();
        apply_native_event(&mut app, rx.recv().unwrap()).unwrap();
        let before_status = app.status.clone();
        let before_session = app.session.clone();
        let (release, wait) = mpsc::channel();
        let producer = thread::spawn(move || {
            wait.recv().unwrap();
            for value in [
                json!({"protocol":1,"type":"answer.replace","text":"OLD"}),
                json!({"protocol":1,"type":"tool.completed","tool":"write_file","success":true}),
                json!({"protocol":1,"type":"input.requested","request_id":"old","prompt":"OLD"}),
                json!({"protocol":1,"type":"session.ready","session_id":"old-session","model":"old-model"}),
                json!({"protocol":1,"type":"state.warning","text":"OLD"}),
                json!({"protocol":1,"type":"turn.completed","status":"ok"}),
            ] {
                old.send(value).unwrap();
            }
        });
        release.send(()).unwrap();
        producer.join().unwrap();
        for _ in 0..6 {
            assert!(apply_native_event(&mut app, rx.recv().unwrap())
                .unwrap()
                .is_none());
        }
        assert_eq!(app.turn.as_deref(), second["turn_id"].as_str());
        assert_eq!(app.status, before_status);
        assert_eq!(app.session, before_session);
        assert!(app.dialog.is_none());
        assert_eq!(app.entries.back().unwrap().text, "CURRENT");
        current
            .send(json!({"protocol":1,"type":"turn.completed","status":"ok"}))
            .unwrap();
        apply_native_event(&mut app, rx.recv().unwrap()).unwrap();
        assert!(app.turn.is_none());
        // A duplicate completion from the same source is now retired as well.
        current
            .send(json!({"protocol":1,"type":"turn.completed","status":"ok"}))
            .unwrap();
        assert!(apply_native_event(&mut app, rx.recv().unwrap())
            .unwrap()
            .is_none());
    }

    #[test]
    fn native_sources_reject_unowned_and_conflicting_turn_events() {
        let (tx, rx) = NativeEvents::channel();
        assert!(tx
            .send(json!({"protocol":1,"type":"answer.delta","text":"unowned"}))
            .is_err());
        let owned = tx.for_turn(Some("turn-1")).unwrap();
        assert!(owned
            .send(json!({"protocol":1,"type":"turn.completed","turn_id":"turn-2"}))
            .is_err());
        assert!(rx.try_recv().is_err());
        // Background discovery remains usable while idle and across turns.
        tx.send(json!({"protocol":1,"type":"commands.updated","commands":[]}))
            .unwrap();
        let mut app = App::default();
        assert_eq!(
            apply_native_event(&mut app, rx.recv().unwrap())
                .unwrap()
                .as_deref(),
            Some("commands.updated")
        );
    }

    #[test]
    fn approval_shortcuts_are_explicit_and_scoped() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.editor.insert("write a file");
        app.submit();
        app.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1","request_id":"a",
            "choices":[["Yes","once"],["No","decline"]],"shortcuts":{"y":0,"n":1}}),
        )
        .unwrap();
        let request = key_request(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        )
        .unwrap();
        assert_eq!(request["choice"], 1);
        assert_eq!(request["turn_id"], "turn-1");
        assert_eq!(request["request_id"], "a");
        assert!(app.dialog.is_none());
    }
    #[test]
    fn preview_navigation_never_answers_an_approval() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.editor.insert("edit a file");
        app.submit();
        app.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1",
            "request_id":"a","context":"long preview","choices":[["Allow",""],["Decline",""]]}),
        )
        .unwrap();
        app.dialog.as_ref().unwrap().context_max_scroll.set(12);
        for _ in 0..5 {
            assert!(key_request(
                &mut app,
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)
            )
            .is_none());
        }
        assert_eq!(app.dialog.as_ref().unwrap().context_scroll, 12);
        assert_eq!(app.dialog.as_ref().unwrap().selected, 0);
        assert!(
            key_request(&mut app, KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)).is_none()
        );
        assert_eq!(app.dialog.as_ref().unwrap().context_scroll, 7);
        assert_eq!(app.turn.as_deref(), Some("turn-1"));
        let request =
            key_request(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).unwrap();
        assert_eq!(request["choice"], -1);
    }
    #[test]
    fn draft_and_cancel_are_independent() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.editor.insert("task");
        app.submit();
        app.editor.insert("next draft");
        assert!(key_request(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)).is_none());
        let cancel =
            key_request(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)).unwrap();
        assert_eq!(cancel["type"], "turn.cancel");
        assert_eq!(app.editor.text(), "next draft");
    }

    #[test]
    fn osc52_encodes_the_text_for_the_clipboard() {
        assert_eq!(super::osc52("hi"), "\x1b]52;c;aGk=\x07");
        assert_eq!(super::osc52("答案"), "\x1b]52;c;562U5qGI\x07");
        assert_eq!(super::osc52(""), "\x1b]52;c;\x07");
    }

    #[test]
    fn copy_takes_the_last_answer_without_a_turn() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.add("assistant", "first", false);
        app.add("assistant", "second", false);
        app.editor.insert("/copy");
        assert!(app.submit().is_none());
        assert_eq!(app.clipboard.as_deref(), Some("second"));
        assert!(app.turn.is_none());
        let mut empty = App {
            ready: true,
            ..App::default()
        };
        empty.editor.insert("/copy");
        assert!(empty.submit().is_none());
        assert!(empty.clipboard.is_none());
    }

    // ── The command list that opens on `/` ──────────────────────────────
    fn with_commands() -> App {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        let info = [
            ("/help", "Show help"),
            ("/model", "Choose a model"),
            ("/models", "List models"),
            ("/review", "Review changes"),
            ("/memory", "Manage memory"),
        ];
        app.commands = info.iter().map(|(n, _)| n.to_string()).collect();
        app.command_order = app.commands.clone();
        app.command_info = info
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_string()))
            .collect();
        app
    }
    fn press(app: &mut App, code: KeyCode) -> Option<Value> {
        key_request(app, KeyEvent::new(code, KeyModifiers::NONE))
    }
    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }
    fn names(app: &App) -> Vec<String> {
        app.slash_items().into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn typing_a_slash_opens_the_list_and_narrows_as_you_type() {
        let mut app = with_commands();
        typed(&mut app, "/");
        assert_eq!(names(&app).len(), 5, "a bare slash lists the commands");
        typed(&mut app, "mo");
        // Starts-with first, then contains ("memory" has m..o inside), in the runtime's order.
        assert_eq!(names(&app), ["/model", "/models", "/memory"]);
        assert_eq!(
            app.slash_items()[0].1,
            "Choose a model",
            "each row carries its description"
        );
        typed(&mut app, "x");
        assert!(
            names(&app).is_empty(),
            "nothing matches, so the list closes"
        );
    }

    #[test]
    fn letters_in_order_find_a_command_the_way_mdl_finds_model() {
        let mut app = with_commands();
        typed(&mut app, "/mdl");
        assert_eq!(names(&app), ["/model", "/models"]);
    }

    #[test]
    fn arrows_move_the_highlight_and_wrap() {
        let mut app = with_commands();
        typed(&mut app, "/m");
        assert_eq!(app.popup_index, 0);
        press(&mut app, KeyCode::Down);
        assert_eq!(app.popup_index, 1);
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Up);
        assert_eq!(
            app.popup_index,
            names(&app).len() - 1,
            "Up from the first row wraps to the last"
        );
        press(&mut app, KeyCode::Down);
        assert_eq!(app.popup_index, 0);
        assert!(
            app.editor.text() == "/m",
            "arrows must not touch the text or the history"
        );
    }

    #[test]
    fn shift_tab_cycles_permission_mode_without_clearing_draft() {
        let mut app = with_commands();
        app.ready = true;
        app.permission = "workspace-write".into();
        typed(&mut app, "draft text");
        let req = press(&mut app, KeyCode::BackTab).expect("should emit write-mode request");
        assert_eq!(req["type"], "turn.submit");
        assert_eq!(req["text"], "/write-mode off");
        assert_eq!(app.permission, "read-only");
        assert_eq!(app.editor.text(), "draft text");
        assert_eq!(app.turn.as_deref(), req["turn_id"].as_str());

        // Simulate turn.completed clearing the active turn before toggling again.
        app.turn = None;
        let req2 = press(&mut app, KeyCode::BackTab).expect("should toggle back on");
        assert_eq!(req2["text"], "/write-mode on");
        assert_eq!(app.permission, "workspace-write");
    }

    #[test]
    fn tab_fills_in_the_highlighted_command_ready_for_arguments() {
        let mut app = with_commands();
        typed(&mut app, "/mo");
        press(&mut app, KeyCode::Down);
        assert!(press(&mut app, KeyCode::Tab).is_none());
        assert_eq!(app.editor.text(), "/models ");
        assert!(
            names(&app).is_empty(),
            "the list closes once the command word is complete"
        );
    }

    #[test]
    fn enter_fills_in_a_partial_command_and_only_a_second_enter_runs_it() {
        let mut app = with_commands();
        typed(&mut app, "/rev");
        assert!(
            press(&mut app, KeyCode::Enter).is_none(),
            "the first Enter must not send anything"
        );
        assert_eq!(app.editor.text(), "/review ");
        let request = press(&mut app, KeyCode::Enter).expect("the second Enter sends");
        assert_eq!(request["type"], "turn.submit");
    }

    #[test]
    fn enter_on_a_complete_command_runs_it_at_once() {
        let mut app = with_commands();
        typed(&mut app, "/model");
        assert_eq!(names(&app), ["/model", "/models"]);
        let request = press(&mut app, KeyCode::Enter).expect("a typed-out command runs on Enter");
        assert_eq!(request["type"], "turn.submit");
        assert!(request["text"].as_str().unwrap().starts_with("/model"));
    }

    #[test]
    fn escape_closes_the_list_for_this_text_and_typing_reopens_it() {
        let mut app = with_commands();
        typed(&mut app, "/m");
        assert!(press(&mut app, KeyCode::Esc).is_none());
        assert!(names(&app).is_empty());
        assert_eq!(app.editor.text(), "/m", "Esc must not clear what was typed");
        typed(&mut app, "o");
        assert!(!names(&app).is_empty(), "more typing brings the list back");
    }

    #[test]
    fn the_list_stays_out_of_the_way_when_it_does_not_apply() {
        let mut app = with_commands();
        typed(&mut app, "hello /mo");
        assert!(
            names(&app).is_empty(),
            "a slash mid-sentence is not a command"
        );
        let mut app = with_commands();
        typed(&mut app, "/model gpt");
        assert!(
            names(&app).is_empty(),
            "after the command word it is arguments"
        );
        let mut app = with_commands();
        app.turn = Some("turn-1".into());
        typed(&mut app, "/mo");
        assert!(names(&app).is_empty(), "no list while a turn is running");
        let mut app = with_commands();
        app.ready = false;
        app.editor.insert("/mo");
        assert!(names(&app).is_empty());
    }

    // ── The file list that opens on `@` ──────────────────────────────────
    fn answer(app: &mut App, candidates: &[&str]) {
        let text = app.editor.text().to_owned();
        app.event(
            json!({"protocol":1,"type":"completion.result","session_id":app.session,
            "text":text,"candidates":candidates}),
        )
        .unwrap();
    }

    #[test]
    fn typing_at_asks_for_files_once_per_change_and_lists_the_answer() {
        let mut app = with_commands();
        app.reference_completion = true;
        typed(&mut app, "read @");
        // The last keystroke asked; nothing is listed until the answer arrives.
        assert_eq!(app.file_asked, "read @");
        assert!(app.file_items().is_empty());
        answer(&mut app, &["read @src/", "read @README.md"]);
        let rows: Vec<String> = app.file_items().into_iter().map(|(l, _)| l).collect();
        assert_eq!(rows, vec!["@src/", "@README.md"]);
        // An answer for older text is ignored.
        press(&mut app, KeyCode::Char('x'));
        assert!(app.file_items().is_empty());
    }

    #[test]
    fn no_lookup_without_runtime_support_or_outside_a_token() {
        let mut app = with_commands();
        let sent = typed_last(&mut app, "read @a");
        assert!(
            sent.is_none(),
            "runtime did not advertise reference_completion"
        );
        let mut app = with_commands();
        app.reference_completion = true;
        let sent = typed_last(&mut app, "mail me@a");
        assert!(sent.is_none(), "an @ inside a word is not a file reference");
    }

    fn typed_last(app: &mut App, text: &str) -> Option<Value> {
        let mut last = None;
        for c in text.chars() {
            last = press(app, KeyCode::Char(c));
        }
        last
    }

    #[test]
    fn tab_and_enter_fill_in_a_file_and_a_folder_keeps_listing() {
        let mut app = with_commands();
        app.reference_completion = true;
        typed(&mut app, "see @s");
        answer(&mut app, &["see @src/", "see @setup.py"]);
        assert!(press(&mut app, KeyCode::Down).is_none());
        // Enter fills the file in; it must not submit the prompt.
        assert!(press(&mut app, KeyCode::Enter).is_none());
        assert_eq!(app.editor.text(), "see @setup.py ");
        assert!(app.turn.is_none());
        // A folder is filled without a space, and the next level is asked for.
        let mut app = with_commands();
        app.reference_completion = true;
        typed(&mut app, "see @s");
        answer(&mut app, &["see @src/"]);
        let request = press(&mut app, KeyCode::Tab).expect("asks for the folder's contents");
        assert_eq!(request["type"], "completion.request");
        assert_eq!(request["text"], "see @src/");
    }

    #[test]
    fn esc_closes_the_file_list_until_the_text_changes() {
        let mut app = with_commands();
        app.reference_completion = true;
        typed(&mut app, "see @s");
        answer(&mut app, &["see @src/"]);
        press(&mut app, KeyCode::Esc);
        assert!(app.file_items().is_empty());
    }

    #[test]
    fn native_model_check_targets_ollama_without_changing_the_current_model() {
        let tag = "my-team/custom:q4";
        let mut app = App {
            provider: "ollama".into(),
            model: "other:latest".into(),
            ..App::default()
        };
        let command = |text: &str| json!({"type":"turn.submit", "text":text});
        assert_eq!(
            classify_native_route(&app, &command(&format!("/model check {tag}"))),
            Some(NativeRoute::ModelCheck(Some(tag.into()), true, false))
        );
        assert_eq!(
            classify_native_route(&app, &command("/health --model --tools --json")),
            Some(NativeRoute::ModelCheck(None, true, true))
        );
        assert_eq!(app.model, "other:latest");
        app.provider = "openai".into();
        assert!(!matches!(
            classify_native_route(&app, &command("/health --model --tools")),
            Some(NativeRoute::ModelCheck(..))
        ));
    }

    #[test]
    fn native_model_picker_separates_discovery_chat_and_tool_evidence() {
        use crate::engine::ollama::ModelCheck;
        assert_eq!(
            model_check_note(None, false),
            "chat unchecked · tools unchecked"
        );
        assert_eq!(
            model_check_note(
                Some(ModelCheck {
                    text: true,
                    tools: None
                }),
                false
            ),
            "chat passed · tools unchecked"
        );
        assert_eq!(
            model_check_note(
                Some(ModelCheck {
                    text: true,
                    tools: Some(false)
                }),
                false
            ),
            "chat passed · tools not passed"
        );
        assert_eq!(
            model_check_note(
                Some(ModelCheck {
                    text: true,
                    tools: Some(true)
                }),
                true
            ),
            "对话通过 · 工具通过"
        );
    }

    // ── The searchable model picker ──────────────────────────────────────
    fn picker_app() -> App {
        let mut app = with_commands();
        app.turn = Some("t".into());
        app.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"t","request_id":"pick",
            "title":"Select Model","picker":true,
            "choices":[["Gemini Flash","google/gemini-3.5-flash"],["Qwen 2.5","qwen2.5:7b"],
                       ["Qwen 2.5","qwen2.5:14b"],["Llama 3.1","llama3.1:8b"]],
            "groups":["Aria","Aria","Aria","Community"],"selected":1}),
        )
        .unwrap();
        app
    }

    #[test]
    fn typing_in_the_picker_searches_instead_of_choosing_by_number() {
        let mut app = picker_app();
        let d = app.dialog.as_ref().unwrap();
        assert!(d.picker && d.groups.len() == 4);
        assert_eq!(d.selected, 1, "opens on the current model");
        typed(&mut app, "14");
        let d = app.dialog.as_ref().unwrap();
        assert_eq!(d.visible(), vec![2], "the id in the detail is searchable");
        assert_eq!(d.selected, 2);
        assert!(app.dialog.is_some(), "digits did not answer the dialog");
    }

    #[test]
    fn picker_arrows_skip_hidden_rows_and_enter_answers_with_the_original_index() {
        let mut app = picker_app();
        typed(&mut app, "qwen");
        press(&mut app, KeyCode::Down);
        assert_eq!(app.dialog.as_ref().unwrap().selected, 2);
        press(&mut app, KeyCode::Down);
        assert_eq!(
            app.dialog.as_ref().unwrap().selected,
            2,
            "stops at the last match"
        );
        let request = press(&mut app, KeyCode::Enter).expect("answers");
        assert_eq!(request["type"], "dialog.respond");
        assert_eq!(request["choice"], 2);
    }

    #[test]
    fn picker_esc_clears_the_search_first_then_closes_and_enter_needs_a_match() {
        let mut app = picker_app();
        typed(&mut app, "zzz");
        assert!(
            press(&mut app, KeyCode::Enter).is_none(),
            "nothing matches, nothing to choose"
        );
        assert!(app.dialog.is_some());
        assert!(press(&mut app, KeyCode::Esc).is_none());
        let d = app.dialog.as_ref().unwrap();
        assert!(d.filter.is_empty() && d.visible().len() == 4);
        let request = press(&mut app, KeyCode::Esc).expect("closes");
        assert_eq!(request["choice"], -1);
    }

    #[test]
    fn picker_backspace_widens_the_search_again() {
        let mut app = picker_app();
        typed(&mut app, "llama");
        assert_eq!(app.dialog.as_ref().unwrap().visible(), vec![3]);
        for _ in 0..5 {
            press(&mut app, KeyCode::Backspace);
        }
        assert_eq!(app.dialog.as_ref().unwrap().visible().len(), 4);
    }

    #[test]
    fn native_route_intercepts_ollama_health_and_capability_turns() {
        let mut app = App {
            provider: "ollama".into(),
            model: "qwen2.5:7b".into(),
            ..App::default()
        };
        let health = json!({"type": "turn.submit", "text": "/health"});
        assert_eq!(
            classify_native_route(&app, &health),
            Some(NativeRoute::Health)
        );

        let cap = json!({"type": "turn.submit", "text": "你的health service有哪些服务以及能帮助我做什么"});
        assert_eq!(
            classify_native_route(&app, &cap),
            Some(NativeRoute::OllamaChat)
        );

        let code = json!({"type": "turn.submit", "text": "fix src/main.rs"});
        assert_eq!(classify_native_route(&app, &code), None);

        app.provider = "google".into();
        assert_eq!(classify_native_route(&app, &cap), None);
    }

    #[test]
    fn dispatch_retires_the_previous_token_without_resetting_worker_clones() {
        let mut app = App {
            turn: Some("turn-1".into()),
            ..App::default()
        };
        let (tx, rx) = NativeEvents::channel();
        let mut token = aria_core::execution::CancellationToken::default();
        let previous_worker = token.clone();
        let steer = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let grants = crate::engine::approval::SessionGrants::new();
        let pending = PendingApprovals::default();
        let mut picker = Vec::new();
        let mut allow_write = false;
        assert!(try_dispatch_native_turn(
            &mut app,
            &json!({"type":"turn.submit","turn_id":"turn-1","text":"/write-mode on"}),
            &tx,
            &mut token,
            &steer,
            &grants,
            &pending,
            &mut picker,
            &mut allow_write,
            Duration::from_secs(1)
        ));
        assert!(previous_worker.is_cancelled());
        let emitted: Vec<_> = rx.try_iter().collect();
        assert_eq!(emitted.len(), 2);
        for event in emitted {
            assert_eq!(event.value["turn_id"], "turn-1");
            assert!(event.owner.unwrap().matches(Some("turn-1")));
        }
        let mut other = false;
        assert!(!try_dispatch_native_turn(
            &mut app,
            &json!({"type":"turn.submit","turn_id":"retired","text":"/write-mode on"}),
            &tx,
            &mut token,
            &steer,
            &grants,
            &pending,
            &mut picker,
            &mut other,
            Duration::from_secs(1)
        ));
        assert!(!other);
        assert!(!token.is_cancelled());
        assert!(allow_write);
        token.cancel();
        // Requests that are not dispatched must not clear active cancellation.
        assert!(!try_dispatch_native_turn(
            &mut app,
            &json!({"type":"turn.cancel"}),
            &tx,
            &mut token,
            &steer,
            &grants,
            &pending,
            &mut picker,
            &mut allow_write,
            Duration::from_secs(1)
        ));
        assert!(token.is_cancelled());
        assert!(previous_worker.is_cancelled());
    }

    #[test]
    fn native_route_supports_sessions_review_and_cloud_coding() {
        let mut app = App {
            provider: "openai".into(),
            model: "gpt-4o".into(),
            status: "Native ready".into(),
            ..App::default()
        };
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/sessions"})),
            Some(NativeRoute::Sessions(None))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/scan"})),
            Some(NativeRoute::Scan)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/map"})),
            Some(NativeRoute::Map)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/rewind"})),
            Some(NativeRoute::Rewind(routes::RewindTarget::Steps(1)))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/rewind 3"})),
            Some(NativeRoute::Rewind(routes::RewindTarget::Steps(3)))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/rewind turn"})
            ),
            Some(NativeRoute::Rewind(routes::RewindTarget::Turn))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/rewind preview"})
            ),
            Some(NativeRoute::Rewind(routes::RewindTarget::Preview))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/rewind list"})
            ),
            Some(NativeRoute::Rewind(routes::RewindTarget::Preview))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/worktree create wt1"})
            ),
            Some(NativeRoute::Worktree("create".into(), Some("wt1".into())))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/mcp connect"})
            ),
            Some(NativeRoute::Mcp("connect".into()))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/mcp probe"})),
            Some(NativeRoute::Mcp("probe".into()))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/skills"})),
            Some(NativeRoute::Skills)
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/init --force"})
            ),
            Some(NativeRoute::Init(true))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/doctor"})),
            Some(NativeRoute::Doctor(String::new()))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/help"})),
            Some(NativeRoute::Help)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/clear"})),
            Some(NativeRoute::Clear)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/new"})),
            Some(NativeRoute::Clear)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/config"})),
            Some(NativeRoute::Config)
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/permissions"})
            ),
            Some(NativeRoute::Permissions(String::new()))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/permissions init"})
            ),
            Some(NativeRoute::Permissions("init".into()))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/mcp connect --uvx"})
            ),
            Some(NativeRoute::Mcp("connect --uvx".into()))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/hooks init"})),
            Some(NativeRoute::Hooks("init".into()))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/diff src/main.rs"})
            ),
            Some(NativeRoute::Diff(Some("src/main.rs".into())))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/log 5"})),
            Some(NativeRoute::Log(5))
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/verify"})),
            Some(NativeRoute::Verify(None))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/write-mode on"})
            ),
            Some(NativeRoute::WriteMode(Some(true)))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/sessions auth"})
            ),
            Some(NativeRoute::Sessions(Some("auth".into())))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/review src/main.rs"})
            ),
            Some(NativeRoute::Review(Some("src/main.rs".into())))
        );

        unsafe { std::env::set_var("OPENAI_API_KEY", "test-key") };
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "fix src/main.rs"})
            ),
            Some(NativeRoute::CloudChat(
                crate::engine::cloud::CloudProvider::OpenAI
            ))
        );
        app.provider = "ollama".into();
        app.session = "native".into();
        app.ready = true;
        app.editor
            .insert("/Users/mac/Desktop/financial-service 分析这个文件");
        let submitted = app.submit().unwrap();
        assert_eq!(
            classify_native_route(&app, &submitted),
            Some(NativeRoute::OllamaAgent)
        );
        assert_eq!(
            classify_native_route(&app, &json!({"type": "turn.submit", "text": "/resume"})),
            Some(NativeRoute::Resume(None))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/resume sess-1"})
            ),
            Some(NativeRoute::Resume(Some("sess-1".into())))
        );
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/arthera-finance:ic-memo-due-diligence Analyze AAPL"})
            ),
            Some(NativeRoute::InvokeSkill {
                skill: "arthera-finance:ic-memo-due-diligence".into(),
                args: "Analyze AAPL".into(),
            })
        );
    }

    #[test]
    fn mcp_http_skills_and_mid_turn_steer_work() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.event(json!({
            "protocol": 1,
            "type": "session.ready",
            "session_id": "native",
            "model": "qwen2.5:7b",
            "provider": "ollama",
            "workspace": "/tmp",
            "commands": native_commands_json()
        }))
        .unwrap();
        assert!(app.commands.iter().any(|c| c == "/steer"));
        assert!(app.command_info.contains_key("/steer"));

        app.event(json!({
            "protocol": 1,
            "type": "commands.updated",
            "commands": [
                {"name": "/aria-healthcare:biomedical-evidence-research", "description": "[MCP] Biomedical SOP"}
            ]
        }))
        .unwrap();
        assert!(app
            .commands
            .iter()
            .any(|c| c == "/aria-healthcare:biomedical-evidence-research"));

        // Start a turn, then send `/steer ...` mid-turn: emits `turn.steer` immediately rather than queuing.
        app.editor.insert("initial task");
        assert!(app.submit().is_some());
        app.editor.insert("/steer focus on unit tests first");
        let steer_req = app.submit().expect("steer emits live turn.steer");
        assert_eq!(steer_req["type"], "turn.steer");
        assert_eq!(steer_req["text"], "focus on unit tests first");
        assert!(app.queued.is_empty());
    }

    #[test]
    fn native_ids_and_resume_keep_sessions_isolated() {
        let first = new_native_session_id();
        let second = new_native_session_id();
        assert_ne!(first, second);
        crate::sessions::validate_id(&first).unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::sessions::save_native_turn(
            dir.path(),
            &first,
            "/workspace-a",
            "model",
            "hello",
            "answer",
        )
        .unwrap();
        crate::sessions::save_native_turn(
            dir.path(),
            &second,
            "/workspace-b",
            "model",
            "other",
            "other answer",
        )
        .unwrap();
        let mut app = App {
            workspace: "/workspace-a".into(),
            session: "unsaved".into(),
            ..App::default()
        };
        app.add("user", "keep on failed resume", false);
        assert!(restore_saved_session_at(&mut app, Some(&second), dir.path()).is_err());
        assert_eq!(app.session, "unsaved");
        assert_eq!(app.entries.len(), 1);
        assert_eq!(
            restore_saved_session_at(&mut app, None, dir.path())
                .unwrap()
                .0,
            first
        );
        assert_eq!(app.session, first);
        assert_eq!(app.entries.len(), 2);
        crate::sessions::save_native_turn(
            dir.path(),
            &app.session,
            &app.workspace,
            "model",
            "next",
            "reply",
        )
        .unwrap();
        assert_eq!(
            crate::sessions::show(dir.path(), &first, true).unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            crate::sessions::show(dir.path(), &second, true).unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn save_warning_is_visible_without_entering_model_history() {
        let (tx, rx) = NativeEvents::channel();
        report_session_save(&tx, Err("private filesystem error".into()));
        let event = rx.try_recv().unwrap().value;
        assert_eq!(event["type"], "state.warning");
        assert!(!event.to_string().contains("private filesystem error"));
        let mut app = App::default();
        app.add("assistant", "answer", false);
        app.event(event).unwrap();
        assert_eq!(app.entries.back().unwrap().role, "system");
        assert!(app
            .entries
            .back()
            .unwrap()
            .text
            .contains("could not be confirmed"));
        assert_eq!(
            collect_agent_history(&app, "next"),
            vec![("assistant".into(), "answer".into())]
        );
        report_session_save(&tx, Ok(()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn native_file_completions_and_cli_extras_work() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "# hi").unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();

        let ws = dir.path().to_string_lossy();
        let cands = native_file_completions(&ws, "check @ma");
        assert!(cands.iter().any(|c| c == "check @src/main.rs "));

        let args = vec![
            OsString::from("--add-dir"),
            OsString::from("/tmp/rw"),
            OsString::from("--read-dir"),
            OsString::from("/tmp/ro"),
            OsString::from("--resume-last"),
        ];
        let options = parse_native_cli_extras(&args);
        assert_eq!(options.add_dirs.len(), 1);
        assert_eq!(options.read_dirs.len(), 1);
        assert_eq!(options.resume, Some(None));
        assert!(!options.local && options.model.is_none());
        let local_args = vec![
            OsString::from("--local"),
            OsString::from("--model"),
            OsString::from("ollama/qwen2.5-coder:7b"),
            OsString::from("--url"),
            OsString::from("http://127.0.0.1:11435"),
        ];
        let options = parse_native_cli_extras(&local_args);
        assert!(options.local);
        assert_eq!(options.model.as_deref(), Some("ollama/qwen2.5-coder:7b"));
        assert_eq!(options.url.as_deref(), Some("http://127.0.0.1:11435"));
    }

    #[test]
    fn native_local_selection_preserves_the_installed_model_id() {
        let tag = "models-team/gemma-custom:finance";
        let selected =
            native_start_model(Some(&format!("ollama/{tag}")), Some("openai/gpt-5"), true).unwrap();
        assert_eq!(selected.as_deref(), Some(tag));
        assert_eq!(
            native_start_model(Some(tag), None, true)
                .unwrap()
                .as_deref(),
            Some(tag)
        );
        assert_eq!(
            native_start_model(None, Some("google/gemini-3"), true).unwrap(),
            None
        );
        let probe = crate::engine::ollama::OllamaHealth {
            ok: true,
            models: vec!["other:latest".to_owned(), tag.to_owned()],
            latency_ms: 0,
            error: None,
        };
        assert_eq!(
            choose_local_ollama_model(Some(tag), true, &probe).unwrap(),
            tag
        );
        assert!(choose_local_ollama_model(Some("missing:xs"), true, &probe)
            .unwrap_err()
            .contains("missing:xs"));
        assert!(choose_local_ollama_model(
            Some(tag),
            true,
            &crate::engine::ollama::OllamaHealth { ok: false, ..probe }
        )
        .unwrap_err()
        .contains("ollama list"));
    }

    #[test]
    fn native_local_selection_rejects_cloud_and_unimplemented_routes() {
        for provider in ["lmstudio", "llamacpp", "vllm", "openai-compatible"] {
            let model = format!("{provider}/vendor/model");
            for strict in [true, false] {
                let error = native_start_model(Some(&model), None, strict).unwrap_err();
                if strict && provider == "openai-compatible" {
                    assert!(error.contains("--local"));
                } else {
                    assert!(error.contains("aria exec"));
                }
                assert!(validate_native_model_provider(provider, strict).is_err());
            }
        }
        for provider in ["openai", "google", "arthera"] {
            let model = format!("{provider}/model");
            assert!(native_start_model(Some(&model), None, true).is_err());
            assert!(validate_native_model_provider(provider, true).is_err());
        }
        let app = App {
            native_local_only: true,
            provider: "openai".into(),
            model: "example".into(),
            ..App::default()
        };
        assert!(native_cloud_provider(&app).is_none());
    }

    #[test]
    fn model_command_splits_provider_from_the_installed_tag() {
        let app = App {
            provider: "ollama".into(),
            model: "qwen2.5:7b".into(),
            ..App::default()
        };
        assert_eq!(
            classify_native_route(
                &app,
                &json!({"type": "turn.submit", "text": "/model ollama qwen2.5-coder:3b"})
            ),
            Some(NativeRoute::ModelList(Some(
                "ollama qwen2.5-coder:3b".into()
            )))
        );
        let (provider, model) = split_model_selection("ollama qwen2.5-coder:3b");
        assert_eq!(provider.as_deref(), Some("ollama"));
        assert_eq!(model, "qwen2.5-coder:3b");
        let (provider, model) = split_model_selection("ollama/qwen2.5-coder:7b");
        assert_eq!(provider.as_deref(), Some("ollama"));
        assert_eq!(model, "qwen2.5-coder:7b");
        let (provider, model) = split_model_selection("qwen2.5-coder:3b");
        assert!(provider.is_none());
        assert_eq!(model, "qwen2.5-coder:3b");
        let (provider, model) = split_model_selection("projects/p/locations/l/endpoints/1");
        assert!(provider.is_none());
        assert!(model.starts_with("projects/"));
        let google = App {
            provider: "google".into(),
            model: "gemini-3.8-flash".into(),
            ..App::default()
        };
        assert!(matches!(
            classify_native_route(
                &google,
                &json!({"type": "turn.submit", "text": "/model qwen2.5-coder:3b"})
            ),
            Some(NativeRoute::ModelList(_))
        ));
        assert_eq!(
            classify_native_route(
                &google,
                &json!({"type": "turn.submit", "text": "what can you do"})
            ),
            None
        );
    }

    #[test]
    fn formats_mcp_probe_report_for_ok_and_failed_servers() {
        use crate::engine::mcp::McpServerHealth;

        let (empty_msg, empty_status) = format_mcp_probe_report(&[]);
        assert_eq!(empty_status, "ok");
        assert!(empty_msg.contains("No configured MCP servers"));

        let (msg, status) = format_mcp_probe_report(&[
            McpServerHealth {
                name: "erp-service".into(),
                command: "erp-service-mcp".into(),
                connected: true,
                tool_count: 2,
                read_only_count: 2,
                tool_names: vec!["erp.warehouse.analyze".into(), "erp.inventory.plan".into()],
                latency_ms: 12,
                error: None,
            },
            McpServerHealth {
                name: "arthera-finance".into(),
                command: "arthera-financial-service".into(),
                connected: false,
                tool_count: 0,
                read_only_count: 0,
                tool_names: vec![],
                latency_ms: 5,
                error: Some("not installed".into()),
            },
        ]);
        assert_eq!(status, "failed");
        assert!(msg.contains("erp-service"));
        assert!(msg.contains("2 tools, 2 read-only, 12 ms"));
        assert!(msg.contains("arthera-finance"));
        assert!(msg.contains("not installed"));
    }

    #[test]
    fn second_turn_in_persisted_native_session_still_routes_to_ollama_agent() {
        let mut app = App {
            ready: true,
            provider: "ollama".into(),
            model: "qwen2.5:7b".into(),
            session: "native-19ab-1234-0".into(),
            status: "思考中…".into(),
            native_local_only: false,
            ..App::default()
        };
        app.add("user", "你好", false);
        app.add("assistant", "你好！", false);
        app.add("user", "我想知道苹果公司最近的财报", false);
        let req = json!({
            "type": "turn.submit",
            "turn_id": "turn-2",
            "text": "我想知道苹果公司最近的财报",
        });
        assert_eq!(
            classify_native_route(&app, &req),
            Some(NativeRoute::OllamaAgent)
        );
    }
}
