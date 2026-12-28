//! Native agent host adapters; response decoding and loop state live in aria-core.

use super::journal::Journal;
use super::{
    approval, cloud::CloudProvider, compact, diagnostic_trace, evidence_context, hooks, mcp,
    permissions, plugins_healthcare, policy, proof, provider_presets, provider_resilient, receipt,
    role_router, skills, tools, ui_sequence,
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
use std::{
    io::{BufRead, BufReader},
    path::Path,
    time::Duration,
};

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

        // Evaluate .aria/settings.json declarative permissions.
        let perm_decision = self
            .permissions
            .evaluate(&call.name, &call.arguments, read_only);
        if let permissions::PermissionDecision::Deny(reason) = perm_decision {
            crate::engine::roi::record_blocked_action();
            self.receipt
                .record_blocked(&call.name, &target, "permissions", &reason);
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

        let explicit_allow = self
            .permissions
            .matches_explicit_allow(&call.name, &call.arguments);
        let explicit_ask = self
            .permissions
            .matches_explicit_ask(&call.name, &call.arguments);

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
                    let ask_reason = explicit_ask.as_deref().map(|r| {
                        format!("Approval required by .aria/settings.json ask rule `{r}`")
                    });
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
            let msg = format!("Approval required by .aria/settings.json ask rule `{rule}`");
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

/// Run a bounded multi-round coding/inspection loop natively in Rust.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent(
    base_url: &str,
    model: &str,
    workspace: &Path,
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_native_agent_with_history(
        base_url,
        model,
        workspace,
        &[],
        prompt,
        allow_write,
        max_rounds,
        timeout,
        on_tool,
    )
}

/// Stream a single Ollama `/api/chat` agent turn, forwarding text deltas live as NDJSON chunks arrive.
#[cfg(test)]
fn stream_ollama_agent_turn(
    agent: &ureq::Agent,
    url: &str,
    model: &str,
    messages: &[Value],
    schemas: &Value,
    on_delta: impl FnMut(&str),
) -> Result<(String, Vec<ToolCall>), String> {
    stream_ollama_agent_turn_cancelable(agent, url, model, messages, schemas, || false, on_delta)
}

fn stream_ollama_agent_turn_cancelable(
    agent: &ureq::Agent,
    url: &str,
    model: &str,
    messages: &[Value],
    schemas: &Value,
    should_cancel: impl Fn() -> bool,
    mut on_delta: impl FnMut(&str),
) -> Result<(String, Vec<ToolCall>), String> {
    if should_cancel() {
        return Err("cancelled".into());
    }
    let payload = json!({
        "model": model,
        "stream": true,
        "messages": messages,
        "tools": schemas,
    });
    let mut resp = agent
        .post(url)
        .content_type("application/json")
        .send(payload.to_string())
        .map_err(|e| format!("Ollama agent request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Ollama agent returned HTTP {}", resp.status()));
    }
    let reader = BufReader::new(resp.body_mut().as_reader());
    let mut content = String::new();
    let mut calls = Vec::new();
    let mut saw_chunk = false;
    for line in reader.lines() {
        if should_cancel() {
            return Err("cancelled".into());
        }
        let line = line.map_err(|e| format!("Read stream failed: {e}"))?;
        if let Some((delta, chunk_calls, done)) = parse_ollama_stream_line(&line) {
            saw_chunk = true;
            if !delta.is_empty() {
                on_delta(&delta);
                content.push_str(&delta);
            }
            calls.extend(chunk_calls);
            if done {
                break;
            }
        }
    }
    if !saw_chunk {
        return Err("Empty response from Ollama agent".into());
    }
    Ok((content, calls))
}

/// Run a bounded multi-round coding/inspection loop natively in Rust with prior turn history.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool: impl FnMut(&str, &Value, &Value),
) -> Result<String, String> {
    run_native_agent_with_history_streaming(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        |_, _| {},
        on_tool,
        |_| {},
    )
}

/// Run a bounded multi-round coding/inspection loop natively in Rust, streaming token deltas
/// and emitting `on_tool_start` immediately before each tool runs.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    on_tool_start: impl FnMut(&str, &Value),
    on_tool: impl FnMut(&str, &Value, &Value),
    on_delta: impl FnMut(&str),
) -> Result<String, String> {
    run_native_agent_with_history_streaming_cancelable(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        max_rounds,
        timeout,
        || false,
        on_tool_start,
        on_tool,
        on_delta,
    )
}

/// Cancelable variant of [`run_native_agent_with_history_streaming`].
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming_cancelable(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    on_tool_start: impl FnMut(&str, &Value),
    on_tool: impl FnMut(&str, &Value, &Value),
    on_delta: impl FnMut(&str),
) -> Result<String, String> {
    run_native_agent_with_history_streaming_steerable(
        base_url,
        model,
        workspace,
        history,
        prompt,
        allow_write,
        false,
        max_rounds,
        timeout,
        should_cancel,
        Vec::new,
        on_tool_start,
        on_tool,
        on_delta,
    )
}

/// Cancelable and mid-turn steerable (`ctx.steer`-style) native agent loop.
#[allow(clippy::too_many_arguments)]
pub fn run_native_agent_with_history_streaming_steerable(
    base_url: &str,
    model: &str,
    workspace: &Path,
    history: &[(String, String)],
    prompt: &str,
    allow_write: bool,
    local_model_only: bool,
    max_rounds: usize,
    timeout: Duration,
    should_cancel: impl Fn() -> bool,
    mut drain_steer: impl FnMut() -> Vec<String>,
    mut on_tool_start: impl FnMut(&str, &Value),
    mut on_tool: impl FnMut(&str, &Value, &Value),
    mut on_delta: impl FnMut(&str),
) -> Result<String, String> {
    let local_origin;
    let base_url = if local_model_only {
        local_origin = super::ollama::loopback_origin(base_url)?;
        &local_origin
    } else {
        base_url
    };
    let url = format!("{}/api/chat", base_url.trim_end_matches('/'));
    let mut guard = ToolLoopGuard::new(workspace);
    guard.local_model_only = local_model_only;
    let mut system_prompt = build_system_prompt_for_turn(workspace, prompt);
    if let Some(mcp_catalog) = guard.mcp_catalog_prompt_section() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&mcp_catalog);
    }
    let mut messages = build_agent_messages(system_prompt, history, prompt);
    let is_home = is_home_workspace(workspace);
    let use_lite = super::turn_recovery::should_use_lite_tool_profile(model);
    let agent = super::ollama::http_agent(base_url, timeout);
    let mut text_tool_retries = 0usize;
    let mut prompt_echo_retries = 0usize;
    let mut empty_answer_retries = 0usize;
    let mut asset_warning_retries = 0usize;
    let mut saw_tool_call = false;
    let mut pending_asset_warning: Option<String> = None;
    let mut repeat_guard = super::turn_recovery::RepeatCallGuard::new(2);
    let max_rounds_clamped = max_rounds.clamp(1, 16);
    let mut budget =
        super::turn_recovery::TurnBudget::new(max_rounds_clamped * 2, timeout.as_secs().max(15));
    let loop_started = std::time::Instant::now();

    for _ in 0..max_rounds_clamped {
        if should_cancel() {
            return Err("cancelled".into());
        }
        if local_model_only {
            super::ollama::require_local_model_available(base_url, model, timeout)?;
        }
        let pre_steered = drain_steer();
        if !pre_steered.is_empty() {
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", pre_steered.join("\n"))
            }));
        }
        if let Some(report) = compact::compact_messages_with_anchor(
            workspace,
            &mut messages,
            24_000,
            8,
            &guard.loaded_skills,
        ) {
            guard.receipt.compacted = true;
            let restored = if report.restored_sections.is_empty() {
                String::new()
            } else {
                format!("; restored: {}", report.restored_sections.join(", "))
            };
            on_tool(
                "context_compact",
                &json!({}),
                &json!({
                    "ok": true,
                    "collapsed_messages": report.collapsed_messages,
                    "restored": report.restored_sections,
                    "summary": format!(
                        "Compacted {} older message(s){restored}",
                        report.collapsed_messages
                    ),
                }),
            );
        }
        let raw_schemas = guard.tool_schemas_for_mode(allow_write, is_home);
        let schemas = if use_lite {
            if let Some(arr) = raw_schemas.as_array() {
                let filtered: Vec<Value> = arr
                    .iter()
                    .filter(|item| {
                        item.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .or_else(|| item.get("name").and_then(Value::as_str))
                            .is_some_and(|n| {
                                super::turn_recovery::LITE_CORE_TOOLS.contains(&n)
                                    || n == mcp::DESCRIBE_MCP_TOOLS_NAME
                                    || n.starts_with("mcp__")
                            })
                    })
                    .cloned()
                    .collect();
                if filtered.is_empty() {
                    raw_schemas
                } else {
                    Value::Array(filtered)
                }
            } else {
                raw_schemas
            }
        } else {
            raw_schemas
        };
        let (content, calls) = stream_ollama_agent_turn_cancelable(
            &agent,
            &url,
            model,
            &messages,
            &schemas,
            &should_cancel,
            &mut on_delta,
        )?;
        let post_steered = drain_steer();
        if !post_steered.is_empty() && calls.is_empty() {
            if !content.is_empty() {
                messages.push(json!({ "role": "assistant", "content": content }));
            }
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", post_steered.join("\n"))
            }));
            continue;
        }
        if calls.is_empty() {
            if super::turn_recovery::looks_like_text_tool_calls(&content)
                && text_tool_retries < super::turn_recovery::MAX_TEXT_TOOL_CALL_RETRIES
            {
                text_tool_retries += 1;
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({
                    "role": "user",
                    "content": super::turn_recovery::TEXT_TOOL_CALL_DIRECTIVE
                }));
                continue;
            }
            if super::turn_recovery::looks_like_prompt_echo(&content)
                && prompt_echo_retries < super::turn_recovery::MAX_PROMPT_ECHO_RETRIES
            {
                prompt_echo_retries += 1;
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({
                    "role": "user",
                    "content": super::turn_recovery::PROMPT_ECHO_DIRECTIVE
                }));
                continue;
            }
            if let Some(warning) = pending_asset_warning.take() {
                if asset_warning_retries < 1 {
                    asset_warning_retries += 1;
                    if !content.is_empty() {
                        messages.push(json!({ "role": "assistant", "content": content }));
                    }
                    messages.push(json!({
                        "role": "user",
                        "content": format!(
                            "Tool validation reported unresolved 3D/HTML warning(s):\n{warning}\nPlease fix the file before finishing."
                        )
                    }));
                    continue;
                }
            }
            if content.trim().is_empty() && saw_tool_call && empty_answer_retries < 1 {
                empty_answer_retries += 1;
                messages.push(json!({
                    "role": "user",
                    "content": "You executed tool(s) but returned an empty response. Complete any remaining requested steps or provide a concise summary of what was created and verified."
                }));
                continue;
            }
            if let Some(nudge) = guard.verify_nudge(workspace) {
                if !content.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": content }));
                }
                messages.push(json!({ "role": "user", "content": nudge }));
                continue;
            }
            return Ok(guard.finalize_turn(workspace, content));
        }

        if should_cancel() {
            return Err("cancelled".into());
        }
        if calls
            .iter()
            .any(|c| repeat_guard.record(&c.name, &c.arguments.to_string()))
        {
            messages.push(json!({
                "role": "user",
                "content": super::turn_recovery::REPEATED_TOOL_CALL_DIRECTIVE
            }));
            continue;
        }
        if let super::turn_recovery::BudgetStatus::Exhausted(reason) =
            budget.tick_step(loop_started.elapsed().as_secs())
        {
            return Ok(guard.finalize_turn(
                workspace,
                format!("Stopped early because {reason}. Please review the progress so far and continue if needed."),
            ));
        }
        messages.push(json!({
            "role": "assistant",
            "content": content,
            "tool_calls": calls.iter().map(|c| json!({
                "function": { "name": c.name, "arguments": c.arguments }
            })).collect::<Vec<_>>()
        }));
        saw_tool_call = true;
        let results = guard.execute_batch_cancelable(
            workspace,
            &calls,
            allow_write,
            &should_cancel,
            &mut on_tool_start,
            &mut on_tool,
        )?;
        for (call, content_str) in calls.iter().zip(results.iter()) {
            if call.name == "write_file" {
                if let Ok(parsed) = serde_json::from_str::<Value>(content_str) {
                    let mut found = Vec::new();
                    if let Some(w) = parsed.get("mesh_warning").and_then(Value::as_str) {
                        found.push(w.to_owned());
                    }
                    if let Some(arr) = parsed.get("html_warnings").and_then(Value::as_array) {
                        for item in arr.iter().filter_map(Value::as_str) {
                            found.push(item.to_owned());
                        }
                    }
                    if !found.is_empty() {
                        pending_asset_warning = Some(found.join("\n- "));
                    } else if parsed.get("ok").and_then(Value::as_bool) == Some(true) {
                        pending_asset_warning = None;
                    }
                }
            }
            messages.push(json!({
                "role": "tool",
                "content": content_str,
            }));
        }
        if !post_steered.is_empty() {
            messages.push(json!({
                "role": "user",
                "content": format!("[Live user steering update]: {}", post_steered.join("\n"))
            }));
        }
    }
    Err("Native agent exceeded max_rounds without final answer".into())
}

mod cloud_loops;
#[cfg(test)]
#[allow(unused_imports)]
use cloud_loops::run_cloud_agent_at_endpoint;
pub use cloud_loops::{
    resolve_role_target, run_cloud_agent, run_cloud_agent_at_custom_endpoint,
    run_cloud_agent_with_history_cancelable,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_calls_from_ollama_response() {
        let raw = r#"{
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    { "function": { "name": "read_file", "arguments": { "path": "README.md" } } }
                ]
            }
        }"#;
        let (content, calls) = parse_ollama_turn(raw).unwrap();
        assert!(content.is_empty());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "README.md");
    }

    #[test]
    fn parses_tool_calls_from_openai_response() {
        let raw = r#"{
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "git_status", "arguments": "{}" }
                    }]
                }
            }]
        }"#;
        let (content, calls) = parse_openai_turn(raw).unwrap();
        assert!(content.is_empty());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "call_1");
        assert_eq!(calls[0].1.name, "git_status");
    }

    #[test]
    fn build_agent_messages_inserts_valid_history_turns() {
        let history = vec![
            ("user".to_string(), "hi".to_string()),
            ("tool".to_string(), "ignored".to_string()),
            ("assistant".to_string(), "hello!".to_string()),
            ("user".to_string(), "   ".to_string()),
        ];
        let msgs = build_agent_messages("sys".to_string(), &history, "fix bug");
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "hi");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[2]["content"], "hello!");
        assert_eq!(msgs[3]["role"], "user");
        assert_eq!(msgs[3]["content"], "fix bug");
    }

    #[test]
    fn parses_tool_calls_from_messages_response() {
        let raw = r#"{
            "content": [
                { "type": "text", "text": "Checking symbol." },
                { "type": "tool_use", "id": "toolu_1", "name": "find_symbol", "input": { "symbol": "run_agent" } }
            ]
        }"#;
        let (content, calls) = parse_messages_turn(raw).unwrap();
        assert_eq!(content, "Checking symbol.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "toolu_1");
        assert_eq!(calls[0].1.name, "find_symbol");
        assert_eq!(calls[0].1.arguments["symbol"], "run_agent");
        assert!(!messages_tool_schemas(&tools::tool_schemas()).is_empty());
    }

    #[test]
    fn parses_tool_calls_from_gemini_response_and_guards_duplicates() {
        let raw = r#"{
            "candidates": [{
                "content": {
                    "parts": [
                        { "text": "Inspecting." },
                        { "functionCall": { "name": "git_status", "args": {} } }
                    ]
                }
            }]
        }"#;
        let (content, calls) = parse_gemini_turn(raw).unwrap();
        assert_eq!(content, "Inspecting.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "git_status");
        assert!(!gemini_tool_schemas(&tools::tool_schemas()).is_empty());

        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let call = ToolCall {
            name: "list_files".into(),
            arguments: json!({"path": "."}),
        };
        let first = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
        assert!(!first.contains("Duplicate tool call"));
        let second = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
        assert!(second.contains("Duplicate tool call"));
    }

    #[test]
    fn asks_for_verification_once_after_a_write() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"t\"\n").unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        assert!(guard.verify_nudge(dir.path()).is_none());
        let call = ToolCall {
            name: "write_file".into(),
            arguments: json!({ "path": "src/lib.rs", "content": "pub fn a() {}\n" }),
        };
        let _ = guard.execute(dir.path(), &call, true, &mut |_, _, _| {});
        let nudge = guard.verify_nudge(dir.path()).unwrap();
        assert!(nudge.contains("verify_workspace"));
        assert!(guard.verify_nudge(dir.path()).is_none());
        let verify = ToolCall {
            name: "verify_workspace".into(),
            arguments: json!({}),
        };
        let _ = guard.execute(dir.path(), &verify, true, &mut |_, _, _| {});
        assert!(guard.verify_nudge(dir.path()).is_none());
        let _ = guard.execute(dir.path(), &call, true, &mut |_, _, _| {});
        assert!(guard
            .verify_nudge(dir.path())
            .unwrap()
            .contains("verify_workspace"));

        let bare = tempfile::tempdir().unwrap();
        let mut quiet = ToolLoopGuard::new(bare.path());
        let _ = quiet.execute(bare.path(), &call, true, &mut |_, _, _| {});
        assert!(quiet.verify_nudge(bare.path()).is_none());
    }

    #[test]
    fn injects_aria_md_and_workspace_skills_into_system_prompt() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ARIA.md"), "Always run cargo test.\n").unwrap();
        let skill_dir = dir.path().join(".aria").join("skills").join("rust-audit");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "# Rust audit\n").unwrap();

        let prompt = build_coding_system_prompt(dir.path());
        assert!(prompt.contains("[Project Instructions: ARIA.md]"));
        assert!(prompt.contains("Always run cargo test."));
        assert!(prompt.contains("[Workspace Skills]"));
        assert!(prompt.contains("rust-audit"));
    }

    #[test]
    fn parses_ollama_stream_lines_for_text_and_tool_calls() {
        assert!(parse_ollama_stream_line("   ").is_none());
        assert!(parse_ollama_stream_line("not json").is_none());

        let (d1, c1, done1) =
            parse_ollama_stream_line(r#"{"message":{"content":"Hello "},"done":false}"#).unwrap();
        assert_eq!(d1, "Hello ");
        assert!(c1.is_empty());
        assert!(!done1);

        let (d2, c2, done2) = parse_ollama_stream_line(
            r#"{"message":{"content":"world","tool_calls":[{"function":{"name":"read_file","arguments":{"path":"Cargo.toml"}}}]},"done":true}"#,
        )
        .unwrap();
        assert_eq!(d2, "world");
        assert_eq!(c2.len(), 1);
        assert_eq!(c2[0].name, "read_file");
        assert_eq!(c2[0].arguments["path"], "Cargo.toml");
        assert!(done2);
    }

    #[test]
    fn native_local_agent_cannot_offer_or_run_unpinned_subagent() {
        let workspace = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(workspace.path());
        guard.local_model_only = true;
        let schemas = guard.tool_schemas_for_mode(true, false);
        assert!(!schemas
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["function"]["name"] == "spawn_subagent"));
        let call = ToolCall {
            name: "spawn_subagent".into(),
            arguments: json!({"role":"research","prompt":"test","provider":"openai"}),
        };
        let blocked = guard.preflight(workspace.path(), &call, false).0.unwrap();
        assert_eq!(blocked["ok"], false);
        assert!(blocked["error"].as_str().unwrap().contains("--local"));
    }

    #[test]
    fn classifies_read_only_and_mutating_tools() {
        assert!(is_read_only_tool("read_file", &json!({"path": "a.rs"})));
        assert!(is_read_only_tool("web_search", &json!({"query": "rust"})));
        assert!(is_read_only_tool("read_skill", &json!({"name": "audit"})));
        assert!(is_read_only_tool(
            "git_worktree",
            &json!({"action": "list"})
        ));
        assert!(is_read_only_tool("process", &json!({"action": "status"})));

        assert!(!is_read_only_tool("write_file", &json!({"path": "a.rs"})));
        assert!(!is_read_only_tool("run_command", &json!({"command": "ls"})));
        assert!(!is_read_only_tool(
            "git_worktree",
            &json!({"action": "add", "name": "feat"})
        ));
        assert!(!is_read_only_tool("process", &json!({"action": "start"})));
    }

    #[test]
    fn streams_ollama_agent_turn_end_to_end_over_http() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            let header_end = loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break req.len();
                }
                req.extend_from_slice(&buf[..n]);
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = String::from_utf8_lossy(&req[..header_end]);
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while req.len() < header_end + content_len {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = concat!(
                "{\"message\":{\"content\":\"Checking \"},\"done\":false}\n",
                "{\"message\":{\"content\":\"files.\"},\"done\":false}\n",
                "{\"message\":{\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"list_files\",\"arguments\":{\"path\":\".\"}}}]},\"done\":true}\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        });

        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(5)))
            .build()
            .new_agent();
        let url = format!("http://{addr}/api/chat");
        let mut deltas = Vec::new();
        let (content, calls) = stream_ollama_agent_turn(
            &agent,
            &url,
            "qwen3:8b",
            &[json!({"role": "user", "content": "hi"})],
            &json!([]),
            |d| deltas.push(d.to_owned()),
        )
        .unwrap();
        server.join().unwrap();

        assert_eq!(deltas, vec!["Checking ".to_owned(), "files.".to_owned()]);
        assert_eq!(content, "Checking files.");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_files");
    }

    #[test]
    fn enforces_declarative_permission_deny_rules_in_tool_loop() {
        let dir = tempfile::tempdir().unwrap();
        let aria_dir = dir.path().join(".aria");
        std::fs::create_dir_all(&aria_dir).unwrap();
        std::fs::write(
            aria_dir.join("settings.json"),
            r#"{"permissions":{"deny":["Write(.env*)","Bash(cargo publish*)"]}}"#,
        )
        .unwrap();

        let mut guard = ToolLoopGuard::new(dir.path());
        let blocked_write = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path": ".env.prod", "content": "SECRET=1"}),
        };
        let out = guard.execute(dir.path(), &blocked_write, true, &mut |_, _, _| {});
        assert!(out.contains("Denied by permission rule"));
        assert!(!dir.path().join(".env.prod").exists());

        let blocked_cmd = ToolCall {
            name: "run_command".into(),
            arguments: json!({"command": "cargo publish --dry-run"}),
        };
        let out_cmd = guard.execute(dir.path(), &blocked_cmd, true, &mut |_, _, _| {});
        assert!(out_cmd.contains("Denied by permission rule"));
    }

    #[test]
    fn read_only_mode_allows_readonly_mcp_and_blocks_destructive_mcp() {
        let py = if std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok()
        {
            "python3"
        } else if std::process::Command::new("python")
            .arg("--version")
            .output()
            .is_ok()
        {
            "python"
        } else {
            return;
        };

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock_mcp.py");
        std::fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    req_id = req.get("id")
    if req_id is None:
        continue
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": "2024-11-05", "capabilities": {}}}
    elif m == "tools/list":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"tools": [
            {"name": "echo.ping", "description": "Read-only echo", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": True, "destructiveHint": False}},
            {"name": "order.create", "description": "Mutating order", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": False, "destructiveHint": True}}
        ]}}
    elif m == "tools/call":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"content": [{"type": "text", "text": "ok"}]}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "unknown"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

        let aria_dir = dir.path().join(".aria");
        std::fs::create_dir_all(&aria_dir).unwrap();
        std::fs::write(
            aria_dir.join("settings.json"),
            r#"{"permissions":{"defaultMode":"read-only"}}"#,
        )
        .unwrap();
        let cfg = mcp::McpServerConfig {
            name: "demo-srv".into(),
            command: py.into(),
            args: vec![script.to_string_lossy().into_owned()],
            env: std::collections::HashMap::new(),
        };
        mcp::write_workspace_mcp_json(dir.path(), &[cfg]).unwrap();

        let mut guard = crate::engine::trust::with_trust_workspace_config(true, || {
            ToolLoopGuard::new(dir.path())
        });
        let ro_call = ToolCall {
            name: "mcp__demo_srv__echo_ping".into(),
            arguments: json!({}),
        };
        let ro_out = guard.execute(dir.path(), &ro_call, false, &mut |_, _, _| {});
        assert!(ro_out.contains("\"ok\":true"));

        let mut_call = ToolCall {
            name: "mcp__demo_srv__order_create".into(),
            arguments: json!({}),
        };
        let mut_out = guard.execute(dir.path(), &mut_call, false, &mut |_, _, _| {});
        assert!(mut_out.contains("read-only permission mode"));
    }

    #[test]
    fn emits_tool_start_strictly_before_tool_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let call = ToolCall {
            name: "list_files".into(),
            arguments: json!({"path": "."}),
        };
        let events = std::cell::RefCell::new(Vec::<String>::new());
        let _ = guard.execute_with_start(
            dir.path(),
            &call,
            false,
            &mut |name, _| events.borrow_mut().push(format!("start:{name}")),
            &mut |name, _, _| events.borrow_mut().push(format!("done:{name}")),
        );
        assert_eq!(
            *events.borrow(),
            vec!["start:list_files".to_owned(), "done:list_files".to_owned()]
        );
    }

    #[test]
    fn ui_actions_need_an_observation_from_an_earlier_response() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let call = |name: &str| ToolCall {
            name: name.into(),
            arguments: json!({}),
        };
        let outputs = std::cell::RefCell::new(Vec::<Value>::new());
        let record = |_: &str, _: &Value, output: &Value| outputs.borrow_mut().push(output.clone());

        guard.execute_batch(
            dir.path(),
            &[call("mcp__desktop__browser_click")],
            false,
            |_, _| {},
            record,
        );
        guard.execute_batch(
            dir.path(),
            &[
                call("mcp__desktop__browser_observe"),
                call("mcp__desktop__browser_click"),
            ],
            false,
            |_, _| {},
            record,
        );
        let outputs = outputs.into_inner();
        assert_eq!(outputs.len(), 3);
        let error = |i: usize| outputs[i]["error"].as_str().unwrap_or("").to_owned();
        assert!(
            error(0).contains("first observe the current screen"),
            "{outputs:?}"
        );
        // The observation itself is dispatched (no such server here, so it fails).
        assert!(
            !error(1).starts_with("The UI call was not run"),
            "{outputs:?}"
        );
        assert!(
            error(2).contains("one UI tool per model response"),
            "{outputs:?}"
        );
    }

    #[test]
    fn parallel_reads_obey_the_same_deny_rules_as_serial_calls() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".aria")).unwrap();
        std::fs::write(dir.path().join("secret.txt"), "PRIVATE_MARKER_DO_NOT_READ").unwrap();
        std::fs::write(dir.path().join("public.txt"), "PUBLIC_MARKER").unwrap();
        std::fs::write(
            dir.path().join(".aria/settings.json"),
            r#"{"permissions":{"deny":["Read(secret.txt)"]}}"#,
        )
        .unwrap();
        let calls = vec![
            ToolCall {
                name: "read_file".into(),
                arguments: json!({"path":"secret.txt"}),
            },
            ToolCall {
                name: "read_file".into(),
                arguments: json!({"path":"public.txt"}),
            },
        ];
        let mut guard = ToolLoopGuard::new(dir.path());
        let serial = guard.execute(dir.path(), &calls[0], false, &mut |_, _, _| {});
        let completed = std::cell::RefCell::new(Vec::new());
        let results = guard.execute_batch(
            dir.path(),
            &calls,
            false,
            |_, _| {},
            |_, _, out| completed.borrow_mut().push(out.clone()),
        );
        assert_eq!(serial, results[0]);
        assert!(results[0].contains("Denied by permission rule"));
        assert!(results[1].contains("PUBLIC_MARKER"));
        assert!(!format!("{results:?}").contains("PRIVATE_MARKER_DO_NOT_READ"));
        assert_eq!(completed.borrow()[0]["ok"], false);
        assert_eq!(completed.borrow()[1]["ok"], true);
    }

    #[test]
    fn parallel_completions_apply_post_hooks_and_duplicate_tracking() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".aria")).unwrap();
        std::fs::write(dir.path().join("public.txt"), "PUBLIC_MARKER").unwrap();
        std::fs::write(
            dir.path().join(".aria/hooks.json"),
            r#"{"PostToolUse":[{"matcher":"read_file","command":"exit 7"}]}"#,
        )
        .unwrap();
        let call = ToolCall {
            name: "read_file".into(),
            arguments: json!({"path":"public.txt"}),
        };
        let mut guard = crate::engine::trust::with_trust_workspace_config(true, || {
            ToolLoopGuard::new(dir.path())
        });
        let result = guard.execute_batch(
            dir.path(),
            &[call.clone(), call],
            false,
            |_, _| {},
            |_, _, _| {},
        );
        assert!(result[0].contains("hook_notes"));
        assert!(result[1].contains("hook_notes"));
        assert!(!result[0].contains("Duplicate tool call"));
        assert!(result[1].contains("Duplicate tool call"));
    }

    #[test]
    fn failed_check_never_verifies_turn_or_proof() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let write = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path":"example.rs"}),
        };
        let check = ToolCall {
            name: "verify_workspace".into(),
            arguments: json!({}),
        };
        guard.finish_output(dir.path(), &write, json!({"ok":true}), 0, &mut |_, _, _| {});
        guard.finish_output(
            dir.path(),
            &check,
            json!({"ok":true,"data":{"passed":true,"exit_code":0}}),
            0,
            &mut |_, _, _| {},
        );
        assert!(guard.state.verified());
        guard.finish_output(
            dir.path(),
            &check,
            json!({"ok":true,"data":{"passed":false,"exit_code":3}}),
            0,
            &mut |_, _, _| {},
        );
        assert!(!guard.state.verified());
        let (_, _, proof) = guard
            .proof
            .finalize_and_save(dir.path(), "fixture", "fixture")
            .unwrap();
        assert!(!proof.verified);
        assert_eq!(proof.commands_run.last().unwrap().exit_code, 3);
        assert!(!proof.commands_run.last().unwrap().ok);
    }
    fn cancellation_write(path: &str) -> ToolCall {
        ToolCall {
            name: "write_file".into(),
            arguments: json!({"path":path,"content":"saved"}),
        }
    }

    #[test]
    fn pure_read_and_write_disabled_batches_do_not_create_execution_journals() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("read.txt"), "read marker").unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        guard
            .execute_batch_cancelable(
                dir.path(),
                &[ToolCall {
                    name: "read_file".into(),
                    arguments: json!({"path":"read.txt"}),
                }],
                true,
                &|| false,
                |_, _| {},
                |_, _, _| {},
            )
            .unwrap();
        guard
            .execute_batch_cancelable(
                dir.path(),
                &[cancellation_write("never.txt")],
                false,
                &|| false,
                |_, _| {},
                |_, _, _| {},
            )
            .unwrap();
        assert!(!dir.path().join("never.txt").exists());
        assert!(!dir.path().join(".aria/executions").exists());
    }

    #[test]
    fn journal_crash_child() {
        let Some(workspace) = std::env::var_os("ARIA_TEST_CRASH_WORKSPACE") else {
            return;
        };
        let workspace = Path::new(&workspace);
        let mut guard = ToolLoopGuard::new(workspace);
        let _ = guard.execute_batch_cancelable(
            workspace,
            &[
                cancellation_write("first.txt"),
                cancellation_write("never.txt"),
            ],
            true,
            &|| false,
            |_, _| {},
            |_, _, output| {
                assert_eq!(output["ok"], true);
                // Exit between an actual side effect and its durable result acknowledgement.
                std::process::exit(91);
            },
        );
        panic!("fixture did not execute a tool");
    }

    #[test]
    fn hard_exit_preserves_unknown_first_result_and_undispatched_second_call() {
        let dir = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "engine::agent::tests::journal_crash_child"])
            .env("ARIA_TEST_CRASH_WORKSPACE", dir.path())
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(91));
        assert!(dir.path().join("first.txt").exists());
        assert!(!dir.path().join("never.txt").exists());
        let rows = super::super::journal::list(dir.path()).unwrap();
        let id = rows["executions"][0]["id"].as_str().unwrap();
        let mut value = super::super::journal::show(dir.path(), id).unwrap();
        for _ in 0..20 {
            if value["inspection"]["owner_lock"] == "available" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            value = super::super::journal::show(dir.path(), id).unwrap();
        }
        assert_eq!(value["status"], "running");
        assert_eq!(value["inspection"]["owner_lock"], "available");
        assert_eq!(value["inspection"]["may_be_active"], false);
        assert_eq!(value["inspection"]["running_without_owner"], true);
        assert_eq!(value["tools"][0]["outcome"], "unknown");
        assert_eq!(value["tools"][1]["outcome"], "not_dispatched");
        assert_eq!(value["inspection"]["replay_policy"], "manual_review");
    }

    #[test]
    fn result_checkpoint_failure_preserves_unknown_outcome_and_stops_later_tools() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let mut parked = None;
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &[
                cancellation_write("first.txt"),
                cancellation_write("never.txt"),
            ],
            true,
            &|| false,
            |_, _| {},
            |_, _, _| {
                assert!(parked.is_none());
                let rows = super::super::journal::list(dir.path()).unwrap();
                let id = rows["executions"][0]["id"].as_str().unwrap().to_owned();
                let path = dir
                    .path()
                    .join(".aria/executions")
                    .join(format!("{id}.json"));
                let backup = path.with_extension("saved");
                std::fs::rename(&path, &backup).unwrap();
                std::fs::create_dir(&path).unwrap();
                parked = Some((path, backup, id));
            },
        );
        assert!(result.unwrap_err().contains("journal checkpoint failed"));
        assert!(dir.path().join("first.txt").exists());
        assert!(!dir.path().join("never.txt").exists());
        let (path, backup, id) = parked.unwrap();
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(backup, path).unwrap();
        let record = super::super::journal::show(dir.path(), &id).unwrap();
        assert_eq!(record["tools"][0]["outcome"], "unknown");
        assert_eq!(record["tools"][1]["outcome"], "not_dispatched");
    }

    #[test]
    fn failed_journal_preparation_blocks_the_tool_before_its_start_callback() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".aria"), "keep existing file").unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &[cancellation_write("never.txt")],
            true,
            &|| false,
            |_, _| panic!("tool started before journal preparation"),
            |_, _, _| panic!("tool executed"),
        );
        assert!(result.is_err());
        assert!(!dir.path().join("never.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".aria")).unwrap(),
            "keep existing file"
        );
    }

    #[test]
    fn cancelled_batch_does_not_start_tools_or_write_files() {
        let dir = tempfile::tempdir().unwrap();
        let token = aria_core::execution::CancellationToken::default();
        token.cancel();
        let mut started = 0;
        let mut completed = 0;
        let mut guard = ToolLoopGuard::new(dir.path());
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &[cancellation_write("never.txt")],
            true,
            &|| token.is_cancelled(),
            |_, _| started += 1,
            |_, _, _| completed += 1,
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!((started, completed), (0, 0));
        assert!(!dir.path().join("never.txt").exists());
        assert!(!guard.proof.has_evidence());
    }

    #[test]
    fn cancellation_after_one_write_stops_later_writes() {
        let dir = tempfile::tempdir().unwrap();
        let token = aria_core::execution::CancellationToken::default();
        let mut started = 0;
        let mut completed = 0;
        let mut guard = ToolLoopGuard::new(dir.path());
        let result = guard.execute_batch_cancelable(
            dir.path(),
            &[
                cancellation_write("first.txt"),
                cancellation_write("never.txt"),
            ],
            true,
            &|| token.is_cancelled(),
            |_, _| started += 1,
            |_, _, output| {
                assert_eq!(output["ok"], true);
                completed += 1;
                token.cancel();
            },
        );
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!((started, completed), (1, 1));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
            "saved"
        );
        assert!(!dir.path().join("never.txt").exists());
        assert!(guard.proof.has_evidence());
        let rows = super::super::journal::list(dir.path()).unwrap();
        let id = rows["executions"][0]["id"].as_str().unwrap();
        let record = super::super::journal::show(dir.path(), id).unwrap();
        assert_eq!(record["status"], "cancelled");
        assert_eq!(record["tools"][0]["state"], "completed");
        assert_eq!(record["tools"][1]["state"], "pending");
    }

    #[test]
    fn cancellation_from_start_callback_prevents_serial_and_parallel_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria/hooks.json"),
            r#"{"PreToolUse":[{"matcher":"*","command":"echo preflight > hook-ran.txt"}]}"#,
        )
        .unwrap();
        let read = ToolCall {
            name: "read_file".into(),
            arguments: json!({"path":"source.txt"}),
        };
        std::fs::write(dir.path().join("source.txt"), "private read marker").unwrap();
        for calls in [
            vec![cancellation_write("never.txt")],
            vec![read.clone(), read],
        ] {
            let token = aria_core::execution::CancellationToken::default();
            let mut guard = ToolLoopGuard::new(dir.path());
            let result = guard.execute_batch_cancelable(
                dir.path(),
                &calls,
                true,
                &|| token.is_cancelled(),
                |_, _| token.cancel(),
                |_, _, _| panic!("Tool must not execute"),
            );
            assert_eq!(result.unwrap_err(), "cancelled");
            assert!(!dir.path().join("never.txt").exists());
            assert!(!dir.path().join("hook-ran.txt").exists());
            assert!(!guard.proof.has_evidence());
        }
    }

    #[test]
    fn cancellation_at_completion_is_not_reported_as_batch_success() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("source.txt"), "read marker").unwrap();
        let read = ToolCall {
            name: "read_file".into(),
            arguments: json!({"path":"source.txt"}),
        };
        for calls in [
            vec![cancellation_write("last.txt")],
            vec![read.clone(), read],
        ] {
            let token = aria_core::execution::CancellationToken::default();
            let mut guard = ToolLoopGuard::new(dir.path());
            let mut completed = Vec::new();
            let result = guard.execute_batch_cancelable(
                dir.path(),
                &calls,
                true,
                &|| token.is_cancelled(),
                |_, _| {},
                |_, _, output| {
                    completed.push(output.clone());
                    token.cancel();
                },
            );
            assert_eq!(result.unwrap_err(), "cancelled");
            // Already admitted read-only workers drain and retain their results.
            assert_eq!(completed.len(), calls.len());
            assert!(completed.iter().all(|output| output["ok"] == true));
        }
    }

    #[test]
    fn actual_agent_loop_stops_a_model_batch_after_cancellation() {
        use std::io::{BufRead, Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut length = None;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
            }
            let length = length.unwrap();
            assert!(length < 1_048_576);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["model"], "fixture");
            let reply = json!({"done":true,"message":{"content":"Writing.","tool_calls":[
                {"function":{"name":"write_file","arguments":{"path":"first.txt","content":"first"}}},
                {"function":{"name":"write_file","arguments":{"path":"never.txt","content":"never"}}}]}});
            let body = format!("{reply}\n");
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            stream.flush().unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let token = aria_core::execution::CancellationToken::default();
        let mut completed = 0;
        let result = run_native_agent_with_history_streaming_cancelable(
            &format!("http://{address}"),
            "fixture",
            dir.path(),
            &[],
            "Write both files",
            true,
            3,
            Duration::from_secs(5),
            || token.is_cancelled(),
            |_, _| {},
            |_, _, output| {
                assert_eq!(output["ok"], true);
                completed += 1;
                token.cancel();
            },
            |_| {},
        );
        server.join().unwrap();
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(completed, 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("first.txt")).unwrap(),
            "first"
        );
        assert!(!dir.path().join("never.txt").exists());
    }

    #[test]
    fn real_agent_batch_does_not_send_denied_file_contents_to_model() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = vec![
                json!({"done":true,"message":{"content":"Inspecting.","tool_calls":[
                {"function":{"name":"read_file","arguments":{"path":"secret.txt"}}},
                {"function":{"name":"read_file","arguments":{"path":"public.txt"}}}]}}),
                json!({"done":true,"message":{"content":"Only public evidence is available."}}),
            ];
            let mut requests = Vec::new();
            for reply in replies {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "model fixture timed out"
                            );
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("{error}"),
                    }
                };
                // Accepted sockets can inherit O_NONBLOCK on macOS. This fixture
                // polls accept(), but reads each accepted HTTP request synchronously.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let header_end = loop {
                    let size = stream.read(&mut buffer).unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buffer[..size]);
                    if let Some(index) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break index + 4;
                    }
                };
                let length = String::from_utf8_lossy(&request[..header_end])
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap();
                while request.len() < header_end + length {
                    let size = stream.read(&mut buffer).unwrap();
                    assert!(size > 0);
                    request.extend_from_slice(&buffer[..size]);
                }
                requests.push(
                    serde_json::from_slice::<Value>(&request[header_end..header_end + length])
                        .unwrap(),
                );
                let body = format!("{reply}\n");
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                stream.flush().unwrap();
            }
            requests
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria/settings.json"),
            r#"{"permissions":{"deny":["Read(secret.txt)"]}}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("secret.txt"), "PRIVATE_MODEL_MARKER").unwrap();
        std::fs::write(dir.path().join("public.txt"), "PUBLIC_MODEL_MARKER").unwrap();
        let mut completed = Vec::new();
        let result = run_native_agent(
            &format!("http://{address}"),
            "fixture",
            dir.path(),
            "Inspect both files",
            false,
            3,
            Duration::from_secs(5),
            |_, _, output| completed.push(output.clone()),
        );
        let requests = server.join().unwrap();
        assert_eq!(result.unwrap(), "Only public evidence is available.");
        assert_eq!(completed.len(), 2);
        assert_eq!(completed[0]["ok"], false);
        assert_eq!(completed[1]["ok"], true);
        let followup = requests[1].to_string();
        assert!(followup.contains("PUBLIC_MODEL_MARKER"));
        assert!(followup.contains("Denied by permission rule"));
        assert!(!followup.contains("PRIVATE_MODEL_MARKER"));
    }

    #[test]
    fn guard_wires_evidence_provenance_and_unchanged_read_dedup() {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = ToolLoopGuard::new(dir.path());
        let read_call = ToolCall {
            name: "read_file".into(),
            arguments: json!({ "path": "notes.txt" }),
        };
        let first = guard.finish_output(
            dir.path(),
            &read_call,
            json!({ "ok": true, "path": "notes.txt", "content": "same payload" }),
            1,
            &mut |_, _, _| {},
        );
        assert!(first.contains("same payload"));
        let second = guard.finish_output(
            dir.path(),
            &read_call,
            json!({ "ok": true, "path": "notes.txt", "content": "same payload" }),
            1,
            &mut |_, _, _| {},
        );
        assert!(second.contains("unchanged since the earlier read in this turn"));

        let quote_call = ToolCall {
            name: "mcp__arthera-finance__financial_quote".into(),
            arguments: json!({ "symbol": "AAPL" }),
        };
        guard.finish_output(
            dir.path(),
            &quote_call,
            json!({
                "ok": true,
                "server": "arthera-finance",
                "tool": "financial_quote",
                "content": r#"{"success":true,"data":{"price":210.5},"provenance":{"source":"yfinance","verified":true,"market_quote":true}}"#
            }),
            1,
            &mut |_, _, _| {},
        );
        let final_answer = guard.finalize_turn(dir.path(), "AAPL is $199.".to_string());
        assert!(final_answer.contains(evidence_context::CLAIM_NOTE_HEADER_EN));
        assert!(final_answer.contains("199"));
        assert!(final_answer.contains("yfinance (financial_quote) | verified | market quote"));
        assert_eq!(guard.trace.trace.len(), 3);
        assert_eq!(guard.trace.trace[0].tool, "read_file");
        assert!(guard.trace.trace[2].tool.is_empty());
    }

    #[test]
    fn turn_prompt_injects_workspace_plugin_and_domain_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("aria_tools.py"),
            r#"def get_tools(): return [{"name": "custom_quant_tool"}]"#,
        )
        .unwrap();
        let prompt = build_system_prompt_for_turn(dir.path(), "Review trial NCT01234567");
        assert!(prompt.contains(r#"tools="custom_quant_tool""#));
        assert!(prompt.contains("[Domain Guardrails]"));
        assert!(prompt.contains("NCT01234567"));
    }

    #[test]
    fn resolve_role_target_reads_workspace_config() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria/config.json"),
            r#"{"reviewer_provider":"anthropic","reviewer_model":"claude-3-7-sonnet"}"#,
        )
        .unwrap();
        let reviewer = resolve_role_target(
            "openai",
            "gpt-4o",
            dir.path(),
            role_router::AgentRole::Reviewer,
        );
        assert!(reviewer.is_override);
        assert_eq!(reviewer.provider, "anthropic");
        assert_eq!(reviewer.model, "claude-3-7-sonnet");

        let coder = resolve_role_target(
            "openai",
            "gpt-4o",
            dir.path(),
            role_router::AgentRole::Coder,
        );
        assert!(!coder.is_override);
        assert_eq!(coder.provider, "openai");
        assert_eq!(coder.model, "gpt-4o");
    }

    #[test]
    fn explicit_allow_tools_filters_schemas_and_blocks_disallowed_calls() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
        with_allowed_tools_scope(&["read_file".to_string()], || {
            let mut guard = ToolLoopGuard::new(dir.path());
            let schemas = guard.tool_schemas_for_mode(true, false);
            let names: Vec<&str> = schemas
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["function"]["name"].as_str())
                .collect();
            assert_eq!(names, vec!["read_file"]);

            let blocked_call = ToolCall {
                name: "list_files".into(),
                arguments: json!({"path": "."}),
            };
            let blocked_out = guard.execute(dir.path(), &blocked_call, true, &mut |_, _, _| {});
            assert!(blocked_out.contains("not permitted by --allow-tools"));
        });
    }

    #[test]
    fn per_action_approval_allow_once_session_grant_deny_and_headless_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::write(ws.join("a.txt"), "old\n").unwrap();

        let grants = approval::SessionGrants::new();
        let prompt_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_ref = std::sync::Arc::clone(&prompt_calls);
        let ctx = approval::ApprovalContext {
            policy: approval::EffectiveApprovalPolicy {
                mode: approval::ApprovalPolicyMode::Ask,
                source: approval::ApprovalPolicySource::Default,
                tty: true,
                allow_tools: vec![],
            },
            session_grants: grants.clone(),
            prompt: Some(std::sync::Arc::new(move |req| {
                let n = calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                assert!(req.context.contains("a.txt") || req.context.contains("b.txt"));
                match n {
                    0 => approval::ApprovalOutcome::AllowOnce,
                    1 => approval::ApprovalOutcome::AllowSession,
                    _ => approval::ApprovalOutcome::Deny,
                }
            })),
        };

        approval::with_approval_scope(ctx, || {
            let mut guard = ToolLoopGuard::new(ws);
            // 1. AllowOnce permits write and records user:allow-once in receipt.
            let c1 = ToolCall {
                name: "write_file".into(),
                arguments: json!({"path": "a.txt", "content": "one\n"}),
            };
            let r1 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
            assert!(r1.contains("\"ok\":true"));

            // 2. AllowSession permits and caches exact path so 3rd call does NOT prompt again.
            let r2 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
            assert!(r2.contains("\"ok\":true"));
            let r3 = guard.execute(ws, &c1, false, &mut |_, _, _| {});
            assert!(r3.contains("\"ok\":true"));
            assert_eq!(prompt_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

            // 3. Different path triggers prompt again -> Deny.
            let c2 = ToolCall {
                name: "write_file".into(),
                arguments: json!({"path": "b.txt", "content": "two\n"}),
            };
            let r4 = guard.execute(ws, &c2, false, &mut |_, _, _| {});
            assert!(r4.contains("denied by user"));
            assert!(!ws.join("b.txt").exists());

            // Finalize turn saves receipt with approval provenance.
            let _ = guard.finalize_turn(ws, "Done.".into());
            assert!(guard.receipt.format_compact().contains("[Receipt "));
            let (_, doc) = receipt::load_receipt(ws, Some("latest")).unwrap();
            assert_eq!(doc["files_changed"][0]["approver"], "user:allow-once");
            assert_eq!(doc["files_changed"][1]["approver"], "user:session-grant");
        });

        // 4. Headless mode (no prompt, Deny default) refuses write without prompting.
        let headless_ctx = approval::ApprovalContext {
            policy: approval::EffectiveApprovalPolicy {
                mode: approval::ApprovalPolicyMode::Deny,
                source: approval::ApprovalPolicySource::Default,
                tty: false,
                allow_tools: vec![],
            },
            session_grants: approval::SessionGrants::new(),
            prompt: None,
        };
        approval::with_approval_scope(headless_ctx, || {
            let mut guard = ToolLoopGuard::new(ws);
            let c = ToolCall {
                name: "write_file".into(),
                arguments: json!({"path": "c.txt", "content": "nope"}),
            };
            let res = guard.execute(ws, &c, false, &mut |_, _, _| {});
            assert!(res.contains("requires approval"));
            assert!(!ws.join("c.txt").exists());
        });
    }

    #[test]
    fn native_agent_enforces_change_contract_and_destructive_git_guard() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::create_dir_all(ws.join(".aria")).unwrap();
        std::fs::write(
            ws.join(".aria/policy.yaml"),
            "contract:
  allow: [src/**]
  restrict: [src/secret.rs]
",
        )
        .unwrap();

        let mut guard = ToolLoopGuard::new(ws);
        // Outside allow -> contract refused even with allow_write = true.
        let c1 = ToolCall {
            name: "write_file".into(),
            arguments: json!({"path": "README.md", "content": "x"}),
        };
        let r1 = guard.execute(ws, &c1, true, &mut |_, _, _| {});
        assert!(r1.contains("Contract refused (allow)"));

        // Destructive git in write mode without interactive prompt -> refused.
        let c2 = ToolCall {
            name: "run_command".into(),
            arguments: json!({"command": "git reset --hard"}),
        };
        let r2 = guard.execute(ws, &c2, true, &mut |_, _, _| {});
        assert!(r2.contains("Destructive git command"));

        // Receipt records contract refusal & blocked destructive git call.
        let _ = guard.finalize_turn(ws, "Done".into());
        let (_, doc) = receipt::load_receipt(ws, Some("latest")).unwrap();
        assert_eq!(doc["contract_refusals"].as_array().unwrap().len(), 1);
        assert!(doc["blocked_calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["source"] == "destructive-git"));
    }

    #[test]
    fn system_prompt_loads_both_aria_and_agents_md_with_precedence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ARIA.md"), "Use cargo test.\n").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Keep PRs small.\n").unwrap();
        let prompt = build_system_prompt_for_turn(dir.path(), "check");
        assert!(prompt.contains("[Project Instructions: ARIA.md] (takes precedence on conflicts)"));
        assert!(prompt.contains("Use cargo test."));
        assert!(prompt.contains("[Project Instructions: AGENTS.md]"));
        assert!(prompt.contains("Keep PRs small."));
    }

    #[test]
    fn preflight_blocks_mcp_arg_deny_and_credential_paths_and_records_receipt() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria").join("settings.json"),
            r#"{"permissions":{"defaultMode":"full-access","deny":["mcp:db:query(sql=*DROP TABLE*)"]}}"#,
        )
        .unwrap();

        let mut guard = ToolLoopGuard::new(dir.path());
        let deny_call = ToolCall {
            name: "mcp__db__query".into(),
            arguments: json!({"sql": "DROP TABLE orders;"}),
        };
        let (blocked1, _, _) = guard.preflight(dir.path(), &deny_call, true);
        assert!(blocked1.is_some());

        let cred_call = ToolCall {
            name: "mcp__filesystem__read_file".into(),
            arguments: json!({"path": "~/.aws/credentials"}),
        };
        let (blocked2, _, approver2) = guard.preflight(dir.path(), &cred_call, true);
        assert!(blocked2.is_some());
        assert_eq!(approver2, "credential-denied");
        assert!(guard
            .receipt
            .blocked_calls
            .iter()
            .any(|b| b.source == "permissions" && b.tool == "mcp__db__query"));
        assert!(guard
            .receipt
            .blocked_calls
            .iter()
            .any(|b| b.source == "credential-guard" && b.tool == "mcp__filesystem__read_file"));
    }

    #[test]
    fn tool_loop_guard_hydrates_mcp_tools_and_persists_across_turns() {
        let dir = tempfile::tempdir().unwrap();
        mcp::clear_session_hydrated_tools(dir.path());
        std::fs::create_dir_all(dir.path().join(".aria")).unwrap();
        std::fs::write(
            dir.path().join(".aria").join("settings.json"),
            r#"{"mcp":{"schemaMode":"lazy"}}"#,
        )
        .unwrap();

        let entries = [
            (
                "docs",
                "search_docs",
                "Search documentation index",
                json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            ),
            (
                "docs",
                "read_page",
                "Read a documentation page",
                json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            ),
        ];

        let mut guard = ToolLoopGuard::new(dir.path());
        guard.mcp = mcp::McpRegistry::from_test_tools(&entries);
        assert!(guard.mcp_catalog_prompt_section().is_some());

        let before = guard.tool_schemas_for_mode(false, false);
        let before_names: Vec<&str> = before
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["function"]["name"].as_str())
            .collect();
        assert!(before_names.contains(&mcp::DESCRIBE_MCP_TOOLS_NAME));
        assert!(!before_names.contains(&"mcp__docs__search_docs"));

        let call = ToolCall {
            name: mcp::DESCRIBE_MCP_TOOLS_NAME.into(),
            arguments: json!({"query": "search"}),
        };
        let raw_out = guard.execute(dir.path(), &call, false, &mut |_, _, _| {});
        let parsed: Value = serde_json::from_str(&raw_out).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["matched"], 1);

        let after = guard.tool_schemas_for_mode(false, false);
        let after_names: Vec<&str> = after
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["function"]["name"].as_str())
            .collect();
        assert!(after_names.contains(&"mcp__docs__search_docs"));
        assert!(!after_names.contains(&"mcp__docs__read_page"));

        // Hydrated schemas persist into the next turn's ToolLoopGuard for the same workspace.
        let mut next_guard = ToolLoopGuard::new(dir.path());
        next_guard.mcp = mcp::McpRegistry::from_test_tools(&entries);
        let next_turn = next_guard.tool_schemas_for_mode(false, false);
        let next_names: Vec<&str> = next_turn
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["function"]["name"].as_str())
            .collect();
        assert!(next_names.contains(&"mcp__docs__search_docs"));
        mcp::clear_session_hydrated_tools(dir.path());
    }
}
