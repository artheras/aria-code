//! Single-request JSON-RPC 2.0 tool bridge.
//!
//! Ported from `go/runtime/bridge.go`. Deliberately narrower than the full
//! interactive application: its scope is the selected workspace and its grant
//! names at most one write tool for one invocation.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

use super::tools;

pub const MAX_MESSAGE: usize = 1_048_576;

pub fn is_supported_approve_tool(name: &str) -> bool {
    matches!(
        name,
        "write_file" | "edit_file" | "restore_checkpoint" | "apply_change"
    )
}

fn rpc_error(code: i64, message: &str, id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn is_valid_id(id: &Value) -> bool {
    match id {
        Value::Null | Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

fn tool_failure(msg: impl Into<String>) -> Value {
    json!({
        "success": false,
        "error": msg.into()
    })
}

fn map_tool_result(raw: Value) -> Value {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if ok {
        let mut out = json!({ "success": true });
        if let Some(data) = raw.get("data") {
            out["data"] = data.clone();
        }
        out
    } else {
        let err = raw
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Tool execution failed");
        tool_failure(err)
    }
}

pub fn execute_bridge_tool(
    workspace: &Path,
    approved: Option<&str>,
    name: &str,
    args: &Value,
) -> Value {
    let is_write = is_supported_approve_tool(name);
    let is_read = matches!(name, "read_file" | "list_files" | "search_code");
    if !is_write && !is_read {
        return tool_failure(format!("Tool not exposed by native bridge: {name}"));
    }
    if !workspace.is_dir() {
        return tool_failure("workspace must be a directory");
    }
    let granted = is_write && approved == Some(name);
    if is_write && !granted {
        return tool_failure("Writes require host --approve-tool for this invocation");
    }
    let raw = tools::execute_tool(workspace, name, args, granted);
    map_tool_result(raw)
}

pub fn dispatch_bridge_request(
    raw: &[u8],
    workspace: &Path,
    approved: Option<&str>,
) -> Option<Value> {
    if raw.len() > MAX_MESSAGE {
        return Some(rpc_error(-32600, "Request exceeds 1 MiB", Value::Null));
    }
    let trimmed = std::str::from_utf8(raw).ok()?.trim();
    if trimmed.is_empty() {
        return Some(rpc_error(-32700, "Parse error", Value::Null));
    }
    let mut iter = serde_json::Deserializer::from_str(trimmed).into_iter::<Value>();
    let value: Value = match iter.next() {
        Some(Ok(v)) => v,
        _ => return Some(rpc_error(-32700, "Parse error", Value::Null)),
    };
    if iter.next().is_some() {
        return Some(rpc_error(-32700, "Parse error", Value::Null));
    }
    let Some(req) = value.as_object() else {
        return Some(rpc_error(
            -32600,
            "Expected a single JSON-RPC request object",
            Value::Null,
        ));
    };
    let has_id = req.contains_key("id");
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str);
    if req.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || method.is_none()
        || !is_valid_id(&id)
    {
        return Some(rpc_error(-32600, "Invalid JSON-RPC request", Value::Null));
    }
    // Notifications (no id) must not execute or emit a response.
    if !has_id {
        return None;
    }
    if method != Some("tools.call") {
        return Some(rpc_error(-32601, "Method not found", id));
    }
    let Some(params) = req.get("params").and_then(Value::as_object) else {
        return Some(rpc_error(-32602, "Expected name and arguments object", id));
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Some(rpc_error(-32602, "Expected name and arguments object", id));
    };
    let Some(args) = params.get("arguments") else {
        return Some(rpc_error(-32602, "Expected name and arguments object", id));
    };
    if !args.is_object() {
        return Some(rpc_error(-32602, "Expected name and arguments object", id));
    }
    let result = execute_bridge_tool(workspace, approved, name, args);
    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
}

pub fn serve_bridge_with_io<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    workspace: &Path,
    approved: Option<&str>,
) -> Result<(), String> {
    // Share the 1-byte host containment barrier with go/runtime bridge.
    let mut barrier = [0u8; 1];
    reader
        .read_exact(&mut barrier)
        .map_err(|e| format!("Host containment barrier failed: {e}"))?;
    if barrier[0] != b'\n' {
        return Err("Host containment barrier must be a newline".into());
    }
    let mut buf_reader = BufReader::new(reader.take((MAX_MESSAGE + 1) as u64));
    let mut line = Vec::new();
    buf_reader
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("Failed reading bridge request: {e}"))?;
    let response = dispatch_bridge_request(&line, workspace, approved);
    if let Some(resp) = response {
        let mut body = serde_json::to_vec(&resp).map_err(|e| e.to_string())?;
        if body.len() + 1 > MAX_MESSAGE {
            let err_resp = rpc_error(
                -32603,
                "Response exceeds 1 MiB",
                resp.get("id").cloned().unwrap_or(Value::Null),
            );
            body = serde_json::to_vec(&err_resp).map_err(|e| e.to_string())?;
        }
        body.push(b'\n');
        writer.write_all(&body).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bridge_executes_read_only_and_enforces_write_grant() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "hello bridge\n").unwrap();

        let read_req = b"\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools.call\",\"params\":{\"name\":\"read_file\",\"arguments\":{\"path\":\"note.txt\"}}}\n";
        let mut out = Vec::new();
        serve_bridge_with_io(Cursor::new(read_req.as_slice()), &mut out, dir.path(), None).unwrap();
        let resp: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["success"], true);
        assert!(resp["result"]["data"]["content"]
            .as_str()
            .unwrap()
            .contains("hello bridge"));

        let blocked_write = b"\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools.call\",\"params\":{\"name\":\"write_file\",\"arguments\":{\"path\":\"out.txt\",\"content\":\"x\"}}}\n";
        let mut out_blocked = Vec::new();
        serve_bridge_with_io(
            Cursor::new(blocked_write.as_slice()),
            &mut out_blocked,
            dir.path(),
            None,
        )
        .unwrap();
        let resp_blocked: Value = serde_json::from_slice(&out_blocked).unwrap();
        assert_eq!(resp_blocked["result"]["success"], false);
        assert!(!dir.path().join("out.txt").exists());

        let mut out_allowed = Vec::new();
        serve_bridge_with_io(
            Cursor::new(blocked_write.as_slice()),
            &mut out_allowed,
            dir.path(),
            Some("write_file"),
        )
        .unwrap();
        let resp_allowed: Value = serde_json::from_slice(&out_allowed).unwrap();
        assert_eq!(resp_allowed["result"]["success"], true);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "x"
        );
    }

    #[test]
    fn bridge_ignores_notifications_and_rejects_unknown_methods() {
        let dir = tempfile::tempdir().unwrap();
        let notification = b"{\"jsonrpc\":\"2.0\",\"method\":\"tools.call\",\"params\":{\"name\":\"write_file\",\"arguments\":{\"path\":\"n.txt\",\"content\":\"x\"}}}";
        assert!(dispatch_bridge_request(notification, dir.path(), Some("write_file")).is_none());
        assert!(!dir.path().join("n.txt").exists());

        let unknown = b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"other.op\",\"params\":{}}";
        let resp = dispatch_bridge_request(unknown, dir.path(), None).unwrap();
        assert_eq!(resp["error"]["code"], -32601);
        assert_eq!(resp["id"], 7);
    }
}
