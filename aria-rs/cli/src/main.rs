mod chat;
mod ci_check;
mod cli_args;
mod completions;
mod contract;
mod delivery_ci;
mod diagnostics;
mod engine;
mod frontend;
mod local_model;
mod model_select;
mod providers_cli;
mod render;
mod review_gate;
mod review_parse;
mod risk;
mod runtime;
mod sessions;
mod state;
mod storage;
mod stream;
mod updates;
mod verify;
mod worker;

use cli_args::{has_native_subcommand, parse, IndexKind, Mode, Options, PackAction, HELP};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read};
use std::{env, ffi::OsString, path::PathBuf, time::Duration};

/// A repository file list; bounded as in the native indexer.
const MAX_INDEX_REQUEST: u64 = 256 * 1024 * 1024;

fn run_python(
    python: OsString,
    workspace: PathBuf,
    args: Vec<OsString>,
    state_root: Option<PathBuf>,
) -> Result<i32, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|e| format!("Workspace: {e}"))?;
    if !workspace.is_dir() {
        return Err("Workspace must be a directory".into());
    }
    let mut command = runtime::command(&python, "cli");
    command
        .args(args)
        // Piped input/output must use the same UTF-8 contract as the tool bridge,
        // including Windows where Python otherwise uses the locale code page.
        .env("PYTHONIOENCODING", "utf-8")
        .current_dir(workspace);
    if let Some(root) = state_root {
        command.env("ARIA_HOME", root);
    }
    // Unix exec preserves the terminal, signals and Python exit status.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(format!("Python runtime: {}", command.exec()))
    }
    #[cfg(not(unix))]
    {
        command
            .status()
            .map(|s| s.code().unwrap_or(1))
            .map_err(|e| format!("Python runtime: {e}"))
    }
}

fn run(options: Options) -> Result<i32, String> {
    match options.mode {
        Mode::Help => {
            print!("{HELP}");
            Ok(0)
        }
        Mode::Completions(shell) => {
            print!("{}", completions::script(&shell)?);
            Ok(0)
        }
        Mode::Version => {
            println!("aria-code {} (experimental)", env!("ARIA_PRODUCT_VERSION"));
            Ok(0)
        }
        Mode::Physical(args) => aria_physical::entry(&args),
        Mode::Buildtools(args) => {
            let msg = engine::buildtools::run_buildtools_cli(&args)?;
            println!("{msg}");
            Ok(0)
        }
        Mode::Training(args) => {
            let msg = engine::world_model::run_training_cli(&options.workspace, &args)?;
            println!("{msg}");
            Ok(0)
        }
        Mode::Relay(args) => engine::relay_client::run_relay_cli(&args),
        Mode::Index(kind) => {
            let mut raw = String::new();
            std::io::stdin()
                .take(MAX_INDEX_REQUEST + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("Index request: {e}"))?;
            if raw.len() as u64 > MAX_INDEX_REQUEST {
                return Err("Index request exceeds 256 MiB".into());
            }
            let invalid = |e: serde_json::Error| format!("Invalid index request: {e}");
            let out = match kind {
                IndexKind::Imports => serde_json::to_string(&aria_graph::resolve(
                    &serde_json::from_str(&raw).map_err(invalid)?,
                )),
                IndexKind::Symbols => serde_json::to_string(&aria_graph::symbols::extract(
                    &serde_json::from_str(&raw).map_err(invalid)?,
                )),
                IndexKind::Changes => serde_json::to_string(&aria_graph::semantic::answer(
                    &serde_json::from_str(&raw).map_err(invalid)?,
                )),
                IndexKind::FindSymbol => {
                    let req: serde_json::Value = serde_json::from_str(&raw).map_err(invalid)?;
                    let sym = req.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let res = engine::tools::find_symbol_structured(&options.workspace, sym)?;
                    serde_json::to_string(&res)
                }
                IndexKind::Impact => {
                    let req: serde_json::Value = serde_json::from_str(&raw).map_err(invalid)?;
                    let paths: Vec<String> = req
                        .get("paths")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| item.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    let res = engine::tools::impact_structured(&options.workspace, &paths)?;
                    serde_json::to_string(&res)
                }
                IndexKind::ProjectGraph => {
                    let res = aria_graph::project::build_project_graph(&options.workspace)?;
                    serde_json::to_string(&res)
                }
                IndexKind::ProjectImpact => {
                    let req: serde_json::Value = serde_json::from_str(&raw).map_err(invalid)?;
                    match req.get("op").and_then(|v| v.as_str()) {
                        Some("render") => {
                            let impact_val =
                                req.get("impact").cloned().ok_or("missing impact payload")?;
                            let impact: aria_graph::project::ProjectImpactPayload =
                                serde_json::from_value(impact_val).map_err(invalid)?;
                            let limit =
                                req.get("limit").and_then(|v| v.as_u64()).unwrap_or(12) as usize;
                            let rendered =
                                aria_graph::project::render_project_impact(&impact, limit);
                            serde_json::to_string(&serde_json::json!({ "rendered": rendered }))
                        }
                        Some("summary") => {
                            let graph_val =
                                req.get("graph").cloned().ok_or("missing graph payload")?;
                            let g: aria_graph::project::ProjectGraphPayload =
                                serde_json::from_value(graph_val).map_err(invalid)?;
                            let summary = aria_graph::project::summarize_project_graph(&g);
                            serde_json::to_string(&serde_json::json!({ "summary": summary }))
                        }
                        _ => {
                            let targets: Vec<String> = req
                                .get("targets")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|item| item.as_str().map(str::to_owned))
                                        .collect()
                                })
                                .unwrap_or_default();
                            let res = if let Some(graph_val) = req.get("graph") {
                                let g: aria_graph::project::ProjectGraphPayload =
                                    serde_json::from_value(graph_val.clone()).map_err(invalid)?;
                                aria_graph::project::compute_project_impact_for_graph(
                                    &options.workspace,
                                    &g,
                                    &targets,
                                )?
                            } else {
                                aria_graph::project::compute_project_impact(
                                    &options.workspace,
                                    &targets,
                                )?
                            };
                            serde_json::to_string(&res)
                        }
                    }
                }
                IndexKind::DeliverySymbols => {
                    let req: aria_graph::delivery::DeliverySymbolsRequest =
                        serde_json::from_str(&raw).map_err(invalid)?;
                    let res = aria_graph::delivery::symbol_changes(&req);
                    serde_json::to_string(&res)
                }
                IndexKind::DeliveryDiff => {
                    let req: aria_graph::delivery::DeliveryDiffRequest =
                        serde_json::from_str(&raw).map_err(invalid)?;
                    let res = aria_graph::delivery::handle_delivery_diff(&req);
                    serde_json::to_string(&res)
                }
            }
            .map_err(|e| e.to_string())?;
            println!("{out}");
            Ok(0)
        }
        Mode::Risk => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("Risk request: {e}"))?;
            if raw.len() > 1024 * 1024 {
                return Err("Risk request exceeds 1 MiB".into());
            }
            let out = risk::handle_risk_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::VerifyPlan => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("VerifyPlan request: {e}"))?;
            if raw.len() > 1024 * 1024 {
                return Err("VerifyPlan request exceeds 1 MiB".into());
            }
            let req: Value = if raw.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&raw).map_err(|e| format!("Invalid verify-plan JSON: {e}"))?
            };
            let paths: Vec<String> = req
                .get("paths")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let out = verify::plan_verification(&options.workspace, &paths);
            println!(
                "{}",
                serde_json::to_string(&out).map_err(|e| e.to_string())?
            );
            Ok(0)
        }
        Mode::VerifyAnalyze => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("VerifyAnalyze request: {e}"))?;
            if raw.len() > 1024 * 1024 {
                return Err("VerifyAnalyze request exceeds 1 MiB".into());
            }
            let out = verify::handle_verify_analyze_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::Diagnostics => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("Diagnostics request: {e}"))?;
            if raw.len() > 1024 * 1024 {
                return Err("Diagnostics request exceeds 1 MiB".into());
            }
            let out = diagnostics::handle_diagnostics_cli(&options.workspace, &raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::ContractCheck => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("ContractCheck request: {e}"))?;
            if raw.len() > 1024 * 1024 {
                return Err("ContractCheck request exceeds 1 MiB".into());
            }
            let out = contract::handle_contract_check_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::SessionExport => {
            let mut raw = String::new();
            std::io::stdin()
                .take(aria_session::MAX_REQUEST_BYTES as u64 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("Session export request: {e}"))?;
            let result = aria_session::handle_request(&raw)?;
            println!("{result}");
            Ok(0)
        }
        Mode::SessionHistory => {
            let mut raw = String::new();
            std::io::stdin()
                .take(aria_session::history::MAX_REQUEST_BYTES as u64 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("Session history request: {e}"))?;
            println!("{}", aria_session::history::handle_request(&raw)?);
            Ok(0)
        }
        Mode::ModelSelect => {
            let mut raw = String::new();
            std::io::stdin()
                .take(10 * 1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("ModelSelect request: {e}"))?;
            if raw.len() > 10 * 1024 * 1024 {
                return Err("ModelSelect request exceeds 10 MiB".into());
            }
            let out = model_select::handle_model_select_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::ReviewGate => {
            let mut raw = String::new();
            std::io::stdin()
                .take(10 * 1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("ReviewGate request: {e}"))?;
            if raw.len() > 10 * 1024 * 1024 {
                return Err("ReviewGate request exceeds 10 MiB".into());
            }
            let out = review_gate::handle_review_gate_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::ReviewParse => {
            let mut raw = String::new();
            std::io::stdin()
                .take(10 * 1024 * 1024 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("ReviewParse request: {e}"))?;
            if raw.len() > 10 * 1024 * 1024 {
                return Err("ReviewParse request exceeds 10 MiB".into());
            }
            let out = review_parse::handle_review_parse_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::Run(args) => run_python(options.python, options.workspace, args, None),
        Mode::Chat { args, jsonl } => {
            let mut wt_opt = options.worktree.clone();
            let mut trust_ws = options.trust_workspace_config;
            let mut clean_args = Vec::with_capacity(args.len());
            let mut it = args.into_iter().peekable();
            while let Some(a) = it.next() {
                match a.to_str() {
                    Some("--trust-workspace-config") => trust_ws = true,
                    Some("--worktree") => {
                        if let Some(next) = it.peek().and_then(|v| v.to_str()) {
                            if !next.starts_with('-') {
                                let name = it.next().unwrap().to_string_lossy().into_owned();
                                wt_opt = Some(Some(name));
                                continue;
                            }
                        }
                        wt_opt = Some(None);
                    }
                    Some(s) if s.starts_with("--worktree=") => {
                        let name = s.strip_prefix("--worktree=").unwrap().trim().to_owned();
                        wt_opt = Some(if name.is_empty() { None } else { Some(name) });
                    }
                    _ => clean_args.push(a),
                }
            }
            let managed_wt = if let Some(ref name_opt) = wt_opt {
                Some(engine::tools::ensure_managed_worktree(
                    &options.workspace,
                    name_opt.as_deref(),
                )?)
            } else {
                None
            };
            let run_ws = managed_wt
                .as_ref()
                .map(|wt| wt.path.clone())
                .unwrap_or_else(|| options.workspace.clone());
            let code = engine::trust::with_trust_workspace_config(trust_ws, || {
                chat::run(
                    &options.python,
                    &run_ws,
                    &clean_args,
                    options.timeout,
                    jsonl,
                )
            })?;
            if let Some(wt) = managed_wt {
                println!("Worktree: {} (branch: {})", wt.path.display(), wt.branch);
            }
            Ok(code)
        }
        Mode::Render(jsonl) => render::replay(&mut std::io::stdin().lock(), jsonl),
        Mode::Exec {
            prompt,
            args,
            jsonl,
        } => stream::exec(
            &options.python,
            &options.workspace,
            &prompt,
            &args,
            options.timeout,
            jsonl,
        ),
        Mode::Config(paths) => {
            println!(
                "{}",
                if paths {
                    state::paths()?
                } else {
                    state::config()?
                }
            );
            Ok(0)
        }
        Mode::Doctor { json, network } => {
            let report = engine::doctor::run_doctor(&options.workspace, network);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report.to_json())
                        .map_err(|e| format!("Serializing doctor report: {e}"))?
                );
            } else {
                println!("{}", engine::doctor::format_doctor_report(&report, false));
            }
            Ok(if report.errors() > 0 { 1 } else { 0 })
        }
        Mode::Review {
            target_arg,
            json,
            fail_on,
        } => {
            let (target, arg_json) = engine::review::parse_review_args(&target_arg)?;
            let want_json = json || arg_json;
            let diff = engine::review::collect_diff(&options.workspace, &target)?;
            let report = engine::review::analyze_diff_in_workspace(
                &options.workspace,
                target.describe(),
                &diff,
            );
            if want_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report.to_json())
                        .map_err(|e| format!("Serializing review report: {e}"))?
                );
            } else {
                println!("{}", engine::review::format_review_report(&report, false));
            }
            if let Some(threshold) = fail_on {
                if let Some(worst) = report.worst_priority() {
                    if worst <= threshold {
                        return Ok(1);
                    }
                }
            }
            Ok(0)
        }
        Mode::Eval {
            suite,
            allow_write,
            json,
        } => {
            let (out, ok) =
                engine::eval::run_eval_cli(&options.workspace, &suite, allow_write, json);
            println!("{out}");
            Ok(if ok { 0 } else { 1 })
        }
        Mode::HandoffSave {
            goal,
            platform,
            handoff_id,
            decisions,
            next_steps,
            json,
        } => {
            let mut input = serde_json::json!({
                "goal": goal,
                "decisions": decisions,
                "next_steps": next_steps,
            });
            if let Some(p) = platform {
                input["source_platform"] = serde_json::Value::String(p);
            }
            if let Some(id) = handoff_id {
                input["handoff_id"] = serde_json::Value::String(id);
            }
            let saved = engine::compact::save_context_handoff(&options.workspace, &input)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&saved).unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!(
                    "Saved context handoff `{}` -> {}",
                    saved["handoff_id"].as_str().unwrap_or("latest"),
                    saved["path"]
                        .as_str()
                        .unwrap_or(".aria/handoffs/latest.json")
                );
            }
            Ok(0)
        }
        Mode::HandoffLoad { handoff_id, json } => {
            let loaded =
                engine::compact::load_context_handoff(&options.workspace, handoff_id.as_deref())?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&loaded).unwrap_or_else(|_| "{}".to_owned())
                );
            } else {
                println!("{}", loaded["handoff_prompt"].as_str().unwrap_or_default());
            }
            Ok(0)
        }
        Mode::Executions { id, trace, out } => {
            if trace {
                let id = id.ok_or("Missing execution ID for trace")?;
                let record = engine::journal::show(&options.workspace, &id)?;
                let html = engine::journal::render_trace_html(&record);
                if let Some(out_path) = out {
                    let target = if out_path.is_absolute() {
                        out_path
                    } else {
                        options.workspace.join(out_path)
                    };
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("Creating {}: {e}", parent.display()))?;
                    }
                    std::fs::write(&target, html)
                        .map_err(|e| format!("Writing trace HTML {}: {e}", target.display()))?;
                    println!("{}", target.display());
                } else {
                    print!("{html}");
                }
            } else {
                let value = match id {
                    Some(id) => engine::journal::show(&options.workspace, &id)?,
                    None => engine::journal::list(&options.workspace)?,
                };
                println!("{value}");
            }
            Ok(0)
        }
        Mode::Receipt { action, id, json } => {
            if action == "verify" {
                let report = engine::receipt::verify_receipt(&options.workspace, id.as_deref())?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                    );
                } else if report["ok"] == true {
                    println!(
                        "Receipt verified OK: {} (turn {})",
                        report["receipt_path"].as_str().unwrap_or(""),
                        report["turn_id"].as_str().unwrap_or("")
                    );
                } else {
                    println!(
                        "Receipt verification FAILED: {}",
                        report["receipt_path"].as_str().unwrap_or("")
                    );
                    if let Some(arr) = report["mismatches"].as_array() {
                        for m in arr {
                            println!("  - {}", m.as_str().unwrap_or(""));
                        }
                    }
                }
                Ok(if report["ok"] == true { 0 } else { 1 })
            } else {
                let (_path, doc) =
                    engine::receipt::load_receipt(&options.workspace, id.as_deref())?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
                    );
                } else {
                    println!("{}", engine::receipt::format_receipt_human(&doc));
                }
                Ok(0)
            }
        }
        Mode::ProofVerify {
            path,
            json,
            markdown,
        } => {
            let target = match path {
                Some(p) if p.is_absolute() => p,
                Some(p) => options.workspace.join(p),
                None => options
                    .workspace
                    .join(".aria")
                    .join("proofs")
                    .join("latest.json"),
            };
            let report = engine::proof::verify_proof_file(&options.workspace, &target)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&engine::proof::format_verification_report(
                        &report
                    ))
                    .map_err(|e| format!("Serializing proof report: {e}"))?
                );
            } else if markdown {
                let raw = std::fs::read_to_string(&target)
                    .map_err(|e| format!("Reading proof file {}: {e}", target.display()))?;
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| format!("Parsing proof JSON {}: {e}", target.display()))?;
                print!(
                    "{}",
                    engine::proof::render_proof_markdown_from_value(&val, Some(&report))
                );
            } else {
                println!(
                    "Proof verification: {} (hash_ok={}, checked_files={}, mismatches={})",
                    if report.valid { "VALID" } else { "INVALID" },
                    report.proof_hash_ok,
                    report.checked_files,
                    report.mismatches.len()
                );
                for m in &report.mismatches {
                    println!("- {m}");
                }
            }
            Ok(if report.valid { 0 } else { 1 })
        }
        Mode::ProofBundle {
            paths,
            json,
            markdown,
        } => {
            let bundle = engine::proof::verify_proof_bundle(&options.workspace, &paths);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&bundle)
                        .map_err(|e| format!("Serializing proof bundle: {e}"))?
                );
            } else if markdown {
                print!("{}", engine::proof::render_proof_bundle_markdown(&bundle));
            } else {
                println!(
                    "Proof bundle: {} ({}/{})",
                    if bundle["valid"].as_bool() == Some(true) {
                        "VALID"
                    } else {
                        "INVALID"
                    },
                    bundle["passed"].as_u64().unwrap_or(0),
                    bundle["total"].as_u64().unwrap_or(0),
                );
            }
            Ok(if bundle["valid"].as_bool() == Some(true) {
                0
            } else {
                1
            })
        }
        Mode::TournamentJudge {
            path,
            json,
            markdown,
            export_dpo,
        } => {
            let target = if path.is_absolute() {
                path
            } else {
                options.workspace.join(path)
            };
            let raw = std::fs::read_to_string(&target)
                .map_err(|e| format!("Reading tournament JSON {}: {e}", target.display()))?;
            let val: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("Parsing tournament JSON {}: {e}", target.display()))?;
            let prompt = val.get("prompt").and_then(Value::as_str).unwrap_or("");
            let arr = val
                .get("candidates")
                .and_then(Value::as_array)
                .or_else(|| val.as_array())
                .ok_or("Expected JSON array or object with `candidates` array")?;
            let mut candidates = Vec::with_capacity(arr.len());
            for item in arr {
                candidates.push(engine::tournament::CandidateResult::from_json_value(item)?);
            }
            let decision = engine::tournament::select_tournament_winner(&candidates);
            if let Some(dpo_path) = export_dpo {
                let pairs = engine::tournament::export_preference_pairs(prompt, &decision);
                let out_path = if dpo_path.is_absolute() {
                    dpo_path
                } else {
                    options.workspace.join(dpo_path)
                };
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("Creating {}: {e}", parent.display()))?;
                }
                let mut content = String::new();
                for pair in &pairs {
                    content.push_str(&serde_json::to_string(pair).map_err(|e| e.to_string())?);
                    content.push('\n');
                }
                std::fs::write(&out_path, content)
                    .map_err(|e| format!("Writing DPO JSONL {}: {e}", out_path.display()))?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&decision.to_json_value())
                        .map_err(|e| format!("Serializing tournament decision: {e}"))?
                );
            } else if markdown {
                print!(
                    "{}",
                    engine::tournament::render_tournament_markdown(&decision)
                );
            } else {
                println!("{}", decision.reason);
            }
            Ok(if decision.winner.is_some() { 0 } else { 1 })
        }
        Mode::Scan => {
            let report = engine::tools::project_scan(&options.workspace)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(0)
        }
        Mode::Setup {
            provider,
            model,
            api_key,
        } => {
            let home = env::var_os("HOME")
                .or_else(|| env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .ok_or("Cannot determine home directory")?;
            let result = run_setup_in_dir(
                &home.join(".aria"),
                provider.as_deref(),
                model.as_deref(),
                api_key.as_deref(),
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_default()
            );
            Ok(0)
        }
        Mode::Health { ollama_url } => {
            let report = engine::ollama::probe_ollama(&ollama_url, Duration::from_secs(5));
            let (cloud_ok, cloud_ms, cloud_err) =
                engine::cloud::probe_arthera_backend(Duration::from_secs(3));
            let (provider, model) = engine::doctor::saved_provider_model();
            let route = engine::doctor::assess_default_route(
                &provider,
                &model,
                engine::doctor::google_auth_present(),
                report.ok,
            );
            println!(
                "{}",
                json!({
                    "service": "ollama",
                    "url": ollama_url,
                    "ok": report.ok,
                    "latency_ms": report.latency_ms,
                    "models": report.models,
                    "error": report.error,
                    "default_route": {
                        "provider": provider,
                        "model": model,
                        "ok": route.status == engine::doctor::CheckStatus::Ok,
                        "detail": route.detail,
                        "suggestion": route.suggestion,
                    },
                    "arthera_backend": {
                        "url": engine::cloud::CloudProvider::arthera_base_url(),
                        "ok": cloud_ok,
                        "latency_ms": cloud_ms,
                        "error": cloud_err,
                    }
                })
            );
            Ok(if route.status == engine::doctor::CheckStatus::Ok {
                0
            } else {
                1
            })
        }
        Mode::McpTools { program, args } => {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let mut client = engine::mcp::McpStdioClient::spawn(&program, &arg_refs)?;
            let tools = client.list_tools()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&tools).unwrap_or_default()
            );
            Ok(0)
        }
        Mode::McpServe {
            allow_write,
            http_addr,
        } => {
            if let Some(addr) = http_addr {
                engine::mcp_serve::serve_http(&options.workspace, allow_write, &addr)?;
            } else {
                engine::mcp_serve::serve_stdio(&options.workspace, allow_write)?;
            }
            Ok(0)
        }
        Mode::McpVersion => {
            println!("aria mcp {}", env!("ARIA_PRODUCT_VERSION"));
            Ok(0)
        }
        Mode::Bridge {
            workspace,
            approve_tool,
        } => {
            let ws = workspace.unwrap_or_else(|| options.workspace.clone());
            engine::bridge::serve_bridge_with_io(
                std::io::stdin().lock(),
                std::io::stdout().lock(),
                &ws,
                approve_tool.as_deref(),
            )?;
            Ok(0)
        }
        Mode::Stream(stream_opts) => {
            let mut stdout = std::io::stdout().lock();
            engine::stream_mode::run_stream_with_writer(
                &options.workspace,
                &stream_opts,
                &mut stdout,
            )
        }
        Mode::App(app_opts) => {
            let mut stdout = std::io::stdout();
            engine::app_mode::serve_app_with_io(
                &options.workspace,
                &app_opts,
                std::io::stdin().lock(),
                &mut stdout,
                true,
            )
        }
        Mode::Providers(cmd) => providers_cli::run(cmd, &options.workspace),
        Mode::Daemon(arg) => {
            let (msg, _status) = engine::daemon::handle_daemon_command(&arg, false);
            println!("{msg}");
            Ok(0)
        }
        Mode::Backtest(input_path) => {
            let quant_bin = engine::quant_tools::find_quant_binary().ok_or_else(|| {
                "aria-quant binary not found; set ARIA_QUANT_BINARY or install aria-quant in PATH"
                    .to_string()
            })?;
            let status = std::process::Command::new(&quant_bin)
                .arg("strategy-backtest-file")
                .arg("--input")
                .arg(&input_path)
                .status()
                .map_err(|e| format!("Failed launching aria-quant: {e}"))?;
            Ok(status.code().unwrap_or(1))
        }
        Mode::Contract => {
            let mut raw = String::new();
            std::io::stdin()
                .take(1_048_576 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("contract request: {e}"))?;
            if raw.len() > 1_048_576 {
                return Err("contract request exceeds 1 MiB".into());
            }
            let out = contract::handle_contract_check_cli(&raw)?;
            println!("{out}");
            Ok(0)
        }
        Mode::Verify {
            root,
            file,
            no_checks,
        } => {
            let target_root = root.unwrap_or_else(|| options.workspace.clone());
            let files: Vec<String> = file.into_iter().collect();
            let payload = if no_checks {
                json!({
                    "ok": true,
                    "plan": verify::plan_verification(&target_root, &files)
                })
            } else {
                let args = if files.is_empty() {
                    json!({})
                } else {
                    json!({ "paths": files })
                };
                engine::tools::execute_tool(&target_root, "verify_changes", &args, false)
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).unwrap_or_default()
            );
            Ok(
                if payload.get("ok").and_then(Value::as_bool) == Some(false) {
                    1
                } else {
                    0
                },
            )
        }
        Mode::Delivery {
            ci_target,
            delivery_commit,
            delivery_repo,
            require_ci,
        } => {
            let mut raw = String::new();
            std::io::stdin()
                .take(4 * 1_048_576 + 1)
                .read_to_string(&mut raw)
                .map_err(|e| format!("delivery request: {e}"))?;
            if raw.len() > 4 * 1_048_576 {
                return Err("delivery request exceeds 4 MiB".into());
            }
            let req: Value =
                serde_json::from_str(&raw).map_err(|e| format!("Invalid delivery JSON: {e}"))?;
            let report = req.get("report").cloned().unwrap_or(req);
            let local_text = aria_graph::delivery::render_delivery_report(&report);
            let ci = ci_target.as_deref().map(|file| {
                ci_check::check_target_file(
                    file,
                    delivery_commit.as_deref(),
                    delivery_repo.as_deref(),
                )
            });
            let (output, exit) = delivery_ci::finish(report, local_text, ci, require_ci);
            println!(
                "{}",
                serde_json::to_string_pretty(&output).unwrap_or_default()
            );
            Ok(exit)
        }
        Mode::Proxy {
            listen,
            upstream,
            max_tokens,
            keep_recent,
            print_config,
        } => {
            let mut cfg = engine::proxy::ProxyConfig::default();
            if let Some(l) = listen {
                cfg.listen = l;
            }
            if let Some(u) = upstream {
                cfg.upstream = u;
            }
            if let Some(m) = max_tokens {
                cfg.max_tokens = m;
            }
            if let Some(k) = keep_recent {
                cfg.keep_recent = k;
            }
            if let Some(target) = print_config {
                println!(
                    "{}",
                    engine::proxy::render_client_config(&target, &cfg.listen)?
                );
                return Ok(0);
            }
            engine::proxy::serve_proxy(&cfg)?;
            Ok(0)
        }
        Mode::Pack(action) => match action {
            PackAction::Init {
                dir,
                name,
                category,
            } => {
                let target = match dir {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let manifest = engine::pack::init_package(&target, name.as_deref(), &category)?;
                println!("{}", manifest.display());
                Ok(0)
            }
            PackAction::Create {
                dir,
                idea,
                name,
                category,
            } => {
                let target = match dir {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let manifest = engine::pack::create_from_idea(
                    &target,
                    &idea,
                    name.as_deref(),
                    category.as_deref(),
                )?;
                println!("{}", manifest.display());
                Ok(0)
            }
            PackAction::Validate { path, json } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let report = engine::pack::validate_package(&target)?;
                let _ = engine::audit::record_audit_event(
                    &options.workspace,
                    &engine::audit::AuditEvent {
                        timestamp_secs: engine::audit::now_unix_secs(),
                        actor: env::var("USER").unwrap_or_else(|_| "cli".into()),
                        package: report.name.clone(),
                        action: "pack.validate".into(),
                        tool: None,
                        approved: true,
                        outcome: if report.valid { "valid" } else { "invalid" }.into(),
                    },
                );
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report.to_json()).unwrap_or_default()
                    );
                } else {
                    let mark = if report.valid { "✓" } else { "✗" };
                    println!(
                        "{mark} {} · {} ({} error(s), {} warning(s))",
                        report.name,
                        if report.valid { "valid" } else { "invalid" },
                        report.errors.len(),
                        report.warnings.len(),
                    );
                    for err in &report.errors {
                        println!("  error: {err}");
                    }
                    for warn in &report.warnings {
                        println!("  warn:  {warn}");
                    }
                }
                Ok(if report.valid { 0 } else { 1 })
            }
            PackAction::Test { path, json } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let card = engine::pack::run_package_evals(&target)?;
                let _ = engine::audit::record_audit_event(
                    &options.workspace,
                    &engine::audit::AuditEvent {
                        timestamp_secs: engine::audit::now_unix_secs(),
                        actor: env::var("USER").unwrap_or_else(|_| "cli".into()),
                        package: card.package.clone(),
                        action: "pack.test".into(),
                        tool: None,
                        approved: true,
                        outcome: if card.enterprise_ready {
                            "enterprise_ready"
                        } else {
                            "needs_attention"
                        }
                        .into(),
                    },
                );
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&card.to_json()).unwrap_or_default()
                    );
                } else {
                    let ok = card.valid && card.pass_rate >= card.min_pass_rate;
                    let mark = if ok { "✓" } else { "✗" };
                    println!(
                        "{mark} {} · {}/{} passed ({:.0}%) · {}",
                        card.package,
                        card.passed_cases,
                        card.total_cases,
                        card.pass_rate * 100.0,
                        if card.enterprise_ready {
                            "enterprise_ready"
                        } else {
                            "needs_attention"
                        },
                    );
                }
                Ok(if card.valid && card.pass_rate >= card.min_pass_rate {
                    0
                } else {
                    1
                })
            }
            PackAction::Inspect(path) => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let (_, manifest) = engine::pack::load_manifest(&target)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&manifest.to_json()).unwrap_or_default()
                );
                Ok(0)
            }
            PackAction::ExportDocker { path, out } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let out_resolved = out.map(|p| {
                    if p.is_absolute() {
                        p
                    } else {
                        options.workspace.join(p)
                    }
                });
                let dest = engine::pack::export_docker_bundle(&target, out_resolved.as_deref())?;
                println!("{}", dest.display());
                Ok(0)
            }
            PackAction::ExportCursor { path, out } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let out_resolved = out.map(|p| {
                    if p.is_absolute() {
                        p
                    } else {
                        options.workspace.join(p)
                    }
                });
                let dest = engine::pack::export_cursor_plugin(&target, out_resolved.as_deref())?;
                println!("{}", dest.display());
                Ok(0)
            }
            PackAction::ExportMcp { path, out } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let out_resolved = out.map(|p| {
                    if p.is_absolute() {
                        p
                    } else {
                        options.workspace.join(p)
                    }
                });
                let dest = engine::pack::export_mcp_bundle(&target, out_resolved.as_deref())?;
                println!("✓ MCP bundle ready: {}", dest.display());
                println!(
                    "  • {}  • {}  • {}",
                    dest.join("mcp.json").display(),
                    dest.join("package_meta.json").display(),
                    dest.join("SETUP.md").display(),
                );
                Ok(0)
            }
            PackAction::Promo { path, out, brief } => {
                let target = match path {
                    Some(p) if p.is_absolute() => p,
                    Some(p) => options.workspace.join(p),
                    None => options.workspace.clone(),
                };
                let out_resolved = out.map(|p| {
                    if p.is_absolute() {
                        p
                    } else {
                        options.workspace.join(p)
                    }
                });
                let dest = engine::pack::generate_promo_kit(
                    &target,
                    out_resolved.as_deref(),
                    brief.as_deref(),
                )?;
                println!("✓ Promo kit ready: {}", dest.display());
                println!(
                    "  • Landing: file://{}",
                    dest.join("landing.html").display()
                );
                println!("  • Assets:  PROMO.md · social_copy.md · pitch.pptx");
                Ok(0)
            }
            PackAction::IssueLicense {
                customer,
                package,
                seats,
                days,
            } => {
                let secret = env::var("ARIA_LICENSE_SECRET")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Set ARIA_LICENSE_SECRET to issue enterprise licenses")?;
                let expires_at = if days == 0 {
                    0
                } else {
                    engine::audit::now_unix_secs().saturating_add(days.saturating_mul(86_400))
                };
                let claims = engine::license::LicenseClaims {
                    customer,
                    package,
                    tier: "enterprise".into(),
                    seats,
                    expires_at,
                };
                let token = engine::license::issue_license(&claims, &secret)?;
                println!("{token}");
                Ok(0)
            }
            PackAction::VerifyLicense { token, package } => {
                let secret = env::var("ARIA_LICENSE_SECRET")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Set ARIA_LICENSE_SECRET to verify enterprise licenses")?;
                let tok = token
                    .or_else(|| env::var("ARIA_LICENSE_KEY").ok())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("Provide --token or set ARIA_LICENSE_KEY")?;
                let claims = engine::license::verify_license(
                    &tok,
                    &secret,
                    package.as_deref(),
                    engine::audit::now_unix_secs(),
                )?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&claims.to_json()).unwrap_or_default()
                );
                Ok(0)
            }
            PackAction::Audit { limit, json } => {
                let events = engine::audit::read_audit_events(&options.workspace, limit);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&events).unwrap_or_default()
                    );
                } else if events.is_empty() {
                    println!("No audit events recorded.");
                } else {
                    println!("Recent audit events ({}):", events.len());
                    for evt in &events {
                        let mark = if evt
                            .get("approved")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                        {
                            "✓"
                        } else {
                            "✗"
                        };
                        let actor = evt.get("actor").and_then(|v| v.as_str()).unwrap_or("-");
                        let action = evt.get("action").and_then(|v| v.as_str()).unwrap_or("-");
                        let tool = evt.get("tool").and_then(|v| v.as_str()).unwrap_or("-");
                        let outcome = evt.get("outcome").and_then(|v| v.as_str()).unwrap_or("-");
                        println!("  {mark} {actor} · {action} ({tool}) -> {outcome}");
                    }
                }
                Ok(0)
            }
            PackAction::Usage { json } => {
                let summary = engine::audit::summarize_audit_usage(&options.workspace);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&summary).unwrap_or_default()
                    );
                } else {
                    let total = summary["total_calls"].as_u64().unwrap_or(0);
                    let approved = summary["approved_calls"].as_u64().unwrap_or(0);
                    let denied = summary["denied_calls"].as_u64().unwrap_or(0);
                    println!("Usage · {total} calls ({approved} approved · {denied} denied)");
                    if let Some(actors) = summary["by_actor"].as_object() {
                        for (actor, count) in actors {
                            println!("  • {actor}: {} call(s)", count.as_u64().unwrap_or(0));
                        }
                    }
                }
                Ok(0)
            }
        },
        Mode::Export { input, output } => {
            let ext = output
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("html")
                .to_ascii_lowercase();
            let written = match ext.as_str() {
                "xlsx" => {
                    engine::report::export_markdown_xlsx(&options.workspace, &input, &output)?
                }
                "pptx" => {
                    engine::report::export_markdown_pptx(&options.workspace, &input, &output)?
                }
                "docx" => {
                    engine::report::export_markdown_docx(&options.workspace, &input, &output)?
                }
                "pdf" => engine::report::export_markdown_report(
                    &options.workspace,
                    &input,
                    &output,
                    true,
                    false,
                )?,
                _ => engine::report::export_markdown_report(
                    &options.workspace,
                    &input,
                    &output,
                    false,
                    false,
                )?,
            };
            println!(
                "{}",
                json!({ "ok": true, "format": ext, "path": written.display().to_string() })
            );
            Ok(0)
        }
        Mode::Agent {
            provider,
            model,
            ollama_url,
            allow_write,
            prompt,
        } => {
            let log_tool = |tool: &str, args: &serde_json::Value, result: &serde_json::Value| {
                let ok = result["ok"].as_bool().unwrap_or(false);
                if ok {
                    eprintln!("[tool] {tool} {args} -> ok");
                } else {
                    eprintln!(
                        "[tool] {tool} {args} -> err: {}",
                        result["error"].as_str().unwrap_or("")
                    );
                }
            };
            let custom_providers = engine::cloud::load_custom_providers(&options.workspace);
            let answer = if let Some(cloud) = engine::cloud::CloudProvider::from_id(&provider) {
                let api_key = cloud.resolve_api_key().ok_or_else(|| {
                    format!(
                        "Missing API key for {} ({})",
                        cloud.display_name(),
                        cloud.api_key_env().join(" or ")
                    )
                })?;
                engine::agent::run_cloud_agent(
                    cloud,
                    &api_key,
                    &model,
                    &options.workspace,
                    &prompt,
                    allow_write,
                    8,
                    Duration::from_secs(120),
                    log_tool,
                )?
            } else if let Some(cfg) = custom_providers.get(&provider.trim().to_ascii_lowercase()) {
                let active_model = if model.trim().is_empty() {
                    cfg.default_model.as_deref().unwrap_or(&cfg.id)
                } else {
                    &model
                };
                if cfg.protocol == "ollama" {
                    engine::agent::run_native_agent(
                        &cfg.base_url,
                        active_model,
                        &options.workspace,
                        &prompt,
                        allow_write,
                        8,
                        Duration::from_secs(120),
                        log_tool,
                    )?
                } else {
                    let cp = cfg.cloud_provider().ok_or_else(|| {
                        format!(
                            "Custom provider `{}` uses protocol `{}`; expected openai, anthropic, gemini, or ollama",
                            cfg.id, cfg.protocol
                        )
                    })?;
                    if cfg.api_key_is_set() == Some(false) {
                        return Err(format!(
                            "Missing API key env var `{}` for custom provider `{}`",
                            cfg.api_key_env.as_deref().unwrap_or(""),
                            cfg.id
                        ));
                    }
                    let api_key = cfg.resolve_api_key().unwrap_or_else(|| "local".to_owned());
                    let endpoint =
                        cp.agent_endpoint_with_base(&cfg.base_url, active_model, &api_key);
                    engine::agent::run_cloud_agent_at_custom_endpoint(
                        cp,
                        &endpoint,
                        &api_key,
                        active_model,
                        &options.workspace,
                        &[],
                        &prompt,
                        allow_write,
                        8,
                        Duration::from_secs(120),
                        || false,
                        |_, _| {},
                        log_tool,
                    )?
                }
            } else {
                engine::agent::run_native_agent(
                    &ollama_url,
                    &model,
                    &options.workspace,
                    &prompt,
                    allow_write,
                    8,
                    Duration::from_secs(120),
                    log_tool,
                )?
            };
            println!("{answer}");
            Ok(0)
        }
        Mode::Ask {
            provider,
            model,
            ollama_url,
            prompt,
        } => {
            use std::io::Write;
            let _conv_only = engine::policy::is_conversation_only_message(&prompt);
            let sys = engine::policy::general_system_prompt("today");
            let mut out = std::io::stdout().lock();
            let custom_providers = engine::cloud::load_custom_providers(&options.workspace);
            if let Some(cloud) = engine::cloud::CloudProvider::from_id(&provider) {
                engine::cloud::stream_cloud_chat_cancelable(
                    cloud,
                    &model,
                    &sys,
                    &prompt,
                    Duration::from_secs(120),
                    || false,
                    |delta| {
                        let _ = out.write_all(delta.as_bytes());
                        let _ = out.flush();
                    },
                )?;
            } else if let Some(cfg) = custom_providers.get(&provider.trim().to_ascii_lowercase()) {
                let active_model = if model.trim().is_empty() {
                    cfg.default_model.as_deref().unwrap_or(&cfg.id)
                } else {
                    &model
                };
                if cfg.protocol == "ollama" {
                    engine::ollama::stream_chat(
                        &cfg.base_url,
                        active_model,
                        &sys,
                        &prompt,
                        Duration::from_secs(120),
                        |delta| {
                            let _ = out.write_all(delta.as_bytes());
                            let _ = out.flush();
                        },
                    )?;
                } else {
                    let cp = cfg.cloud_provider().ok_or_else(|| {
                        format!(
                            "Custom provider `{}` uses protocol `{}`; expected openai, anthropic, gemini, or ollama",
                            cfg.id, cfg.protocol
                        )
                    })?;
                    if cfg.api_key_is_set() == Some(false) {
                        return Err(format!(
                            "Missing API key env var `{}` for custom provider `{}`",
                            cfg.api_key_env.as_deref().unwrap_or(""),
                            cfg.id
                        ));
                    }
                    let api_key = cfg.resolve_api_key().unwrap_or_else(|| "local".to_owned());
                    let endpoint = cp.endpoint_with_base(&cfg.base_url, active_model, &api_key);
                    engine::cloud::stream_cloud_chat_at_endpoint_cancelable(
                        cp,
                        &endpoint,
                        &api_key,
                        active_model,
                        &sys,
                        &prompt,
                        Duration::from_secs(120),
                        || false,
                        |delta| {
                            let _ = out.write_all(delta.as_bytes());
                            let _ = out.flush();
                        },
                    )?;
                }
            } else {
                engine::ollama::stream_chat(
                    &ollama_url,
                    &model,
                    &sys,
                    &prompt,
                    Duration::from_secs(120),
                    |delta| {
                        let _ = out.write_all(delta.as_bytes());
                        let _ = out.flush();
                    },
                )?;
            }
            let _ = out.write_all(b"\n");
            Ok(0)
        }
        Mode::Sessions {
            action,
            argument,
            limit,
        } => {
            let root = sessions::root()?;
            let data = if action == "show" {
                sessions::show(&root, argument.as_deref().unwrap(), false)?
            } else {
                sessions::list(&root, limit, argument.as_deref())?
            };
            println!("{data}");
            Ok(0)
        }
        Mode::Resume { id, args } => {
            sessions::show(&sessions::root()?, &id, true)?;
            if !options.python_explicit && env::var("ARIA_ENGINE").as_deref() != Ok("python") {
                let mut chat_args = vec![OsString::from("--resume"), id.into()];
                chat_args.extend(args);
                return engine::trust::with_trust_workspace_config(
                    options.trust_workspace_config,
                    || {
                        chat::run(
                            &options.python,
                            &options.workspace,
                            &chat_args,
                            options.timeout,
                            false,
                        )
                    },
                );
            }
            let root = state::root()?;
            let root = if root.is_absolute() {
                root
            } else {
                env::current_dir().map_err(|e| e.to_string())?.join(root)
            };
            let mut forwarded = vec![OsString::from("--session"), id.into()];
            forwarded.extend(args);
            run_python(options.python, options.workspace, forwarded, Some(root))
        }
        Mode::Update(check) => {
            let result = updates::check(&state::root()?, &check)?;
            let status = if result["status"] == "unavailable"
                || (result["status"] == "stale" && !result["error"].is_null())
            {
                1
            } else {
                0
            };
            println!("{result}");
            Ok(status)
        }
        Mode::UpdateAuto(check) => {
            println!("Checking for updates (current: v{})...", check.current);
            let result = updates::check(&state::root()?, &check)?;
            let status = result["status"].as_str().unwrap_or("");
            if status == "unavailable" || (status == "stale" && !result["error"].is_null()) {
                let err_msg = result["error"]
                    .as_str()
                    .unwrap_or("Network error or update metadata unavailable");
                eprintln!("Update check failed: {err_msg}");
                return Ok(1);
            }
            let is_available = result["update_available"].as_bool().unwrap_or(false);
            if !is_available {
                println!("✓ Aria Code is already up to date (v{}).", check.current);
                return Ok(0);
            }
            let latest = match result["latest"].as_str() {
                Some(v) => v,
                None => {
                    println!("✓ Aria Code is already up to date (v{}).", check.current);
                    return Ok(0);
                }
            };
            if check.channel == "npm" || check.channel == "pip" {
                if let Some(cmd) = result["update_command"].as_str() {
                    println!("Update available: v{} -> v{}", check.current, latest);
                    println!(
                        "Installed via {}. To update, run:\n  {}",
                        check.channel, cmd
                    );
                    return Ok(0);
                }
            }
            println!(
                "Found new version: v{} (installed: v{}).",
                latest, check.current
            );
            println!("Downloading and updating release...");
            let command = updates::install(latest)?;
            println!(
                "✓ Successfully updated Aria Code to v{} ({})! Restart aria to use it.",
                latest,
                command.display()
            );
            Ok(0)
        }
        Mode::UpdateRollback => {
            let command = updates::rollback()?;
            println!(
                "Restored previous release: {}. Restart Aria to use it.",
                command.display()
            );
            Ok(0)
        }
        Mode::UpdateInstall(version) => {
            let command = updates::install(&version)?;
            println!(
                "Installed {version}: {}. Restart Aria to use it.",
                command.display()
            );
            Ok(0)
        }
        Mode::UpdateAutoInstall(version) => {
            println!("{}", updates::auto_install(&version)?);
            Ok(0)
        }
        Mode::Tool {
            name,
            params,
            approved,
        } => {
            let always_native = matches!(
                name.as_str(),
                "inspect_3d_asset"
                    | "generate_primitive_mesh"
                    | "solve_spatial_constraints"
                    | "smooth_trajectory"
                    | "validate_velocity"
            );
            if always_native
                || (!options.python_explicit && env::var("ARIA_ENGINE").as_deref() != Ok("python"))
            {
                let response =
                    engine::tools::execute_tool(&options.workspace, &name, &params, approved);
                println!("{response}");
                return Ok(if response.get("ok") == Some(&Value::Bool(true)) {
                    0
                } else {
                    1
                });
            }
            let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools.call", "params":{"name":name, "arguments":params}});
            let response = worker::call(
                &options.python,
                &options.workspace,
                options.timeout,
                approved.then_some(name.as_str()),
                &request,
            )?;
            println!("{response}");
            Ok(
                if response.get("error").is_some()
                    || response.pointer("/result/success") == Some(&Value::Bool(false))
                {
                    1
                } else {
                    0
                },
            )
        }
        Mode::NativeTool { name, params } => {
            let response = engine::tools::execute_tool(&options.workspace, &name, &params, false);
            println!("{response}");
            Ok(if response.get("ok") == Some(&Value::Bool(true)) {
                0
            } else {
                1
            })
        }
    }
}

fn main() {
    let mut args: Vec<OsString> = env::args_os().skip(1).collect();
    if args == [OsString::from("--entry-protocol")] {
        println!("1");
        return;
    }
    let explicit = args.first().is_some_and(|s| s == "--app");
    if explicit {
        args.remove(0);
    }
    let formal = explicit
        || env::args_os()
            .next()
            .is_some_and(|name| frontend::formal_executable(&PathBuf::from(name)))
        || env::current_exe()
            .ok()
            .is_some_and(|p| frontend::formal_executable(&p));
    if formal && (args == [OsString::from("--version")] || args == [OsString::from("-V")]) {
        println!("aria-code {}", env!("ARIA_PRODUCT_VERSION"));
        return;
    }
    if formal && (args == [OsString::from("--help")] || args == [OsString::from("-h")]) {
        println!("{HELP}");
        return;
    }
    if args.first().is_some_and(|arg| arg == "ci-check") {
        std::process::exit(ci_check::entry(&args[1..]));
    }
    if args == [OsString::from("--host-xlsx-v1")] {
        if let Err(error) =
            engine::office_write::run_host_xlsx(std::io::stdin().lock(), std::io::stdout().lock())
        {
            eprintln!("aria-xlsx-v1: {error}");
            std::process::exit(1);
        }
        return;
    }
    if args == [OsString::from("--host-tabular-tool-v1")] {
        if let Err(error) =
            engine::tabular_tool::run_host(std::io::stdin().lock(), std::io::stdout().lock())
        {
            eprintln!("aria: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let [flag, format] = args.as_slice() {
        if flag == "--host-asset-inspect-v1" {
            if let Err(error) = aria_physical::asset_3d::inspect_host_asset(
                format.to_str().unwrap_or_default(),
                std::io::stdin().lock(),
                std::io::stdout().lock(),
            ) {
                eprintln!("aria: {error}");
                std::process::exit(1);
            }
            return;
        }
    }
    let options = if args.first().is_some_and(|arg| arg == "delivery")
        && args.get(1).is_some_and(|arg| {
            arg == "--ci-target"
                || arg == "--delivery-commit"
                || arg == "--delivery-repo"
                || arg == "--require-ci"
        }) {
        // Explicit opt-in only. Ordinary completion and event rendering never use the network.
        parse(args)
    } else if args == [OsString::from("--host-model-route-v1")] {
        parse(vec!["model-select".into()])
    } else if args == [OsString::from("--host-spatial-solve-v1")] {
        parse(vec!["physical".into(), "solve".into()])
    } else if args == [OsString::from("--host-session-restore-v1")] {
        parse(vec!["session-history".into()])
    } else if has_native_subcommand(&args) {
        parse(args)
    } else if formal {
        frontend::options(
            args,
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        )
    } else {
        parse(args)
    };
    let code = match options.and_then(run) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("aria: {error}");
            if error == "Cancelled" {
                130
            } else {
                2
            }
        }
    };
    std::process::exit(code);
}

fn run_setup_in_dir(
    aria_dir: &std::path::Path,
    provider: Option<&str>,
    model: Option<&str>,
    api_key: Option<&str>,
) -> Result<serde_json::Value, String> {
    std::fs::create_dir_all(aria_dir)
        .map_err(|e| format!("Failed to create {}: {e}", aria_dir.display()))?;
    let cfg_path = aria_dir.join("config.json");
    let mut cfg: serde_json::Value = std::fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let obj = cfg
        .as_object_mut()
        .ok_or("config.json must be a JSON object")?;
    if let Some(p) = provider.filter(|s| !s.trim().is_empty()) {
        obj.insert("provider".into(), serde_json::json!(p.trim()));
    } else if !obj.contains_key("provider") {
        obj.insert("provider".into(), serde_json::json!("ollama"));
    }
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        obj.insert("model".into(), serde_json::json!(m.trim()));
    } else if !obj.contains_key("model") {
        obj.insert("model".into(), serde_json::json!("qwen2.5:7b"));
    }
    std::fs::write(
        &cfg_path,
        serde_json::to_string_pretty(&obj).unwrap_or_else(|_| "{}".into()),
    )
    .map_err(|e| format!("Failed to write {}: {e}", cfg_path.display()))?;

    let env_path = aria_dir.join(".env");
    if let Some(key) = api_key.filter(|s| !s.trim().is_empty()) {
        let env_name = match obj
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("ollama")
            .to_ascii_lowercase()
            .as_str()
        {
            "openai" => "OPENAI_API_KEY",
            "anthropic" => "ANTHROPIC_API_KEY",
            "gemini" | "google" => "GEMINI_API_KEY",
            "deepseek" => "DEEPSEEK_API_KEY",
            "openrouter" => "OPENROUTER_API_KEY",
            "xai" | "grok" => "XAI_API_KEY",
            _ => "ARIA_API_KEY",
        };
        let mut lines: Vec<String> = std::fs::read_to_string(&env_path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.starts_with(&format!("{env_name}=")))
            .map(str::to_owned)
            .collect();
        lines.push(format!("{env_name}={}", key.trim()));
        std::fs::write(&env_path, lines.join("\n") + "\n")
            .map_err(|e| format!("Failed to write {}: {e}", env_path.display()))?;
    }
    Ok(serde_json::json!({
        "config": cfg_path.to_string_lossy(),
        "env": env_path.to_string_lossy(),
        "provider": obj.get("provider"),
        "model": obj.get("model"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(OsString::from).collect())
    }
    #[test]
    fn forwarding_preserves_arguments() {
        match options(&["run", "--", "--model", "google/gemini", "你好; $(false)"])
            .unwrap()
            .mode
        {
            Mode::Run(args) => assert_eq!(
                args,
                vec![
                    OsString::from("--model"),
                    OsString::from("google/gemini"),
                    OsString::from("你好; $(false)")
                ]
            ),
            _ => panic!("wrong mode"),
        }
    }
    #[test]
    fn exec_accepts_local_flags_before_prompt() {
        let opts = options(&[
            "exec",
            "--local",
            "--model",
            "qwen2.5-coder:7b",
            "--url",
            "http://127.0.0.1:11434",
            "list files",
        ])
        .unwrap();
        match opts.mode {
            Mode::Exec {
                prompt,
                args,
                jsonl,
            } => {
                assert_eq!(prompt, "list files");
                assert!(!jsonl);
                assert_eq!(
                    args,
                    vec![
                        OsString::from("--local"),
                        OsString::from("--model"),
                        OsString::from("qwen2.5-coder:7b"),
                        OsString::from("--url"),
                        OsString::from("http://127.0.0.1:11434"),
                    ]
                );
            }
            other => panic!("wrong mode: {other:?}"),
        }
        assert_eq!(opts.timeout, Duration::from_secs(900));
    }

    #[test]
    fn native_exec_forwards_reasoning_summary_to_the_stream_runtime() {
        let opts = options(&["exec", "hello", "--reasoning-summary", "concise"]).unwrap();
        let Mode::Exec { args, .. } = opts.mode else {
            panic!("expected exec mode");
        };
        assert_eq!(args, ["--reasoning-summary", "concise"]);
        let opts = options(&["exec", "--reasoning-summary=DETAILED", "hello"]).unwrap();
        let Mode::Exec { args, .. } = opts.mode else {
            panic!("expected exec mode");
        };
        let mut stream_args = vec![
            OsString::from("--format=jsonl"),
            OsString::from("--prompt=hello"),
        ];
        stream_args.extend(args);
        let parsed = engine::stream_mode::parse_stream_args(stream_args).unwrap();
        assert_eq!(parsed.reasoning_summary.as_deref(), Some("detailed"));
        assert!(options(&["exec", "hello", "--reasoning-summary", "verbose"]).is_err());
        assert!(options(&["exec", "hello", "--reasoning-summary"]).is_err());
    }

    #[test]
    fn native_exec_forwards_reasoning_effort_to_the_stream_runtime() {
        for flag in ["--reasoning-effort", "--effort"] {
            let opts = options(&["exec", "hello", flag, "high"]).unwrap();
            let Mode::Exec { args, .. } = opts.mode else {
                panic!("expected exec mode");
            };
            assert_eq!(args, [flag, "high"]);
            let opts = options(&["exec", &format!("{flag}=low"), "hello"]).unwrap();
            let Mode::Exec { args, .. } = opts.mode else {
                panic!("expected exec mode");
            };
            assert_eq!(args, [flag, "low"]);
            // The forwarded flag is understood by the native stream parser.
            let mut stream_args = vec![
                OsString::from("--format=jsonl"),
                OsString::from("--prompt=hello"),
            ];
            stream_args.extend(args);
            let parsed = engine::stream_mode::parse_stream_args(stream_args).unwrap();
            assert_eq!(parsed.reasoning_effort.as_deref(), Some("low"));
        }
        assert!(options(&["exec", "hello", "--reasoning-effort", "ultra"]).is_err());
        assert!(options(&["exec", "hello", "--effort"]).is_err());
    }

    #[test]
    fn native_exec_accepts_an_explicit_provider_only_in_local_mode() {
        assert!(options(&["exec", "hello", "--provider=ollama"]).is_err());
        for args in [
            vec!["exec", "hello", "--provider=ollama", "--local"],
            vec!["chat", "--local", "--provider=ollama"],
        ] {
            assert!(options(&args).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn exec_keeps_cloud_default_timeout_without_local() {
        let opts = options(&["exec", "hello world"]).unwrap();
        assert_eq!(opts.timeout, Duration::from_secs(300));
        assert!(
            options(&["--timeout-ms", "1200000", "exec", "hello"])
                .unwrap()
                .timeout
                .as_millis()
                == 1_200_000
        );
    }

    #[test]
    fn rejects_invalid_parameters() {
        for args in [
            vec!["tool", "read_file", "[]"],
            vec!["tool", "read_file", "{broken"],
            vec!["--timeout-ms", "0"],
            vec!["--timeout-ms", "1800001"],
            vec!["--python"],
            vec!["index"],
            vec!["index", "exports"],
            vec!["index", "imports", "request.json"],
        ] {
            assert!(options(&args).is_err(), "{args:?}");
        }
    }
    #[test]
    fn index_imports_reads_stdin() {
        assert!(matches!(
            options(&["index", "imports"]).unwrap().mode,
            Mode::Index(IndexKind::Imports)
        ));
        assert!(matches!(
            options(&["index", "symbols"]).unwrap().mode,
            Mode::Index(IndexKind::Symbols)
        ));
        assert!(matches!(
            options(&["index", "changes"]).unwrap().mode,
            Mode::Index(IndexKind::Changes)
        ));
        assert!(matches!(
            options(&["index", "impact"]).unwrap().mode,
            Mode::Index(IndexKind::Impact)
        ));
        assert!(matches!(
            options(&["index", "project-graph"]).unwrap().mode,
            Mode::Index(IndexKind::ProjectGraph)
        ));
    }
    #[test]
    fn approval_is_a_host_option() {
        assert!(matches!(
            options(&["tool", "read_file", "{\"approved\":true}"])
                .unwrap()
                .mode,
            Mode::Tool {
                approved: false,
                ..
            }
        ));
        assert!(matches!(
            options(&["tool", "--approve-write", "write_file", "{}"])
                .unwrap()
                .mode,
            Mode::Tool { approved: true, .. }
        ));
    }

    #[test]
    fn setup_writes_config_and_env_files() {
        let dir = tempfile::tempdir().unwrap();
        let out = run_setup_in_dir(
            dir.path(),
            Some("openai"),
            Some("gpt-4o"),
            Some("sk-test-123"),
        )
        .unwrap();
        assert_eq!(out["provider"], "openai");
        assert_eq!(out["model"], "gpt-4o");
        let cfg = std::fs::read_to_string(dir.path().join("config.json")).unwrap();
        assert!(cfg.contains("\"gpt-4o\""));
        let env_txt = std::fs::read_to_string(dir.path().join(".env")).unwrap();
        assert!(env_txt.contains("OPENAI_API_KEY=sk-test-123"));
    }

    #[test]
    fn handoff_subcommand_parses_save_and_load() {
        assert!(matches!(
            options(&[
                "handoff",
                "save",
                "--goal",
                "Fix auth",
                "--platform",
                "chatgpt-web",
                "--decision",
                "Use PKCE",
                "--next",
                "Add test"
            ])
            .unwrap()
            .mode,
            Mode::HandoffSave { .. }
        ));
        assert!(matches!(
            options(&["handoff", "load", "--json"]).unwrap().mode,
            Mode::HandoffLoad { json: true, .. }
        ));
    }

    #[test]
    fn review_subcommand_parses_flags_and_fail_on() {
        assert!(matches!(
            options(&["review", "--base", "main", "--json", "--fail-on", "P1"])
                .unwrap()
                .mode,
            Mode::Review {
                json: true,
                fail_on: Some(1),
                ..
            }
        ));
        assert!(options(&["review", "--fail-on", "P9"]).is_err());
    }

    #[test]
    fn native_tool_subcommand_parses_and_executes_read_only() {
        assert!(matches!(
            options(&["native-tool", "list_files", "{\"path\":\".\"}"])
                .unwrap()
                .mode,
            Mode::NativeTool { .. }
        ));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), "hi\n").unwrap();
        let out =
            engine::tools::execute_tool(dir.path(), "list_files", &json!({"path": "."}), false);
        assert_eq!(out["ok"], true);
        assert!(out["data"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("hello.txt")));
    }

    #[test]
    fn mcp_subcommand_parses_alias_and_version() {
        assert!(matches!(
            options(&["mcp"]).unwrap().mode,
            Mode::McpServe {
                allow_write: false,
                http_addr: None
            }
        ));
        assert!(matches!(
            options(&["mcp", "--allow-write", "--http", "127.0.0.1:8765"])
                .unwrap()
                .mode,
            Mode::McpServe {
                allow_write: true,
                http_addr: Some(_)
            }
        ));
        assert!(matches!(
            options(&["mcp", "--version"]).unwrap().mode,
            Mode::McpVersion
        ));
    }

    #[test]
    fn bridge_subcommand_parses_workspace_and_approve_tool() {
        assert!(matches!(
            options(&["bridge", "--workspace", ".", "--approve-tool", "write_file"])
                .unwrap()
                .mode,
            Mode::Bridge {
                workspace: Some(_),
                approve_tool: Some(_)
            }
        ));
        assert!(options(&[
            "bridge",
            "--workspace",
            ".",
            "--approve-tool",
            "run_command"
        ])
        .is_err());
    }

    #[test]
    fn stream_subcommand_parses_jsonl_and_prompt() {
        assert!(matches!(
            options(&[
                "stream",
                "--format=jsonl",
                "--quiet",
                "--no-banner",
                "--prompt=hi"
            ])
            .unwrap()
            .mode,
            Mode::Stream(_)
        ));
        assert!(options(&["stream", "--format=jsonl"]).is_err());
    }

    #[test]
    fn app_subcommand_parses_native_flags() {
        assert!(matches!(
            options(&["app", "--local", "--model=qwen3:8b"])
                .unwrap()
                .mode,
            Mode::App(_)
        ));
    }

    #[test]
    fn providers_and_daemon_subcommands_parse() {
        assert!(matches!(
            options(&["providers", "--json"]).unwrap().mode,
            Mode::Providers(providers_cli::ProvidersCmd::List { json: true })
        ));
        assert!(matches!(
            options(&["providers", "list"]).unwrap().mode,
            Mode::Providers(providers_cli::ProvidersCmd::List { json: false })
        ));
        assert!(matches!(
            options(&[
                "providers",
                "add",
                "lan-ollama",
                "--base-url",
                "http://127.0.0.1:11434",
                "--protocol",
                "ollama",
                "--default-model",
                "qwen2.5:7b"
            ])
            .unwrap()
            .mode,
            Mode::Providers(providers_cli::ProvidersCmd::Add(ref cfg))
                if cfg.id == "lan-ollama"
                    && cfg.protocol == "ollama"
                    && cfg.base_url == "http://127.0.0.1:11434"
                    && cfg.default_model.as_deref() == Some("qwen2.5:7b")
        ));
        assert!(options(&[
            "providers",
            "add",
            "bad",
            "--base-url",
            "https://api.example.com/v1",
            "--api-key",
            "sk-nope"
        ])
        .is_err());
        assert!(matches!(
            options(&["providers", "remove", "lan-ollama"]).unwrap().mode,
            Mode::Providers(providers_cli::ProvidersCmd::Remove(ref id)) if id == "lan-ollama"
        ));
        assert!(matches!(
            options(&["daemon", "status"]).unwrap().mode,
            Mode::Daemon(ref arg) if arg == "status"
        ));
    }

    #[test]
    fn backtest_and_contract_subcommands_parse() {
        assert!(matches!(
            options(&["backtest", "--input", "data.json"]).unwrap().mode,
            Mode::Backtest(ref p) if p == &PathBuf::from("data.json")
        ));
        assert!(options(&["backtest", "data.json"]).is_err());
        assert!(matches!(
            options(&["contract"]).unwrap().mode,
            Mode::Contract
        ));
        assert!(options(&["contract", "extra"]).is_err());
    }

    #[test]
    fn verify_and_delivery_subcommands_parse() {
        assert!(matches!(
            options(&[
                "verify",
                "--root",
                ".",
                "--file",
                "src/lib.rs",
                "--no-checks"
            ])
            .unwrap()
            .mode,
            Mode::Verify {
                root: Some(_),
                file: Some(_),
                no_checks: true
            }
        ));
        assert!(matches!(
            options(&["delivery"]).unwrap().mode,
            Mode::Delivery {
                ci_target: None,
                delivery_commit: None,
                delivery_repo: None,
                require_ci: false
            }
        ));
        assert!(options(&["delivery", "extra"]).is_err());
        assert!(options(&["delivery", "--ci-target"]).is_err());
        assert!(options(&["delivery", "--require-ci"]).is_err());
        assert!(options(&[
            "delivery",
            "--require-ci",
            "--ci-target",
            "t.json",
            "--delivery-commit",
            &"0".repeat(40)
        ])
        .is_err());
        assert!(matches!(
            options(&[
                "delivery",
                "--require-ci",
                "--ci-target",
                "t.json",
                "--delivery-commit",
                &"0".repeat(40),
                "--delivery-repo",
                "org/repo"
            ])
            .unwrap()
            .mode,
            Mode::Delivery {
                require_ci: true,
                ..
            }
        ));

        assert!(options(&["delivery", "--delivery-commit", &"0".repeat(40)]).is_err());
        assert!(options(&[
            "delivery",
            "--ci-target",
            "t.json",
            "--delivery-commit",
            "short"
        ])
        .is_err());

        assert!(matches!(
            options(&["delivery", "--ci-target", "t.json"])
                .unwrap()
                .mode,
            Mode::Delivery {
                ci_target: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn help_documents_native_runtime_subcommands() {
        for cmd in [
            "mcp",
            "bridge",
            "stream",
            "app",
            "providers",
            "daemon",
            "backtest",
            "contract",
            "verify",
            "delivery",
        ] {
            assert!(HELP.contains(cmd), "HELP missing {cmd}");
        }
        assert!(HELP.contains("experimental"));
    }

    #[test]
    fn has_native_subcommand_covers_formal_cli_commands() {
        for cmd in [
            "agent",
            "ask",
            "version",
            "resume",
            "providers",
            "tool",
            "physical",
            "doctor",
            "eval",
            "chat",
            "exec",
        ] {
            assert!(
                has_native_subcommand(&[OsString::from(cmd)]),
                "has_native_subcommand missing `{cmd}`"
            );
        }
    }

    #[test]
    fn parses_receipt_subcommand_and_worktree_approval_flags() {
        let r1 = options(&["receipt", "latest", "--json"]).unwrap();
        assert!(
            matches!(r1.mode, Mode::Receipt { ref action, id: None, json: true } if action == "latest")
        );

        let r2 = options(&["receipt", "show", "turn-99"]).unwrap();
        assert!(
            matches!(r2.mode, Mode::Receipt { ref action, ref id, json: false } if action == "show" && id.as_deref() == Some("turn-99"))
        );

        let r3 = options(&["receipt", "verify", "turn-99", "--json"]).unwrap();
        assert!(
            matches!(r3.mode, Mode::Receipt { ref action, ref id, json: true } if action == "verify" && id.as_deref() == Some("turn-99"))
        );

        let wt = options(&[
            "--worktree=feature-a",
            "--trust-workspace-config",
            "exec",
            "hello",
            "--approval",
            "allow-listed",
        ])
        .unwrap();
        assert_eq!(wt.worktree, Some(Some("feature-a".to_owned())));
        assert!(wt.trust_workspace_config);
        assert!(matches!(wt.mode, Mode::Exec { .. }));
    }
}
