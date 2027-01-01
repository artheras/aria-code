//! Native agent host adapters; response decoding and loop state live in aria-core.

use super::journal::Journal;
use super::{
    approval, cloud::CloudProvider, compact, diagnostic_trace, evidence_context, hooks, mcp,
    permission_control, permissions, plugins_healthcare, policy, proof, provider_presets,
    provider_resilient, receipt, role_router, skills, tools, ui_sequence,
};
use aria_core::journal::{BatchStatus, CallState};
#[cfg(test)]
use aria_core::response::parse_ollama_turn;
pub use aria_core::response::{
    parse_gemini_turn, parse_messages_turn, parse_ollama_stream_line, parse_openai_turn,
};
pub use aria_core::tool_loop::is_read_only_tool;
pub use aria_core::ToolCall;
use aria_core::{
    conversation::{build_agent_messages, clip_tool_output},
    response::{gemini_tool_schemas, messages_tool_schemas},
    tool_loop::{can_parallelize, ToolLoopState},
};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};

fn is_home_workspace(workspace: &Path) -> bool {
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from);
    home_dir.as_ref().is_some_and(|h| {
        h == workspace || workspace.canonicalize().ok().as_ref() == h.canonicalize().ok().as_ref()
    })
}

fn build_coding_system_prompt(workspace: &Path) -> String {
    let is_home = is_home_workspace(workspace);
    let mut prompt = format!(
        "{}\n\nYou are Aria Code's native coding agent. Current workspace path: `{}`{}.\n\
         You have native workspace tools (`list_files`, `read_file`, `search_code`, `find_symbol`, `repo_map`, `write_file`, `edit_file`, `multi_edit`, `restore_checkpoint`, `run_command`, `process`, `lsp_hover`, `lsp_definition`, `lsp_references`, `spawn_subagent`, `web_search`, `web_fetch`, `read_skill`, `git_status`, `git_diff`, `git_log`, `git_worktree`, `glob`, `project_scan`, `verify_workspace`, `inspect_3d_asset`, `solve_spatial_constraints`, `smooth_trajectory`, `validate_velocity`) plus any configured MCP tools. \
         Inspect relevant files before answering or editing. Prefer targeted reads and minimal edits. `edit_file` fails when `old_string` is not unique; use more context or `multi_edit` for several unique replacements in one file. After code changes, run `verify_workspace` and fix failures before the final answer. \
         Never tell the user internal tool names like `project_scan`, `list_files`, or `read_file` as shell commands to run; call tools yourself when needed or answer directly.",
        policy::general_system_prompt("today"),
        workspace.display(),
        if is_home {
            " (the user's home directory, not a single project root)"
        } else {
            ""
        }
    );
    if !is_home {
        if let Ok(scan) = tools::project_scan(workspace) {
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
            let git = scan["git_status"].as_str().unwrap_or("").trim();
            let mut ctx = String::new();
            if !types.is_empty() {
                ctx.push_str(&format!("\nWorkspace languages/stacks: {types}"));
            }
            if !keys.is_empty() {
                ctx.push_str(&format!("\nKey manifests: {keys}"));
            }
            if !git.is_empty() {
                let clipped_git: String = git.chars().take(1200).collect();
                ctx.push_str(&format!("\nGit status:\n{clipped_git}"));
            }
            if !ctx.is_empty() {
                prompt.push_str(&format!("\n\n[Workspace Snapshot]{ctx}"));
            }
        }
    }
    let project_instructions = skills::load_all_project_instructions(workspace);
    let has_multiple_instructions = project_instructions.len() > 1;
    for (idx, (path, raw)) in project_instructions.iter().enumerate() {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ARIA.md");
        let clipped: String = raw.trim().chars().take(4000).collect();
        if !clipped.is_empty() {
            let note = if has_multiple_instructions && idx == 0 {
                " (takes precedence on conflicts)"
            } else {
                ""
            };
            prompt.push_str(&format!(
                "\n\n[Project Instructions: {fname}]{note}\n{clipped}"
            ));
        }
    }
    if let Some(mem_section) = crate::engine::memory::format_memory_prompt_section(workspace) {
        prompt.push_str("\n\n");
        prompt.push_str(&mem_section);
    }
    let eco_section = crate::engine::ecosystem::format_ecosystem_prompt_section(workspace);
    if !eco_section.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&eco_section);
    }
    let discovered_skills = skills::discover_skills(workspace);
    if !discovered_skills.is_empty() {
        let lines: Vec<String> = discovered_skills
            .iter()
            .map(|s| {
                if s.description.is_empty() {
                    format!("- `{}`", s.name)
                } else {
                    format!("- `{}`: {}", s.name, s.description)
                }
            })
            .collect();
        prompt.push_str(&format!(
            "\n\n[Workspace Skills] (call `read_skill` to load full instructions)\n{}",
            lines.join("\n")
        ));
    }
    if !is_home {
        let plugin_catalog = plugins_healthcare::discover_plugin_catalog(workspace);
        if !plugin_catalog.is_empty() {
            prompt.push_str(&plugin_catalog);
        }
        let contract_rt = crate::contract::ContractRuntime::load_workspace(workspace);
        if let Some(block) = contract_rt.prompt_block() {
            prompt.push_str("\n\n");
            prompt.push_str(&block);
        }
    }
    prompt
}

fn build_system_prompt_for_turn(workspace: &Path, user_prompt: &str) -> String {
    let mut prompt = build_coding_system_prompt(workspace);
    let guardrails = plugins_healthcare::domain_prompt_guardrails(user_prompt);
    if !guardrails.is_empty() {
        prompt.push_str("\n\n[Domain Guardrails]");
        prompt.push_str(&guardrails);
    }
    if let Some(constraints) = super::feedback::format_constraints_prompt(workspace, 12) {
        prompt.push_str("\n\n");
        prompt.push_str(&constraints);
    }
    prompt
}

thread_local! {
    static EXPLICIT_ALLOW_TOOLS: std::cell::RefCell<Option<std::collections::HashSet<String>>> =
        const { std::cell::RefCell::new(None) };
}

struct AllowToolsReset(Option<std::collections::HashSet<String>>);

impl Drop for AllowToolsReset {
    fn drop(&mut self) {
        EXPLICIT_ALLOW_TOOLS.with(|cell| {
            *cell.borrow_mut() = self.0.take();
        });
    }
}

pub fn with_allowed_tools_scope<R>(allow_tools: &[String], f: impl FnOnce() -> R) -> R {
    if allow_tools.is_empty() {
        return f();
    }
    let next: std::collections::HashSet<String> = allow_tools
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if next.is_empty() {
        return f();
    }
    let prev = EXPLICIT_ALLOW_TOOLS.with(|cell| cell.borrow_mut().replace(next));
    let _reset = AllowToolsReset(prev);
    f()
}

struct ToolLoopGuard {
    state: ToolLoopState,
    mcp: mcp::McpRegistry,
    mcp_schema_config: mcp::McpSchemaConfig,
    hydrated_mcp_tools: std::collections::HashSet<String>,
    hooks: hooks::HookRegistry,
    permissions: permissions::PermissionPolicy,
    contract: crate::contract::ContractRuntime,
    proof: proof::ProofCollector,
    receipt: receipt::TurnReceiptCollector,
    loaded_skills: Vec<String>,
    evidence: evidence_context::TurnEvidence,
    local_model_only: bool,
    explicit_allowlist: Option<std::collections::HashSet<String>>,
    trace: diagnostic_trace::DiagnosticTraceStore,
    ui: ui_sequence::UiSequence,
}

impl ToolLoopGuard {
    fn new(workspace: &Path) -> Self {
        let mcp = mcp::McpRegistry::load_from_workspace(workspace);
        let mut allowed_tools: std::collections::HashSet<String> = tools::tool_schemas()
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                s.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect();
        allowed_tools.insert(mcp::DESCRIBE_MCP_TOOLS_NAME.to_string());
        for s in mcp.tool_schemas() {
            if let Some(name) = s
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
            {
                allowed_tools.insert(name.to_string());
            }
        }
        let explicit_allowlist = EXPLICIT_ALLOW_TOOLS.with(|cell| cell.borrow().clone());
        let mcp_schema_config = mcp::McpSchemaConfig::load(workspace);
        let mut hydrated_mcp_tools = mcp::load_session_hydrated_tools(workspace);
        if let Some(ref allow) = explicit_allowlist {
            for name in allow {
                if name.starts_with("mcp__") {
                    hydrated_mcp_tools.insert(name.clone());
                }
            }
        }
        let hooks = hooks::HookRegistry::load(workspace);
        let (_, skipped_mcp) = mcp::load_mcp_server_configs_with_notice(workspace);
        let approval_ctx = approval::current_approval_context();
        let (policy_mode, policy_source) = match &approval_ctx {
            Some(ctx) => (ctx.policy.mode.as_str(), ctx.policy.source.as_str()),
            None => ("default", "default"),
        };
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut turn_receipt =
            receipt::TurnReceiptCollector::new(format!("turn-{ts_ms}"), policy_mode, policy_source);
        if let Some(reason) = hooks.skipped_workspace_reason() {
            turn_receipt.record_blocked(
                "workspace_hooks",
                ".aria/hooks.json",
                "trust-gate",
                reason,
            );
        }
        if let Some(reason) = skipped_mcp {
            turn_receipt.record_blocked("workspace_mcp", ".mcp.json", "trust-gate", &reason);
        }
        Self {
            state: ToolLoopState::default(),
            mcp,
            mcp_schema_config,
            hydrated_mcp_tools,
            hooks,
            permissions: permissions::PermissionPolicy::load(workspace),
            contract: crate::contract::ContractRuntime::load_workspace(workspace),
            proof: proof::ProofCollector::default(),
            receipt: turn_receipt,
            loaded_skills: Vec::new(),
            evidence: evidence_context::TurnEvidence::new(workspace),
            local_model_only: false,
            explicit_allowlist,
            trace: diagnostic_trace::DiagnosticTraceStore::new(
                workspace.join(".aria"),
                "native-turn",
                allowed_tools,
            ),
            ui: ui_sequence::UiSequence::default(),
        }
    }

    /// Ask once for verification after a mutating tool, when this workspace has a runner.
    fn verify_nudge(&mut self, workspace: &Path) -> Option<&'static str> {
        self.state
            .verification_nudge(tools::has_verifier(workspace))
    }

    /// Execute `Stop` hooks at turn completion, persist ExecutionProof, annotate
    /// unverified claims / provenance sources, and append any failure notes.
    fn finalize_turn(&mut self, workspace: &Path, mut answer: String) -> String {
        if !answer.is_empty() {
            answer = self.evidence.annotate_answer(&answer);
        }
        if self.proof.has_evidence() {
            if let Ok((json_path, _html, proof_doc)) =
                self.proof.finalize_and_save(workspace, "native", "aria")
            {
                let rel = json_path
                    .strip_prefix(workspace)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| json_path.display().to_string());
                self.receipt.proof_path = Some(rel);
                self.receipt.proof_sha256 = Some(proof_doc.proof_sha256);
            }
        }
        if self.receipt.has_activity() {
            let _ = self.receipt.save(workspace);
        }
        let notes = self.hooks.run_stop(workspace, &answer);
        if !notes.is_empty() {
            if !answer.is_empty() {
                answer.push_str("\n\n");
            }
            answer.push_str("[Stop hook notes]\n");
            for note in notes {
                answer.push_str("- ");
                answer.push_str(&note);
                answer.push('\n');
            }
        }
        answer
    }

    fn mcp_catalog_prompt_section(&self) -> Option<String> {
        if !self
            .mcp_schema_config
            .should_use_lazy(self.mcp.tool_count())
        {
            return None;
        }
        let block = self.mcp.compact_catalog_prompt(&self.hydrated_mcp_tools);
        if block.is_empty() {
            None
        } else {
            Some(block)
        }
    }

    fn all_tool_schemas(&self) -> Value {
        let mut arr = tools::tool_schemas()
            .as_array()
            .cloned()
            .unwrap_or_default();
        arr.extend(
            self.mcp
                .active_tool_schemas(self.mcp_schema_config, &self.hydrated_mcp_tools),
        );
        self.filter_by_explicit_allowlist(Value::Array(arr))
    }

    fn filter_by_explicit_allowlist(&self, mut schemas: Value) -> Value {
        let Some(ref allow) = self.explicit_allowlist else {
            return schemas;
        };
        if let Some(entries) = schemas.as_array_mut() {
            entries.retain(|schema| {
                schema
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .is_some_and(|name| allow.contains(name))
            });
        }
        schemas
    }

    fn tool_schemas_for_mode(&self, allow_write: bool, is_home: bool) -> Value {
        let interactive_ask = approval::current_approval_context().is_some_and(|ctx| {
            ctx.policy.mode == approval::ApprovalPolicyMode::Ask && ctx.prompt.is_some()
        });
        if allow_write || (interactive_ask && !is_home) {
            let mut schemas = self.all_tool_schemas();
            if self.local_model_only {
                if let Some(entries) = schemas.as_array_mut() {
                    entries.retain(|schema| schema["function"]["name"] != "spawn_subagent");
                }
            }
            return self.filter_by_explicit_allowlist(schemas);
        }
        let mut arr: Vec<Value> = tools::tool_schemas()
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|schema| {
                let name = schema
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if is_home {
                    matches!(
                        name,
                        "list_files"
                            | "read_file"
                            | "search_code"
                            | "glob"
                            | "web_search"
                            | "web_fetch"
                            | "read_skill"
                    )
                } else {
                    !matches!(
                        name,
                        "write_file"
                            | "edit_file"
                            | "multi_edit"
                            | "restore_checkpoint"
                            | "run_command"
                            | "verify_workspace"
                            | "spawn_subagent"
                    )
                }
            })
            .collect();
        arr.extend(
            self.mcp
                .active_tool_schemas(self.mcp_schema_config, &self.hydrated_mcp_tools),
        );
        self.filter_by_explicit_allowlist(Value::Array(arr))
    }

    #[cfg(test)]
    fn execute(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        allow_write: bool,
        on_tool: &mut impl FnMut(&str, &Value, &Value),
    ) -> String {
        self.execute_with_start(workspace, call, allow_write, &mut |_, _| {}, on_tool)
    }

    fn estimate_changed_lines(workspace: &Path, call: &ToolCall) -> (usize, usize) {
        match call.name.as_str() {
            "write_file" => {
                let rel = call
                    .arguments
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let before = std::fs::read_to_string(workspace.join(rel)).unwrap_or_default();
                let after = call
                    .arguments
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let b_lines = before.lines().count();
                let a_lines = after.lines().count();
                if before.is_empty() {
                    (a_lines, 0)
                } else {
                    (
                        a_lines.saturating_sub(b_lines).max(1),
                        b_lines.saturating_sub(a_lines),
                    )
                }
            }
            "edit_file" => {
                let old_s = call
                    .arguments
                    .get("old_string")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let new_s = call
                    .arguments
                    .get("new_string")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                (new_s.lines().count().max(1), old_s.lines().count())
            }
            "multi_edit" => {
                let mut added = 0usize;
                let mut removed = 0usize;
                if let Some(edits) = call.arguments.get("edits").and_then(Value::as_array) {
                    for e in edits {
                        added += e
                            .get("new_string")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .lines()
                            .count()
                            .max(1);
                        removed += e
                            .get("old_string")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .lines()
                            .count();
                    }
                }
                (added, removed)
            }
            _ => (0, 0),
        }
    }

    /// Preflight checks: --allow-tools, P0-2 change contract, P2-1 destructive git,
    /// .aria/settings.json permissions, PreToolUse hooks, and P0-1/P1-3 approval gate.
    /// Returns `(blocked_result, effective_allow_write, approver_label)`.
    fn preflight(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        allow_write: bool,
    ) -> (Option<Value>, bool, String) {
        let target = approval::tool_approval_specifier(&call.name, &call.arguments);
        if let Some(ref allow) = self.explicit_allowlist {
            if !allow.contains(&call.name) {
                crate::engine::roi::record_blocked_action();
                let msg = format!("Tool `{}` is not permitted by --allow-tools", call.name);
                self.receipt
                    .record_blocked(&call.name, &target, "allow-tools", &msg);
                return (
                    Some(json!({ "ok": false, "error": msg })),
                    false,
                    "blocked".into(),
                );
            }
        }
        if self.local_model_only && call.name == "spawn_subagent" {
            return (
                Some(
                    json!({"ok": false, "error": "spawn_subagent is unavailable in native --local sessions"}),
                ),
                false,
                "blocked".into(),
            );
        }
        let read_only = is_read_only_tool(&call.name, &call.arguments)
            || self.mcp.is_tool_read_only(&call.name);

        // P0-2: Enforce .aria/policy.yaml change contract before writes/mutating calls.
        let (est_add, est_rem) = Self::estimate_changed_lines(workspace, call);
        if let Some(refusal) = self.contract.check_tool_call(
            workspace,
            &call.name,
            &call.arguments,
            read_only,
            est_add.saturating_add(est_rem),
        ) {
            crate::engine::roi::record_blocked_action();
            self.receipt.record_contract_refusal(
                &call.name,
                &target,
                &refusal.rule,
                &refusal.reason,
                refusal.parked,
            );
            return (
                Some(json!({
                    "ok": false,
                    "error": format!("Contract refused ({}): {}", refusal.rule, refusal.reason),
                    "rule": refusal.rule,
                })),
                false,
                "contract-refused".into(),
            );
        }

        // Unified evaluation: settings.json + tool_policy.json, shared by network and command tools.
        let unified = permission_control::evaluate_unified(
            workspace,
            &self.permissions,
            &call.name,
            &call.arguments,
            read_only,
        );
        let perm_decision = unified.decision.clone();
        if let permissions::PermissionDecision::Deny(reason) = perm_decision.clone() {
            crate::engine::roi::record_blocked_action();
            self.receipt
                .record_blocked(&call.name, &target, unified.source, &reason);
            return (
                Some(json!({ "ok": false, "error": reason })),
                false,
                "denied".into(),
            );
        }

        // P1-3: Default credential-path hiding/blocking for file & MCP tools unless allowlisted.
        if let Some(reason) = self
            .permissions
            .check_credential_access(&call.name, &call.arguments)
        {
            crate::engine::roi::record_blocked_action();
            self.receipt
                .record_blocked(&call.name, &target, "credential-guard", &reason);
            return (
                Some(json!({ "ok": false, "error": reason })),
                false,
                "credential-denied".into(),
            );
        }

        let explicit_allow = permission_control::matching_allow_rule(
            workspace,
            &self.permissions,
            &call.name,
            &call.arguments,
        );
        let explicit_ask = permission_control::matching_ask_rule(
            workspace,
            &self.permissions,
            &call.name,
            &call.arguments,
        );

        // P2-1: Detect destructive git commands.
        let destructive_git = if call.name == "run_command" {
            tools::detect_destructive_git_command(&target)
        } else {
            None
        };

        // Run PreToolUse hooks (only loaded if trusted per P1-1).
        let pre = self
            .hooks
            .run_pre_tool(workspace, &call.name, &call.arguments);
        if !pre.allowed {
            crate::engine::roi::record_blocked_action();
            let reason = pre
                .reason
                .unwrap_or_else(|| "blocked by PreToolUse hook".into());
            self.receipt
                .record_blocked(&call.name, &target, "hook", &reason);
            return (
                Some(json!({ "ok": false, "error": reason })),
                false,
                "hook-denied".into(),
            );
        }

        // P2-1 destructive git guard: always asks even in write mode unless explicit allow rule matches.
        if let Some(git_pat) = destructive_git {
            if explicit_allow {
                return (None, true, "allow-rule".into());
            }
            let risk_val = crate::risk::assess_tool(
                &call.name,
                call.arguments.as_object(),
                &workspace.to_string_lossy(),
            );
            let risk_name = risk_val["name"].as_str().unwrap_or("high");
            let reason = format!(
                "Destructive git command (`{git_pat}`) can discard uncommitted work. Use /rewind or checkpoints to recover."
            );
            if let Some(ctx) = approval::current_approval_context() {
                if let Some(prompt_fn) = ctx.prompt {
                    let req = approval::build_approval_prompt(
                        workspace,
                        &call.name,
                        &call.arguments,
                        Some(&reason),
                        false,
                    );
                    match prompt_fn(req) {
                        approval::ApprovalOutcome::AllowOnce => {
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "allow-once",
                                "user:allow-once",
                                risk_name,
                            );
                            return (None, true, "user:allow-once".into());
                        }
                        approval::ApprovalOutcome::AllowSession => {
                            ctx.session_grants.insert(&call.name, &target);
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "allow-session",
                                "user:session-grant",
                                risk_name,
                            );
                            return (None, true, "user:session-grant".into());
                        }
                        approval::ApprovalOutcome::Deny => {
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "deny",
                                "user:denied",
                                risk_name,
                            );
                            let msg = format!("Destructive git command `{git_pat}` denied by user");
                            self.receipt.record_blocked(
                                &call.name,
                                &target,
                                "destructive-git",
                                &msg,
                            );
                            return (
                                Some(json!({ "ok": false, "error": msg })),
                                false,
                                "user:denied".into(),
                            );
                        }
                    }
                }
            }
            // Headless or no interactive prompt: refuse destructive git unless explicitly allowed.
            crate::engine::roi::record_blocked_action();
            let msg = format!(
                "Destructive git command (`{git_pat}`) denied without interactive approval (add an explicit allow rule in .aria/settings.json to permit it)"
            );
            self.receipt
                .record_blocked(&call.name, &target, "destructive-git", &msg);
            return (
                Some(json!({ "ok": false, "error": msg })),
                false,
                "denied".into(),
            );
        }

        if read_only && explicit_ask.is_none() {
            return (None, allow_write, "read-only".into());
        }

        // Determine if this call needs per-action approval (P0-1 / P1-3).
        let needs_approval = explicit_ask.is_some()
            || (!read_only && !allow_write)
            || (!read_only
                && !explicit_allow
                && matches!(perm_decision, permissions::PermissionDecision::Ask(_))
                && !allow_write);

        if !needs_approval {
            let approver = if explicit_allow {
                "allow-rule"
            } else {
                "write-mode"
            };
            return (None, allow_write || explicit_allow, approver.into());
        }

        // Consult approval context (session grants, interactive prompt, or headless policy).
        if let Some(ctx) = approval::current_approval_context() {
            let risk_val = crate::risk::assess_tool(
                &call.name,
                call.arguments.as_object(),
                &workspace.to_string_lossy(),
            );
            let risk_name = risk_val["name"].as_str().unwrap_or("medium");

            if ctx.session_grants.contains(&call.name, &target) {
                self.receipt.record_approval(
                    &call.name,
                    &target,
                    "session-grant",
                    "user:session-grant",
                    risk_name,
                );
                return (None, true, "user:session-grant".into());
            }

            if ctx.policy.mode == approval::ApprovalPolicyMode::AllowAll && explicit_ask.is_none() {
                return (None, true, "policy:allow-all".into());
            }

            if ctx.policy.mode == approval::ApprovalPolicyMode::AllowListed
                && explicit_ask.is_none()
                && (explicit_allow
                    || self
                        .explicit_allowlist
                        .as_ref()
                        .is_some_and(|a| a.contains(&call.name)))
            {
                self.receipt.record_approval(
                    &call.name,
                    &target,
                    "allow-listed",
                    "policy:allow-listed",
                    risk_name,
                );
                return (None, true, "policy:allow-listed".into());
            }

            if ctx.policy.mode != approval::ApprovalPolicyMode::Deny {
                if let Some(prompt_fn) = ctx.prompt {
                    let ask_reason = explicit_ask
                        .as_deref()
                        .map(|r| format!("Approval required by permission ask rule `{r}`"));
                    let req = approval::build_approval_prompt(
                        workspace,
                        &call.name,
                        &call.arguments,
                        ask_reason.as_deref(),
                        true,
                    );
                    match prompt_fn(req) {
                        approval::ApprovalOutcome::AllowOnce => {
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "allow-once",
                                "user:allow-once",
                                risk_name,
                            );
                            return (None, true, "user:allow-once".into());
                        }
                        approval::ApprovalOutcome::AllowSession => {
                            ctx.session_grants.insert(&call.name, &target);
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "allow-session",
                                "user:session-grant",
                                risk_name,
                            );
                            return (None, true, "user:session-grant".into());
                        }
                        approval::ApprovalOutcome::Deny => {
                            self.receipt.record_approval(
                                &call.name,
                                &target,
                                "deny",
                                "user:denied",
                                risk_name,
                            );
                            let msg = format!("Action `{}` denied by user", call.name);
                            self.receipt
                                .record_blocked(&call.name, &target, "approval", &msg);
                            return (
                                Some(json!({ "ok": false, "error": msg })),
                                false,
                                "user:denied".into(),
                            );
                        }
                    }
                }
            }

            // Headless / Deny policy / no interactive prompt.
            crate::engine::roi::record_blocked_action();
            let msg = format!(
                "Action `{}` requires approval, which is disabled under policy `{}` (headless). Use --allow-tools, .aria/settings.json allow rules, or --approval allow-listed.",
                call.name,
                ctx.policy.mode.as_str()
            );
            self.receipt
                .record_blocked(&call.name, &target, "approval-policy", &msg);
            return (
                Some(json!({ "ok": false, "error": msg })),
                false,
                "policy:denied".into(),
            );
        }

        // Legacy fallback when no approval context is installed (e.g. direct unit tests):
        // explicit_ask without a prompt still blocks; otherwise pass through to tools::execute_tool.
        if let Some(rule) = explicit_ask {
            crate::engine::roi::record_blocked_action();
            let msg = format!("Approval required by permission ask rule `{rule}`");
            self.receipt
                .record_blocked(&call.name, &target, "permissions-ask", &msg);
            return (
                Some(json!({ "ok": false, "error": msg })),
                false,
                "ask-denied".into(),
            );
        }
        (
            None,
            allow_write,
            if allow_write {
                "write-mode"
            } else {
                "read-only"
            }
            .into(),
        )
    }

    #[cfg(test)]
    fn execute_with_start(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        allow_write: bool,
        on_tool_start: &mut impl FnMut(&str, &Value),
        on_tool: &mut impl FnMut(&str, &Value, &Value),
    ) -> String {
        self.execute_serial_batch_cancelable(
            workspace,
            std::slice::from_ref(call),
            allow_write,
            &|| false,
            on_tool_start,
            on_tool,
        )
        .expect("non-cancelable tool execution")
        .remove(0)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_with_start_cancelable(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        allow_write: bool,
        should_cancel: &impl Fn() -> bool,
        on_tool_start: &mut impl FnMut(&str, &Value),
        on_tool: &mut impl FnMut(&str, &Value, &Value),
        journal: &mut Option<Journal>,
        index: usize,
    ) -> Result<String, String> {
        aria_core::execution::ensure_running(should_cancel())?;
        on_tool_start(&call.name, &call.arguments);
        aria_core::execution::ensure_running(should_cancel())?;
        if let Some(journal) = journal {
            journal.transition(index, CallState::Preflight, None)?;
        }
        let (est_add, est_rem) = Self::estimate_changed_lines(workspace, call);
        let (preflight_blocked, effective_allow_write, approver) =
            self.preflight(workspace, call, allow_write);
        let blocked = preflight_blocked.or_else(|| {
            self.ui
                .check(&call.name)
                .map(|why| json!({ "ok": false, "error": why }))
        });
        if let Some(blocked) = blocked {
            on_tool(&call.name, &call.arguments, &blocked);
            if let Some(journal) = journal {
                journal.transition(index, CallState::Blocked, Some(&blocked))?;
            }
            return Ok(clip_tool_output(&blocked, 16_000));
        }
        aria_core::execution::ensure_running(should_cancel())?;
        if let Some(journal) = journal {
            journal.transition(index, CallState::Started, None)?;
        }
        aria_core::execution::ensure_running(should_cancel())?;
        let tool_started = std::time::Instant::now();
        let output = if call.name == mcp::DESCRIBE_MCP_TOOLS_NAME {
            let res = self
                .mcp
                .describe_tools(&call.arguments, &mut self.hydrated_mcp_tools);
            mcp::save_session_hydrated_tools(workspace, &self.hydrated_mcp_tools);
            res
        } else if let Some(mcp_res) = self.mcp.call_tool(&call.name, call.arguments.clone()) {
            if self.hydrated_mcp_tools.insert(call.name.clone()) {
                mcp::save_session_hydrated_tools(workspace, &self.hydrated_mcp_tools);
            }
            mcp_res
        } else {
            tools::execute_tool(
                workspace,
                &call.name,
                &call.arguments,
                effective_allow_write,
            )
        };
        self.ui.completed(
            &call.name,
            output.get("ok").and_then(Value::as_bool) == Some(true),
        );
        let recorded_output = journal.as_ref().map(|_| output.clone());
        let rendered = self.finish_output_with_meta(
            workspace,
            call,
            output,
            tool_started.elapsed().as_millis() as u64,
            &approver,
            (est_add, est_rem),
            on_tool,
        );
        if let Some(journal) = journal {
            journal.transition(index, CallState::Completed, recorded_output.as_ref())?;
        }
        Ok(rendered)
    }

    #[cfg(test)]
    fn finish_output(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        output: Value,
        elapsed_ms: u64,
        on_tool: &mut impl FnMut(&str, &Value, &Value),
    ) -> String {
        self.finish_output_with_meta(workspace, call, output, elapsed_ms, "test", (0, 0), on_tool)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_output_with_meta(
        &mut self,
        workspace: &Path,
        call: &ToolCall,
        mut output: Value,
        elapsed_ms: u64,
        approver: &str,
        est_lines: (usize, usize),
        on_tool: &mut impl FnMut(&str, &Value, &Value),
    ) -> String {
        let ok = output.get("ok").and_then(Value::as_bool) == Some(true);
        if call.name == "read_skill" && ok {
            if let Some(skill_name) = call
                .arguments
                .get("name")
                .or_else(|| call.arguments.get("skill"))
                .and_then(Value::as_str)
            {
                if !self.loaded_skills.iter().any(|s| s == skill_name) {
                    self.loaded_skills.push(skill_name.to_owned());
                }
            }
        }
        if matches!(
            call.name.as_str(),
            "write_file" | "edit_file" | "multi_edit"
        ) && ok
        {
            if let Some(rel_path) = call.arguments.get("path").and_then(Value::as_str) {
                self.evidence.record_changed_file(rel_path);
                self.contract.record_file_change(
                    workspace,
                    rel_path,
                    est_lines.0.saturating_add(est_lines.1),
                );
                self.receipt.record_file_change(
                    workspace,
                    rel_path,
                    est_lines.0,
                    est_lines.1,
                    approver,
                );
                let candidate = Path::new(rel_path);
                let target_path = if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    workspace.join(candidate)
                };
                if let Some(diags) =
                    crate::engine::lsp::collect_file_diagnostics(workspace, &target_path, 6)
                {
                    if !diags.is_empty() {
                        if let Some(obj) = output.as_object_mut() {
                            obj.insert("lsp_diagnostics".into(), json!(diags));
                        }
                    }
                }
            }
        }
        if call.name == "run_command" {
            let cmd = call
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("");
            let exit_code = output
                .get("exit_code")
                .and_then(Value::as_i64)
                .unwrap_or(if ok { 0 } else { -1 }) as i32;
            self.receipt.record_command(cmd, exit_code, approver);
        }
        if call.name == "verify_workspace" {
            let passed = ok && output.get("passed").and_then(Value::as_bool) == Some(true);
            let exit_code = output
                .get("exit_code")
                .and_then(Value::as_i64)
                .unwrap_or(if passed { 0 } else { 1 }) as i32;
            self.receipt
                .record_check("verify_workspace", passed, exit_code);
            if passed {
                self.evidence.verified = Some(true);
                self.evidence.checks.push(evidence_context::CheckRecord {
                    command: "verify_workspace".to_string(),
                    passed: true,
                });
            }
        }
        self.evidence.record_tool_result(&call.name, ok, &output);
        if call.name == "read_file" && ok {
            if let Some(collapsed) = self
                .evidence
                .collapse_unchanged_read(&call.arguments, &output)
            {
                if let Some(obj) = output.as_object_mut() {
                    obj.insert("content".into(), json!(collapsed));
                }
            }
        }
        crate::engine::roi::record_tool_execution(&call.name, elapsed_ms);
        let post_notes = self
            .hooks
            .run_post_tool(workspace, &call.name, &call.arguments, &output);
        if !post_notes.is_empty() {
            if let Some(obj) = output.as_object_mut() {
                obj.insert("hook_notes".into(), json!(post_notes));
            }
        }
        on_tool(&call.name, &call.arguments, &output);
        self.trace.record(
            "tool.completed",
            &json!({ "tool": call.name, "success": ok }),
        );
        self.proof
            .record_tool_event(workspace, &call.name, &call.arguments, &output);
        if self.state.record_result(call, &output) {
            if let Some(object) = output.as_object_mut() {
                object.insert("hint".into(), json!(aria_core::tool_loop::DUPLICATE_HINT));
            }
        }
        clip_tool_output(&output, 16_000)
    }

    /// Execute a batch of tool calls, running pure read-only local tools concurrently.
    #[cfg(test)]
    fn execute_batch<FStart, FDone>(
        &mut self,
        workspace: &Path,
        calls: &[ToolCall],
        allow_write: bool,
        on_tool_start: FStart,
        on_tool: FDone,
    ) -> Vec<String>
    where
        FStart: FnMut(&str, &Value),
        FDone: FnMut(&str, &Value, &Value),
    {
        self.execute_batch_cancelable(
            workspace,
            calls,
            allow_write,
            &|| false,
            on_tool_start,
            on_tool,
        )
        .expect("non-cancelable batch execution")
    }

    fn execute_batch_cancelable<FStart, FDone>(
        &mut self,
        workspace: &Path,
        calls: &[ToolCall],
        allow_write: bool,
        should_cancel: &impl Fn() -> bool,
        on_tool_start: FStart,
        on_tool: FDone,
    ) -> Result<Vec<String>, String>
    where
        FStart: FnMut(&str, &Value),
        FDone: FnMut(&str, &Value, &Value),
    {
        self.execute_controlled_batch(
            workspace,
            calls,
            allow_write,
            true,
            should_cancel,
            on_tool_start,
            on_tool,
        )
    }

    fn execute_serial_batch_cancelable<FStart, FDone>(
        &mut self,
        workspace: &Path,
        calls: &[ToolCall],
        allow_write: bool,
        should_cancel: &impl Fn() -> bool,
        on_tool_start: FStart,
        on_tool: FDone,
    ) -> Result<Vec<String>, String>
    where
        FStart: FnMut(&str, &Value),
        FDone: FnMut(&str, &Value, &Value),
    {
        self.execute_controlled_batch(
            workspace,
            calls,
            allow_write,
            false,
            should_cancel,
            on_tool_start,
            on_tool,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_controlled_batch<FStart, FDone>(
        &mut self,
        workspace: &Path,
        calls: &[ToolCall],
        allow_write: bool,
        allow_parallel: bool,
        should_cancel: &impl Fn() -> bool,
        on_tool_start: FStart,
        on_tool: FDone,
    ) -> Result<Vec<String>, String>
    where
        FStart: FnMut(&str, &Value),
        FDone: FnMut(&str, &Value, &Value),
    {
        aria_core::execution::ensure_running(should_cancel())?;
        // Pure read batches and write-disabled callers retain their read-only behavior.
        let mut journal = if allow_write
            && calls
                .iter()
                .any(|call| !is_read_only_tool(&call.name, &call.arguments))
        {
            Some(Journal::begin(workspace, calls)?)
        } else {
            None
        };
        let result = self.execute_batch_inner(
            workspace,
            calls,
            allow_write,
            allow_parallel,
            should_cancel,
            on_tool_start,
            on_tool,
            &mut journal,
        );
        if let Some(journal) = &mut journal {
            let status = match &result {
                Ok(_) => BatchStatus::Completed,
                Err(error) if error == "cancelled" => BatchStatus::Cancelled,
                Err(_) => BatchStatus::Failed,
            };
            journal.finish(status)?;
        }
        if result.is_ok() {
            aria_core::execution::ensure_running(should_cancel())?;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_batch_inner<FStart, FDone>(
        &mut self,
        workspace: &Path,
        calls: &[ToolCall],
        allow_write: bool,
        allow_parallel: bool,
        should_cancel: &impl Fn() -> bool,
        mut on_tool_start: FStart,
        mut on_tool: FDone,
        journal: &mut Option<Journal>,
    ) -> Result<Vec<String>, String>
    where
        FStart: FnMut(&str, &Value),
        FDone: FnMut(&str, &Value, &Value),
    {
        aria_core::execution::ensure_running(should_cancel())?;
        // Each batch is one model response.
        self.ui.next_round();
        let can_parallel = allow_parallel && can_parallelize(calls);
        if !can_parallel {
            let mut results = Vec::with_capacity(calls.len());
            for (index, call) in calls.iter().enumerate() {
                results.push(self.execute_with_start_cancelable(
                    workspace,
                    call,
                    allow_write,
                    should_cancel,
                    &mut on_tool_start,
                    &mut on_tool,
                    journal,
                    index,
                )?);
            }
            aria_core::execution::ensure_running(should_cancel())?;
            return Ok(results);
        }

        for call in calls {
            aria_core::execution::ensure_running(should_cancel())?;
            on_tool_start(&call.name, &call.arguments);
        }
        let mut blocked = Vec::with_capacity(calls.len());
        for call in calls {
            aria_core::execution::ensure_running(should_cancel())?;
            let (b, _, _) = self.preflight(workspace, call, allow_write);
            blocked.push(b);
        }
        aria_core::execution::ensure_running(should_cancel())?;
        let outputs: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = calls
                .iter()
                .zip(&blocked)
                .map(|(call, blocked)| {
                    scope.spawn(move || {
                        if let Some(output) = blocked {
                            return (output.clone(), 0, false);
                        }
                        let started = std::time::Instant::now();
                        (
                            tools::execute_tool(workspace, &call.name, &call.arguments, false),
                            started.elapsed().as_millis() as u64,
                            true,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        (json!({"ok":false,"error":"worker panicked"}), 0, true)
                    })
                })
                .collect()
        });
        let results = calls
            .iter()
            .zip(outputs)
            .map(|(call, (output, elapsed, executed))| {
                if executed {
                    self.finish_output_with_meta(
                        workspace,
                        call,
                        output,
                        elapsed,
                        "read-only",
                        (0, 0),
                        &mut on_tool,
                    )
                } else {
                    on_tool(&call.name, &call.arguments, &output);
                    clip_tool_output(&output, 16_000)
                }
            })
            .collect();
        aria_core::execution::ensure_running(should_cancel())?;
        Ok(results)
    }
}

mod ollama_loops;
#[cfg(test)]
use ollama_loops::stream_ollama_agent_turn;
pub use ollama_loops::{
    run_native_agent, run_native_agent_with_history_streaming_cancelable,
    run_native_agent_with_history_streaming_steerable,
};

mod cloud_loops;
#[cfg(test)]
#[allow(unused_imports)]
use cloud_loops::run_cloud_agent_at_endpoint;
pub use cloud_loops::{
    resolve_role_target, run_cloud_agent, run_cloud_agent_at_custom_endpoint,
    run_cloud_agent_with_history_cancelable,
};

#[cfg(test)]
mod tests;
