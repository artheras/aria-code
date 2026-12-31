//! Native Rust MCP (Model Context Protocol) JSON-RPC 2.0 stdio client.

use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Instant,
};

/// Default MCP tool count threshold above which `auto` schema mode switches to lazy loading.
pub const DEFAULT_LAZY_SCHEMA_THRESHOLD: usize = 12;

/// Native lookup tool exposed when MCP lazy schema mode is active.
pub const DESCRIBE_MCP_TOOLS_NAME: &str = "describe_mcp_tools";

/// Controls whether full MCP tool JSON schemas are injected eagerly or hydrated on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpSchemaMode {
    #[default]
    Auto,
    Lazy,
    Eager,
}

impl McpSchemaMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "lazy" | "on-demand" | "on_demand" => Some(Self::Lazy),
            "eager" | "all" | "full" => Some(Self::Eager),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Lazy => "lazy",
            Self::Eager => "eager",
        }
    }
}

/// Workspace/user settings for MCP tool schema loading (`mcp.schemaMode` / `mcp.lazySchemaThreshold`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpSchemaConfig {
    pub schema_mode: McpSchemaMode,
    pub lazy_schema_threshold: usize,
}

impl Default for McpSchemaConfig {
    fn default() -> Self {
        Self {
            schema_mode: McpSchemaMode::Auto,
            lazy_schema_threshold: DEFAULT_LAZY_SCHEMA_THRESHOLD,
        }
    }
}

impl McpSchemaConfig {
    /// Load and merge MCP schema settings from user (`~/.aria-code/settings.json`)
    /// and workspace (`.aria/settings.json`, `.aria/settings.local.json`).
    pub fn load(workspace: &Path) -> Self {
        let mut cfg = Self::default();
        if let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
        {
            cfg.merge_file(&home.join(".aria-code").join("settings.json"));
        }
        cfg.merge_file(&workspace.join(".aria").join("settings.json"));
        cfg.merge_file(&workspace.join(".aria").join("settings.local.json"));
        cfg
    }

    pub fn merge_file(&mut self, path: &Path) {
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let Some(mcp_obj) = val.get("mcp").and_then(Value::as_object) else {
            return;
        };
        if let Some(mode_str) = mcp_obj
            .get("schemaMode")
            .or_else(|| mcp_obj.get("schema_mode"))
            .and_then(Value::as_str)
        {
            if let Some(mode) = McpSchemaMode::parse(mode_str) {
                self.schema_mode = mode;
            }
        }
        if let Some(threshold) = mcp_obj
            .get("lazySchemaThreshold")
            .or_else(|| mcp_obj.get("lazy_schema_threshold"))
            .and_then(Value::as_u64)
        {
            self.lazy_schema_threshold = threshold as usize;
        }
    }

    /// Returns true when lazy MCP schema loading should be used for `mcp_tool_count` tools.
    pub fn should_use_lazy(self, mcp_tool_count: usize) -> bool {
        match self.schema_mode {
            McpSchemaMode::Eager => false,
            McpSchemaMode::Lazy => mcp_tool_count > 0,
            McpSchemaMode::Auto => mcp_tool_count > self.lazy_schema_threshold,
        }
    }
}

/// Raw progress update parsed from an MCP `notifications/progress` JSON-RPC notification.
#[derive(Debug, Clone, PartialEq)]
pub struct McpProgressUpdate {
    pub progress_token: String,
    pub progress: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
}

/// Enriched progress event emitted during a long-running MCP `tools/call`.
#[derive(Debug, Clone, PartialEq)]
pub struct McpProgressEvent {
    pub server: String,
    pub tool: String,
    pub progress_token: String,
    pub progress: f64,
    pub total: Option<f64>,
    pub message: Option<String>,
}

impl McpProgressEvent {
    pub fn percent(&self) -> Option<u8> {
        let total = self.total?;
        if !total.is_finite() || total <= 0.0 || !self.progress.is_finite() {
            return None;
        }
        let pct = ((self.progress / total) * 100.0).round().clamp(0.0, 100.0);
        Some(pct as u8)
    }

    #[allow(dead_code)]
    pub fn format_summary(&self) -> String {
        fn fmt_num(v: f64) -> String {
            if v.fract().abs() < 1e-9 {
                format!("{}", v as i64)
            } else {
                format!("{v:.1}")
            }
        }
        let mut parts = Vec::new();
        if let Some(pct) = self.percent() {
            if let Some(total) = self.total {
                parts.push(format!(
                    "{pct}% ({}/{})",
                    fmt_num(self.progress),
                    fmt_num(total)
                ));
            } else {
                parts.push(format!("{pct}%"));
            }
        } else if let Some(total) = self.total {
            parts.push(format!("{}/{}", fmt_num(self.progress), fmt_num(total)));
        } else {
            parts.push(fmt_num(self.progress));
        }
        if let Some(msg) = self
            .message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            parts.push(msg.to_owned());
        }
        parts.join(" ")
    }

    pub fn to_protocol_event(&self, turn_id: Option<&str>) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("protocol".into(), json!(1));
        obj.insert("type".into(), json!("mcp.progress"));
        if let Some(tid) = turn_id {
            obj.insert("turn_id".into(), json!(tid));
        }
        obj.insert("server".into(), json!(self.server));
        obj.insert("tool".into(), json!(self.tool));
        obj.insert("progress_token".into(), json!(self.progress_token));
        obj.insert("progress".into(), json!(self.progress));
        if let Some(total) = self.total {
            obj.insert("total".into(), json!(total));
        }
        if let Some(pct) = self.percent() {
            obj.insert("percent".into(), json!(pct));
        }
        if let Some(msg) = self.message.as_deref().filter(|m| !m.trim().is_empty()) {
            obj.insert("message".into(), json!(msg));
        }
        Value::Object(obj)
    }
}

/// Parse an MCP `notifications/progress` JSON-RPC message if present.
pub fn parse_progress_notification(msg: &Value) -> Option<McpProgressUpdate> {
    if msg.get("method").and_then(Value::as_str) != Some("notifications/progress") {
        return None;
    }
    let params = msg.get("params")?.as_object()?;
    let progress_token = match params.get("progressToken")? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let progress = params.get("progress")?.as_f64()?;
    let total = params.get("total").and_then(Value::as_f64);
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(McpProgressUpdate {
        progress_token,
        progress,
        total,
        message,
    })
}

fn next_progress_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("aria-progress-{n}")
}

type ProgressSink = Arc<dyn Fn(&McpProgressEvent) + Send + Sync>;

thread_local! {
    static MCP_PROGRESS_SINK: std::cell::RefCell<Option<ProgressSink>> =
        const { std::cell::RefCell::new(None) };
}

struct ProgressSinkReset(Option<ProgressSink>);

impl Drop for ProgressSinkReset {
    fn drop(&mut self) {
        MCP_PROGRESS_SINK.with(|cell| {
            *cell.borrow_mut() = self.0.take();
        });
    }
}

/// Register a thread-local sink to receive live MCP `notifications/progress` events.
pub fn with_progress_sink<T>(
    sink: Arc<dyn Fn(&McpProgressEvent) + Send + Sync>,
    f: impl FnOnce() -> T,
) -> T {
    let prev = MCP_PROGRESS_SINK.with(|cell| cell.borrow_mut().replace(sink));
    let _reset = ProgressSinkReset(prev);
    f()
}

pub fn emit_progress_event(event: &McpProgressEvent) {
    let sink = MCP_PROGRESS_SINK.with(|cell| cell.borrow().clone());
    if let Some(sink) = sink {
        sink(event);
    }
}

static HYDRATED_MCP_SCHEMAS: OnceLock<Mutex<HashMap<PathBuf, HashSet<String>>>> = OnceLock::new();

fn hydrated_workspace_key(workspace: &Path) -> PathBuf {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
}

/// Load the set of MCP tool schemas already hydrated during this session for `workspace`.
pub fn load_session_hydrated_tools(workspace: &Path) -> HashSet<String> {
    let key = hydrated_workspace_key(workspace);
    HYDRATED_MCP_SCHEMAS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned())
        .unwrap_or_default()
}

/// Persist the session's hydrated MCP tool names for `workspace` so they stay cached across turns.
pub fn save_session_hydrated_tools(workspace: &Path, hydrated: &HashSet<String>) {
    let key = hydrated_workspace_key(workspace);
    if let Ok(mut map) = HYDRATED_MCP_SCHEMAS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        map.insert(key, hydrated.clone());
    }
}

#[cfg(test)]
pub fn clear_session_hydrated_tools(workspace: &Path) {
    let key = hydrated_workspace_key(workspace);
    if let Ok(mut map) = HYDRATED_MCP_SCHEMAS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        map.remove(&key);
    }
}

/// OpenAI-style function tool schema for `describe_mcp_tools`.
pub fn describe_mcp_tools_schema() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": DESCRIBE_MCP_TOOLS_NAME,
            "description": "Load full JSON parameter schemas for specific MCP tools on demand. Call this when an MCP tool appears in the compact [MCP Tool Catalog] and you need its full arguments schema before calling it.",
            "parameters": {
                "type": "object",
                "properties": {
                    "names": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Exact exposed MCP tool names (e.g. mcp__server__tool) or short tool names to hydrate."
                    },
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive keyword filter matching MCP tool name, server name, or description."
                    },
                    "server": {
                        "type": "string",
                        "description": "Optional MCP server name filter."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of tool schemas to return (default 8, max 20)."
                    }
                }
            }
        }
    })
}

pub struct McpStdioClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: AtomicU64,
}

impl McpStdioClient {
    pub fn spawn(program: &str, args: &[&str]) -> Result<Self, String> {
        let arg_strings: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        Self::spawn_with_env(program, &arg_strings, &HashMap::new())
    }

    pub fn spawn_with_env(
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(program);
        if !super::sandbox::inherit_secrets_from_env() {
            super::sandbox::strip_sensitive_env(&mut cmd);
        }
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn MCP server `{program}`: {e}"))?;
        let stdin = child.stdin.take().ok_or("Missing MCP stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("Missing MCP stdout")?);
        let mut client = Self {
            child,
            stdin,
            stdout,
            next_id: AtomicU64::new(1),
        };
        client.initialize()?;
        Ok(client)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with_progress(method, params, None, |_| {})
    }

    fn request_with_progress(
        &mut self,
        method: &str,
        params: Value,
        expected_token: Option<&str>,
        mut on_progress: impl FnMut(McpProgressUpdate),
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = format_jsonrpc_request(id, method, params);
        let line = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("MCP write failed: {e}"))?;

        let mut buf = String::new();
        loop {
            buf.clear();
            let n = self
                .stdout
                .read_line(&mut buf)
                .map_err(|e| format!("MCP read failed: {e}"))?;
            if n == 0 {
                return Err("MCP server closed stdout".into());
            }
            let Ok(resp) = serde_json::from_str::<Value>(&buf) else {
                continue;
            };
            if let Some(update) = parse_progress_notification(&resp) {
                if expected_token.is_none_or(|tok| tok == update.progress_token) {
                    on_progress(update);
                }
                continue;
            }
            if resp.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = resp.get("error") {
                    return Err(format!("MCP error: {err}"));
                }
                return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    fn initialize(&mut self) -> Result<(), String> {
        let _ = self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "aria-native", "version": env!("CARGO_PKG_VERSION") }
            }),
        )?;
        let notif = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let line = serde_json::to_string(&notif).map_err(|e| e.to_string())?;
        let _ = self.stdin.write_all(line.as_bytes());
        let _ = self.stdin.write_all(b"\n");
        let _ = self.stdin.flush();
        Ok(())
    }

    pub fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        let res = self.request("tools/list", json!({}))?;
        Ok(res
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn list_skills(&mut self) -> Result<Vec<Value>, String> {
        let mut merged = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Ok(res) = self.request("skills/list", json!({})) {
            if let Some(arr) = res.get("skills").and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        if seen.insert(name.to_owned()) {
                            merged.push(item.clone());
                        }
                    }
                }
            }
        }
        if let Ok(res) = self.request("prompts/list", json!({})) {
            if let Some(arr) = res.get("prompts").and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        if seen.insert(name.to_owned()) {
                            merged.push(json!({
                                "name": name,
                                "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
                            }));
                        }
                    }
                }
            }
        }
        Ok(merged)
    }

    pub fn get_skill(&mut self, name: &str) -> Result<(String, String), String> {
        if let Ok(res) = self.request("skills/get", json!({ "name": name })) {
            if let Some(content) = res.get("content").and_then(Value::as_str) {
                let desc = res
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                return Ok((desc, content.to_owned()));
            }
        }
        let res = self.request("prompts/get", json!({ "name": name }))?;
        extract_prompt_skill_body(&res)
    }

    #[allow(dead_code)]
    #[allow(dead_code)]
    #[allow(dead_code)]
    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.call_tool_with_progress(name, arguments, |_| {})
    }

    pub fn call_tool_with_progress(
        &mut self,
        name: &str,
        arguments: Value,
        on_progress: impl FnMut(McpProgressUpdate),
    ) -> Result<Value, String> {
        let token = next_progress_token();
        self.request_with_progress(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
                "_meta": { "progressToken": token }
            }),
            Some(&token),
            on_progress,
        )
    }
}

impl Drop for McpStdioClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const MCP_HEADER_ENV_PREFIX: &str = "MCP_HEADER:";

pub fn is_remote_http_url(command: &str) -> bool {
    let trimmed = command.trim();
    trimmed.starts_with("http://") || trimmed.starts_with("https://")
}

/// Extract `(description, text_body)` from a standard MCP `prompts/get` result.
fn extract_prompt_skill_body(res: &Value) -> Result<(String, String), String> {
    let desc = res
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut chunks = Vec::new();
    if let Some(msgs) = res.get("messages").and_then(Value::as_array) {
        for m in msgs {
            if let Some(s) = m.get("content").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    chunks.push(s.to_owned());
                }
            } else if let Some(s) = m
                .get("content")
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
            {
                if !s.trim().is_empty() {
                    chunks.push(s.to_owned());
                }
            }
        }
    }
    if chunks.is_empty() {
        return Err("MCP skill/prompt returned empty content".into());
    }
    Ok((desc, chunks.join("\n\n")))
}

/// Parse either plain JSON-RPC or Streamable HTTP SSE (`data: {...}`) response body,
/// invoking `on_progress` for any matching `notifications/progress` events along the way.
pub fn parse_http_jsonrpc_body_with_progress(
    body: &str,
    expected_id: u64,
    expected_token: Option<&str>,
    mut on_progress: impl FnMut(McpProgressUpdate),
) -> Result<Value, String> {
    let trimmed = body.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(err) = val.get("error") {
            return Err(format!("MCP HTTP error: {err}"));
        }
        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
    }
    for line in trimmed.lines() {
        let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload) {
            if let Some(update) = parse_progress_notification(&val) {
                if expected_token.is_none_or(|tok| tok == update.progress_token) {
                    on_progress(update);
                }
                continue;
            }
            if val.get("id").and_then(Value::as_u64) == Some(expected_id)
                || (val.get("method").is_none()
                    && (val.get("result").is_some() || val.get("error").is_some()))
            {
                if let Some(err) = val.get("error") {
                    return Err(format!("MCP HTTP SSE error: {err}"));
                }
                return Ok(val.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
    Err("Unparseable MCP HTTP response body".into())
}

/// Parse either plain JSON-RPC or Streamable HTTP SSE (`data: {...}`) response body.
#[allow(dead_code)]
pub fn parse_http_jsonrpc_body(body: &str, expected_id: u64) -> Result<Value, String> {
    parse_http_jsonrpc_body_with_progress(body, expected_id, None, |_| {})
}

/// Native Rust Streamable HTTP MCP JSON-RPC 2.0 client (zero local Python required).
pub struct McpHttpClient {
    url: String,
    headers: HashMap<String, String>,
    session_id: Option<String>,
    next_id: AtomicU64,
}

impl McpHttpClient {
    pub fn connect(url: &str, headers: &HashMap<String, String>) -> Result<Self, String> {
        let mut client = Self {
            url: url.trim().to_owned(),
            headers: headers.clone(),
            session_id: None,
            next_id: AtomicU64::new(1),
        };
        client.initialize()?;
        Ok(client)
    }

    fn refresh_bearer_token(&mut self) -> bool {
        let Ok(cmd) = std::env::var("ARIA_MCP_TOKEN_CMD") else {
            return false;
        };
        let cmd = cmd.trim();
        if cmd.is_empty() || cmd.contains('\0') {
            return false;
        }
        let output = if cfg!(windows) {
            Command::new("cmd").args(["/C", cmd]).output()
        } else {
            Command::new("sh").args(["-c", cmd]).output()
        };
        let Ok(out) = output else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let token = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if token.is_empty() {
            return false;
        }
        let header_val = if token.starts_with("Bearer ") {
            token
        } else {
            format!("Bearer {token}")
        };
        self.headers.insert("Authorization".into(), header_val);
        true
    }

    fn send_once(&mut self, payload: &[u8]) -> Result<(u16, String), String> {
        let mut req = ureq::post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(sid) = &self.session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        match req.send(payload) {
            Ok(mut resp) => {
                if let Some(sid) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|h| h.to_str().ok())
                {
                    self.session_id = Some(sid.to_owned());
                }
                let status = resp.status().as_u16();
                let body = resp
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| format!("MCP HTTP read failed: {e}"))?;
                Ok((status, body))
            }
            Err(ureq::Error::StatusCode(code)) => Ok((code, String::new())),
            Err(e) => Err(format!("MCP HTTP request failed: {e}")),
        }
    }

    fn send_and_parse_with_progress(
        &mut self,
        payload: &[u8],
        expected_id: u64,
        expected_token: Option<&str>,
        on_progress: &mut impl FnMut(McpProgressUpdate),
    ) -> Result<(u16, Option<Value>), String> {
        let mut req = ureq::post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(sid) = &self.session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        match req.send(payload) {
            Ok(mut resp) => {
                if let Some(sid) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|h| h.to_str().ok())
                {
                    self.session_id = Some(sid.to_owned());
                }
                let status = resp.status().as_u16();
                if status >= 400 {
                    return Ok((status, None));
                }
                let is_sse = resp
                    .headers()
                    .get("content-type")
                    .and_then(|h| h.to_str().ok())
                    .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
                if is_sse {
                    let mut reader = BufReader::new(resp.body_mut().as_reader());
                    let mut line = String::new();
                    loop {
                        line.clear();
                        let n = reader
                            .read_line(&mut line)
                            .map_err(|e| format!("MCP HTTP SSE read failed: {e}"))?;
                        if n == 0 {
                            return Err("Unparseable MCP HTTP response body".into());
                        }
                        let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else {
                            continue;
                        };
                        if data.is_empty() || data == "[DONE]" {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(data) else {
                            continue;
                        };
                        if let Some(update) = parse_progress_notification(&val) {
                            if expected_token.is_none_or(|tok| tok == update.progress_token) {
                                on_progress(update);
                            }
                            continue;
                        }
                        if val.get("id").and_then(Value::as_u64) == Some(expected_id)
                            || (val.get("method").is_none()
                                && (val.get("result").is_some() || val.get("error").is_some()))
                        {
                            if let Some(err) = val.get("error") {
                                return Err(format!("MCP HTTP SSE error: {err}"));
                            }
                            return Ok((
                                status,
                                Some(val.get("result").cloned().unwrap_or(Value::Null)),
                            ));
                        }
                    }
                }
                let body = resp
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| format!("MCP HTTP read failed: {e}"))?;
                let parsed = parse_http_jsonrpc_body_with_progress(
                    &body,
                    expected_id,
                    expected_token,
                    on_progress,
                )?;
                Ok((status, Some(parsed)))
            }
            Err(ureq::Error::StatusCode(code)) => Ok((code, None)),
            Err(e) => Err(format!("MCP HTTP request failed: {e}")),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with_progress(method, params, None, |_| {})
    }

    fn request_with_progress(
        &mut self,
        method: &str,
        params: Value,
        expected_token: Option<&str>,
        mut on_progress: impl FnMut(McpProgressUpdate),
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = format_jsonrpc_request(id, method, params);
        let payload = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        let backoff_ms = [100_u64, 200_u64];
        let mut refreshed = false;

        for attempt in 0..=backoff_ms.len() {
            match self.send_and_parse_with_progress(
                payload.as_bytes(),
                id,
                expected_token,
                &mut on_progress,
            ) {
                Ok((401, _)) if !refreshed && self.refresh_bearer_token() => {
                    refreshed = true;
                    continue;
                }
                Ok((code, _)) if code >= 500 && attempt < backoff_ms.len() => {
                    std::thread::sleep(std::time::Duration::from_millis(backoff_ms[attempt]));
                    continue;
                }
                Ok((code, _)) if code >= 400 => {
                    return Err(format!("MCP HTTP error status {code}"));
                }
                Ok((_, Some(result))) => return Ok(result),
                Ok((_, None)) => return Err("Empty MCP HTTP response".into()),
                Err(_err) if attempt < backoff_ms.len() => {
                    std::thread::sleep(std::time::Duration::from_millis(backoff_ms[attempt]));
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        Err("MCP HTTP request exhausted retries".into())
    }

    fn initialize(&mut self) -> Result<(), String> {
        let _ = self.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "aria-native", "version": env!("CARGO_PKG_VERSION") }
            }),
        )?;
        let notif = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {}
        });
        if let Ok(payload) = serde_json::to_vec(&notif) {
            let _ = self.send_once(&payload);
        }
        Ok(())
    }

    pub fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        let res = self.request("tools/list", json!({}))?;
        Ok(res
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn list_skills(&mut self) -> Result<Vec<Value>, String> {
        let mut merged = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if let Ok(res) = self.request("skills/list", json!({})) {
            if let Some(arr) = res.get("skills").and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        if seen.insert(name.to_owned()) {
                            merged.push(item.clone());
                        }
                    }
                }
            }
        }
        if let Ok(res) = self.request("prompts/list", json!({})) {
            if let Some(arr) = res.get("prompts").and_then(Value::as_array) {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        if seen.insert(name.to_owned()) {
                            merged.push(json!({
                                "name": name,
                                "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
                            }));
                        }
                    }
                }
            }
        }
        Ok(merged)
    }

    pub fn get_skill(&mut self, name: &str) -> Result<(String, String), String> {
        if let Ok(res) = self.request("skills/get", json!({ "name": name })) {
            if let Some(content) = res.get("content").and_then(Value::as_str) {
                let desc = res
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                return Ok((desc, content.to_owned()));
            }
        }
        let res = self.request("prompts/get", json!({ "name": name }))?;
        extract_prompt_skill_body(&res)
    }

    #[allow(dead_code)]
    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.call_tool_with_progress(name, arguments, |_| {})
    }

    pub fn call_tool_with_progress(
        &mut self,
        name: &str,
        arguments: Value,
        on_progress: impl FnMut(McpProgressUpdate),
    ) -> Result<Value, String> {
        let token = next_progress_token();
        self.request_with_progress(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
                "_meta": { "progressToken": token }
            }),
            Some(&token),
            on_progress,
        )
    }
}

/// Unified native Rust MCP client supporting both local stdio and remote Streamable HTTP.
pub enum McpClient {
    Stdio(McpStdioClient),
    Http(McpHttpClient),
}

impl McpClient {
    pub fn connect(cfg: &McpServerConfig) -> Result<Self, String> {
        if is_remote_http_url(&cfg.command) {
            let headers: HashMap<String, String> = cfg
                .env
                .iter()
                .filter_map(|(k, v)| {
                    k.strip_prefix(MCP_HEADER_ENV_PREFIX)
                        .map(|name| (name.to_owned(), v.clone()))
                })
                .collect();
            Ok(Self::Http(McpHttpClient::connect(&cfg.command, &headers)?))
        } else {
            Ok(Self::Stdio(McpStdioClient::spawn_with_env(
                &cfg.command,
                &cfg.args,
                &cfg.env,
            )?))
        }
    }

    pub fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        match self {
            Self::Stdio(c) => c.list_tools(),
            Self::Http(c) => c.list_tools(),
        }
    }

    pub fn list_skills(&mut self) -> Result<Vec<Value>, String> {
        match self {
            Self::Stdio(c) => c.list_skills(),
            Self::Http(c) => c.list_skills(),
        }
    }

    pub fn get_skill(&mut self, name: &str) -> Result<(String, String), String> {
        match self {
            Self::Stdio(c) => c.get_skill(name),
            Self::Http(c) => c.get_skill(name),
        }
    }

    #[allow(dead_code)]
    pub fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.call_tool_with_progress(name, arguments, |_| {})
    }

    pub fn call_tool_with_progress(
        &mut self,
        name: &str,
        arguments: Value,
        on_progress: impl FnMut(McpProgressUpdate),
    ) -> Result<Value, String> {
        match self {
            Self::Stdio(c) => c.call_tool_with_progress(name, arguments, on_progress),
            Self::Http(c) => c.call_tool_with_progress(name, arguments, on_progress),
        }
    }
}

/// Format a JSON-RPC 2.0 request line for MCP callers.
pub fn format_jsonrpc_request(id: u64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

fn is_on_demand_json(cfg: &Value) -> bool {
    cfg.get("onDemand").and_then(Value::as_bool) == Some(true)
        || cfg
            .get("startup_mode")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("on_demand") || s.eq_ignore_ascii_case("lazy"))
}

fn is_on_demand_cfg(cfg: &McpServerConfig) -> bool {
    cfg.env
        .get("ARIA_MCP_ON_DEMAND")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn insert_mcp_entry(name: &str, cfg: &Value, out: &mut HashMap<String, McpServerConfig>) {
    if name.trim().is_empty() {
        return;
    }
    let on_demand = is_on_demand_json(cfg);
    if let Some(url) = cfg.get("url").and_then(Value::as_str) {
        if is_remote_http_url(url) {
            let mut env = HashMap::new();
            if let Some(headers) = cfg.get("headers").and_then(Value::as_object) {
                for (k, v) in headers {
                    if let Some(s) = v.as_str() {
                        env.insert(format!("{MCP_HEADER_ENV_PREFIX}{k}"), s.to_owned());
                    }
                }
            }
            if on_demand {
                env.insert("ARIA_MCP_ON_DEMAND".into(), "1".into());
            }
            out.insert(
                name.to_owned(),
                McpServerConfig {
                    name: name.to_owned(),
                    command: url.trim().to_owned(),
                    args: Vec::new(),
                    env,
                },
            );
            return;
        }
    }
    let Some(command) = cfg.get("command").and_then(Value::as_str) else {
        return;
    };
    if command.trim().is_empty() {
        return;
    }
    let args = cfg
        .get("args")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut env: HashMap<String, String> = cfg
        .get("env")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    if on_demand {
        env.insert("ARIA_MCP_ON_DEMAND".into(), "1".into());
    }
    out.insert(
        name.to_owned(),
        McpServerConfig {
            name: name.to_owned(),
            command: command.to_owned(),
            args,
            env,
        },
    );
}

fn parse_mcp_file(path: &Path, out: &mut HashMap<String, McpServerConfig>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    if let Some(servers) = val.get("mcpServers").and_then(Value::as_object) {
        for (name, cfg) in servers {
            insert_mcp_entry(name, cfg, out);
        }
    }
    if let Some(servers) = val.get("servers").and_then(Value::as_array) {
        for cfg in servers {
            if let Some(name) = cfg.get("name").and_then(Value::as_str) {
                insert_mcp_entry(name, cfg, out);
            }
        }
    }
}

pub fn load_mcp_server_configs_with_notice(
    workspace: &Path,
) -> (Vec<McpServerConfig>, Option<String>) {
    let mut map = HashMap::new();
    let mut skipped_notice = None;
    if !cfg!(test) {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let h = Path::new(&home);
            parse_mcp_file(&h.join(".arthera").join("mcp_servers.json"), &mut map);
            parse_mcp_file(&h.join(".aria").join("mcp_servers.json"), &mut map);
            parse_mcp_file(&h.join(".aria").join("mcp.json"), &mut map);
        }
    }
    match crate::engine::trust::check_workspace_config_trust(
        workspace,
        crate::engine::trust::WorkspaceConfigKind::Mcp,
    ) {
        crate::engine::trust::TrustState::Missing => {}
        crate::engine::trust::TrustState::Trusted { .. } => {
            parse_mcp_file(&workspace.join(".mcp.json"), &mut map);
        }
        crate::engine::trust::TrustState::Untrusted { .. } => {
            skipped_notice = Some(
                "Skipped untrusted workspace .mcp.json (run `/mcp trust` or pass --trust-workspace-config)".to_owned(),
            );
        }
        crate::engine::trust::TrustState::Changed { .. } => {
            skipped_notice = Some(
                "Skipped modified workspace .mcp.json whose content hash changed (run `/mcp trust` or pass --trust-workspace-config)".to_owned(),
            );
        }
    }
    if !cfg!(test) {
        for srv in discover_ecosystem_mcp_servers(workspace) {
            map.entry(srv.name.clone()).or_insert(srv);
        }
    }
    let mut list: Vec<McpServerConfig> = map.into_values().collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    (list, skipped_notice)
}

pub fn load_mcp_server_configs(workspace: &Path) -> Vec<McpServerConfig> {
    load_mcp_server_configs_with_notice(workspace).0
}

fn venv_bin_path(root: &Path, bin_name: &str) -> Option<PathBuf> {
    let unix = root.join(".venv").join("bin").join(bin_name);
    if unix.is_file() {
        return Some(unix);
    }
    let win_exe = root
        .join(".venv")
        .join("Scripts")
        .join(format!("{bin_name}.exe"));
    if win_exe.is_file() {
        return Some(win_exe);
    }
    let win = root.join(".venv").join("Scripts").join(bin_name);
    if win.is_file() {
        return Some(win);
    }
    None
}

fn venv_python_path(root: &Path) -> Option<PathBuf> {
    venv_bin_path(root, "python").or_else(|| venv_bin_path(root, "python3"))
}

fn build_python_service_config(
    name: &str,
    root: &Path,
    venv_bin: &str,
    src_dir: &Path,
    module: &str,
    entry_file: &Path,
) -> Option<McpServerConfig> {
    if let Some(bin) = venv_bin_path(root, venv_bin) {
        return Some(McpServerConfig {
            name: name.into(),
            command: bin.to_string_lossy().into_owned(),
            args: Vec::new(),
            env: HashMap::new(),
        });
    }
    if !entry_file.is_file() {
        return None;
    }
    if let Some(py) = venv_python_path(root) {
        return Some(McpServerConfig {
            name: name.into(),
            command: py.to_string_lossy().into_owned(),
            args: vec!["-I".into(), "-m".into(), module.into()],
            env: HashMap::new(),
        });
    }
    let mut env = HashMap::new();
    env.insert("PYTHONPATH".into(), src_dir.to_string_lossy().into_owned());
    Some(McpServerConfig {
        name: name.into(),
        command: "python3".into(),
        args: vec!["-m".into(), module.into()],
        env,
    })
}

/// Detect sibling Arthera ecosystem MCP servers (`quant_engine`, `commerce`, `erp-service`,
/// `financial-service`, `healthcare-service`, `aria-logistics`).
pub fn discover_ecosystem_mcp_servers(workspace: &Path) -> Vec<McpServerConfig> {
    let mut found = Vec::new();
    let base = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let Some(parent) = base.parent() else {
        return found;
    };

    let arthera = parent.join("Arthera");
    let quant_mcp = arthera
        .join("packages")
        .join("quant_engine")
        .join("mcp_server.py");
    if quant_mcp.is_file() {
        let mut env = HashMap::new();
        env.insert("PYTHONPATH".into(), arthera.to_string_lossy().into_owned());
        found.push(McpServerConfig {
            name: "arthera-quant".into(),
            command: "python3".into(),
            args: vec![quant_mcp.to_string_lossy().into_owned()],
            env,
        });
    }

    let commerce_mcp = arthera
        .join("packages")
        .join("commerce_mcp_server")
        .join("server.py");
    if commerce_mcp.is_file() {
        let mut env = HashMap::new();
        env.insert(
            "PYTHONPATH".into(),
            arthera.join("packages").to_string_lossy().into_owned(),
        );
        found.push(McpServerConfig {
            name: "arthera-commerce".into(),
            command: "python3".into(),
            args: vec![commerce_mcp.to_string_lossy().into_owned()],
            env,
        });
    }

    let erp_root = parent.join("erp-service");
    let erp_src = erp_root.join("src");
    let erp_mcp = erp_src.join("erp_service").join("mcp_server.py");
    if let Some(cfg) = build_python_service_config(
        "erp-service",
        &erp_root,
        "erp-service-mcp",
        &erp_src,
        "erp_service.mcp_server",
        &erp_mcp,
    ) {
        found.push(cfg);
    }

    // `artheras/financial-service`: read-only finance (`arthera-finance`) and
    // separate paper/trading server (`arthera-trading`). Prefer `<workspace>/services/financial-service`
    // or sibling `../financial-service` using isolated `python -I -m ...` or venv entrypoint.
    // Never hardcode FINANCIAL_SERVICE_NETWORK or FINANCIAL_SERVICE_BROKERS_ENABLED here.
    let fin_candidates = [
        base.join("services").join("financial-service"),
        parent.join("financial-service"),
    ];
    for fin_root in &fin_candidates {
        let fin_src = fin_root.join("src");
        let fin_server_py = fin_src.join("arthera_finance").join("server.py");
        if let Some(cfg) = build_python_service_config(
            "arthera-finance",
            fin_root,
            "arthera-financial-service",
            &fin_src,
            "arthera_finance.server",
            &fin_server_py,
        ) {
            found.push(cfg);
            let trading_server_py = fin_src.join("arthera_finance").join("trading_server.py");
            if let Some(tcfg) = build_python_service_config(
                "arthera-trading",
                fin_root,
                "arthera-trading",
                &fin_src,
                "arthera_finance.trading_server",
                &trading_server_py,
            ) {
                found.push(tcfg);
            }
            break;
        }
    }

    // `artheras/arthera-doc-studio`: Tier-2 high-fidelity Office + LibreOffice/Poppler visual QA.
    let doc_candidates = [
        base.join("services").join("arthera-doc-studio"),
        parent.join("arthera-doc-studio"),
    ];
    for doc_root in &doc_candidates {
        let doc_src = doc_root.join("src");
        let doc_server_py = doc_src.join("arthera_doc_studio").join("server.py");
        if let Some(cfg) = build_python_service_config(
            "arthera-doc-studio",
            doc_root,
            "arthera-doc-studio",
            &doc_src,
            "arthera_doc_studio.server",
            &doc_server_py,
        ) {
            found.push(cfg);
            break;
        }
    }

    // `artheras/career-service`: Career Copilot (resume parsing, JD matching, SQLite tracking).
    let career_candidates = [
        base.join("services").join("career-service"),
        base.join("services").join("arthera-career"),
        parent.join("career-service"),
        parent.join("arthera-career"),
    ];
    for career_root in &career_candidates {
        let career_src = career_root.join("src");
        let career_server_py = career_src.join("arthera_career").join("server.py");
        if let Some(cfg) = build_python_service_config(
            "arthera-career",
            career_root,
            "arthera-career",
            &career_src,
            "arthera_career.server",
            &career_server_py,
        ) {
            found.push(cfg);
            break;
        }
    }

    // `artheras/healthcare-service`: biomedical literature & evidence over MCP.
    let hc_root = parent.join("healthcare-service");
    let hc_src = hc_root.join("src");
    let hc_server_py = hc_src.join("aria_healthcare").join("server.py");
    if let Some(cfg) = build_python_service_config(
        "aria-healthcare",
        &hc_root,
        "aria-healthcare",
        &hc_src,
        "aria_healthcare.server",
        &hc_server_py,
    ) {
        found.push(cfg);
    }

    // `artheras/aria-plugins` creative-media plugin: Figma, Canva, OpenAI Images, Kling, Runway.
    let creative_py = parent
        .join("aria-plugins")
        .join("plugins")
        .join("creative-media")
        .join("python");
    let creative_mcp = creative_py.join("aria_creative").join("mcp_server.py");
    if creative_mcp.is_file() {
        let mut env = HashMap::new();
        env.insert(
            "PYTHONPATH".into(),
            creative_py.to_string_lossy().into_owned(),
        );
        found.push(McpServerConfig {
            name: "aria-creative-media".into(),
            command: "python3".into(),
            args: vec!["-m".into(), "aria_creative.mcp_server".into()],
            env,
        });
    }

    // Isolated browser & macOS Computer Use MCP service (`aria-computer-use`),
    // backed by the first-class Node.js/TypeScript Playwright server + macOS bridge.
    // Never hardcode ARIA_COMPUTER_ORIGINS here; the host explicitly authorizes origins.
    let mut cu_candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cli) = std::env::var("ARIA_COMPUTER_USE_CLI") {
        let trimmed = cli.trim();
        if !trimmed.is_empty() {
            cu_candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(dir) = std::env::var("ARIA_COMPUTER_USE_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            cu_candidates.push(PathBuf::from(trimmed).join("dist").join("cli.js"));
        }
    }
    if let Some(parent) = base.parent() {
        cu_candidates.push(parent.join("aria-computer-use").join("dist").join("cli.js"));
    }
    cu_candidates.push(
        base.join("services")
            .join("aria-computer-use")
            .join("dist")
            .join("cli.js"),
    );
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            cu_candidates.push(
                exe_dir
                    .join("_internal")
                    .join("services")
                    .join("aria-computer-use")
                    .join("dist")
                    .join("cli.js"),
            );
            cu_candidates.push(
                exe_dir
                    .join("services")
                    .join("aria-computer-use")
                    .join("dist")
                    .join("cli.js"),
            );
            if let Some(root_dir) = exe_dir.parent() {
                cu_candidates.push(
                    root_dir
                        .join("_internal")
                        .join("services")
                        .join("aria-computer-use")
                        .join("dist")
                        .join("cli.js"),
                );
            }
        }
    }
    if let Some(ts_cu_cli) = cu_candidates.into_iter().find(|p| p.is_file()) {
        found.push(McpServerConfig {
            name: "aria-computer-use".into(),
            command: "node".into(),
            args: vec![ts_cu_cli.to_string_lossy().into_owned()],
            env: HashMap::new(),
        });
    }

    let bots_root = base.join("services").join("aria-bots");
    let bots_mcp = bots_root
        .join("src")
        .join("aria_bots")
        .join("erp_logistics.py");
    if bots_mcp.is_file() {
        let mut env = HashMap::new();
        env.insert(
            "PYTHONPATH".into(),
            bots_root.join("src").to_string_lossy().into_owned(),
        );
        found.push(McpServerConfig {
            name: "aria-logistics".into(),
            command: "python3".into(),
            args: vec![bots_mcp.to_string_lossy().into_owned()],
            env,
        });
    }

    found
}

/// Zero-clone `uvx` MCP server entries for published Arthera ecosystem services.
/// Never hardcodes `FINANCIAL_SERVICE_NETWORK` or `FINANCIAL_SERVICE_BROKERS_ENABLED`.
pub fn ecosystem_uvx_mcp_configs() -> Vec<McpServerConfig> {
    vec![
        McpServerConfig {
            name: "arthera-finance".into(),
            command: "uvx".into(),
            args: vec![
                "--from".into(),
                "git+https://github.com/artheras/financial-service.git".into(),
                "arthera-financial-service".into(),
            ],
            env: HashMap::new(),
        },
        McpServerConfig {
            name: "aria-healthcare".into(),
            command: "uvx".into(),
            args: vec![
                "--from".into(),
                "git+https://github.com/artheras/healthcare-service.git".into(),
                "aria-healthcare".into(),
            ],
            env: HashMap::new(),
        },
        McpServerConfig {
            name: "erp-service".into(),
            command: "uvx".into(),
            args: vec![
                "--from".into(),
                "git+https://github.com/artheras/erp-service.git".into(),
                "erp-service-mcp".into(),
            ],
            env: HashMap::new(),
        },
    ]
}

/// Merge discovered or specified MCP server configs into `<workspace>/.mcp.json`.
pub fn write_workspace_mcp_json(
    workspace: &Path,
    servers: &[McpServerConfig],
) -> Result<usize, String> {
    let path = workspace.join(".mcp.json");
    let mut root: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .filter(|v: &Value| v.is_object())
        .unwrap_or_else(|| json!({ "mcpServers": {} }));
    let obj = root
        .as_object_mut()
        .ok_or("Invalid .mcp.json root object")?;
    let entry = obj.entry("mcpServers").or_insert_with(|| json!({}));
    if !entry.is_object() {
        *entry = json!({});
    }
    let map = entry.as_object_mut().ok_or("Invalid mcpServers object")?;
    for srv in servers {
        map.insert(
            srv.name.clone(),
            json!({
                "command": srv.command,
                "args": srv.args,
                "env": srv.env,
            }),
        );
    }
    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    fs::write(&path, format!("{pretty}\n"))
        .map_err(|e| format!("Failed to write .mcp.json: {e}"))?;
    Ok(servers.len())
}

/// Connection health snapshot for a configured stdio MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct McpServerHealth {
    pub name: String,
    pub command: String,
    pub connected: bool,
    pub tool_count: usize,
    pub read_only_count: usize,
    pub tool_names: Vec<String>,
    pub latency_ms: u64,
    pub error: Option<String>,
}

/// Probe a single MCP server (stdio or remote Streamable HTTP) via `initialize` + `tools/list`.
#[allow(dead_code)]
pub fn probe_mcp_server(cfg: &McpServerConfig) -> McpServerHealth {
    let started = Instant::now();
    match McpClient::connect(cfg) {
        Ok(mut client) => match client.list_tools() {
            Ok(tools) => {
                let mut tool_names = Vec::new();
                let mut read_only_count = 0usize;
                for t in &tools {
                    if let Some(name) = t.get("name").and_then(Value::as_str) {
                        tool_names.push(name.to_owned());
                        let ann = parse_tool_annotations(t);
                        if ann.read_only && !ann.destructive {
                            read_only_count += 1;
                        }
                    }
                }
                McpServerHealth {
                    name: cfg.name.clone(),
                    command: cfg.command.clone(),
                    connected: true,
                    tool_count: tool_names.len(),
                    read_only_count,
                    tool_names,
                    latency_ms: started.elapsed().as_millis() as u64,
                    error: None,
                }
            }
            Err(err) => McpServerHealth {
                name: cfg.name.clone(),
                command: cfg.command.clone(),
                connected: false,
                tool_count: 0,
                read_only_count: 0,
                tool_names: Vec::new(),
                latency_ms: started.elapsed().as_millis() as u64,
                error: Some(err),
            },
        },
        Err(err) => McpServerHealth {
            name: cfg.name.clone(),
            command: cfg.command.clone(),
            connected: false,
            tool_count: 0,
            read_only_count: 0,
            tool_names: Vec::new(),
            latency_ms: started.elapsed().as_millis() as u64,
            error: Some(err),
        },
    }
}

/// Probe every MCP server configured for `workspace`.
#[allow(dead_code)]
pub fn probe_workspace_mcp_servers(workspace: &Path) -> Vec<McpServerHealth> {
    load_mcp_server_configs(workspace)
        .iter()
        .map(probe_mcp_server)
        .collect()
}

/// Standard MCP tool annotations parsed from `tools/list` (`annotations` field).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub struct McpToolAnnotations {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

fn parse_tool_annotations(tool: &Value) -> McpToolAnnotations {
    let Some(ann) = tool.get("annotations").and_then(Value::as_object) else {
        return McpToolAnnotations::default();
    };
    McpToolAnnotations {
        read_only: ann
            .get("readOnlyHint")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        destructive: ann
            .get("destructiveHint")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        idempotent: ann
            .get("idempotentHint")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct McpSkillEntry {
    pub server: String,
    pub name: String,
    pub exposed_name: String,
    pub description: String,
}

/// Live registry of external MCP servers (stdio + remote Streamable HTTP) discovered from config.
pub struct McpRegistry {
    configs: HashMap<String, McpServerConfig>,
    clients: HashMap<String, McpClient>,
    routes: HashMap<String, (String, String)>,
    annotations: HashMap<String, McpToolAnnotations>,
    schemas: Vec<Value>,
    statuses: Vec<McpServerHealth>,
}

impl McpRegistry {
    pub fn load_from_workspace(workspace: &Path) -> Self {
        let configs = load_mcp_server_configs(workspace);
        Self::load_from_configs(&configs)
    }

    pub fn load_from_configs(configs: &[McpServerConfig]) -> Self {
        let mut reg = Self {
            configs: configs
                .iter()
                .map(|c| (c.name.clone(), c.clone()))
                .collect(),
            clients: HashMap::new(),
            routes: HashMap::new(),
            annotations: HashMap::new(),
            schemas: Vec::new(),
            statuses: Vec::new(),
        };
        for cfg in configs {
            if is_on_demand_cfg(cfg) {
                reg.upsert_status(McpServerHealth {
                    name: cfg.name.clone(),
                    command: cfg.command.clone(),
                    connected: false,
                    tool_count: 0,
                    read_only_count: 0,
                    tool_names: Vec::new(),
                    latency_ms: 0,
                    error: None,
                });
            } else {
                let _ = reg.connect_and_register(cfg);
            }
        }
        reg
    }

    /// Register MCP server configs without spawning subprocesses until first tool call or explicit connect.
    #[allow(dead_code)]
    pub fn load_on_demand_from_configs(configs: &[McpServerConfig]) -> Self {
        let mut statuses = Vec::with_capacity(configs.len());
        let mut config_map = HashMap::with_capacity(configs.len());
        for cfg in configs {
            config_map.insert(cfg.name.clone(), cfg.clone());
            statuses.push(McpServerHealth {
                name: cfg.name.clone(),
                command: cfg.command.clone(),
                connected: false,
                tool_count: 0,
                read_only_count: 0,
                tool_names: Vec::new(),
                latency_ms: 0,
                error: None,
            });
        }
        Self {
            configs: config_map,
            clients: HashMap::new(),
            routes: HashMap::new(),
            annotations: HashMap::new(),
            schemas: Vec::new(),
            statuses,
        }
    }

    fn connect_and_register(&mut self, cfg: &McpServerConfig) -> Result<(), String> {
        let started = Instant::now();
        let mut client = match McpClient::connect(cfg) {
            Ok(c) => c,
            Err(err) => {
                self.upsert_status(McpServerHealth {
                    name: cfg.name.clone(),
                    command: cfg.command.clone(),
                    connected: false,
                    tool_count: 0,
                    read_only_count: 0,
                    tool_names: Vec::new(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    error: Some(err.clone()),
                });
                return Err(err);
            }
        };
        let tools = match client.list_tools() {
            Ok(t) => t,
            Err(err) => {
                self.upsert_status(McpServerHealth {
                    name: cfg.name.clone(),
                    command: cfg.command.clone(),
                    connected: false,
                    tool_count: 0,
                    read_only_count: 0,
                    tool_names: Vec::new(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    error: Some(err.clone()),
                });
                return Err(err);
            }
        };
        let safe_server = cfg.name.replace(['.', '-', ' '], "_");
        let mut tool_names = Vec::new();
        let mut read_only_count = 0usize;
        for tool in tools {
            let Some(orig_name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            tool_names.push(orig_name.to_owned());
            let safe_tool = orig_name.replace(['.', '-', ' '], "_");
            let exposed = format!("mcp__{safe_server}__{safe_tool}");
            let desc = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let params = tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            self.schemas.push(json!({
                "type": "function",
                "function": {
                    "name": exposed,
                    "description": format!("[MCP:{}] {}", cfg.name, desc),
                    "parameters": params,
                }
            }));
            let ann = parse_tool_annotations(&tool);
            if ann.read_only && !ann.destructive {
                read_only_count += 1;
            }
            self.annotations.insert(exposed.clone(), ann);
            self.routes
                .insert(exposed, (cfg.name.clone(), orig_name.to_owned()));
        }
        self.upsert_status(McpServerHealth {
            name: cfg.name.clone(),
            command: cfg.command.clone(),
            connected: true,
            tool_count: tool_names.len(),
            read_only_count,
            tool_names,
            latency_ms: started.elapsed().as_millis() as u64,
            error: None,
        });
        self.clients.insert(cfg.name.clone(), client);
        Ok(())
    }

    fn upsert_status(&mut self, next: McpServerHealth) {
        if let Some(existing) = self.statuses.iter_mut().find(|s| s.name == next.name) {
            *existing = next;
        } else {
            self.statuses.push(next);
        }
    }

    #[allow(dead_code)]
    pub fn ensure_server_connected(&mut self, server_name: &str) -> Result<(), String> {
        if self.clients.contains_key(server_name) {
            return Ok(());
        }
        let cfg = self
            .configs
            .get(server_name)
            .cloned()
            .ok_or_else(|| format!("Unknown MCP server `{server_name}`"))?;
        self.connect_and_register(&cfg)
    }

    #[allow(dead_code)]
    pub fn connected_count(&self) -> usize {
        self.clients.len()
    }

    #[allow(dead_code)]
    pub fn statuses(&self) -> &[McpServerHealth] {
        &self.statuses
    }

    #[allow(dead_code)]
    pub fn tool_annotations(&self, exposed_name: &str) -> Option<&McpToolAnnotations> {
        self.annotations.get(exposed_name)
    }

    #[allow(dead_code)]
    pub fn is_tool_read_only(&self, exposed_name: &str) -> bool {
        self.annotations
            .get(exposed_name)
            .is_some_and(|a| a.read_only && !a.destructive)
    }

    #[cfg(test)]
    pub(crate) fn from_test_tools(entries: &[(&str, &str, &str, Value)]) -> Self {
        let mut schemas = Vec::with_capacity(entries.len());
        let mut routes = HashMap::with_capacity(entries.len());
        let mut annotations = HashMap::with_capacity(entries.len());
        for (server, orig_name, desc, params) in entries {
            let safe_server = server.replace(['.', '-', ' '], "_");
            let safe_tool = orig_name.replace(['.', '-', ' '], "_");
            let exposed = format!("mcp__{safe_server}__{safe_tool}");
            schemas.push(json!({
                "type": "function",
                "function": {
                    "name": exposed,
                    "description": format!("[MCP:{server}] {desc}"),
                    "parameters": params,
                }
            }));
            routes.insert(
                exposed.clone(),
                ((*server).to_owned(), (*orig_name).to_owned()),
            );
            annotations.insert(exposed, McpToolAnnotations::default());
        }
        Self {
            configs: HashMap::new(),
            clients: HashMap::new(),
            routes,
            annotations,
            schemas,
            statuses: Vec::new(),
        }
    }

    pub fn tool_schemas(&self) -> &[Value] {
        &self.schemas
    }

    pub fn tool_count(&self) -> usize {
        self.schemas.len()
    }

    /// Return the MCP tool schemas to inject into the current model turn according to `config`.
    /// In lazy mode, exposes `describe_mcp_tools` plus only already-hydrated MCP tool schemas.
    pub fn active_tool_schemas(
        &self,
        config: McpSchemaConfig,
        hydrated: &HashSet<String>,
    ) -> Vec<Value> {
        if !config.should_use_lazy(self.schemas.len()) {
            return self.schemas.clone();
        }
        let mut out = Vec::with_capacity(hydrated.len() + 1);
        out.push(describe_mcp_tools_schema());
        for schema in &self.schemas {
            let name = schema
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if hydrated.contains(name) {
                out.push(schema.clone());
            }
        }
        out
    }

    /// Compact one-line-per-tool catalog injected into the system prompt in lazy schema mode.
    pub fn compact_catalog_prompt(&self, hydrated: &HashSet<String>) -> String {
        if self.schemas.is_empty() {
            return String::new();
        }
        let mut lines = Vec::with_capacity(self.schemas.len() + 2);
        lines.push(format!(
            "[MCP Tool Catalog] ({} tools available; schemas are loaded on demand via `{}`)",
            self.schemas.len(),
            DESCRIBE_MCP_TOOLS_NAME
        ));
        lines.push(format!(
            "Call `{DESCRIBE_MCP_TOOLS_NAME}` with `names`, `query`, or `server` to load full parameter schemas before invoking an unloaded MCP tool."
        ));
        for schema in &self.schemas {
            let name = schema
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let raw_desc = schema
                .get("function")
                .and_then(|f| f.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .replace(['\r', '\n'], " ");
            let trimmed = raw_desc.trim();
            let short_desc: String = if trimmed.chars().count() > 110 {
                let prefix: String = trimmed.chars().take(107).collect();
                format!("{prefix}...")
            } else {
                trimmed.to_owned()
            };
            let status = if hydrated.contains(name) {
                " [schema loaded]"
            } else {
                ""
            };
            if short_desc.is_empty() {
                lines.push(format!("- `{name}`{status}"));
            } else {
                lines.push(format!("- `{name}`{status}: {short_desc}"));
            }
        }
        lines.join("\n")
    }

    /// Execute `describe_mcp_tools`: look up matching MCP tool schemas and hydrate them into `hydrated`.
    pub fn describe_tools(&self, args: &Value, hydrated: &mut HashSet<String>) -> Value {
        let requested_names: Vec<String> = args
            .get("names")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let server_filter = args
            .get("server")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).clamp(1, 20))
            .unwrap_or(8);

        let mut matched = Vec::new();
        for schema in &self.schemas {
            let Some(func) = schema.get("function") else {
                continue;
            };
            let Some(exposed) = func.get("name").and_then(Value::as_str) else {
                continue;
            };
            let desc = func
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (srv_name, orig_name) = self
                .routes
                .get(exposed)
                .map(|(s, o)| (s.as_str(), o.as_str()))
                .unwrap_or(("", exposed));

            if let Some(ref srv) = server_filter {
                if !srv_name.to_ascii_lowercase().contains(srv)
                    && !exposed.to_ascii_lowercase().contains(srv)
                {
                    continue;
                }
            }
            if !requested_names.is_empty() {
                let exposed_lc = exposed.to_ascii_lowercase();
                let orig_lc = orig_name.to_ascii_lowercase();
                let colon_lc = format!("{}:{orig_lc}", srv_name.to_ascii_lowercase());
                let name_hit = requested_names
                    .iter()
                    .any(|want| want == &exposed_lc || want == &orig_lc || want == &colon_lc);
                if !name_hit {
                    continue;
                }
            }
            if let Some(ref q) = query {
                let hay = format!(
                    "{} {} {} {}",
                    exposed.to_ascii_lowercase(),
                    srv_name.to_ascii_lowercase(),
                    orig_name.to_ascii_lowercase(),
                    desc.to_ascii_lowercase()
                );
                if !hay.contains(q) {
                    continue;
                }
            }

            hydrated.insert(exposed.to_owned());
            let ann = self.annotations.get(exposed).cloned().unwrap_or_default();
            matched.push(json!({
                "name": exposed,
                "server": srv_name,
                "tool": orig_name,
                "description": desc,
                "parameters": func.get("parameters").cloned().unwrap_or_else(|| json!({})),
                "annotations": {
                    "readOnlyHint": ann.read_only,
                    "destructiveHint": ann.destructive,
                    "idempotentHint": ann.idempotent,
                }
            }));
            if matched.len() >= limit {
                break;
            }
        }

        json!({
            "ok": true,
            "matched": matched.len(),
            "total_mcp_tools": self.schemas.len(),
            "hydrated_count": hydrated.len(),
            "tools": matched,
        })
    }

    pub fn call_tool(&mut self, exposed_name: &str, arguments: Value) -> Option<Value> {
        self.call_tool_with_progress(exposed_name, arguments, emit_progress_event)
    }

    pub fn call_tool_with_progress(
        &mut self,
        exposed_name: &str,
        arguments: Value,
        mut on_progress: impl FnMut(&McpProgressEvent),
    ) -> Option<Value> {
        let (server, orig_name) = self.routes.get(exposed_name)?.clone();
        if !self.clients.contains_key(&server) {
            if let Err(err) = self.ensure_server_connected(&server) {
                return Some(json!({ "ok": false, "error": err }));
            }
        }
        let client = self.clients.get_mut(&server)?;
        let server_for_cb = server.clone();
        let exposed_for_cb = exposed_name.to_owned();
        match client.call_tool_with_progress(&orig_name, arguments, |upd| {
            let ev = McpProgressEvent {
                server: server_for_cb.clone(),
                tool: exposed_for_cb.clone(),
                progress_token: upd.progress_token,
                progress: upd.progress,
                total: upd.total,
                message: upd.message,
            };
            on_progress(&ev);
        }) {
            Ok(data) => Some(json!({ "ok": true, "data": data })),
            Err(err) => Some(json!({ "ok": false, "error": err })),
        }
    }

    /// Collect skills advertised by connected MCP servers using `server:skill` naming.
    pub fn discover_mcp_skills(&mut self) -> Vec<McpSkillEntry> {
        let mut out = Vec::new();
        let mut server_names: Vec<String> = self.clients.keys().cloned().collect();
        server_names.sort();
        for server in server_names {
            let Some(client) = self.clients.get_mut(&server) else {
                continue;
            };
            let Ok(skills) = client.list_skills() else {
                continue;
            };
            for sk in skills {
                let Some(name) = sk.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let desc = sk
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                out.push(McpSkillEntry {
                    server: server.clone(),
                    name: name.to_owned(),
                    exposed_name: format!("{server}:{name}"),
                    description: desc,
                });
            }
        }
        out
    }

    /// Load a remote MCP skill (`server:skill`) by connecting to `server` if needed and fetching its body.
    pub fn load_mcp_skill(&mut self, spec: &str) -> Result<(McpSkillEntry, String), String> {
        let (server, skill) = spec
            .split_once(':')
            .ok_or_else(|| format!("Invalid MCP skill `{spec}` (expected `server:skill`)"))?;
        let server = server.trim();
        let skill = skill.trim();
        if server.is_empty() || skill.is_empty() {
            return Err(format!(
                "Invalid MCP skill `{spec}` (expected `server:skill`)"
            ));
        }
        self.ensure_server_connected(server)?;
        let client = self
            .clients
            .get_mut(server)
            .ok_or_else(|| format!("MCP server `{server}` is not connected"))?;
        let (desc, body) = client.get_skill(skill)?;
        Ok((
            McpSkillEntry {
                server: server.to_owned(),
                name: skill.to_owned(),
                exposed_name: format!("{server}:{skill}"),
                description: desc,
            },
            body,
        ))
    }
}

#[cfg(test)]
mod tests;
