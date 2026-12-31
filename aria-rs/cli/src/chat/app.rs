//! UI state/reducer. Protocol events cannot create host approval grants.
use super::editor::Editor;
use super::phase::{self, Phase, PhaseTrack};
use aria_protocol::{DialogAnswer, EnvelopeRef, Request};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MAX_TEXT: usize = 262_144;
const MAX_TRANSCRIPT: usize = 4 * 1024 * 1024;

pub fn safe(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\n' | '\t'))
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}
fn limited(text: &str) -> String {
    let mut text = safe(text);
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[display truncated; full session is saved by the runtime]");
    }
    text
}

#[derive(Debug)]
pub struct Entry {
    pub role: String,
    pub text: String,
    pub detail: bool,
    pub action: Option<Action>,
}
#[derive(Debug)]
pub struct Action {
    pub tool: String,
    pub target: String,
    pub done: bool,
    pub success: bool,
    pub count: Option<u64>,
    pub exit_code: Option<i64>,
    pub elapsed: Option<f64>,
    pub reused: bool,
    pub staged: bool,
    pub cancelled: bool,
    pub error: String,
    /// How the host approved the call when it did not ask, e.g.
    /// "auto-approved · L1 low · Edit files" under approval_mode=risk.
    pub approval: String,
    /// Lines added and removed, when the tool returned a diff.
    pub added: Option<u32>,
    pub removed: Option<u32>,
    /// The service result in one line: a price, or a backtest's return.
    pub service_line: String,
    /// Signed percent for a quote, already in percent units.
    pub service_change: Option<f64>,
    /// Some(true) when the service said the figure is current.
    pub fresh: Option<bool>,
}
/// What an action reaches, as the runtime assessed it before asking.
#[derive(Debug, Clone, Default)]
pub struct Risk {
    pub level: u8,
    pub name: String,
    pub score: u32,
    pub reversible: bool,
    pub hosts: Vec<String>,
    pub files: Vec<String>,
    pub systems: Vec<String>,
    pub reasons: Vec<String>,
    pub impact: String,
}

impl Risk {
    fn from_value(v: &Value) -> Option<Risk> {
        let level = v["level"].as_u64()?.min(4) as u8;
        let list = |key: &str| -> Vec<String> {
            v[key]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|x| x.as_str())
                        .take(8)
                        .map(safe)
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(Risk {
            level,
            name: safe(v["name"].as_str().unwrap_or("")),
            score: v["score"].as_u64().unwrap_or(0).min(100) as u32,
            reversible: v["reversible"].as_bool().unwrap_or(true),
            hosts: list("hosts"),
            files: list("files"),
            systems: list("systems"),
            reasons: list("reasons"),
            impact: safe(v["impact"].as_str().unwrap_or("")),
        })
    }
}

#[derive(Debug)]
pub struct Dialog {
    pub id: String,
    pub title: String,
    pub context: String,
    pub context_scroll: u16,
    pub context_max_scroll: Cell<u16>,
    pub choices: Vec<(String, String)>,
    pub selected: usize,
    pub secret: bool,
    pub editor: Editor,
    pub shortcuts: Value,
    /// A long list to choose from (models), not an approval: one row per
    /// choice, a search box, group headings, no number shortcuts.
    pub picker: bool,
    /// The heading each choice sits under, when the host grouped them.
    pub groups: Vec<String>,
    pub filter: String,
    /// The runtime's assessment of the action being approved, when it sent one.
    pub risk: Option<Risk>,
}
impl Dialog {
    /// Indices of the choices the search leaves showing, in their original order.
    pub fn visible(&self) -> Vec<usize> {
        let words: Vec<String> = self
            .filter
            .to_lowercase()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        (0..self.choices.len())
            .filter(|&i| {
                let (label, help) = &self.choices[i];
                let label = label.to_lowercase();
                let hay = format!("{label} {}", help.to_lowercase());
                words
                    .iter()
                    .all(|w| hay.contains(w.as_str()) || is_subsequence(w, &label))
            })
            .collect()
    }

    /// After the search changed: land on the first match.
    pub fn refilter(&mut self) {
        if let Some(&first) = self.visible().first() {
            self.selected = first;
        }
    }

    /// Move the highlight `by` rows among the matches, stopping at the ends.
    pub fn step(&mut self, by: isize) {
        let visible = self.visible();
        if visible.is_empty() {
            return;
        }
        let at = visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0) as isize;
        let to = (at + by).clamp(0, visible.len() as isize - 1) as usize;
        self.selected = visible[to];
    }
}
/// True when every character of `needle` appears in `haystack`, in order.
fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|n| chars.any(|h| h == n))
}

#[derive(Debug, Default)]
pub struct App {
    pub editor: Editor,
    pub entries: VecDeque<Entry>,
    /// Messages sent while a turn was running, in order. Each goes out when
    /// the turn before it completes.
    pub queued: VecDeque<String>,
    pub dialog: Option<Dialog>,
    pub turn: Option<String>,
    pub ready: bool,
    pub closed: bool,
    pub failed: bool,
    pub session: String,
    pub model: String,
    pub version: String,
    pub update_notice: String,
    /// Short status for each service that failed to connect. Logger text stays
    /// out of the transcript. At most three, oldest dropped.
    pub service_notices: Vec<String>,
    pub log_buf: String,
    /// Where the running turn is: inspecting, editing, verifying…
    pub phase: PhaseTrack,
    pub provider: String,
    pub(super) native_local_only: bool,
    pub(super) native_ollama_url: Option<String>,
    pub(super) native_model_checks: super::ModelChecks,
    pub workspace: String,
    /// The workspace's git branch (or short commit when detached), read once
    /// when the session reports its workspace. Empty outside a repository.
    pub branch: String,
    pub permission: String,
    pub network: bool,
    pub robot: super::robot::Robot,
    pub robot_design: bool,
    pub anim_tick: u64,
    pub happy_until: Option<Instant>,
    pub commands: Vec<String>,
    /// What each command does, for the list that opens when `/` is typed. Sent
    /// by the runtime as `commands_info`; absent from older runtimes, in which
    /// case the list shows names only.
    pub command_info: std::collections::HashMap<String, String>,
    /// The order the runtime wants commands listed in: the ones people reach
    /// for first, then the rest. `commands` stays alphabetical for Tab.
    pub command_order: Vec<String>,
    pub popup_index: usize,
    /// The text the popup was last laid out for; a change resets the selection.
    pub popup_text: String,
    /// Esc closes the popup for this exact text. Typing more brings it back.
    pub popup_dismissed: Option<String>,
    pub reference_completion: bool,
    /// Whole-prompt replacements the runtime offered for the `@file` being
    /// typed, and the text they were offered for.
    pub file_candidates: Vec<String>,
    pub file_for: String,
    /// The last text a lookup was sent for, so each keystroke asks at most once.
    pub file_asked: String,
    pub status: String,
    /// Text the frontend should put on the terminal's clipboard (/copy).
    pub clipboard: Option<String>,
    pub details: bool,
    pub help: bool,
    pub scroll: usize,
    pub next_turn: u64,
    pub approval_context: String,
    pub lang: String,
    pub theme: String,
    pub home_workspace: bool,
    pub started: Option<Instant>,
    pub elapsed: Option<Duration>,
    pub viewport_top: Cell<Option<usize>>,
    pub viewport_scroll: Cell<usize>,
}

fn is_log_line(line: &str) -> bool {
    let trimmed = line.trim();
    ["WARNING:", "ERROR:", "INFO:", "DEBUG:", "CRITICAL:"]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn starts_like_log(text: &str) -> bool {
    let trimmed = text.trim_start();
    is_log_line(trimmed) || trimmed.starts_with("[MCP:")
}

/// A short name for a service id. Unknown ids lose the `aria-` prefix.
fn service_label(name: &str, zh: bool) -> String {
    let key = name
        .trim()
        .trim_start_matches("aria-")
        .trim_start_matches("aria_")
        .to_ascii_lowercase();
    let (zh_label, en_label) = match key.as_str() {
        "commerce" => ("商业", "Commerce"),
        "quant" | "quant_engine" => ("量化", "Quant"),
        "apify" | "research" | "web" => ("检索", "Research"),
        "market" | "market_data" => ("行情", "Market"),
        "" | "mcp" => ("服务", "Service"),
        _ => return key.replace(['_', '-'], " "),
    };
    if zh { zh_label } else { en_label }.to_owned()
}

fn service_notice(line: &str, zh: bool) -> Option<String> {
    let trimmed = line.trim();
    if !is_log_line(trimmed) || trimmed.starts_with("INFO:") || trimmed.starts_with("DEBUG:") {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("[mcp:") || lower.contains("handshake failed") {
        let name = trimmed
            .split("[MCP:")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .unwrap_or("MCP");
        let label = service_label(name, zh);
        if lower.contains("merchant token")
            || lower.contains("secret manager")
            || lower.contains("gcloud")
        {
            return Some(if zh {
                "商业 · 未连接，没有商家令牌".to_owned()
            } else {
                "Commerce · offline, no merchant token".to_owned()
            });
        }
        return Some(if zh {
            format!("{label} · 未连接")
        } else {
            format!("{label} · offline")
        });
    }
    let message = trimmed.splitn(3, ':').nth(2).unwrap_or(trimmed).trim();
    if message.is_empty() {
        None
    } else {
        Some(message.chars().take(80).collect())
    }
}

fn format_price(price: f64) -> String {
    if price.abs() >= 1.0 {
        format!("{price:.2}")
    } else {
        format!("{price:.4}")
    }
}

/// Copy the brief the runtime attached. Numbers stay the ones the service returned.
fn apply_brief(action: &mut Action, event: &Value, zh: bool) {
    let brief = &event["brief"];
    let Some(kind) = brief["kind"].as_str() else {
        return;
    };
    match kind {
        "edit" => {
            action.added = brief["added"].as_u64().map(|n| n.min(1_000_000) as u32);
            action.removed = brief["removed"].as_u64().map(|n| n.min(1_000_000) as u32);
        }
        "quote" => {
            let Some(price) = brief["price"].as_f64().filter(|n| n.is_finite()) else {
                return;
            };
            let name = brief["name"].as_str().unwrap_or("").trim();
            let price_text = format_price(price);
            action.service_line = if name.is_empty() {
                price_text
            } else {
                format!("{name} {price_text}")
            };
            action.service_change = brief["change_pct"].as_f64().filter(|n| n.is_finite());
            action.fresh = brief["stale"].as_bool().map(|stale| !stale);
        }
        "backtest" => {
            let Some(ret) = brief["return_pct"].as_f64().filter(|n| n.is_finite()) else {
                return;
            };
            let mut line = if zh {
                format!("收益 {ret:+.1}%")
            } else {
                format!("return {ret:+.1}%")
            };
            if let Some(drawdown) = brief["drawdown_pct"].as_f64().filter(|n| n.is_finite()) {
                if zh {
                    line.push_str(&format!(" · 回撤 {drawdown:.1}%"));
                } else {
                    line.push_str(&format!(" · drawdown {drawdown:.1}%"));
                }
            }
            action.service_line = line;
        }
        _ => {}
    }
}

impl App {
    pub fn zh(&self) -> bool {
        self.lang.starts_with("zh")
    }
    pub fn tr<'a>(&self, en: &'a str, zh: &'a str) -> &'a str {
        if self.lang.starts_with("zh") {
            zh
        } else {
            en
        }
    }
    pub(super) fn current_start(&self) -> usize {
        self.entries
            .iter()
            .rposition(|e| e.role == "user")
            .map_or(0, |i| i + 1)
    }
    pub fn add(&mut self, role: &str, text: &str, detail: bool) {
        if text.is_empty() {
            return;
        }
        self.entries.push_back(Entry {
            role: role.into(),
            text: limited(text),
            detail,
            action: None,
        });
        self.trim();
    }
    fn trim(&mut self) {
        while self.entries.len() > 2000
            || self.entries.iter().map(|e| e.text.len()).sum::<usize>() > MAX_TRANSCRIPT
        {
            self.entries.pop_front();
        }
    }
    fn remember_notice(&mut self, notice: String) {
        if notice.is_empty() || self.service_notices.iter().any(|have| have == &notice) {
            return;
        }
        self.service_notices.push(notice);
        if self.service_notices.len() > 3 {
            self.service_notices.remove(0);
        }
    }
    fn absorb_output(&mut self, text: &str) {
        // A sentence that merely mentions a log word is still the model's
        // answer. Only a chunk that opens like a log line, or the rest of one
        // already being collected, stays out of the transcript.
        if self.log_buf.is_empty() && !starts_like_log(text) {
            self.delta("output", text);
            return;
        }
        self.log_buf.push_str(text);
        while let Some(index) = self.log_buf.find('\n') {
            let line: String = self.log_buf.drain(..=index).collect();
            if let Some(notice) = service_notice(&line, self.zh()) {
                self.remember_notice(notice);
            } else if !is_log_line(&line) {
                self.delta("output", &line);
            }
        }
    }
    fn delta(&mut self, role: &str, text: &str) {
        if self
            .entries
            .back()
            .is_some_and(|e| e.role == role && e.text.len() < MAX_TEXT)
        {
            let entry = self.entries.back_mut().unwrap();
            entry.text = limited(&(entry.text.clone() + text));
            self.trim();
        } else if !self.entries.back().is_some_and(|e| e.role == role) {
            self.add(role, text, false);
        }
    }
    pub fn event(&mut self, v: Value) -> Result<(), String> {
        let envelope = EnvelopeRef::parse(&v)?;
        envelope.require_turn(self.turn.as_deref())?;
        let kind = envelope.kind();
        let text = |key: &str| v[key].as_str().unwrap_or("");
        match kind {
            "completion.result" => {
                // Discard responses after typing, sending, or changing sessions.
                if self.turn.is_none()
                    && self.editor.at_end()
                    && self.session == text("session_id")
                    && self.editor.text() == text("text")
                {
                    let candidates: Vec<String> = v["candidates"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|x| x.as_str())
                                .take(50)
                                .map(safe)
                                .collect()
                        })
                        .unwrap_or_default();
                    // The list under the input shows them; nothing is typed for you.
                    self.file_candidates = candidates;
                    self.file_for = self.editor.text().to_owned();
                    self.popup_index = 0;
                }
            }
            "commands.updated" => {
                if let Some(items) = v["commands"].as_array() {
                    for item in items.iter().take(500) {
                        let Some(name) = item
                            .as_str()
                            .map(safe)
                            .or_else(|| item["name"].as_str().map(safe))
                        else {
                            continue;
                        };
                        if !self.commands.iter().any(|c| c == &name) {
                            self.commands.push(name.clone());
                        }
                        if let Some(desc) = item["description"].as_str() {
                            let detail: String = safe(desc)
                                .chars()
                                .filter(|c| !c.is_control())
                                .take(160)
                                .collect();
                            if !self.command_order.iter().any(|c| c == &name) {
                                self.command_order.push(name.clone());
                            }
                            self.command_info.insert(name, detail);
                        }
                    }
                }
            }
            "update.available" => {
                self.update_notice = safe(text("text"))
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(256)
                    .collect();
            }
            "session.model.changed" => {
                self.model = safe(text("model"));
                self.provider = safe(text("provider"));
            }
            "session.ready" | "session.state" => {
                crate::sessions::validate_id(text("session_id"))?;
                let changed_session = self.session != text("session_id");
                self.session = safe(text("session_id"));
                self.model = safe(text("model"));
                self.version = safe(text("version"));
                self.provider = safe(text("provider"));
                self.workspace = safe(text("workspace"));
                self.branch = git_branch(std::path::Path::new(&self.workspace));
                self.permission = safe(text("permission"));
                self.network = v["network"].as_bool().unwrap_or(false);
                self.reference_completion = v["reference_completion"].as_bool().unwrap_or(false);
                self.lang = safe(text("ui_lang"));
                self.theme = super::theme::resolve(text("ui_theme"));
                self.home_workspace = v["home_workspace"].as_bool().unwrap_or(false);
                let mut robot = v["robot"].clone();
                if v["robot_design"] == "cream-block-v2"
                    && robot.as_array().is_some_and(|rows| !rows.is_empty())
                {
                    // Python retains legacy spans for older frontends. The
                    // current frontend owns the same artwork for both workers.
                    robot = json!({"design": "cream-block-v2", "theme": self.theme});
                } else if robot["design"] == "cream-block-v2" {
                    robot["theme"] = self.theme.clone().into();
                }
                self.robot_design = robot["design"] == "cream-block-v2";
                self.robot = super::robot::Robot::from_event(&robot);
                let raw_commands = v["commands"].as_array().ok_or("Missing command list")?;
                self.commands = raw_commands
                    .iter()
                    .take(1000)
                    .filter_map(|s| {
                        s.as_str()
                            .map(safe)
                            .or_else(|| s["name"].as_str().map(safe))
                    })
                    .collect();
                for command in ["/new", "/resume", "/help-native", "/copy"] {
                    if !self.commands.iter().any(|c| c == command) {
                        self.commands.push(command.into());
                    }
                }
                self.command_info.clear();
                self.command_order.clear();
                let info_source = v["commands_info"].as_array().unwrap_or(raw_commands);
                for item in info_source.iter().take(1000) {
                    let Some(name) = item["name"].as_str().map(safe) else {
                        continue;
                    };
                    let detail: String = safe(item["description"].as_str().unwrap_or(""))
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(160)
                        .collect();
                    self.command_order.push(name.clone());
                    self.command_info.insert(name, detail);
                }
                let history_reset = v["history_reset"].as_bool().unwrap_or(false);
                if kind == "session.ready" || changed_session || history_reset {
                    self.approval_context.clear();
                    self.entries.clear();
                    self.scroll = 0;
                    self.viewport_top.set(None);
                    self.viewport_scroll.set(0);
                    if let Some(messages) = v["messages"].as_array() {
                        for m in messages.iter().rev().take(40).rev() {
                            self.add(
                                m["role"].as_str().unwrap_or("system"),
                                m["content"].as_str().unwrap_or("[multimodal message]"),
                                false,
                            );
                        }
                    }
                    if history_reset && !text("history_notice").is_empty() {
                        self.add("output", &limited(text("history_notice")), false);
                    }
                    if !text("startup_notice").is_empty() {
                        self.add("system", &limited(text("startup_notice")), false);
                    }
                    self.status = self.tr("Ready", "就绪").into();
                }
                self.ready = true;
            }
            "turn.started" => {
                self.phase.clear();
                self.status = self.tr("Working", "正在处理").into();
            }
            // A runtime that knows the phase says so; otherwise it is read off the tools.
            "turn.phase" => {
                if let Some(p) = Phase::from_name(text("phase")) {
                    self.phase.enter(p, &safe(text("label")));
                    self.status = self.phase.doing(self.zh());
                }
            }
            "answer.delta" => {
                self.status = self.tr("Responding", "正在回复").into();
                self.delta("assistant", text("text"));
            }
            "answer.replace" => {
                let start = self.current_start();
                let last = self
                    .entries
                    .iter()
                    .enumerate()
                    .skip(start)
                    .filter(|(_, e)| e.role == "assistant")
                    .map(|(i, _)| i)
                    .next_back();
                // The runtime's authoritative answer concatenates streamed rounds.
                // Keep narration before tools and the final segment after tools.
                if let Some(last) = last.filter(|i| *i + 1 == self.entries.len()) {
                    let prefix: String = self
                        .entries
                        .iter()
                        .skip(start)
                        .take(last - start)
                        .filter(|e| e.role == "assistant")
                        .map(|e| e.text.as_str())
                        .collect();
                    if let Some(tail) = text("text").strip_prefix(&prefix) {
                        self.entries[last].text = limited(tail);
                    } else {
                        for i in (start..self.entries.len()).rev() {
                            if self.entries[i].role == "assistant" {
                                self.entries.remove(i);
                            }
                        }
                        self.add("assistant", text("text"), false);
                    }
                } else {
                    for i in (start..self.entries.len()).rev() {
                        if self.entries[i].role == "assistant" {
                            self.entries.remove(i);
                        }
                    }
                    self.add("assistant", text("text"), false);
                }
                self.trim();
            }
            "output.delta" => self.absorb_output(text("text")),
            "tool.started" => {
                let params = &v["params"];
                self.approval_context =
                    format!("{}: {}", self.tr("Tool", "工具"), safe(text("tool")));
                for (key, label) in [
                    ("path", self.tr("File", "文件")),
                    ("command", self.tr("Command", "命令")),
                    ("directory", self.tr("Directory", "目录")),
                ] {
                    if let Some(target) = params[key].as_str() {
                        let target: String = safe(target).chars().take(600).collect();
                        self.approval_context
                            .push_str(&format!("\n{label}: {target}"));
                    }
                }
                let target = ["path", "directory", "command", "pattern", "query"]
                    .iter()
                    .find_map(|key| params[*key].as_str())
                    .unwrap_or("");
                // The strip and status line name files the way the rows do:
                // relative to the workspace.
                let target = relative_to(target, &self.workspace);
                let one_line: String = safe(&target).replace('\n', " ");
                self.phase
                    .enter(phase::classify(text("tool"), params), &one_line);
                self.status = self.phase.doing(self.zh());
                self.add(
                    "action",
                    &serde_json::to_string_pretty(params).unwrap_or_default(),
                    false,
                );
                self.entries.back_mut().unwrap().action = Some(Action {
                    tool: safe(text("tool")),
                    target: safe(&target).replace('\n', " ").chars().take(600).collect(),
                    done: false,
                    success: false,
                    count: None,
                    exit_code: None,
                    elapsed: None,
                    reused: false,
                    staged: false,
                    cancelled: false,
                    error: String::new(),
                    approval: String::new(),
                    added: None,
                    removed: None,
                    service_line: String::new(),
                    service_change: None,
                    fresh: None,
                });
            }
            "mcp.progress" | "tool.progress" => {
                let tool = safe(text("tool"));
                let progress = v["progress"].as_f64().unwrap_or(0.0);
                let total = v["total"].as_f64();
                let pct = v["percent"].as_u64().or_else(|| {
                    total
                        .filter(|t| *t > 0.0 && t.is_finite())
                        .map(|t| ((progress / t) * 100.0).round().clamp(0.0, 100.0) as u64)
                });
                let metric = match (pct, total) {
                    (Some(p), Some(t)) => format!("{p}% ({progress:.0}/{t:.0})"),
                    (Some(p), None) => format!("{p}%"),
                    (None, Some(t)) => format!("{progress:.0}/{t:.0}"),
                    (None, None) => format!("{progress:.0}"),
                };
                let msg = v["message"]
                    .as_str()
                    .map(safe)
                    .filter(|s| !s.trim().is_empty());
                let summary = match msg {
                    Some(m) => format!("{metric} {m}"),
                    None => metric,
                };
                let start = self.current_start();
                if let Some(entry) = self
                    .entries
                    .iter_mut()
                    .skip(start)
                    .find(|e| e.action.as_ref().is_some_and(|a| !a.done && a.tool == tool))
                {
                    if let Some(action) = entry.action.as_mut() {
                        action.service_line = summary.clone();
                    }
                }
                self.status = format!("{tool}: {summary}");
            }
            "subagent.progress" => {
                let idx = v["index"].as_u64().unwrap_or(0) + 1;
                let total = v["total"].as_u64().unwrap_or(1).max(1);
                let role = safe(v["role"].as_str().unwrap_or("subagent"));
                let phase = safe(v["phase"].as_str().unwrap_or("running"));
                let calls = v["tool_calls"].as_u64().unwrap_or(0);
                let ms = v["duration_ms"].as_u64().unwrap_or(0);
                let summary = if phase == "completed" || phase == "failed" {
                    format!("subagent {idx}/{total} ({role}) {phase} ({calls} calls, {ms}ms)")
                } else {
                    format!("subagent {idx}/{total} ({role}) {phase}")
                };
                let start = self.current_start();
                if let Some(entry) = self.entries.iter_mut().skip(start).find(|e| {
                    e.action
                        .as_ref()
                        .is_some_and(|a| !a.done && a.tool == "spawn_subagent")
                }) {
                    if let Some(action) = entry.action.as_mut() {
                        action.service_line = summary.clone();
                    }
                }
                self.status = summary;
            }
            "tool.completed" => {
                self.approval_context.clear();
                let ok = v["success"]
                    .as_bool()
                    .ok_or("Tool result requires success")?;
                let start = self.current_start();
                let index = self
                    .entries
                    .iter()
                    .enumerate()
                    .skip(start)
                    .find(|(_, e)| {
                        e.action
                            .as_ref()
                            .is_some_and(|a| !a.done && a.tool == text("tool"))
                    })
                    .map(|(i, _)| i);
                let index = if let Some(index) = index {
                    index
                } else {
                    self.add("action", "{}", false);
                    self.entries.back_mut().unwrap().action = Some(Action {
                        tool: safe(text("tool")),
                        target: safe(text("path")),
                        done: false,
                        success: false,
                        count: None,
                        exit_code: None,
                        elapsed: None,
                        reused: false,
                        staged: false,
                        cancelled: false,
                        error: String::new(),
                        approval: String::new(),
                        added: None,
                        removed: None,
                        service_line: String::new(),
                        service_change: None,
                        fresh: None,
                    });
                    self.entries.len() - 1
                };
                let zh = self.zh();
                let action = self.entries[index].action.as_mut().unwrap();
                action.done = true;
                action.success = ok;
                action.count = v["item_count"].as_u64();
                action.exit_code = v["exit_code"].as_i64();
                action.success = ok && action.exit_code.is_none_or(|code| code == 0);
                action.elapsed = v["elapsed_s"]
                    .as_f64()
                    .filter(|s| s.is_finite() && *s >= 0.0);
                action.reused = v["reused"].as_bool().unwrap_or(false);
                action.staged = v["staged"].as_bool().unwrap_or(false);
                action.error = limited(text("error"));
                action.approval = safe(text("approval"))
                    .replace(['\n', '\t'], " ")
                    .chars()
                    .take(200)
                    .collect();
                apply_brief(action, &v, zh);
                if !text("output").is_empty() {
                    let output = format!(
                        "\n{}\n{}",
                        self.tr("Actual output:", "实际输出:"),
                        limited(text("output"))
                    );
                    self.entries[index].text.push_str(&output);
                }
                // A completed inspection must not keep the progress strip active
                // while the model is preparing the next response.
                let start = self.current_start();
                let pending = self
                    .entries
                    .iter()
                    .skip(start)
                    .any(|e| e.action.as_ref().is_some_and(|a| !a.done));
                if !pending {
                    self.phase.finish();
                    self.status = self.tr("Preparing response", "正在准备回复").into();
                }
            }
            "state.warning" => {
                self.add("system", text("text"), false);
            }
            "turn.status" => {
                let reviewing = format!("{} {}", text("state"), text("message")).to_lowercase();
                if reviewing.contains("review") {
                    self.phase.enter(Phase::Review, "");
                }
                self.status = safe(&format!("{}: {}", text("state"), text("message")));
                self.add("status", &self.status.clone(), false);
            }
            "approval.requested" | "input.requested" => {
                if self.dialog.is_some() || !v["request_id"].is_string() {
                    return Err("Invalid nested dialog".into());
                }
                let choices = if kind == "approval.requested" || v["choices"].is_array() {
                    let rows = v["choices"].as_array().ok_or("Missing choices")?;
                    if rows.is_empty() || rows.len() > 100 {
                        return Err("Invalid number of choices".into());
                    }
                    rows.iter()
                        .map(|row| {
                            let row = row.as_array().ok_or("Invalid choice")?;
                            if row.len() != 2 {
                                return Err("Invalid choice".into());
                            }
                            Ok((
                                safe(row[0].as_str().ok_or("Invalid label")?),
                                safe(row[1].as_str().ok_or("Invalid help")?),
                            ))
                        })
                        .collect::<Result<Vec<_>, String>>()?
                } else {
                    vec![]
                };
                let selected = v["selected"].as_u64().unwrap_or(0) as usize;
                let picker = v["picker"].as_bool().unwrap_or(false) && !choices.is_empty();
                let groups: Vec<String> = v["groups"]
                    .as_array()
                    .map(|rows| rows.iter().filter_map(|x| x.as_str()).map(safe).collect())
                    .filter(|g: &Vec<String>| g.len() == choices.len())
                    .unwrap_or_default();
                self.dialog = Some(Dialog {
                    id: text("request_id").into(),
                    title: safe(if kind == "approval.requested" || v["choices"].is_array() {
                        text("title")
                    } else {
                        text("prompt")
                    }),
                    context: if kind == "approval.requested" {
                        v["context"]
                            .as_str()
                            .map(safe)
                            .unwrap_or_else(|| self.approval_context.clone())
                    } else {
                        safe(text("context"))
                    },
                    selected: selected.min(choices.len().saturating_sub(1)),
                    context_scroll: 0,
                    context_max_scroll: Cell::new(0),
                    choices,
                    editor: Editor::default(),
                    secret: v["secret"].as_bool().unwrap_or(false),
                    shortcuts: v["shortcuts"].clone(),
                    picker,
                    groups,
                    filter: String::new(),
                    risk: Risk::from_value(&v["risk"]),
                });
                self.status = self.tr("Waiting for your response", "等待你的选择").into();
            }
            "dialog.closed" => {
                if self
                    .dialog
                    .as_ref()
                    .is_some_and(|d| d.id == text("request_id"))
                {
                    self.dialog = None;
                }
            }
            "turn.completed" => {
                self.phase.finish();
                self.approval_context.clear();
                self.elapsed = self.started.take().map(|start| start.elapsed());
                if text("status") == "ok" {
                    self.happy_until = Some(Instant::now() + std::time::Duration::from_millis(900));
                }
                let start = self.current_start();
                for entry in self
                    .entries
                    .iter_mut()
                    .skip(start)
                    .filter(|e| e.action.as_ref().is_some_and(|a| !a.done))
                {
                    let action = entry.action.as_mut().unwrap();
                    action.done = true;
                    action.cancelled = text("status") == "cancelled";
                    if !action.cancelled {
                        action.error = "No completion result was received".into();
                    }
                }
                self.status = match text("status") {
                    "ok" | "completed" => self.tr("Completed", "已完成").into(),
                    "cancelled" => self.tr("Cancelled", "已取消").into(),
                    "failed" => self.tr("Failed", "失败").into(),
                    other => safe(other),
                };
                // The runtime's delivery report, written from what the turn
                // did; delivery_report=false hides it here.
                if let Some(report) = crate::render::delivery_text(&v) {
                    self.add("delivery", &limited(&report), false);
                }
                // The worker says when it has already told the user what went
                // wrong, in their language. Printing the raw text again, with
                // its internal code, under a heading of its own showed one
                // failure three times. Absent means "not shown yet" — the Go
                // runtime never sets it — so the default is to show it.
                let presented = v["presented"].as_bool().unwrap_or(false);
                if !text("error").is_empty() && !presented {
                    self.add("error", text("error"), false);
                }
                self.turn = None;
                self.dialog = None;
            }
            "protocol.error" => {
                self.add("error", text("error"), false);
                // Failed /resume retains the current session and remains usable.
                if !self.session.is_empty() {
                    self.ready = true;
                }
            }
            "session.failed" => {
                self.add("error", text("error"), false);
                self.failed = true;
                self.closed = true;
            }
            "session.closed" => self.closed = true,
            _ => return Err(format!("Unknown application event: {kind}")),
        }
        Ok(())
    }
    pub fn mascot_pose(&self) -> super::robot::MascotPose {
        use super::robot::MascotPose;
        if self.dialog.is_some() {
            return MascotPose::Alert;
        }
        if self.turn.is_some() {
            return match self.anim_tick % 6 {
                0 | 1 => MascotPose::LookLeft,
                3 | 4 => MascotPose::LookRight,
                _ => MascotPose::Idle,
            };
        }
        if self.happy_until.is_some_and(|until| Instant::now() < until) {
            return MascotPose::Happy;
        }
        if self.anim_tick % 16 == 15 {
            MascotPose::Blink
        } else {
            MascotPose::Idle
        }
    }
    pub fn submit(&mut self) -> Option<Value> {
        if self.editor.text().trim().is_empty() {
            return None;
        }
        // Enter while a turn runs used to do nothing: the text sat in the box
        // until the turn ended and Enter was pressed again. Codex and Claude
        // Code both queue it and send it when the turn completes.
        if self.ready && self.turn.is_some() {
            let text = self.editor.take();
            if let Some(steer_msg) = text
                .trim()
                .strip_prefix("/steer")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let steer_msg = steer_msg.to_owned();
                self.add("user", &format!("[steer] {steer_msg}"), false);
                self.scroll = 0;
                return Some(
                    Request::Steer {
                        turn_id: self.turn.as_deref(),
                        text: &steer_msg,
                    }
                    .into_value(),
                );
            }
            self.queued.push_back(text);
            self.scroll = 0;
            return None;
        }
        if !self.ready || self.turn.is_some() {
            return None;
        }
        let text = self.editor.take();
        if self.lang.is_empty() && text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
            self.lang = "zh".into();
        }
        self.approval_context.clear();
        self.scroll = 0;
        match text.trim() {
            "/exit" | "/quit" | "exit" | "quit" => return Some(Request::Shutdown.into_value()),
            "/new" => {
                self.ready = false;
                return Some(Request::NewSession.into_value());
            }
            "/help-native" => {
                self.help = true;
                return None;
            }
            "/copy" => {
                // The clipboard belongs to the terminal: the frontend writes an
                // OSC 52 sequence, which also reaches the local clipboard over SSH.
                match self.entries.iter().rev().find(|e| e.role == "assistant") {
                    Some(entry) => {
                        self.clipboard = Some(entry.text.clone());
                        self.status = self.tr("Copied the last answer", "已复制上一个回答").into();
                    }
                    None => self.add(
                        "error",
                        self.tr("Nothing to copy yet", "还没有可复制的回答"),
                        false,
                    ),
                }
                return None;
            }
            _ => (),
        }
        if let Some(id) = text.trim().strip_prefix("/resume ") {
            if let Err(e) = crate::sessions::validate_id(id) {
                self.add("error", &e, false);
                return None;
            }
            self.ready = false;
            return Some(Request::Resume { session_id: id }.into_value());
        }
        self.next_turn += 1;
        let id = format!("turn-{}", self.next_turn);
        self.add("user", &text, false);
        self.turn = Some(id.clone());
        self.started = Some(Instant::now());
        self.elapsed = None;
        self.status = self.tr("Submitting…", "正在提交…").into();
        Some(
            Request::Submit {
                turn_id: &id,
                text: &text,
            }
            .into_value(),
        )
    }
    /// The next queued message, submitted, once the session is free for it.
    pub fn next_queued(&mut self) -> Option<Value> {
        if !self.ready || self.turn.is_some() || self.dialog.is_some() {
            return None;
        }
        let text = self.queued.pop_front()?;
        // Whatever is being typed now stays where it is.
        let typing = self.editor.take();
        self.editor.insert(&text);
        let request = self.submit();
        self.editor.insert(&typing);
        request
    }
    pub fn cancel(&mut self) -> Option<Value> {
        // Stopping a turn must not start the next one. Messages still waiting
        // go back into the input box, ahead of anything being typed, so the
        // user can edit or resend them: nothing is sent without another Enter.
        if !self.queued.is_empty() {
            let waiting: Vec<String> = self.queued.drain(..).collect();
            let typing = self.editor.take();
            let mut restored = waiting.join("\n");
            if !typing.is_empty() {
                restored.push('\n');
                restored.push_str(&typing);
            }
            self.editor.insert(&restored);
        }
        self.turn.clone().map(|id| {
            if let Some(task) = self.active_subagent_task() {
                self.status = self.tr("Cancelling task…", "正在取消任务…").into();
                return Request::CancelTask {
                    turn_id: &id,
                    task_id: &task,
                }
                .into_value();
            }
            self.status = self.tr("Cancelling…", "正在取消…").into();
            Request::Cancel { turn_id: &id }.into_value()
        })
    }
    /// The newest status line names a subagent that has not finished.
    fn active_subagent_task(&self) -> Option<String> {
        let start = self.current_start();
        for entry in self.entries.iter().skip(start).rev() {
            if entry.role != "status" {
                continue;
            }
            let Some(id) = subagent_task_id(&entry.text) else {
                continue;
            };
            let lower = entry.text.to_ascii_lowercase();
            if lower.contains("completed")
                || lower.contains("failed")
                || lower.contains("cancelled")
            {
                return None;
            }
            return Some(id);
        }
        None
    }
    pub fn respond(&mut self, choice: Option<i64>) -> Option<Value> {
        let d = self.dialog.as_mut()?;
        let answer = if d.choices.is_empty() {
            DialogAnswer::Text(d.editor.text())
        } else {
            DialogAnswer::Choice(choice.unwrap_or(d.selected as i64))
        };
        // Secret input stays out of model history and the displayed transcript.
        let request = Request::Respond {
            turn_id: self.turn.as_deref(),
            request_id: &d.id,
            answer,
        }
        .into_value();
        self.dialog = None;
        self.status = self.tr("Continuing…", "正在继续…").into();
        Some(request)
    }
    /// How many commands the list shows at once.
    pub const POPUP_ROWS: usize = 8;

    /// The commands the list offers for what is typed, best first: the ones
    /// that start with it, then the ones that contain it, then loose matches
    /// (every letter in order, as `/mdl` finds `/model`). Empty when the list
    /// should not be showing: a turn is running, a dialog is open, the cursor is
    /// not at the end, the text is past the command word, it was dismissed with
    /// Esc, or what is typed already is a command and the only match.
    pub fn slash_items(&self) -> Vec<(String, String)> {
        let text = self.editor.text();
        if !self.ready
            || self.turn.is_some()
            || self.dialog.is_some()
            || self.help
            || !text.starts_with('/')
            || text.contains(char::is_whitespace)
            || !self.editor.at_end()
            || self.popup_dismissed.as_deref() == Some(text)
        {
            return Vec::new();
        }
        let ordered: Vec<&String> = if self.command_order.is_empty() {
            self.commands.iter().collect()
        } else {
            let mut all: Vec<&String> = self.command_order.iter().collect();
            for c in &self.commands {
                if !self.command_order.contains(c) {
                    all.push(c);
                }
            }
            all
        };
        let query = text.trim_start_matches('/').to_lowercase();
        let mut scored: Vec<(u8, usize, &String)> = ordered
            .iter()
            .enumerate()
            .filter_map(|(i, name)| {
                let bare = name.trim_start_matches('/').to_lowercase();
                let tier = if query.is_empty() || bare.starts_with(&query) {
                    0
                } else if bare.contains(&query) {
                    1
                } else if is_subsequence(&query, &bare) {
                    2
                } else {
                    return None;
                };
                Some((tier, i, *name))
            })
            .collect();
        scored.sort_by_key(|(tier, i, _)| (*tier, *i));
        let items: Vec<(String, String)> = scored
            .into_iter()
            .take(Self::POPUP_ROWS)
            .map(|(_, _, name)| {
                let detail = self.command_info.get(name).cloned().unwrap_or_default();
                (name.clone(), detail)
            })
            .collect();
        if items.len() == 1 && items[0].0 == text {
            return Vec::new();
        }
        items
    }

    /// Keep the selection in step with the text: typing starts again from the top.
    pub fn sync_popup(&mut self) {
        if self.editor.text() != self.popup_text {
            self.popup_text = self.editor.text().to_owned();
            self.popup_index = 0;
            self.popup_dismissed = None;
        }
    }

    /// Where the `@token` being typed starts, when the cursor is in one.
    fn reference_start(&self) -> Option<usize> {
        let text = self.editor.text();
        let at = text.rfind('@')?;
        let before_ok = at == 0 || text[..at].ends_with(char::is_whitespace);
        let rest = &text[at + 1..];
        let quoted = rest.starts_with('"') || rest.starts_with("file:\"");
        if !before_ok || (!quoted && rest.contains(char::is_whitespace)) || rest.contains('\n') {
            return None;
        }
        Some(at)
    }

    /// True when a lookup for the `@file` at the end of the draft should go out.
    pub fn wants_reference_lookup(&self) -> bool {
        self.ready
            && self.reference_completion
            && self.turn.is_none()
            && self.dialog.is_none()
            && !self.help
            && self.editor.at_end()
            && self.reference_start().is_some()
            && self.file_asked != self.editor.text()
    }

    /// The files the list offers for the `@token` being typed: (what to show,
    /// the whole prompt that choosing it would leave). Empty unless the
    /// runtime's answer is for exactly this text.
    pub fn file_items(&self) -> Vec<(String, String)> {
        let text = self.editor.text();
        if !self.ready
            || self.turn.is_some()
            || self.dialog.is_some()
            || self.help
            || !self.editor.at_end()
            || self.file_for != text
            || self.popup_dismissed.as_deref() == Some(text)
        {
            return Vec::new();
        }
        let Some(at) = self.reference_start() else {
            return Vec::new();
        };
        self.file_candidates
            .iter()
            .take(Self::POPUP_ROWS)
            .filter(|c| c.len() > at)
            .map(|c| (c[at..].to_owned(), c.clone()))
            .collect()
    }

    /// Whatever list is showing: commands after `/`, files after `@`.
    /// Each row is (label, detail); for files the detail is the replacement.
    pub fn popup_rows(&self) -> (Vec<(String, String)>, bool) {
        let commands = self.slash_items();
        if !commands.is_empty() {
            return (commands, false);
        }
        (self.file_items(), true)
    }

    pub fn popup_move(&mut self, down: bool) {
        let n = self.popup_rows().0.len();
        if n == 0 {
            return;
        }
        self.popup_index = if down {
            (self.popup_index + 1) % n
        } else {
            (self.popup_index + n - 1) % n
        };
    }

    /// Put the highlighted command in the input, ready for arguments.
    pub fn popup_accept(&mut self) -> bool {
        let (items, files) = self.popup_rows();
        let Some((name, whole)) = items.get(self.popup_index.min(items.len().saturating_sub(1)))
        else {
            return false;
        };
        // A folder stays open so the next level lists at once; anything else
        // is finished and gets a space for the rest of the prompt.
        let completed = if files {
            if whole.ends_with('/') || whole.ends_with(' ') {
                whole.clone()
            } else {
                format!("{whole} ")
            }
        } else {
            format!("{name} ")
        };
        self.editor.set(&completed);
        true
    }

    pub fn complete(&mut self) {
        let text = self.editor.text();
        let candidates: Vec<_> = self
            .commands
            .iter()
            .filter(|c| c.starts_with(text))
            .collect();
        if candidates.len() == 1 {
            let result = format!("{} ", candidates[0]);
            self.editor.set(&result);
        } else if !candidates.is_empty() {
            self.add(
                "status",
                &candidates
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join("  "),
                false,
            );
        }
    }
}

fn subagent_task_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let marker = b"task ";
    let mut i = 0;
    while i + marker.len() + 8 <= bytes.len() {
        if bytes[i..].starts_with(marker) {
            let id = &text[i + marker.len()..i + marker.len() + 8];
            if id.bytes().all(|b| b.is_ascii_hexdigit()) {
                let after = i + marker.len() + 8;
                if after == text.len() || !bytes[after].is_ascii_hexdigit() {
                    return Some(id.to_string());
                }
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_choices_are_not_treated_as_free_text_or_approvals() {
        let mut a = app();
        a.turn = Some("turn-1".into());
        a.event(json!({"protocol":1,"type":"input.requested","turn_id":"turn-1","request_id":"models","title":"Ollama models","context":"Choose local model","choices":[["qwen:test","local"],["Cancel","Keep current"]]})).unwrap();
        let d = a.dialog.as_ref().unwrap();
        assert_eq!(d.title, "Ollama models");
        assert_eq!(d.context, "Choose local model");
        assert_eq!(d.choices.len(), 2);
        assert_eq!(a.respond(Some(0)).unwrap()["choice"], 0);
    }
    #[test]
    fn reference_completion_does_not_replace_a_new_draft_or_session() {
        let mut a = app();
        a.session = "one".into();
        a.editor.set("read @fi");
        let response = json!({"protocol":1,"type":"completion.result","session_id":"one","text":"read @fi","candidates":["read @file:file.txt"]});
        a.event(response.clone()).unwrap();
        // Offered, not typed: the draft is untouched until the user picks one.
        assert_eq!(a.editor.text(), "read @fi");
        assert_eq!(a.file_candidates, vec!["read @file:file.txt".to_string()]);
        a.editor.set("new draft");
        a.file_candidates.clear();
        a.event(response.clone()).unwrap();
        assert!(a.file_candidates.is_empty());
        a.editor.set("read @fi");
        a.session = "two".into();
        a.event(response).unwrap();
        assert_eq!(a.editor.text(), "read @fi");
        assert!(a.file_candidates.is_empty());
    }
    fn app() -> App {
        App {
            ready: true,
            ..App::default()
        }
    }
    // ── Sending while a turn runs ────────────────────────────────────────
    // Enter while a turn runs used to do nothing: the text sat in the box and
    // had to be sent by hand once the task ended. It is queued now, and goes
    // out when the turn before it completes — as in Codex and Claude Code.

    fn running(first: &str) -> App {
        let mut a = app();
        a.editor.insert(first);
        assert!(a.submit().is_some());
        assert!(a.turn.is_some());
        a
    }
    fn complete(a: &mut App, id: &str) {
        a.event(json!({"protocol":1,"type":"turn.completed","turn_id":id,"status":"ok"}))
            .unwrap();
    }
    fn sent_text(request: &Value) -> &str {
        request["text"].as_str().unwrap()
    }

    #[test]
    fn a_message_sent_during_a_turn_waits_instead_of_being_lost() {
        let mut a = running("first");
        a.editor.insert("second");
        assert!(a.submit().is_none(), "nothing goes out while the turn runs");
        assert_eq!(a.queued.len(), 1);
        assert!(a.editor.is_empty());
    }

    #[test]
    fn a_waiting_message_is_sent_once_the_turn_completes_not_before() {
        let mut a = running("first");
        a.editor.insert("second");
        a.submit();
        assert!(a.next_queued().is_none(), "the turn is still running");
        complete(&mut a, "turn-1");
        let request = a.next_queued().expect("the turn is done");
        assert_eq!(request["type"], "turn.submit");
        assert_eq!(sent_text(&request), "second");
        assert_eq!(a.turn.as_deref(), Some("turn-2"));
        assert!(a.queued.is_empty());
    }

    #[test]
    fn several_waiting_messages_go_out_one_at_a_time_in_order() {
        let mut a = running("first");
        for text in ["second", "third"] {
            a.editor.insert(text);
            a.submit();
        }
        complete(&mut a, "turn-1");
        assert_eq!(sent_text(&a.next_queued().unwrap()), "second");
        assert!(a.next_queued().is_none(), "second is running; third waits");
        complete(&mut a, "turn-2");
        assert_eq!(sent_text(&a.next_queued().unwrap()), "third");
    }

    #[test]
    fn what_is_being_typed_survives_a_queued_message_going_out() {
        let mut a = running("first");
        a.editor.insert("second");
        a.submit();
        complete(&mut a, "turn-1");
        a.editor.insert("half a thought");
        a.next_queued().unwrap();
        assert_eq!(a.editor.text(), "half a thought");
    }

    #[test]
    fn cancelling_during_a_subagent_stops_only_that_task() {
        let mut a = running("do it");
        let id = a.turn.clone().unwrap();
        a.event(json!({"protocol":1,"type":"turn.status","turn_id":id,"state":"subagent","message":"task abcd1234 implementer started"})).unwrap();
        let request = a.cancel().unwrap();
        assert_eq!(request["type"], "task.cancel");
        assert_eq!(request["task_id"], "abcd1234");
        a.event(json!({"protocol":1,"type":"turn.status","turn_id":id,"state":"subagent","message":"task abcd1234 implementer completed"})).unwrap();
        let again = a.cancel().unwrap();
        assert_eq!(again["type"], "turn.cancel");
    }

    #[test]
    fn stopping_a_turn_does_not_start_the_next_one() {
        // Esc means stop. If it also fired off what was waiting, stopping one
        // thing would immediately begin another.
        let mut a = running("first");
        for text in ["second", "third"] {
            a.editor.insert(text);
            a.submit();
        }
        a.editor.insert("typing");
        let request = a.cancel().expect("a turn is running");
        assert_eq!(request["type"], "turn.cancel");
        assert!(a.queued.is_empty());
        assert_eq!(a.editor.text(), "second\nthird\ntyping");
        complete(&mut a, "turn-1");
        assert!(
            a.next_queued().is_none(),
            "nothing is sent without another Enter"
        );
    }

    #[test]
    fn a_question_opened_mid_turn_holds_the_queue_until_the_turn_ends() {
        // The runtime only raises a question for a turn that is running, and
        // completing the turn closes it — so a waiting message never goes out
        // underneath an approval, and is released once the question is gone.
        let mut a = running("first");
        a.editor.insert("second");
        a.submit();
        a.event(json!({
            "protocol":1,"type":"approval.requested","turn_id":"turn-1",
            "request_id":"approval","title":"Approval",
            "choices":[["Allow once",""],["Decline",""]]
        }))
        .unwrap();
        assert!(a.dialog.is_some(), "the question is open");
        assert!(
            a.next_queued().is_none(),
            "a message must not go out under it"
        );
        assert_eq!(a.queued.len(), 1, "and it is still waiting");

        complete(&mut a, "turn-1");
        assert!(a.dialog.is_none(), "the turn ending closes the question");
        assert_eq!(sent_text(&a.next_queued().unwrap()), "second");
    }

    #[test]
    fn a_blank_message_is_not_queued() {
        let mut a = running("first");
        a.editor.insert("   ");
        assert!(a.submit().is_none());
        assert!(a.queued.is_empty());
    }

    #[test]
    fn idle_enter_still_sends_straight_away() {
        let mut a = app();
        a.editor.insert("hello");
        let request = a.submit().expect("nothing is running");
        assert_eq!(sent_text(&request), "hello");
        assert!(a.queued.is_empty());
    }

    // One failed check reached the screen three times: a status line, the
    // worker's explanation in the user's language, and the raw error with its
    // internal code under a red heading. The worker says when it has already
    // explained the failure; the front end then does not repeat it.

    fn failed_turn(presented: Option<bool>) -> App {
        let mut a = app();
        a.editor.insert("hi");
        a.submit();
        let mut event = json!({
            "protocol":1,"type":"turn.completed","turn_id":"turn-1","status":"failed",
            "error":"[ARIA-4223] Current verified financial data is required",
        });
        if let Some(p) = presented {
            event["presented"] = json!(p);
        }
        a.event(event).unwrap();
        a
    }
    fn errors(a: &App) -> usize {
        a.entries.iter().filter(|e| e.role == "error").count()
    }

    #[test]
    fn an_error_the_worker_already_explained_is_not_printed_again() {
        assert_eq!(errors(&failed_turn(Some(true))), 0);
    }

    #[test]
    fn the_turn_still_counts_as_failed_when_the_error_text_is_not_repeated() {
        let a = failed_turn(Some(true));
        assert!(a.turn.is_none());
        assert_eq!(a.status, "Failed");
    }

    #[test]
    fn an_error_nobody_explained_is_still_shown() {
        assert_eq!(errors(&failed_turn(Some(false))), 1);
    }

    #[test]
    fn a_runtime_that_does_not_say_shows_the_error() {
        // The Go runtime emits turn.completed without the field. Silence must
        // never hide a failure.
        assert_eq!(errors(&failed_turn(None)), 1);
    }

    #[test]
    fn both_runtime_packets_draw_the_same_mascot_and_respect_hidden_banners() {
        let legacy = json!([
            [{"text": "▗▛▀▀▀▀▀▜▖"}], [{"text": "▌▌▗▖ ▗▖▐▐"}],
            [{"text": "▐▙▄▄▄▄▄▟▌"}], [{"text": "▝▀▀▀▀▀▀▀▘"}]
        ]);
        let packet = |robot: Value, design: &str| {
            json!({
                "protocol": 1, "type": "session.ready", "session_id": "robot-test",
                "commands": [], "ui_theme": "light", "robot": robot, "robot_design": design
            })
        };
        let mut python = app();
        python
            .event(packet(legacy.clone(), "cream-block-v2"))
            .unwrap();
        let mut go = app();
        go.event(packet(json!({"design": "cream-block-v2"}), ""))
            .unwrap();
        assert_eq!(python.robot.0, go.robot.0);
        assert_eq!(python.robot.0.len(), 3);
        python.event(packet(json!([]), "cream-block-v2")).unwrap();
        assert!(python.robot.0.is_empty());
        go.event(packet(json!([]), "")).unwrap();
        assert!(go.robot.0.is_empty());
        // A legacy worker without the optional field remains supported.
        python.event(packet(legacy, "")).unwrap();
        assert_eq!(python.robot.0.len(), 4);
    }

    #[test]
    fn stale_events_and_approvals_are_rejected() {
        let mut a = app();
        a.editor.insert("你好");
        let req = a.submit().unwrap();
        assert_eq!(req["turn_id"], "turn-1");
        assert!(a
            .event(json!({"protocol":1,"type":"approval.requested","turn_id":"old"}))
            .is_err());
        assert!(a
            .event(json!({"protocol":1,"type":"turn.completed","turn_id":"old"}))
            .is_err());
        assert!(a.turn.is_some());
    }
    #[test]
    fn authoritative_answer_does_not_replace_previous_turn() {
        let mut a = app();
        a.add("assistant", "prior", false);
        a.editor.insert("next");
        a.submit();
        a.event(json!({"protocol":1,"type":"answer.replace","turn_id":"turn-1","text":"current"}))
            .unwrap();
        assert_eq!(a.entries[0].text, "prior");
        assert_eq!(a.entries[2].text, "current");
    }
    #[test]
    fn secret_dialog_does_not_leak_or_persist() {
        let mut a = app();
        a.editor.insert("/login");
        a.submit();
        a.approval_context = "File: unrelated.txt".into();
        a.event(json!({"protocol":1,"type":"input.requested","turn_id":"turn-1","request_id":"secret","prompt":"Token","secret":true})).unwrap();
        assert!(a.dialog.as_ref().unwrap().context.is_empty());
        a.dialog.as_mut().unwrap().editor.insert("SECRET");
        let req = a.respond(None).unwrap();
        assert_eq!(req["text"], "SECRET");
        assert!(!format!("{:?}", a.entries).contains("SECRET"));
        assert_eq!(a.editor.text(), "");
    }
    #[test]
    fn completed_tool_batch_clears_inspect_phase_without_cancelling_peers() {
        let mut a = app();
        a.editor.insert("Analyze AAPL");
        a.submit();
        for tool in ["analyze_financial_statements", "get_market_data"] {
            a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1","tool":tool,"params":{}})).unwrap();
        }
        a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"analyze_financial_statements","success":false,"error":"source_timeout"})).unwrap();
        assert!(a.phase.pieces(false).iter().any(|(_, state)| *state == 0));
        assert!(a
            .entries
            .iter()
            .any(|e| e.action.as_ref().is_some_and(|x| !x.done && !x.cancelled)));
        a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"get_market_data","success":true})).unwrap();
        assert!(!a.phase.pieces(false).iter().any(|(_, state)| *state == 0));
        assert_eq!(a.status, "Preparing response");
        assert!(a.turn.is_some());
        assert!(a
            .entries
            .iter()
            .filter_map(|e| e.action.as_ref())
            .all(|x| !x.cancelled));
    }

    #[test]
    fn streamed_narration_tools_and_final_answer_keep_event_order() {
        let mut a = app();
        a.add("assistant", "older answer", false);
        a.editor.insert("Read README.md");
        a.submit();
        a.event(json!({"protocol":1,"type":"answer.delta","turn_id":"turn-1","text":"Reading.\n"}))
            .unwrap();
        a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1","tool":"read_file","params":{"path":"README.md"}})).unwrap();
        a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"read_file","success":true})).unwrap();
        a.event(
            json!({"protocol":1,"type":"answer.delta","turn_id":"turn-1","text":"The result."}),
        )
        .unwrap();
        a.event(json!({"protocol":1,"type":"answer.replace","turn_id":"turn-1","text":"Reading.\nThe result."})).unwrap();
        assert_eq!(
            a.entries
                .iter()
                .map(|e| e.role.as_str())
                .collect::<Vec<_>>(),
            vec!["assistant", "user", "assistant", "action", "assistant"]
        );
        assert_eq!(a.entries.back().unwrap().text, "The result.");
        assert_eq!(a.entries.front().unwrap().text, "older answer");
    }
    #[test]
    fn parallel_targets_finish_in_place_and_authoritative_answer_follows_tools() {
        let mut a = app();
        a.editor.insert("Read two files");
        a.submit();
        for path in ["one.rs", "two.rs"] {
            a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1","tool":"read_file","params":{"path":path}})).unwrap();
        }
        for ok in [true, false] {
            a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"read_file","success":ok,"error":if ok {""} else {"not found"}})).unwrap();
        }
        a.event(json!({"protocol":1,"type":"answer.replace","turn_id":"turn-1","text":"Only one exists."})).unwrap();
        assert_eq!(a.entries.len(), 4);
        assert_eq!(a.entries[1].action.as_ref().unwrap().target, "one.rs");
        assert!(a.entries[1].action.as_ref().unwrap().success);
        assert_eq!(a.entries[2].action.as_ref().unwrap().target, "two.rs");
        assert!(!a.entries[2].action.as_ref().unwrap().success);
        assert_eq!(a.entries[3].text, "Only one exists.");
    }
    #[test]
    fn approval_uses_actual_operation_context_and_cancel_settles_pending_actions() {
        let mut a = app();
        a.editor.insert("Write two files");
        a.submit();
        a.approval_context = "File: two.rs".into();
        a.event(json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1","request_id":"approve","title":"Approve","choices":[["Yes", ""]],"context":"File: one.rs"})).unwrap();
        assert_eq!(a.dialog.as_ref().unwrap().context, "File: one.rs");
        a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1","tool":"read_file","params":{"path":"one.rs"}})).unwrap();
        a.event(
            json!({"protocol":1,"type":"turn.completed","turn_id":"turn-1","status":"cancelled"}),
        )
        .unwrap();
        assert!(a.entries.back().unwrap().action.as_ref().unwrap().cancelled);
        assert!(a.started.is_none() && a.elapsed.is_some());
        assert_eq!(a.status, "Cancelled");
    }
    #[test]
    fn approvals_keep_the_target_without_reusing_completed_tool_context() {
        let mut a = app();
        a.editor.insert("Create a note");
        a.submit();
        a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1",
            "tool":"write_file","params":{"path":"/project/native-note.txt","content":"PRIVATE_BODY"}})).unwrap();
        a.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1",
            "request_id":"write","title":"Approval","choices":[["Allow",""],["Decline",""]]}),
        )
        .unwrap();
        assert_eq!(
            a.dialog.as_ref().unwrap().context,
            "Tool: write_file\nFile: /project/native-note.txt"
        );
        assert!(!a.dialog.as_ref().unwrap().context.contains("PRIVATE_BODY"));
        a.respond(Some(0));
        a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"write_file","success":true})).unwrap();
        a.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1",
            "request_id":"model","title":"Choose model","choices":[["Google",""]]}),
        )
        .unwrap();
        assert!(a.dialog.as_ref().unwrap().context.is_empty());
        a.respond(Some(0));
        a.event(
            json!({"protocol":1,"type":"tool.started","turn_id":"turn-1",
            "tool":"shell","params":{"command":"git status","directory":"/project"}}),
        )
        .unwrap();
        a.event(
            json!({"protocol":1,"type":"approval.requested","turn_id":"turn-1",
            "request_id":"shell","title":"Approval","choices":[["Allow",""]]}),
        )
        .unwrap();
        assert_eq!(
            a.dialog.as_ref().unwrap().context,
            "Tool: shell\nCommand: git status\nDirectory: /project"
        );
        a.event(
            json!({"protocol":1,"type":"turn.completed","turn_id":"turn-1","status":"cancelled"}),
        )
        .unwrap();
        assert!(a.approval_context.is_empty());
        assert!(a.dialog.is_none());
    }
    #[test]
    fn auto_approval_is_shown_on_the_action() {
        let mut a = app();
        a.editor.insert("Edit a.txt");
        a.submit();
        a.event(json!({"protocol":1,"type":"tool.started","turn_id":"turn-1","tool":"write_file","params":{"path":"a.txt"}})).unwrap();
        a.event(json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1","tool":"write_file","success":true,
            "approval":"auto-approved · L1 low · Edit files\u{1b}[2J"})).unwrap();
        let action = a.entries.back().unwrap().action.as_ref().unwrap();
        assert_eq!(action.approval, "auto-approved · L1 low · Edit files[2J");
    }

    #[test]
    fn delivery_report_follows_the_answer_unless_hidden() {
        let mut a = app();
        a.editor.insert("Fix it");
        a.submit();
        a.event(json!({"protocol":1,"type":"answer.replace","turn_id":"turn-1","text":"Fixed."}))
            .unwrap();
        a.event(
            json!({"protocol":1,"type":"turn.completed","turn_id":"turn-1","status":"ok",
            "delivery":{"text":"DONE\n\nChanged\n  M a.py  +1 -0","show":true}}),
        )
        .unwrap();
        let last = a.entries.back().unwrap();
        assert_eq!(
            (last.role.as_str(), last.text.as_str()),
            ("delivery", "DONE\n\nChanged\n  M a.py  +1 -0")
        );
        a.editor.insert("Again");
        a.submit();
        a.event(
            json!({"protocol":1,"type":"turn.completed","turn_id":"turn-2","status":"ok",
            "delivery":{"text":"DONE","show":false}}),
        )
        .unwrap();
        assert_ne!(a.entries.back().unwrap().role, "delivery");

        a.editor.insert("One more");
        a.submit();
        let mut completion: Value = serde_json::from_str(include_str!(
            "../../../../contracts/fixtures/delivery-report.v1.json"
        ))
        .unwrap();
        completion["turn_id"] = json!("turn-3");
        a.event(completion).unwrap();
        let last = a.entries.back().unwrap();
        assert_eq!(last.role, "delivery");
        assert!(last.text.contains("current workspace state not verified"));
        assert!(last.text.contains("L1 low · Local test"));
    }

    #[test]
    fn command_exit_and_output_are_kept_even_when_invocation_succeeded() {
        let mut a = app();
        a.editor.insert("Run tests");
        a.submit();
        a.event(
            json!({"protocol":1,"type":"tool.started","turn_id":"turn-1",
            "tool":"run_command","params":{"command":"cargo test"}}),
        )
        .unwrap();
        a.event(
            json!({"protocol":1,"type":"tool.completed","turn_id":"turn-1",
            "tool":"run_command","success":true,"exit_code":7,
            "output":"stderr:\nassertion failed\u{1b}"}),
        )
        .unwrap();
        let row = a.entries.back().unwrap();
        let action = row.action.as_ref().unwrap();
        assert_eq!(action.exit_code, Some(7));
        assert!(!action.success);
        assert!(row.text.contains("assertion failed"));
        assert!(!row.text.contains('\u{1b}'));
    }
    #[test]
    fn explicit_history_reset_removes_rewound_turns_and_keeps_the_draft() {
        let mut a = app();
        a.session = "history-reset-test".into();
        a.add("user", "Old request", false);
        a.add("assistant", "Old answer", false);
        a.editor.insert("Retained draft");
        a.event(
            json!({"protocol":1,"type":"session.state","session_id":a.session,
            "commands":[],"messages":[],"history_reset":true,"history_notice":"Undone."}),
        )
        .unwrap();
        assert_eq!(a.entries.len(), 1);
        assert_eq!(a.entries[0].text, "Undone.");
        assert_eq!(a.editor.text(), "Retained draft");
    }
    #[test]
    fn a_worker_warning_stays_out_of_the_transcript() {
        let mut app = App {
            lang: "zh".into(),
            ..App::default()
        };
        let raw = "WARNING:aria_code.mcp_client:[MCP:aria-commerce] Handshake failed: MCP server 'aria-commerce' exited before answering (exit 1): could not read the merchant token from Secret Manager (is gcloud signed in?)\n";
        app.event(json!({"protocol":1,"type":"output.delta","text":raw}))
            .unwrap();
        assert!(app.entries.is_empty());
        assert_eq!(
            app.service_notices,
            vec!["商业 · 未连接，没有商家令牌".to_string()]
        );
        let research =
            "WARNING:aria_code.mcp_client:[MCP:apify] Handshake failed: connection refused\n";
        app.event(json!({"protocol":1,"type":"output.delta","text":research}))
            .unwrap();
        assert_eq!(
            app.service_notices,
            vec![
                "商业 · 未连接，没有商家令牌".to_string(),
                "检索 · 未连接".to_string(),
            ]
        );
        app.event(json!({"protocol":1,"type":"output.delta","text":research}))
            .unwrap();
        assert_eq!(
            app.service_notices.len(),
            2,
            "the same service is not listed twice"
        );
        app.event(json!({"protocol":1,"type":"output.delta","text":"INFO:aria_code.mcp_client:started\n"}))
            .unwrap();
        assert!(app.entries.is_empty());
        app.event(json!({"protocol":1,"type":"output.delta","text":"the file has 3 lines\n"}))
            .unwrap();
        assert!(app.entries.back().unwrap().text.contains("3 lines"));
        app.event(
            json!({"protocol":1,"type":"output.delta","text":"see the WARNING: in the log\n"}),
        )
        .unwrap();
        assert!(
            app.entries.iter().any(|e| e.text.contains("WARNING:")),
            "a sentence that mentions a log word stays in the transcript"
        );
    }

    #[test]
    fn update_notice_does_not_change_the_active_turn_or_permissions() {
        let mut a = app();
        a.editor.insert("Inspect my project");
        a.submit();
        a.event(
            json!({"protocol":1,"type":"update.available","turn_id":null,
            "text":"Update available\n v0.138.0 · aria update\u{1b}"}),
        )
        .unwrap();
        assert_eq!(a.turn.as_deref(), Some("turn-1"));
        assert!(a.dialog.is_none());
        assert_eq!(a.update_notice, "Update available v0.138.0 · aria update");
    }
    #[test]
    fn hostile_terminal_controls_are_removed() {
        assert_eq!(safe("a\u{1b}\u{202e}b\n"), "ab\n");
        let mut a = app();
        for _ in 0..40 {
            a.add("output", &"界".repeat(MAX_TEXT), false);
        }
        assert!(a.entries.iter().map(|e| e.text.len()).sum::<usize>() <= MAX_TRANSCRIPT);
    }
}

/// The branch checked out in `dir` or its nearest parent repository, read
/// from `.git/HEAD` without running git. A worktree or submodule's `.git` file
/// points at its real git directory. Detached heads show a short commit.
pub fn git_branch(dir: &std::path::Path) -> String {
    let mut current = Some(dir);
    while let Some(d) = current {
        let dot_git = d.join(".git");
        let git_dir = if dot_git.is_dir() {
            Some(dot_git)
        } else if dot_git.is_file() {
            std::fs::read_to_string(&dot_git).ok().and_then(|text| {
                let target = text.trim().strip_prefix("gitdir:")?.trim().to_owned();
                let target = std::path::PathBuf::from(target);
                Some(if target.is_absolute() {
                    target
                } else {
                    d.join(target)
                })
            })
        } else {
            None
        };
        if let Some(git_dir) = git_dir {
            let head = std::fs::read_to_string(git_dir.join("HEAD")).unwrap_or_default();
            let head = head.trim();
            let name = match head.strip_prefix("ref: refs/heads/") {
                Some(branch) => branch.to_owned(),
                None if head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit()) => {
                    head[..7].to_owned()
                }
                None => String::new(),
            };
            return name.chars().filter(|c| !c.is_control()).take(64).collect();
        }
        current = d.parent();
    }
    String::new()
}

#[cfg(test)]
mod mcp_progress_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_progress_updates_running_action_service_line_and_status() {
        let mut app = App {
            ready: true,
            ..App::default()
        };
        app.editor.insert("index docs");
        assert!(app.submit().is_some());
        app.event(json!({
            "protocol": 1,
            "type": "tool.started",
            "turn_id": "turn-1",
            "tool": "mcp__docs__index",
            "params": {}
        }))
        .unwrap();
        app.event(json!({
            "protocol": 1,
            "type": "mcp.progress",
            "turn_id": "turn-1",
            "server": "docs",
            "tool": "mcp__docs__index",
            "progress_token": "aria-progress-1",
            "progress": 3,
            "total": 10,
            "percent": 30,
            "message": "Indexing"
        }))
        .unwrap();

        let action = app
            .entries
            .iter()
            .rev()
            .find_map(|e| e.action.as_ref())
            .expect("running action");
        assert_eq!(action.tool, "mcp__docs__index");
        assert!(action.service_line.contains("30% (3/10) Indexing"));
        assert!(app.status.contains("mcp__docs__index"));
        assert!(app.status.contains("30%"));
    }
}

#[cfg(test)]
mod branch_tests {
    use super::git_branch;

    #[test]
    fn reads_the_branch_from_the_nearest_repository() {
        let root = std::env::temp_dir().join(format!("aria-branch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        std::fs::create_dir_all(root.join("repo/src/deep")).unwrap();
        std::fs::write(root.join("repo/.git/HEAD"), "ref: refs/heads/feat/boss\n").unwrap();
        assert_eq!(git_branch(&root.join("repo/src/deep")), "feat/boss");
        std::fs::write(
            root.join("repo/.git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(git_branch(&root.join("repo")), "0123456");
        // A worktree's .git file points at its git directory.
        std::fs::create_dir_all(root.join("gitdirs/wt")).unwrap();
        std::fs::write(root.join("gitdirs/wt/HEAD"), "ref: refs/heads/task-7\n").unwrap();
        std::fs::create_dir_all(root.join("wt")).unwrap();
        std::fs::write(
            root.join("wt/.git"),
            format!("gitdir: {}\n", root.join("gitdirs/wt").display()),
        )
        .unwrap();
        assert_eq!(git_branch(&root.join("wt")), "task-7");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn subagent_progress_updates_active_action_and_status() {
        let mut a = super::App {
            ready: true,
            ..super::App::default()
        };
        a.editor.insert("run parallel research");
        assert!(a.submit().is_some());
        a.event(serde_json::json!({
            "protocol": 1,
            "type": "tool.started",
            "turn_id": "turn-1",
            "tool": "spawn_subagent",
            "params": {}
        }))
        .unwrap();
        a.event(serde_json::json!({
            "protocol": 1,
            "type": "subagent.progress",
            "index": 1,
            "total": 3,
            "role": "reviewer",
            "phase": "completed",
            "tool_calls": 2,
            "duration_ms": 420
        }))
        .unwrap();
        assert_eq!(
            a.status,
            "subagent 2/3 (reviewer) completed (2 calls, 420ms)"
        );
        let action = a
            .entries
            .iter()
            .find_map(|e| e.action.as_ref())
            .expect("spawn_subagent action");
        assert_eq!(
            action.service_line,
            "subagent 2/3 (reviewer) completed (2 calls, 420ms)"
        );
    }
}

/// `target` relative to `workspace` when it lies inside it, as typed otherwise.
fn relative_to(target: &str, workspace: &str) -> String {
    let path = std::path::Path::new(target);
    if path.is_absolute() && !workspace.is_empty() {
        if let Ok(rest) = path.strip_prefix(workspace) {
            let rest = rest.to_string_lossy();
            return if rest.is_empty() {
                ".".into()
            } else {
                rest.into_owned()
            };
        }
    }
    target.to_owned()
}
