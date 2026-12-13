//! Arthera remote device relay worker client (`aria-native relay`).
//!
//! Migrated from `go/runtime/relay_client.go` directly into Rust so `go/runtime`
//! stays frozen. Registers workstation heartbeats, polls queued tasks,
//! optionally executes them locally, and reports status back over HTTP JSON.

use std::env;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayTask {
    pub id: String,
    pub prompt: String,
    pub target_device_id: String,
    pub workspace_name: String,
    pub status: String,
}

impl RelayTask {
    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            id: obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            prompt: obj
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            target_device_id: obj
                .get("target_device_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            workspace_name: obj
                .get("workspace_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            status: obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }
}

pub struct RelayClient {
    base_url: String,
    token: String,
    user_id: String,
    agent: ureq::Agent,
}

impl RelayClient {
    pub fn new(base_url: &str, token: &str, user_id: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
            user_id: user_id.trim().to_string(),
            agent,
        }
    }

    fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<Value>, String> {
        let url = format!("{}{}", self.base_url, path);
        let mut resp = match method {
            "GET" => {
                let mut req = self.agent.get(&url).header("Accept", "application/json");
                if !self.token.is_empty() {
                    req = req.header("Authorization", &format!("Bearer {}", self.token));
                }
                if !self.user_id.is_empty() {
                    req = req.header("X-User-Id", &self.user_id);
                }
                req.call().map_err(|e| e.to_string())?
            }
            "POST" => {
                let payload = body
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                let mut req = self
                    .agent
                    .post(&url)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                if !self.token.is_empty() {
                    req = req.header("Authorization", &format!("Bearer {}", self.token));
                }
                if !self.user_id.is_empty() {
                    req = req.header("X-User-Id", &self.user_id);
                }
                req.send(payload).map_err(|e| e.to_string())?
            }
            "PATCH" => {
                let payload = body
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                let mut req = self
                    .agent
                    .patch(&url)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json");
                if !self.token.is_empty() {
                    req = req.header("Authorization", &format!("Bearer {}", self.token));
                }
                if !self.user_id.is_empty() {
                    req = req.header("X-User-Id", &self.user_id);
                }
                req.send(payload).map_err(|e| e.to_string())?
            }
            other => return Err(format!("unsupported method: {other}")),
        };

        let status = resp.status().as_u16();
        let mut raw = String::new();
        let _ = resp
            .body_mut()
            .as_reader()
            .take(64 * 1024)
            .read_to_string(&mut raw);
        if !(200..300).contains(&status) {
            let preview: String = raw.trim().chars().take(512).collect();
            return Err(format!("HTTP {status}: {preview}"));
        }
        if raw.trim().is_empty() {
            return Ok(None);
        }
        let parsed: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        Ok(Some(parsed))
    }

    pub fn send_heartbeat(
        &self,
        device_id: &str,
        hostname: &str,
        workspaces: &[String],
    ) -> Result<(), String> {
        let payload = json!({
            "device_id": device_id,
            "hostname": hostname,
            "platform": env::consts::OS,
            "workspace_names": workspaces,
            "active_tasks": 0,
        });
        self.request_json("POST", "/api/v2/code/devices/heartbeat", Some(&payload))?;
        Ok(())
    }

    pub fn fetch_queued_tasks(&self, device_id: &str) -> Result<Vec<RelayTask>, String> {
        let path = format!("/api/v2/code/tasks?device_id={device_id}");
        let Some(val) = self.request_json("GET", &path, None)? else {
            return Ok(Vec::new());
        };
        let tasks = val
            .get("data")
            .and_then(|d| d.get("tasks"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(RelayTask::from_json)
                    .filter(|t| t.status == "queued")
                    .collect()
            })
            .unwrap_or_default();
        Ok(tasks)
    }

    pub fn update_task_status(
        &self,
        task_id: &str,
        status: &str,
        summary: &str,
    ) -> Result<(), String> {
        let mut obj = serde_json::Map::new();
        obj.insert("status".to_string(), json!(status));
        if !summary.is_empty() {
            obj.insert("summary".to_string(), json!(summary));
        }
        let path = format!("/api/v2/code/tasks/{task_id}");
        self.request_json("PATCH", &path, Some(&Value::Object(obj)))?;
        Ok(())
    }
}

pub fn execute_relay_task(
    exec_bin: &str,
    workspace_dir: &Path,
    prompt: &str,
) -> (&'static str, String) {
    let mut parts: Vec<&str> = exec_bin.split_whitespace().collect();
    if parts.is_empty() {
        parts.push("aria");
    }
    let mut cmd = Command::new(parts[0]);
    for arg in &parts[1..] {
        cmd.arg(arg);
    }
    cmd.arg(prompt);
    if !workspace_dir.as_os_str().is_empty() {
        cmd.current_dir(workspace_dir);
    }
    match cmd.output() {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.stderr.is_empty() {
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            let trimmed = combined.trim().to_string();
            let tail: String = if trimmed.chars().count() > 900 {
                let skip = trimmed.chars().count() - 900;
                trimmed.chars().skip(skip).collect()
            } else {
                trimmed
            };
            if out.status.success() {
                let msg = if tail.is_empty() {
                    "completed".to_string()
                } else {
                    tail
                };
                ("completed", msg)
            } else {
                let msg = if tail.is_empty() {
                    format!("exited with {}", out.status)
                } else {
                    tail
                };
                ("failed", msg)
            }
        }
        Err(err) => ("failed", err.to_string()),
    }
}

pub fn run_relay_cli(args: &[String]) -> Result<i32, String> {
    let mut api_url = env::var("ARTHERA_API_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://127.0.0.1:8000".to_string());
    let mut user_id = env::var("ARTHERA_USER_ID").unwrap_or_default();
    let mut token = env::var("ARTHERA_TOKEN").unwrap_or_default();
    let mut workspace = String::new();
    let mut workspace_dir = env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
    let mut exec_bin = env::var("ARIA_EXEC_BIN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "aria".to_string());
    let mut execute = false;
    let mut interval_secs: u64 = 20;
    let mut once = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--api" if i + 1 < args.len() => {
                api_url = args[i + 1].clone();
                i += 2;
            }
            "--user-id" if i + 1 < args.len() => {
                user_id = args[i + 1].clone();
                i += 2;
            }
            "--token" if i + 1 < args.len() => {
                token = args[i + 1].clone();
                i += 2;
            }
            "--workspace" if i + 1 < args.len() => {
                workspace = args[i + 1].clone();
                i += 2;
            }
            "--workspace-dir" if i + 1 < args.len() => {
                workspace_dir = Path::new(&args[i + 1]).to_path_buf();
                i += 2;
            }
            "--exec-bin" if i + 1 < args.len() => {
                exec_bin = args[i + 1].clone();
                i += 2;
            }
            "--execute" => {
                execute = true;
                i += 1;
            }
            "--interval" if i + 1 < args.len() => {
                interval_secs = args[i + 1].parse::<u64>().map_err(|e| e.to_string())?;
                i += 2;
            }
            "--once" => {
                once = true;
                i += 1;
            }
            other => return Err(format!("unknown relay argument: {other}")),
        }
    }

    let hostname = env::var("HOSTNAME")
        .or_else(|_| env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "local-workstation".to_string());
    let device_id = format!("{hostname}-{}", std::process::id());
    let ws_name = if workspace.trim().is_empty() {
        workspace_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace")
            .to_string()
    } else {
        workspace.trim().to_string()
    };

    let client = RelayClient::new(&api_url, &token, &user_id);
    let sleep_dur = Duration::from_secs(interval_secs.max(5));

    loop {
        if let Err(err) =
            client.send_heartbeat(&device_id, &hostname, std::slice::from_ref(&ws_name))
        {
            eprintln!("[relay] heartbeat error: {err}");
        } else {
            match client.fetch_queued_tasks(&device_id) {
                Err(err) => eprintln!("[relay] poll error: {err}"),
                Ok(tasks) => {
                    for t in tasks {
                        println!("[relay] queued task {}: {}", t.id, t.prompt);
                        if execute && !t.id.is_empty() && !t.prompt.is_empty() {
                            let _ = client.update_task_status(&t.id, "running", "");
                            let (status, summary) =
                                execute_relay_task(&exec_bin, &workspace_dir, &t.prompt);
                            let _ = client.update_task_status(&t.id, status, &summary);
                        }
                    }
                }
            }
        }
        if once {
            break;
        }
        std::thread::sleep(sleep_dur);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::{Arc, Mutex};

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone"));
        let mut first_line = String::new();
        let _ = reader.read_line(&mut first_line);
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line).unwrap_or(0);
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            let _ = reader.read_exact(&mut body);
        }
        (first_line, String::from_utf8_lossy(&body).into_owned())
    }

    #[test]
    fn relay_client_heartbeat_fetch_and_update() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let saw_heartbeat = Arc::new(Mutex::new(false));
        let saw_status = Arc::new(Mutex::new(String::new()));
        let hb_flag = Arc::clone(&saw_heartbeat);
        let st_flag = Arc::clone(&saw_status);

        let handle = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let (req_line, body) = read_http_request(&mut stream);
                let resp_body = if req_line.starts_with("POST /api/v2/code/devices/heartbeat") {
                    *hb_flag.lock().unwrap() = true;
                    r#"{"success":true}"#
                } else if req_line.starts_with("GET /api/v2/code/tasks") {
                    r#"{"success":true,"data":{"tasks":[{"id":"t-1","prompt":"run tests","status":"queued"},{"id":"t-2","prompt":"old","status":"completed"}]}}"#
                } else if req_line.starts_with("PATCH /api/v2/code/tasks/t-1") {
                    if let Ok(val) = serde_json::from_str::<Value>(&body) {
                        if let Some(st) = val.get("status").and_then(Value::as_str) {
                            *st_flag.lock().unwrap() = st.to_string();
                        }
                    }
                    r#"{"success":true}"#
                } else {
                    r#"{"error":"not found"}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(Shutdown::Write);
            }
        });

        let client = RelayClient::new(&format!("http://{addr}"), "tok", "u-1");
        client
            .send_heartbeat("dev-1", "MacBook.local", &["Arthera".to_string()])
            .expect("heartbeat");
        assert!(*saw_heartbeat.lock().unwrap());

        let tasks = client.fetch_queued_tasks("dev-1").expect("fetch");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "t-1");

        client
            .update_task_status("t-1", "completed", "ok")
            .expect("update");
        assert_eq!(*saw_status.lock().unwrap(), "completed");

        handle.join().expect("server thread");
    }
}
