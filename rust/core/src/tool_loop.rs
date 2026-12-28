//! Deterministic tool scheduling and verification state; hosts own authorization and IO.
use crate::ToolCall;
use serde_json::Value;

pub fn tool_mutates(name: &str, args: &Value) -> bool {
    matches!(
        name,
        "write_file"
            | "edit_file"
            | "multi_edit"
            | "restore_checkpoint"
            | "export_xlsx"
            | "export_docx"
            | "export_pptx"
    ) || (name == "git_worktree"
        && args.get("action").and_then(Value::as_str).unwrap_or("list") != "list")
}

/// Built-in read-only capability classification; this never grants execution permission.
pub fn is_read_only_tool(name: &str, args: &Value) -> bool {
    matches!(
        name,
        "list_files"
            | "read_file"
            | "search_code"
            | "find_symbol"
            | "repo_map"
            | "git_status"
            | "git_diff"
            | "git_log"
            | "glob"
            | "project_scan"
            | "lsp_hover"
            | "lsp_definition"
            | "lsp_references"
            | "simulate_action"
            | "solve_spatial_constraints"
            | "inspect_3d_asset"
            | "price_option"
            | "optimize_portfolio"
            | "run_backtest"
            | "dcf_valuation"
            | "risk_metrics"
            | "wacc_valuation"
            | "peer_comps"
            | "inspect_data"
            | "code_diagnostics"
            | "list_checkpoints"
            | "web_search"
            | "web_fetch"
            | "read_skill"
            | "describe_mcp_tools"
    ) || (name == "git_worktree"
        && args.get("action").and_then(Value::as_str).unwrap_or("list") == "list")
        || (name == "process"
            && matches!(
                args.get("action").and_then(Value::as_str).unwrap_or("list"),
                "list" | "read" | "status"
            ))
}

pub const DUPLICATE_HINT: &str =
    "Duplicate tool call detected; use the previous output or try a different tool/path.";
pub const VERIFY_NUDGE: &str = "Workspace changes have no current passing verification. Call verify_workspace, repair any failure, then answer.";

pub fn can_parallelize(calls: &[ToolCall]) -> bool {
    calls.len() > 1
        && calls.iter().all(|call| {
            is_read_only_tool(&call.name, &call.arguments) && !call.name.starts_with("mcp__")
        })
}

fn tool_data(output: &Value) -> &Value {
    output
        .get("data")
        .filter(|data| data.is_object())
        .unwrap_or(output)
}

fn transport_succeeded(output: &Value) -> bool {
    if output.get("ok").and_then(Value::as_bool) == Some(false)
        || output.get("success").and_then(Value::as_bool) == Some(false)
    {
        return false;
    }
    output.get("ok").and_then(Value::as_bool) == Some(true)
        || output.get("success").and_then(Value::as_bool) == Some(true)
}

/// A successful dispatch is not evidence that its command/check passed.
pub fn command_outcome(output: &Value) -> (i64, bool) {
    let transport = transport_succeeded(output);
    let data = tool_data(output);
    let exit_code = match data.get("exit_code") {
        Some(value) => value.as_i64().unwrap_or(-1),
        None => {
            if transport {
                0
            } else {
                1
            }
        }
    };
    let passed = data
        .get("passed")
        .is_none_or(|value| value.as_bool() == Some(true));
    (exit_code, transport && exit_code == 0 && passed)
}

pub fn verification_succeeded(output: &Value) -> bool {
    let data = tool_data(output);
    transport_succeeded(output)
        && data.get("passed").and_then(Value::as_bool) == Some(true)
        && data.get("exit_code").and_then(Value::as_i64) == Some(0)
}

#[derive(Debug, Default)]
pub struct ToolLoopState {
    last_signature: Option<String>,
    repeat_count: usize,
    mutated: bool,
    verified: bool,
    nudge_sent: bool,
}

impl ToolLoopState {
    /// Record an executed tool result. Blocked calls must not be recorded as executions.
    /// Return whether this is a consecutive duplicate, for host presentation.
    pub fn record_result(&mut self, call: &ToolCall, output: &Value) -> bool {
        if tool_mutates(&call.name, &call.arguments) {
            self.mutated = true;
            self.verified = false;
            self.nudge_sent = false;
        }
        if call.name == "verify_workspace" || call.name == "verify_changes" {
            self.verified = verification_succeeded(output);
            // A failed check cannot consume the reminder for the next repair.
            if !self.verified {
                self.nudge_sent = false;
            }
        }
        let signature = format!("{}:{}", call.name, call.arguments);
        if self.last_signature.as_deref() == Some(signature.as_str()) {
            self.repeat_count = self.repeat_count.saturating_add(1);
        } else {
            self.last_signature = Some(signature);
            self.repeat_count = 1;
        }
        self.repeat_count >= 2
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn verification_nudge(&mut self, has_verifier: bool) -> Option<&'static str> {
        if !has_verifier || !self.mutated || self.verified || self.nudge_sent {
            return None;
        }
        self.nudge_sent = true;
        Some(VERIFY_NUDGE)
    }
}
