//! Account-scoped durable memory storage and Cloud Memory outbox sync.
//!
//! Migrated from `go/runtime/account_memory.go`.
#![allow(dead_code)]

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub struct AccountMemoryItem {
    pub id: String,
    pub content: String,
    pub kind: String,
    pub scope: String,
    pub created_at: String,
    pub metadata: Value,
}

impl AccountMemoryItem {
    pub fn to_json(&self) -> Value {
        let mut obj = json!({
            "id": self.id,
            "content": self.content,
            "kind": self.kind,
            "scope": self.scope,
            "created_at": self.created_at,
        });
        if !self.metadata.is_null() {
            obj["metadata"] = self.metadata.clone();
        }
        obj
    }

    pub fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            id: obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            content: obj
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            kind: obj
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("durable")
                .to_owned(),
            scope: obj
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .to_owned(),
            created_at: obj
                .get("created_at")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            metadata: obj.get("metadata").cloned().unwrap_or(Value::Null),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountMemoryState {
    pub items: Vec<AccountMemoryItem>,
    pub outbox: Vec<AccountMemoryItem>,
    pub updated_at: f64,
    pub synced_at: f64,
}

impl AccountMemoryState {
    pub fn to_json(&self) -> Value {
        json!({
            "items": self.items.iter().map(AccountMemoryItem::to_json).collect::<Vec<_>>(),
            "outbox": self.outbox.iter().map(AccountMemoryItem::to_json).collect::<Vec<_>>(),
            "updated_at": self.updated_at,
            "synced_at": self.synced_at,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        let Some(obj) = v.as_object() else {
            return Self::default();
        };
        let parse_items = |key: &str| -> Vec<AccountMemoryItem> {
            obj.get(key)
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(AccountMemoryItem::from_json)
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            items: parse_items("items"),
            outbox: parse_items("outbox"),
            updated_at: obj.get("updated_at").and_then(Value::as_f64).unwrap_or(0.0),
            synced_at: obj.get("synced_at").and_then(Value::as_f64).unwrap_or(0.0),
        }
    }
}

fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

/// Return verified `uid` when `auth_token`'s JWT `sub` claim matches `user_id`.
pub fn account_id(auth_token: &str, user_id: &str) -> Option<String> {
    let token = auth_token.trim();
    let uid = user_id.trim();
    if token.is_empty() || uid.is_empty() {
        return None;
    }
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let claims: Value = serde_json::from_slice(&payload_bytes).ok()?;
    let sub = claims.get("sub").and_then(Value::as_str)?;
    if sub == uid {
        Some(uid.to_owned())
    } else {
        None
    }
}

/// Return `<state_root>/accounts/<sha256(uid)>/` or `<state_root>/accounts/anonymous/`.
pub fn account_root(state_root: &Path, auth_token: &str, user_id: &str) -> PathBuf {
    let bucket = match account_id(auth_token, user_id) {
        Some(uid) => {
            let mut hasher = Sha256::new();
            hasher.update(uid.as_bytes());
            format!("{:x}", hasher.finalize())
        }
        None => "anonymous".to_owned(),
    };
    state_root.join("accounts").join(bucket)
}

pub fn load_account_memory(
    state_root: &Path,
    auth_token: &str,
    user_id: &str,
) -> (AccountMemoryState, PathBuf) {
    let acc_root = account_root(state_root, auth_token, user_id);
    let file_path = acc_root.join("memory.json");
    let state = fs::read_to_string(&file_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .map(|v| AccountMemoryState::from_json(&v))
        .unwrap_or_default();
    (state, file_path)
}

pub fn save_account_memory(file_path: &Path, state: &AccountMemoryState) -> Result<(), String> {
    let parent = file_path
        .parent()
        .ok_or_else(|| "invalid memory file path".to_string())?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let serialized = serde_json::to_string_pretty(&state.to_json()).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".memory-")
        .tempfile_in(parent)
        .map_err(|e| e.to_string())?;
    tmp.write_all(serialized.as_bytes())
        .map_err(|e| e.to_string())?;
    tmp.persist(file_path)
        .map_err(|e| format!("persist memory failed: {}", e.error))?;
    Ok(())
}

pub fn add_account_memory(
    state_root: &Path,
    auth_token: &str,
    user_id: &str,
    content: &str,
) -> Result<(), String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let (mut state, file_path) = load_account_memory(state_root, auth_token, user_id);
    let nanos = now_nanos();
    let item = AccountMemoryItem {
        id: format!("mem_{nanos}"),
        content: trimmed.to_owned(),
        kind: "durable".to_owned(),
        scope: "user".to_owned(),
        created_at: (nanos / 1_000_000_000).to_string(),
        metadata: json!({ "source": "aria-native" }),
    };
    state.items.push(item.clone());
    state.outbox.push(item);
    state.updated_at = now_secs_f64();
    save_account_memory(&file_path, &state)
}

pub fn sync_account_memory(
    state_root: &Path,
    api_url: &str,
    auth_token: &str,
    user_id: &str,
) -> Result<(usize, usize), String> {
    let Some(_uid) = account_id(auth_token, user_id) else {
        return Ok((0, 0));
    };
    let base = api_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Ok((0, 0));
    }
    let (mut state, file_path) = load_account_memory(state_root, auth_token, user_id);
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build()
        .new_agent();

    let mut pushed = 0usize;
    let mut remaining_outbox = Vec::with_capacity(state.outbox.len());
    for item in state.outbox.drain(..) {
        let payload = json!({
            "content": item.content,
            "kind": item.kind,
            "scope": item.scope,
            "metadata": item.metadata,
        });
        let resp = agent
            .post(&format!("{base}/api/v2/memory/items"))
            .header("Authorization", &format!("Bearer {auth_token}"))
            .header("Content-Type", "application/json")
            .send(payload.to_string().as_bytes());
        match resp {
            Ok(r) if matches!(r.status().as_u16(), 200 | 201) => pushed += 1,
            _ => remaining_outbox.push(item),
        }
    }
    state.outbox = remaining_outbox;

    let mut pulled = 0usize;
    if let Ok(mut resp) = agent
        .get(&format!("{base}/api/v2/memory/items?limit=50"))
        .header("Authorization", &format!("Bearer {auth_token}"))
        .call()
    {
        if resp.status().as_u16() == 200 {
            if let Ok(raw) = resp.body_mut().read_to_string() {
                if let Ok(body) = serde_json::from_str::<Value>(&raw) {
                    if let Some(remote_items) = body.get("items").and_then(Value::as_array) {
                        let mut known_ids = BTreeSet::new();
                        let mut known_contents = BTreeSet::new();
                        for it in &state.items {
                            if !it.id.is_empty() {
                                known_ids.insert(it.id.clone());
                            }
                            known_contents.insert(it.content.clone());
                        }
                        for raw in remote_items {
                            if let Some(rem) = AccountMemoryItem::from_json(raw) {
                                if !known_ids.contains(&rem.id)
                                    && !known_contents.contains(&rem.content)
                                {
                                    if !rem.id.is_empty() {
                                        known_ids.insert(rem.id.clone());
                                    }
                                    known_contents.insert(rem.content.clone());
                                    state.items.push(rem);
                                    pulled += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let now = now_secs_f64();
    state.synced_at = now;
    state.updated_at = now;
    save_account_memory(&file_path, &state)?;
    Ok((pushed, pulled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn make_jwt(sub: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
        let payload = URL_SAFE_NO_PAD.encode(json!({ "sub": sub }).to_string().as_bytes());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn resolves_account_bucket_and_syncs_outbox_with_mock_api() {
        let dir = tempfile::tempdir().unwrap();
        let token = make_jwt("user_123");
        assert_eq!(account_id(&token, "user_123").as_deref(), Some("user_123"));
        assert!(account_id(&token, "other").is_none());
        assert!(account_root(dir.path(), "", "user_123")
            .to_string_lossy()
            .contains("anonymous"));

        add_account_memory(dir.path(), &token, "user_123", "Prefer Rust tests").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_str = String::from_utf8_lossy(&raw[..pos]);
                        let content_len = header_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        if raw.len() >= pos + 4 + content_len {
                            break;
                        }
                    }
                }
                let resp_body = if i == 0 {
                    r#"{"ok":true}"#
                } else {
                    r#"{"items":[{"id":"rem_1","content":"Remote fact","kind":"durable","scope":"user","created_at":"2026-01-01T00:00:00Z"}]}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                stream.write_all(resp.as_bytes()).unwrap();
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });

        let (pushed, pulled) =
            sync_account_memory(dir.path(), &format!("http://{addr}"), &token, "user_123").unwrap();
        server.join().unwrap();
        assert_eq!(pushed, 1);
        assert_eq!(pulled, 1);

        let (state, _) = load_account_memory(dir.path(), &token, "user_123");
        assert!(state.outbox.is_empty());
        assert_eq!(state.items.len(), 2);
    }
}
