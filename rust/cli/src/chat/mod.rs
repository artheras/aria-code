mod app;
mod dialogs;
mod editor;
mod hang;
mod labels;
mod mark;
mod markdown;
mod phase;
mod robot;
mod theme;
mod transport;
mod ui;

use app::App;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen, SetTitle,
    },
};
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
        let mut ready = json!({
            "protocol": 1,
            "type": "session.ready",
            "session_id": new_native_session_id(),
            "version": env!("ARIA_PRODUCT_VERSION"),
            "model": default_model,
            "provider": "ollama",
            "workspace": ws,
            "permission": "workspace-write",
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
                    if kind == "turn.completed" {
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
                                "full-access"
                            } else {
                                "workspace-write"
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
                        let _ = native_tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                        deadline = None;
                    } else if !lmstudio_worker
                        && try_dispatch_native_turn(
                            &mut app,
                            &request,
                            &native_tx,
                            &mut native_cancel,
                            &native_steer,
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
                        let _ = native_tx
                            .send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
        {"name": "/sessions", "description": "List saved sessions"},
        {"name": "/review", "description": "Review uncommitted git changes"},
        {"name": "/scan", "description": "Scan workspace structure and languages"},
        {"name": "/diff", "description": "Show uncommitted git diff"},
        {"name": "/log", "description": "Show recent git commit log"},
        {"name": "/verify", "description": "Run workspace test/verification suite"},
        {"name": "/map", "description": "Show workspace symbol map"},
        {"name": "/rewind", "description": "Rewind the last file edit"},
        {"name": "/worktree", "description": "Manage isolated git worktrees (list|create|remove)"},
        {"name": "/mcp", "description": "List, connect, or probe ecosystem MCP servers (/mcp [connect [--uvx]|probe])"},
        {"name": "/skills", "description": "List discovered project, builtin, and MCP server:skill skills"},
        {"name": "/skill", "description": "Run a local, builtin, or MCP server:skill workflow (/skill <name> [prompt])"},
        {"name": "/init", "description": "Generate ARIA.md for the current project (/init [--force])"},
        {"name": "/doctor", "description": "Run native runtime, provider, MCP, hook, and sandbox diagnostics"},
        {"name": "/config", "description": "Show native runtime configuration (provider, model, sandbox, MCP)"},
        {"name": "/permissions", "description": "Inspect write permission, OS sandbox, and lifecycle hook policy"},
        {"name": "/write-mode", "description": "Toggle workspace write permission (on|off)"},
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
    let instructions = crate::engine::skills::load_project_instructions(workspace);
    lines.push(match instructions {
        Some((p, _)) => format!("- Project instructions: `{}`", p.display()),
        None => "- Project instructions: none (run `/init` to generate `ARIA.md`)".to_owned(),
    });
    let skills = crate::engine::skills::discover_skills(workspace);
    lines.push(format!("- Skills discovered: {}", skills.len()));
    let hooks = crate::engine::hooks::HookRegistry::load(workspace);
    lines.push(format!(
        "- Lifecycle hooks: {} rule(s) (run `/hooks init` to scaffold `.aria/hooks.json`)",
        hooks.rules().len()
    ));
    let mode = crate::engine::sandbox::SandboxMode::from_env();
    let mode_str = match mode {
        crate::engine::sandbox::SandboxMode::Off => "off",
        crate::engine::sandbox::SandboxMode::ReadOnly => "read-only",
        crate::engine::sandbox::SandboxMode::WorkspaceWrite => "workspace-write",
    };
    lines.push(format!("- Sandbox mode: `{mode_str}`"));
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

fn ollama_base_url() -> String {
    std::env::var("OLLAMA_HOST")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned())
}

#[derive(Debug, PartialEq, Eq)]
enum NativeRoute {
    Help,
    Clear,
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
    Rewind,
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
    Undo,
    Verify(Option<String>),
    WriteMode(Option<bool>),
    OllamaChat,
    OllamaAgent,
    CloudChat(crate::engine::cloud::CloudProvider),
}

fn classify_native_route(app: &App, request: &Value) -> Option<NativeRoute> {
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
    if text == "/rewind" {
        return Some(NativeRoute::Rewind);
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
    if text == "/write-mode" || text.starts_with("/write-mode ") {
        let arg = text
            .strip_prefix("/write-mode")
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mode = match arg.as_str() {
            "on" | "1" | "true" | "enable" => Some(true),
            "off" | "0" | "false" | "disable" => Some(false),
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
    if !app.model.is_empty() {
        if crate::engine::policy::is_conversation_only_message(text)
            && (app.session == "native"
                || app.entries.iter().filter(|e| e.role == "user").count() <= 1)
        {
            if is_ollama {
                return Some(NativeRoute::OllamaChat);
            }
            if let Some(cloud) = native_cloud_provider(app) {
                if cloud.resolve_api_key().is_some() {
                    return Some(NativeRoute::CloudChat(cloud));
                }
            }
        } else if !is_slash_command
            && (app.native_local_only
                || app.session == "native"
                || app.status == "Native ready"
                || app.status == "已完成"
                || app.status == "Completed")
        {
            if is_ollama {
                return Some(NativeRoute::OllamaAgent);
            }
            if let Some(cloud) = native_cloud_provider(app) {
                if cloud.resolve_api_key().is_some() {
                    return Some(NativeRoute::CloudChat(cloud));
                }
            }
        }
    }
    None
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

fn cloud_styled_model(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    model.is_empty()
        || model.starts_with("google/")
        || model.starts_with("gemini-")
        || model.starts_with("gemma-")
}

fn model_provider_word(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "ollama"
            | "local"
            | "lmstudio"
            | "vllm"
            | "llamacpp"
            | "openai-compatible"
            | "arthera"
            | "google"
            | "gemini"
            | "vertexai"
            | "gcp"
            | "openai"
            | "anthropic"
            | "deepseek"
            | "groq"
            | "openrouter"
            | "xai"
    )
}

/// `/model ollama qwen2.5-coder:7b` and `/model ollama/qwen2.5-coder:7b` select
/// the provider and the installed tag. A bare tag stays a model id. Vertex
/// resource names (`projects/...`) are not provider prefixes.
fn split_model_selection(raw: &str) -> (Option<String>, String) {
    let raw = raw.trim();
    if let Some((head, rest)) = raw.split_once(char::is_whitespace) {
        let head = head.trim().to_ascii_lowercase();
        let rest = rest.trim();
        if model_provider_word(&head) && !rest.is_empty() {
            return (Some(head), rest.to_owned());
        }
    }
    if !raw.starts_with("projects/") {
        if let Some((head, rest)) = raw.split_once('/') {
            let head = head.trim().to_ascii_lowercase();
            if model_provider_word(&head) && !rest.is_empty() {
                return (Some(head), rest.to_owned());
            }
        }
    }
    (None, raw.to_owned())
}

fn validate_native_model_provider(provider: &str, local: bool) -> Result<(), String> {
    if matches!(provider, "ollama" | "local") {
        return Ok(());
    }
    if matches!(
        provider,
        "lmstudio" | "llamacpp" | "vllm" | "openai-compatible"
    ) {
        return Err(format!(
            "{provider} is not supported by the native interactive terminal; use the Go-backed aria-native exec command with this provider's full model ID"
        ));
    }
    if local {
        return Err(format!(
            "--local uses Ollama only in the native terminal; use --model ollama/<installed-tag>, not {provider}"
        ));
    }
    Ok(())
}

fn native_start_model(
    explicit: Option<&str>,
    saved: Option<&str>,
    local: bool,
) -> Result<Option<String>, String> {
    if let Some(explicit) = explicit {
        if local {
            let (_, model) = crate::local_model::explicit_selection("", explicit, true)?;
            return Ok(Some(model));
        }
        let (provider, _) = split_model_selection(explicit);
        if let Some(provider) = provider {
            validate_native_model_provider(&provider, local)?;
        }
        return Ok(Some(explicit.to_owned()));
    }
    if !local {
        return Ok(saved.map(str::to_owned));
    }
    Ok(saved.and_then(|saved| {
        let (provider, model) = split_model_selection(saved);
        match provider.as_deref() {
            Some("ollama" | "local") => Some(model),
            None if !cloud_styled_model(&model) => Some(model),
            _ => None,
        }
    }))
}

fn model_switch_message(model: &str, provider: &str, session_only: bool, zh: bool) -> String {
    if zh {
        let scope = if session_only { "本次会话" } else { "" };
        format!("{scope}已切换模型为 `{model}` ({provider})")
    } else {
        let scope = if session_only {
            " for this session"
        } else {
            ""
        };
        format!("Switched model to `{model}` ({provider}){scope}")
    }
}

fn choose_local_ollama_model(
    selected: Option<&str>,
    explicit: bool,
    probe: &crate::engine::ollama::OllamaHealth,
) -> Result<String, String> {
    if let Some(selected) = selected {
        if probe.ok {
            let matched =
                crate::engine::ollama_models::require_ollama_model(&probe.models, selected);
            if explicit || matched.is_ok() {
                return matched;
            }
        } else if explicit {
            return Err("cannot verify the requested Ollama tag; start your local Ollama server and check ollama list".into());
        } else {
            return Ok(selected.to_owned());
        }
    }
    Ok(probe
        .models
        .iter()
        .find(|name| name.as_str() == "qwen2.5-coder:7b")
        .or_else(|| probe.models.first())
        .cloned()
        .unwrap_or_else(|| "qwen2.5-coder:7b".to_owned()))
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

fn model_check_note(check: Option<crate::engine::ollama::ModelCheck>, zh: bool) -> String {
    let conversation = match (check.map(|v| v.text), zh) {
        (None, true) => "对话未验证",
        (None, false) => "chat unchecked",
        (Some(true), true) => "对话通过",
        (Some(true), false) => "chat passed",
        (Some(false), true) => "对话未通过",
        (Some(false), false) => "chat not passed",
    };
    let tools = match (check.and_then(|v| v.tools), zh) {
        (None, true) => "工具未验证",
        (None, false) => "tools unchecked",
        (Some(true), true) => "工具通过",
        (Some(true), false) => "tools passed",
        (Some(false), true) => "工具未通过",
        (Some(false), false) => "tools not passed",
    };
    format!("{conversation} · {tools}")
}

#[allow(clippy::too_many_arguments)]
fn try_dispatch_native_turn(
    app: &mut App,
    request: &Value,
    tx: &NativeEvents,
    cancel: &mut aria_core::execution::CancellationToken,
    steer: &Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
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
        let next = requested.unwrap_or(!*allow_write_state);
        *allow_write_state = next;
        app.permission = if next {
            "workspace-write".into()
        } else {
            "read-only".into()
        };
        app.status = if next {
            app.tr("Write mode ON", "写入模式已开启").into()
        } else {
            app.tr("Read-only mode", "只读保护模式").into()
        };
        let msg = if app.zh() {
            if next {
                "已开启写入模式（Write Mode ON）：原生 coding agent 现在可以修改文件并执行工作区命令。"
            } else {
                "已关闭写入模式（Write Mode OFF）：原生 coding agent 处于只读保护状态。"
            }
        } else if next {
            "Write mode ON: native coding agent can now edit files and run workspace commands."
        } else {
            "Write mode OFF: native coding agent is in read-only safe mode."
        };
        let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
        let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
        return true;
    }
    if matches!(route, NativeRoute::Clear) {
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
    if matches!(route, NativeRoute::Compact) {
        let history_snapshot = collect_agent_history(app, "/compact");
        let mut msgs: Vec<Value> = history_snapshot
            .iter()
            .map(|(role, content)| json!({ "role": role, "content": content }))
            .collect();
        let before_tokens = crate::engine::compact::estimate_messages_tokens(&msgs);
        let before_count = msgs.len();
        let compacted = crate::engine::compact::compact_messages_if_needed(&mut msgs, 1, 4);
        let after_tokens = crate::engine::compact::estimate_messages_tokens(&msgs);
        if compacted {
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
        let text = if compacted {
            format!(
                "Context compacted & persisted: {before_count} -> {} messages (~{before_tokens} -> ~{after_tokens} tokens). Auto-compaction also runs automatically at 24,000 tokens.",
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

    thread::spawn(move || {
        let _ = tx.send(json!({"protocol": 1, "type": "turn.started"}));
        match route {
            NativeRoute::Clear | NativeRoute::Resume(_) => {}
            NativeRoute::Help => {
                let text = if zh {
                    "**Aria Code 原生命令：**\n\
                     - `/help` — 查看命令帮助\n\
                     - `/clear` | `/new` — 清空当前对话并开启新会话\n\
                     - `/resume [id]` — 恢复最近或指定的历史会话\n\
                     - `/model [模型名]` — 列出或切换模型（`/model qwen2.5-coder:7b`、`/model ollama/qwen2.5-coder:7b` 或 `/model ollama qwen2.5-coder:7b`）\n\
                     - `/health` | `/doctor` — 检查服务与环境健康状态\n\
                     - `/config` | `/permissions [init]` — 查看运行配置与 `.aria/settings.json` 权限规则\n\
                     - `/hooks [init]` | `/sandbox` — 管理生命周期 Hook 与 OS 沙箱\n\
                     - `/mcp [connect|connect --uvx|probe]` | `/ecosystem [probe]` — 连接或探测外部垂直 MCP 生态服务\n\
                     - `/skills` | `/init [--force]` — 查看工作区技能或初始化 `ARIA.md`\n\
                     - `/scan` | `/map` | `/diff` | `/log` | `/review` | `/verify` | `/eval [smoke|list]` — 代码检查、验证与评测\n\
                     - `/roi` | `/cost` | `/privacy` | `/feedback` — ROI 计分卡、本地隐私与反馈记录\n\
                     - `/memory` | `/todo` | `/note` — 项目记忆、待办清单与 `ARIA.md` 笔记\n\
                     - `/workflow [list|show|run]` | `/export [md|json]` | `/artifacts [stats|prune]` — 工作流、导出与产物管理\n\
                     - `/plan [list|add|rm|clear]` | `/apply-plan [--from N]` — 持久化执行计划与策略门控\n\
                     - `/undo` | `/rewind` | `/worktree` | `/write-mode on|off` | `/compact` | `/sessions` — 工作区与会话管理"
                } else {
                    "**Aria Code Native Commands:**\n\
                     - `/help` — Show this command reference\n\
                     - `/clear` | `/new` — Clear history and start a fresh session\n\
                     - `/model [name]` — List or switch models (`/model qwen2.5-coder:7b`, `/model ollama/qwen2.5-coder:7b`, or `/model ollama qwen2.5-coder:7b`)\n\
                     - `/health` | `/doctor` — Check services and workspace diagnostics\n\
                     - `/config` | `/permissions [init]` — Inspect config and `.aria/settings.json` rules\n\
                     - `/hooks [init]` | `/sandbox` — Manage lifecycle hooks and OS sandbox\n\
                     - `/mcp [connect|connect --uvx|probe]` | `/ecosystem [probe]` — Connect or probe vertical MCP ecosystem\n\
                     - `/skills` | `/init [--force]` — List workspace skills or initialize `ARIA.md`\n\
                     - `/scan` | `/map` | `/diff` | `/log` | `/review` | `/verify` | `/eval [smoke|list]` — Inspection, verification, and evals\n\
                     - `/roi` | `/cost` | `/privacy` | `/feedback` — AI ROI scorecard, local-first privacy, and feedback\n\
                     - `/memory` | `/todo` | `/note` — Manage project memory, tasks, and `ARIA.md` notes\n\
                     - `/workflow [list|show|run]` | `/export [md|json]` | `/artifacts [stats|prune]` — Workflows, transcript export, and artifacts\n\
                     - `/plan [list|add|rm|clear]` | `/apply-plan [--from N]` — Persistent plan management and gated execution\n\
                     - `/undo` | `/rewind` | `/worktree` | `/write-mode on|off` | `/compact` | `/sessions` — Workspace and session controls"
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                    let _ =
                        tx.send(json!({"protocol": 1, "type": "answer.delta", "text": message}));
                    let _ = tx.send(json!({"protocol": 1, "type": "turn.completed",
                        "status": if passed { "ok" } else { "failed" }}));
                }
            }
            NativeRoute::Health => {
                let probe = crate::engine::ollama::probe_ollama(&url, Duration::from_secs(5));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": body}));
                let _ = tx.send(json!({
                    "protocol": 1,
                    "type": "turn.completed",
                    "status": if probe.ok { "ok" } else { "failed" }
                }));
            }
            NativeRoute::ModelList(target) => {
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
                    if let Err(error) = validate_native_model_provider(&provider, local_only) {
                        let _ = tx.send(json!({"protocol":1, "type":"answer.delta", "text":error}));
                        let _ = tx.send(
                            json!({"protocol":1, "type":"turn.completed", "status":"failed"}),
                        );
                        return;
                    }
                }
                let probe = crate::engine::ollama::probe_ollama(&url, Duration::from_secs(3));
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
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": guide}));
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
                            let _ = crate::state::save_model_route(&provider_id, &next_model);
                        }
                        let msg = model_switch_message(&next_model, &provider_id, local_only, zh);
                        let _ = tx.send(json!({
                            "protocol": 1,
                            "type": "session.model.changed",
                            "model": next_model,
                            "provider": provider_id
                        }));
                        let _ =
                            tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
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
                    let _ =
                        tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
                }
            }
            NativeRoute::Sessions(query) => {
                let mut lines: Vec<String> = Vec::new();
                match sessions_root().and_then(|r| crate::sessions::list(&r, 12, query.as_deref()))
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
                                "最近会话（`aria sessions show <id>` 查看详情）：".to_owned()
                            } else {
                                "Recent sessions (`aria sessions show <id>` to inspect):".to_owned()
                            });
                            for r in rows {
                                let id = r["id"].as_str().unwrap_or("?");
                                let msgs = r["messages"].as_u64().unwrap_or(0);
                                let updated = r["updated"].as_str().unwrap_or("");
                                let title = r["title"].as_str().unwrap_or("Untitled");
                                lines.push(format!("- `{id}` · {msgs} msgs · {updated} · {title}"));
                            }
                        }
                    }
                    Err(e) => lines.push(format!("[sessions error: {e}]")),
                }
                let _ = tx
                    .send(json!({"protocol": 1, "type": "answer.delta", "text": lines.join("\n")}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
            }
            NativeRoute::Diff(target) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let mut diff_out =
                    crate::engine::tools::git_diff(&ws_path, target.as_deref(), false)
                        .ok()
                        .and_then(|v| v["diff"].as_str().map(str::to_owned))
                        .unwrap_or_default();
                if diff_out.trim().is_empty() {
                    diff_out = crate::engine::tools::git_diff(&ws_path, target.as_deref(), true)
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
                    format!("```diff\n{}\n```", diff_out.trim())
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
            }
            NativeRoute::Rewind => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = match crate::engine::tools::restore_checkpoint(&ws_path) {
                    Ok(v) => (
                        format!(
                            "Rewound `{}` (remaining checkpoints: {}).",
                            v["restored"].as_str().unwrap_or("?"),
                            v["remaining"].as_u64().unwrap_or(0)
                        ),
                        "ok",
                    ),
                    Err(e) => (format!("[rewind: {e}]"), "failed"),
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Mcp(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let discovered = crate::engine::mcp::discover_ecosystem_mcp_servers(&ws_path);
                let lower = arg.to_ascii_lowercase();
                let (text, status) = if lower == "connect --uvx" || lower == "uvx" {
                    let uvx_servers = crate::engine::mcp::ecosystem_uvx_mcp_configs();
                    match crate::engine::mcp::write_workspace_mcp_json(&ws_path, &uvx_servers) {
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
                        match crate::engine::mcp::write_workspace_mcp_json(&ws_path, &discovered) {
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Skills => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let mut skills = crate::engine::skills::discover_skills(&ws_path);
                for (b, _) in crate::engine::skills::builtin_ecosystem_skills() {
                    if !skills.iter().any(|s| s.name.eq_ignore_ascii_case(&b.name)) {
                        skills.push(b);
                    }
                }
                let mut mcp_reg = crate::engine::mcp::McpRegistry::load_from_workspace(&ws_path);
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                                    } else if let Some(tail) = answer.strip_prefix(&streamed) {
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
                let (text, status) = match crate::engine::skills::generate_aria_md(&ws_path, force)
                {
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Doctor(arg) => {
                if local_only {
                    let _ = tx.send(json!({"protocol":1, "type":"answer.delta", "text":"Use /health to check this --local session's Ollama server without cloud probes."}));
                    let _ = tx.send(json!({"protocol":1, "type":"turn.completed", "status":"ok"}));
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Config => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let mode = crate::engine::sandbox::SandboxMode::from_env();
                let mode_str = match mode {
                    crate::engine::sandbox::SandboxMode::Off => "off",
                    crate::engine::sandbox::SandboxMode::ReadOnly => "read-only",
                    crate::engine::sandbox::SandboxMode::WorkspaceWrite => "workspace-write",
                };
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                    let mode_str = match mode {
                        crate::engine::sandbox::SandboxMode::Off => "off",
                        crate::engine::sandbox::SandboxMode::ReadOnly => "read-only",
                        crate::engine::sandbox::SandboxMode::WorkspaceWrite => "workspace-write",
                    };
                    let hooks_count = crate::engine::hooks::HookRegistry::load(&ws_path)
                        .rules()
                        .len();
                    let policy = crate::engine::permissions::PermissionPolicy::load(&ws_path);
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
                    (
                        format!(
                            "Permissions & Guardrails:\n- Declarative mode (`.aria/settings.json`): `{}` (run `/permissions init` to create starter rules)\n- Allow rules: {}\n- Deny rules: {}\n- Workspace writes: `{}` (change with `/write-mode on` or `/write-mode off`)\n- OS shell sandbox: `{mode_str}` (set `ARIA_SANDBOX_MODE=workspace-write|read-only`)\n- Pre/Post/Stop hooks: {hooks_count} rule(s) loaded (manage with `/hooks` or `/hooks init`)",
                            policy.mode.as_str(),
                            allow_summary,
                            deny_summary,
                            if allow_write { "allowed" } else { "read-only" },
                        ),
                        "ok",
                    )
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Hooks(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = if arg.eq_ignore_ascii_case("init") {
                    match crate::engine::hooks::write_default_hooks_if_missing(&ws_path) {
                        Ok((path, true)) => (
                            format!("Created starter lifecycle hooks at `{}`.", path.display()),
                            "ok",
                        ),
                        Ok((path, false)) => (
                            format!("`{}` already exists (left unchanged).", path.display()),
                            "ok",
                        ),
                        Err(e) => (format!("[hooks init error: {e}]"), "failed"),
                    }
                } else {
                    let reg = crate::engine::hooks::HookRegistry::load(&ws_path);
                    let rules = reg.rules();
                    if rules.is_empty() {
                        (
                            "No lifecycle hooks configured. Run `/hooks init` to create `.aria/hooks.json` (`PreToolUse`, `PostToolUse`, `Stop`).".to_owned(),
                            "ok",
                        )
                    } else {
                        let mut lines =
                            vec![format!("Configured lifecycle hooks ({}):", rules.len())];
                        for r in rules {
                            lines.push(format!(
                                "- `{}` matcher=`{}` -> `{}`",
                                r.event.as_str(),
                                r.matcher,
                                r.command
                            ));
                        }
                        (lines.join("\n"), "ok")
                    }
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Sandbox => {
                let mode = crate::engine::sandbox::SandboxMode::from_env();
                let mode_str = match mode {
                    crate::engine::sandbox::SandboxMode::Off => "off",
                    crate::engine::sandbox::SandboxMode::ReadOnly => "read-only",
                    crate::engine::sandbox::SandboxMode::WorkspaceWrite => "workspace-write",
                };
                #[cfg(target_os = "macos")]
                let backend = if std::path::Path::new("/usr/bin/sandbox-exec").is_file() {
                    "macOS Seatbelt (`/usr/bin/sandbox-exec` available)"
                } else {
                    "macOS Seatbelt unavailable"
                };
                #[cfg(target_os = "linux")]
                let backend = "Linux `bwrap` (when installed on PATH)";
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                let backend = "OS process sandbox not available on this platform";
                let text = format!(
                    "Sandbox mode: `{mode_str}` ({backend}).\nSet `ARIA_SANDBOX_MODE=workspace-write` or `read-only` to enforce OS-level shell isolation."
                );
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
            }
            NativeRoute::Compact => {}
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
            }
            NativeRoute::Memory(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::memory::handle_memory_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Todo(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::memory::handle_todo_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Note(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = match crate::engine::memory::append_aria_note(&ws_path, &arg) {
                    Ok(path) => (format!("Saved note to `{}`.", path.display()), "ok"),
                    Err(e) => (e, "ok"),
                };
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Workflow(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::workflow::handle_workflow_command(
                    &ws_path,
                    &arg,
                    allow_write,
                    zh,
                );
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Export(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    match crate::sessions::export_transcript(&ws_path, &model, &history, &arg) {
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::ExportReport(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::report::handle_export_report_command(
                    &ws_path,
                    &arg,
                    allow_write,
                    zh,
                );
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Plan(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::plan::handle_plan_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::ApplyPlan(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::plan::handle_apply_plan_command(&ws_path, &arg, allow_write, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Artifacts(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::artifacts::handle_artifacts_command(
                    &ws_path,
                    &arg,
                    allow_write,
                    zh,
                );
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Canvas(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::canvas::handle_canvas_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Daemon(arg) => {
                let (text, status) = crate::engine::daemon::handle_daemon_command(&arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Login => {
                let (text, status) = crate::engine::auth::handle_login_command(zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Logout => {
                let (text, status) = crate::engine::auth::handle_logout_command(zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Whoami => {
                let (text, status) = crate::engine::auth::handle_whoami_command(zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Privacy(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::privacy::handle_privacy_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Feedback(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) = crate::engine::privacy::handle_feedback_command(
                    &ws_path, &model, &history, &arg,
                );
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Ecosystem(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::ecosystem::handle_ecosystem_command(&ws_path, &arg, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Eval(arg) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    crate::engine::eval::handle_eval_command(&ws_path, &arg, allow_write, zh);
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::Undo => {}
            NativeRoute::Verify(target) => {
                let ws_path = std::path::PathBuf::from(&workspace);
                let (text, status) =
                    match crate::engine::tools::verify_workspace(&ws_path, target.as_deref()) {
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
                let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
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
                    let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": text}));
                    let _ =
                        tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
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
                    diff_out = crate::engine::tools::git_diff(&ws_path, target.as_deref(), true)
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
                    let _ = tx.send(json!({"protocol": 1, "type": "answer.delta", "text": msg}));
                    let _ =
                        tx.send(json!({"protocol": 1, "type": "turn.completed", "status": "ok"}));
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
                    if let Some(cloud) = crate::engine::cloud::CloudProvider::from_id(&provider) {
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
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
            NativeRoute::OllamaAgent => {
                let _ = tx.send(json!({
                    "protocol": 1,
                    "type": "turn.phase",
                    "phase": "plan",
                    "label": if zh {
                        format!("等待 {model} 规划工具调用…")
                    } else {
                        format!("Waiting for {model} to plan…")
                    }
                }));
                let ws_path = std::path::PathBuf::from(&workspace);
                let mut streamed = String::new();
                let res = crate::engine::agent::run_native_agent_with_history_streaming_steerable(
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
                );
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
                        persist_native_turn(&tx, &session_id, &workspace, &model, &prompt, &answer);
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
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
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
                        persist_native_turn(&tx, &session_id, &workspace, &model, &prompt, &reply);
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
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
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
                let use_agent = !crate::engine::policy::is_conversation_only_message(&prompt);
                if use_agent {
                    if let Some(api_key) = cloud.resolve_api_key() {
                        let ws_path = Path::new(&workspace).to_path_buf();
                        let res = crate::engine::agent::run_cloud_agent_with_history_cancelable(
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
                        );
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
                let _ = tx.send(json!({"protocol": 1, "type": "turn.completed", "status": status}));
            }
        }
    });
    true
}

/// The OSC 52 sequence that puts text on the terminal's clipboard.
pub(crate) fn osc52(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = text.as_bytes();
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                encoded.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                encoded.push('=');
            }
        }
    }
    format!("\x1b]52;c;{encoded}\x07")
}

fn key_request(app: &mut App, key: KeyEvent) -> Option<Value> {
    let request = key_request_inner(app, key);
    app.sync_popup();
    // Typing an `@file` asks the runtime for matches as you go.
    if request.is_none() && app.wants_reference_lookup() {
        app.file_asked = app.editor.text().to_owned();
        return Some(
            aria_protocol::Request::Complete {
                session_id: &app.session,
                text: app.editor.text(),
            }
            .into_value(),
        );
    }
    request
}

fn key_request_inner(app: &mut App, key: KeyEvent) -> Option<Value> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if key.code == KeyCode::F(1) {
        app.help = !app.help;
        return None;
    }
    if app.help {
        if key.code == KeyCode::Esc {
            app.help = false;
        }
        return None;
    }
    if ctrl && key.code == KeyCode::Char('o') {
        app.details = !app.details;
        return None;
    }
    if let Some(d) = app.dialog.as_mut().filter(|d| d.picker) {
        match key.code {
            KeyCode::Up => d.step(-1),
            KeyCode::Down => d.step(1),
            KeyCode::PageUp => d.step(-8),
            KeyCode::PageDown => d.step(8),
            KeyCode::Enter => {
                if d.visible().contains(&d.selected) {
                    return app.respond(None);
                }
            }
            // Esc clears the search first; with nothing typed it closes the picker.
            KeyCode::Esc if !d.filter.is_empty() => {
                d.filter.clear();
                d.refilter();
            }
            KeyCode::Esc => return app.respond(Some(-1)),
            KeyCode::Char('c') if ctrl => return app.respond(Some(-1)),
            KeyCode::Char('u') if ctrl => {
                d.filter.clear();
                d.refilter();
            }
            KeyCode::Backspace => {
                d.filter.pop();
                d.refilter();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                d.filter.push(c);
                d.refilter();
            }
            _ => (),
        }
        return None;
    }
    if let Some(d) = app.dialog.as_mut() {
        match key.code {
            KeyCode::PageUp => {
                d.context_scroll = d.context_scroll.saturating_sub(5);
                return None;
            }
            KeyCode::PageDown => {
                d.context_scroll = d
                    .context_scroll
                    .saturating_add(5)
                    .min(d.context_max_scroll.get());
                return None;
            }
            _ => (),
        }
        if key.code == KeyCode::Esc || (ctrl && key.code == KeyCode::Char('c')) {
            if d.choices.is_empty() {
                return app.cancel();
            }
            return app.respond(Some(-1));
        }
        if !d.choices.is_empty() {
            match key.code {
                KeyCode::Up => d.selected = d.selected.saturating_sub(1),
                KeyCode::Down => d.selected = (d.selected + 1).min(d.choices.len() - 1),
                KeyCode::Enter => return app.respond(None),
                KeyCode::Char(c) => {
                    let choice = d.shortcuts[c.to_string()]
                        .as_i64()
                        .or_else(|| c.to_digit(10).map(|i| i64::from(i) - 1));
                    if let Some(i) = choice.filter(|i| *i >= 0 && (*i as usize) < d.choices.len()) {
                        return app.respond(Some(i));
                    }
                }
                _ => (),
            }
            return None;
        }
        if key.code == KeyCode::Enter && !alt && !key.modifiers.contains(KeyModifiers::SHIFT) {
            return app.respond(None);
        }
        edit(&mut d.editor, key);
        return None;
    }
    // The command list that opens on `/` takes the arrow keys, Tab, Enter and
    // Esc while it is showing; everything else types as usual.
    if !app.popup_rows().0.is_empty() && !ctrl && !alt {
        match key.code {
            KeyCode::Up => {
                app.popup_move(false);
                return None;
            }
            KeyCode::Down => {
                app.popup_move(true);
                return None;
            }
            KeyCode::Tab => {
                app.popup_accept();
                return None;
            }
            // Enter fills in the highlighted command rather than running it, so a
            // partly typed `/mo` cannot run the wrong thing; a second Enter runs it.
            KeyCode::Enter if !key.modifiers.contains(KeyModifiers::SHIFT) => {
                // Already the highlighted command, in full: Enter runs it.
                let (items, files) = app.popup_rows();
                let typed = app.editor.text().to_owned();
                let highlighted = items.get(app.popup_index).map(|(name, _)| name.as_str());
                // A file is always filled in, never sent: Enter on `@src/` must not submit.
                if (files || highlighted != Some(typed.as_str())) && app.popup_accept() {
                    return None;
                }
            }
            KeyCode::Esc => {
                app.popup_dismissed = Some(app.editor.text().to_owned());
                return None;
            }
            _ => (),
        }
    }
    match key.code {
        KeyCode::Esc => {
            if app.turn.is_some() {
                return app.cancel();
            }
            app.scroll = 0;
        }
        KeyCode::Char('c') if ctrl => {
            if app.turn.is_some() {
                return app.cancel();
            }
            app.editor.clear();
        }
        KeyCode::Char('d') if ctrl && app.editor.is_empty() => {
            return Some(json!({"type":"shutdown","protocol":1}))
        }
        KeyCode::Enter if !alt && !key.modifiers.contains(KeyModifiers::SHIFT) => {
            return app.submit()
        }
        KeyCode::BackTab => {
            if app.ready && app.turn.is_none() {
                app.next_turn += 1;
                let id = format!("turn-{}", app.next_turn);
                let next_mode =
                    if matches!(app.permission.as_str(), "workspace-write" | "accept-edits") {
                        "read-only"
                    } else {
                        "workspace-write"
                    };
                app.permission = next_mode.into();
                app.status = if next_mode == "workspace-write" {
                    app.tr("Write mode ON", "写入模式已开启").into()
                } else {
                    app.tr("Read-only mode", "只读保护模式").into()
                };
                return Some(json!({
                    "protocol": 1,
                    "type": "turn.submit",
                    "turn_id": id,
                    "text": format!("/write-mode {}", if next_mode == "workspace-write" { "on" } else { "off" }),
                }));
            }
        }
        KeyCode::Tab => {
            if app.ready
                && app.reference_completion
                && app.turn.is_none()
                && app.editor.at_end()
                && app.editor.text().contains('@')
            {
                return Some(
                    aria_protocol::Request::Complete {
                        session_id: &app.session,
                        text: app.editor.text(),
                    }
                    .into_value(),
                );
            }
            app.complete();
        }
        KeyCode::PageUp => app.scroll = app.scroll.saturating_add(10),
        KeyCode::PageDown => app.scroll = app.scroll.saturating_sub(10),
        _ => {
            if matches!(key.code, KeyCode::Char(_)) && !ctrl {
                app.scroll = 0;
            }
            edit(&mut app.editor, key);
        }
    }
    None
}
fn edit(editor: &mut editor::Editor, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Enter | KeyCode::Char('j') if key.code == KeyCode::Enter || ctrl => {
            editor.insert("\n")
        }
        KeyCode::Char('u') if ctrl => editor.kill_before(),
        KeyCode::Char('k') if ctrl => editor.kill_after(),
        KeyCode::Char('w') if ctrl => editor.kill_word(),
        KeyCode::Char('a') if ctrl => editor.home(),
        KeyCode::Char('e') if ctrl => editor.end(),
        KeyCode::Char('d') if ctrl => editor.delete(),
        KeyCode::Backspace if key.modifiers.contains(KeyModifiers::ALT) => editor.kill_word(),
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left => editor.left(),
        KeyCode::Right => editor.right(),
        KeyCode::Home => editor.home(),
        KeyCode::End => editor.end(),
        KeyCode::Up => {
            if !editor.up() {
                editor.history_prev();
            }
        }
        KeyCode::Down => {
            if !editor.down() {
                editor.history_next();
            }
        }
        KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
            editor.insert(&c.to_string())
        }
        _ => (),
    }
}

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
        let mut picker = Vec::new();
        let mut allow_write = false;
        assert!(try_dispatch_native_turn(
            &mut app,
            &json!({"type":"turn.submit","turn_id":"turn-1","text":"/write-mode on"}),
            &tx,
            &mut token,
            &steer,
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
            Some(NativeRoute::Rewind)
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
                    assert!(error.contains("Go-backed"));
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
}
