mod chat;
mod ci_check;
mod completions;
mod contract;
mod delivery_ci;
mod diagnostics;
mod engine;
mod frontend;
mod local_model;
mod model_select;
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

use serde_json::{json, Value};
use std::io::{IsTerminal, Read};
use std::{env, ffi::OsString, path::PathBuf, time::Duration};

/// A repository file list; bounded as in the native indexer.
const MAX_INDEX_REQUEST: u64 = 256 * 1024 * 1024;

const HELP: &str = "aria — experimental Rust entry point (Python runtime required for tools/chat)

Usage:
  aria [--python EXE] [-C DIR] [--timeout-ms N] chat [--jsonl] [--resume ID] [-- PYTHON OPTIONS...]
  aria [--python EXE] [-C DIR] run [--] [ARIA ARGUMENTS...]
  aria [--python EXE] [-C DIR] [--timeout-ms N] exec [--jsonl] PROMPT [-- PYTHON OPTIONS...]
  aria render [--jsonl] < EVENTS.jsonl
  aria [--python EXE] [-C DIR] [--timeout-ms N] tool [--approve-write] NAME JSON
  aria ci-check --target FILE [--text]
  aria config [paths|show]
  aria sessions list [--limit N]
  aria sessions search QUERY [--limit N]
  aria sessions show ID
  aria [--python EXE] [-C DIR] resume ID [--] [ARIA ARGUMENTS...]
  aria update [check] [--current VERSION] [--channel native|npm|pip|source] [--offline|--refresh]
  aria update install --to VERSION
  aria update auto-install --current VERSION
  aria update rollback
  aria physical [jsonl|solve|agent-jsonl|mcp|serve --listen 127.0.0.1:8765]
  aria mcp-tools PROGRAM [ARGS...]
  aria mcp [--version] [--allow-write] [--http ADDR]
  aria mcp-serve [--allow-write] [--http ADDR]
  aria bridge [--workspace DIR] [--approve-tool TOOL]
  aria stream --format=jsonl --prompt=TEXT [--model M] [--provider P] [--local]
  aria app [--model M] [--provider P] [--local]
  aria providers [list] [--json]
  aria providers add <id> --base-url URL [--protocol openai|anthropic|gemini|ollama] [--name NAME] [--api-key-env ENV] [--default-model MODEL]
  aria providers remove <id>
  aria daemon [ARG...]
  aria backtest --input FILE.json
  aria contract < REQUEST.json
  aria [-C DIR] verify [--root DIR] [--file PATH] [--no-checks]
  aria delivery [--ci-target FILE [--delivery-commit SHA [--delivery-repo OWNER/REPO]]] [--require-ci] < REQUEST.json
  aria proxy [--listen ADDR] [--upstream URL] [--max-tokens N] [--keep-recent N] [--print-config TARGET]
  aria [-C DIR] pack init [DIR] [--name NAME] [--category coding|logistics|finance|custom]
  aria [-C DIR] pack create [DIR] --idea TEXT [--name NAME] [--category CAT]
  aria [-C DIR] pack validate|test [PATH] [--json]
  aria [-C DIR] pack inspect [PATH]
  aria [-C DIR] pack export-docker|export-cursor|export-mcp [PATH] [--out DIR]
  aria [-C DIR] pack promo [PATH] [--out DIR] [--brief TEXT]
  aria [-C DIR] pack issue-license --customer NAME --package PKG [--seats N] [--days N]
  aria [-C DIR] pack verify-license [--token TOKEN] [--package PKG]
  aria [-C DIR] pack audit [--limit N] [--json]
  aria [-C DIR] pack usage [--json]
  aria [-C DIR] export INPUT.md OUTPUT.(html|pdf|docx|pptx|xlsx)
  aria [-C DIR] doctor [--json] [--network]
  aria [-C DIR] eval [smoke|coding|list|run SUITE|export-trace] [--allow-write] [--json]
  aria [-C DIR] handoff save --goal TEXT [--platform NAME] [--id ID] [--decision TEXT]... [--next TEXT]... [--json]
  aria [-C DIR] handoff load [--id ID] [--json]
  aria [-C DIR] proof verify [<PATH>|--latest] [--json]
  aria [-C DIR] receipt [latest|show <ID>|verify [<ID>|latest]] [--json]
  aria [-C DIR] executions list
  aria [-C DIR] executions show ID
  aria session-export < REQUEST.json
  aria session-history < REQUEST.json
  aria index imports|symbols < REQUEST.json
  aria completions bash|zsh|fish
  aria --version

Examples:
  aria run -- --health
  aria -C ./project tool read_file '{\"path\":\"README.md\"}'
  aria -C ./project tool --approve-write edit_file '{\"path\":\"app.py\",\"old_string\":\"old\",\"new_string\":\"new\"}'

Tools: read_file, list_files, search_code, write_file, edit_file, multi_edit.
Tool requests are confined to DIR (default: current directory); writes require
explicit per-invocation --approve-write. Persistent tool denials still apply.
Timeout: tools 30000 ms, exec 300000 ms by default (900000 ms when --local).
--timeout-ms accepts 1..1800000. Tool stdout contains JSON only.
Exec renders streamed answer text to stdout and progress to stderr. --jsonl keeps
validated events on stdout. Render replays JSONL without Python or model calls.
Exec options may appear before or after the prompt: --model, --url, --thinking,
--local, --allow-tools, --dangerously-skip-permissions, --add-dir, --read-dir.
Approvals are never added.
Use --python or ARIA_PYTHON to select the installed Python Aria environment.
Index imports/symbols read one JSON request on stdin and emit one JSON response.
Chat is a persistent Rust terminal interface (native by default; pass --with-python for Python runtime, --jsonl for protocol).
Chat options match exec; --resume ID restores a saved session. F1 shows native shortcuts.
This prototype does not replace the stable aria/aria-code commands.
Config/session inspection and update metadata checking execute in Rust without Python.
Config show includes only non-secret stored preferences, not the effective project config.
Update --current is the installed aria-code product version, not the prototype version.
";

#[derive(Debug)]
struct Options {
    python: OsString,
    python_explicit: bool,
    workspace: PathBuf,
    worktree: Option<Option<String>>,
    trust_workspace_config: bool,
    timeout: Duration,
    mode: Mode,
}

#[derive(Debug, PartialEq)]
enum IndexKind {
    Imports,
    Symbols,
    Changes,
    FindSymbol,
    Impact,
    ProjectGraph,
    ProjectImpact,
    DeliverySymbols,
    DeliveryDiff,
}

#[derive(Debug)]
enum PackAction {
    Init {
        dir: Option<PathBuf>,
        name: Option<String>,
        category: String,
    },
    Create {
        dir: Option<PathBuf>,
        idea: String,
        name: Option<String>,
        category: Option<String>,
    },
    Validate {
        path: Option<PathBuf>,
        json: bool,
    },
    Test {
        path: Option<PathBuf>,
        json: bool,
    },
    Inspect(Option<PathBuf>),
    ExportDocker {
        path: Option<PathBuf>,
        out: Option<PathBuf>,
    },
    ExportCursor {
        path: Option<PathBuf>,
        out: Option<PathBuf>,
    },
    ExportMcp {
        path: Option<PathBuf>,
        out: Option<PathBuf>,
    },
    Promo {
        path: Option<PathBuf>,
        out: Option<PathBuf>,
        brief: Option<String>,
    },
    IssueLicense {
        customer: String,
        package: String,
        seats: u32,
        days: u64,
    },
    VerifyLicense {
        token: Option<String>,
        package: Option<String>,
    },
    Audit {
        limit: usize,
        json: bool,
    },
    Usage {
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProvidersCmd {
    List { json: bool },
    Add(engine::cloud::CustomProviderConfig),
    Remove(String),
}

fn parse_providers_args(args: &[String]) -> Result<ProvidersCmd, String> {
    let usage = "Usage:\n  aria providers [list] [--json]\n  aria providers add <id> --base-url URL [--protocol openai|anthropic|gemini|ollama] [--name NAME] [--api-key-env ENV] [--default-model MODEL]\n  aria providers remove <id>";
    match args.first().map(String::as_str) {
        None => Ok(ProvidersCmd::List { json: false }),
        Some("--json") if args.len() == 1 => Ok(ProvidersCmd::List { json: true }),
        Some("list") => {
            let mut json = false;
            for arg in &args[1..] {
                if arg == "--json" {
                    json = true;
                } else {
                    return Err(usage.to_owned());
                }
            }
            Ok(ProvidersCmd::List { json })
        }
        Some("add") => {
            let Some(id) = args.get(1).filter(|s| !s.starts_with('-')) else {
                return Err(usage.to_owned());
            };
            let mut base_url: Option<String> = None;
            let mut protocol = "openai".to_owned();
            let mut name: Option<String> = None;
            let mut api_key_env: Option<String> = None;
            let mut default_model: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--base-url" => {
                        let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                        base_url = Some(val.clone());
                        i += 2;
                    }
                    "--protocol" => {
                        let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                        protocol = engine::cloud::validate_custom_provider_protocol(val)?;
                        i += 2;
                    }
                    "--name" => {
                        let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                        name = Some(val.clone());
                        i += 2;
                    }
                    "--api-key-env" => {
                        let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                        api_key_env = Some(engine::cloud::validate_env_var_name(val)?);
                        i += 2;
                    }
                    "--default-model" => {
                        let val = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                        default_model = Some(val.clone());
                        i += 2;
                    }
                    "--api-key" => {
                        return Err(
                            "Refusing to store a literal API key in config.json; use --api-key-env ENV_NAME instead"
                                .to_owned(),
                        );
                    }
                    _ => return Err(usage.to_owned()),
                }
            }
            let Some(base_url) = base_url else {
                return Err(format!("Missing required --base-url.\n{usage}"));
            };
            Ok(ProvidersCmd::Add(engine::cloud::CustomProviderConfig {
                id: id.trim().to_ascii_lowercase(),
                name: name.unwrap_or_else(|| id.trim().to_owned()),
                base_url,
                protocol,
                api_key_env,
                default_model,
            }))
        }
        Some("remove" | "rm") => {
            if args.len() != 2 || args[1].trim().is_empty() {
                return Err(usage.to_owned());
            }
            Ok(ProvidersCmd::Remove(args[1].trim().to_owned()))
        }
        _ => Err(usage.to_owned()),
    }
}

#[derive(Debug)]
enum Mode {
    Help,
    Completions(String),
    Physical(Vec<String>),
    Buildtools(Vec<String>),
    Training(Vec<String>),
    Relay(Vec<String>),
    Version,
    Index(IndexKind),
    Risk,
    VerifyPlan,
    VerifyAnalyze,
    Diagnostics,
    ContractCheck,
    ModelSelect,
    SessionExport,
    SessionHistory,
    ReviewGate,
    ReviewParse,
    Run(Vec<OsString>),
    Chat {
        args: Vec<OsString>,
        jsonl: bool,
    },
    Exec {
        prompt: String,
        args: Vec<OsString>,
        jsonl: bool,
    },
    Render(bool),
    Config(bool),
    Doctor {
        json: bool,
        network: bool,
    },
    Review {
        target_arg: String,
        json: bool,
        fail_on: Option<u8>,
    },
    Eval {
        suite: String,
        allow_write: bool,
        json: bool,
    },
    HandoffSave {
        goal: String,
        platform: Option<String>,
        handoff_id: Option<String>,
        decisions: Vec<String>,
        next_steps: Vec<String>,
        json: bool,
    },
    HandoffLoad {
        handoff_id: Option<String>,
        json: bool,
    },
    Executions {
        id: Option<String>,
    },
    ProofVerify {
        path: Option<PathBuf>,
        json: bool,
    },
    Receipt {
        action: String,
        id: Option<String>,
        json: bool,
    },
    Scan,
    Setup {
        provider: Option<String>,
        model: Option<String>,
        api_key: Option<String>,
    },
    Health {
        ollama_url: String,
    },
    Ask {
        provider: String,
        model: String,
        ollama_url: String,
        prompt: String,
    },
    Agent {
        provider: String,
        model: String,
        ollama_url: String,
        allow_write: bool,
        prompt: String,
    },
    McpTools {
        program: String,
        args: Vec<String>,
    },
    McpServe {
        allow_write: bool,
        http_addr: Option<String>,
    },
    McpVersion,
    Bridge {
        workspace: Option<PathBuf>,
        approve_tool: Option<String>,
    },
    Stream(engine::stream_mode::StreamOptions),
    App(engine::app_mode::AppOptions),
    Providers(ProvidersCmd),
    Daemon(String),
    Backtest(PathBuf),
    Contract,
    Verify {
        root: Option<PathBuf>,
        file: Option<String>,
        no_checks: bool,
    },
    Delivery {
        ci_target: Option<PathBuf>,
        delivery_commit: Option<String>,
        delivery_repo: Option<String>,
        require_ci: bool,
    },
    Proxy {
        listen: Option<String>,
        upstream: Option<String>,
        max_tokens: Option<usize>,
        keep_recent: Option<usize>,
        print_config: Option<String>,
    },
    Pack(PackAction),
    Export {
        input: PathBuf,
        output: PathBuf,
    },
    Sessions {
        action: String,
        argument: Option<String>,
        limit: usize,
    },
    Resume {
        id: String,
        args: Vec<OsString>,
    },
    Update(updates::Check),
    UpdateAuto(updates::Check),
    UpdateInstall(String),
    UpdateAutoInstall(String),
    UpdateRollback,
    Tool {
        name: String,
        params: Value,
        approved: bool,
    },
    NativeTool {
        name: String,
        params: Value,
    },
}

fn parse(args: Vec<OsString>) -> Result<Options, String> {
    let mut python = runtime::default_python();
    let mut python_explicit = false;
    let mut workspace = env::current_dir().map_err(|e| e.to_string())?;
    let mut worktree: Option<Option<String>> = None;
    let mut trust_workspace_config = false;
    let mut timeout = Duration::from_secs(30);
    let mut timeout_set = false;
    let mut args = args.into_iter();
    let mode = loop {
        let Some(arg) = args.next() else {
            break Mode::Help;
        };
        match arg.to_str() {
            Some("--help" | "-h") => break Mode::Help,
            Some("--version" | "-V" | "version") => break Mode::Version,
            Some("--python") => {
                python = args.next().ok_or("--python requires an executable")?;
                python_explicit = true;
            }
            Some("-C" | "--workspace") => {
                workspace = args.next().ok_or("-C requires a directory")?.into()
            }
            Some("--trust-workspace-config") => {
                trust_workspace_config = true;
            }
            Some("--worktree") => {
                worktree = Some(None);
            }
            Some(flag) if flag.starts_with("--worktree=") => {
                let name = flag.strip_prefix("--worktree=").unwrap().trim();
                if name.is_empty() {
                    return Err("--worktree=NAME requires a non-empty name".into());
                }
                worktree = Some(Some(name.to_owned()));
            }
            Some("--timeout-ms") => {
                timeout_set = true;
                let value = args.next().ok_or("--timeout-ms requires a number")?;
                let ms: u64 = value
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or("Invalid timeout")?;
                if !(1..=1_800_000).contains(&ms) {
                    return Err("Timeout must be 1..1800000 ms".into());
                }
                timeout = Duration::from_millis(ms);
            }
            Some("physical") => {
                let rest = args
                    .map(|s| {
                        s.into_string()
                            .map_err(|_| "Physical arguments must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                break Mode::Physical(rest);
            }
            Some("buildtools") => {
                let rest = args
                    .map(|s| {
                        s.into_string()
                            .map_err(|_| "Buildtools arguments must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                break Mode::Buildtools(rest);
            }
            Some("training") => {
                let rest = args
                    .map(|s| {
                        s.into_string()
                            .map_err(|_| "Training arguments must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                break Mode::Training(rest);
            }
            Some("relay") => {
                let rest = args
                    .map(|s| {
                        s.into_string()
                            .map_err(|_| "Relay arguments must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                break Mode::Relay(rest);
            }
            Some("index") => {
                let kind =
                    match args.next().as_ref().and_then(|a| a.to_str()) {
                        Some("imports") => IndexKind::Imports,
                        Some("symbols") => IndexKind::Symbols,
                        Some("changes") => IndexKind::Changes,
                        Some("find-symbol") => IndexKind::FindSymbol,
                        Some("impact") => IndexKind::Impact,
                        Some("project-graph") => IndexKind::ProjectGraph,
                        Some("project-impact") => IndexKind::ProjectImpact,
                        Some("delivery-symbols") => IndexKind::DeliverySymbols,
                        Some("delivery-diff") => IndexKind::DeliveryDiff,
                        _ => return Err(
                            "index requires a subcommand: imports, symbols, changes, find-symbol, impact, project-graph, project-impact, delivery-symbols or delivery-diff"
                                .into(),
                        ),
                    };
                if args.next().is_some() {
                    return Err("index reads its request from stdin".into());
                }
                break Mode::Index(kind);
            }
            Some("risk") => {
                if args.next().is_some() {
                    return Err("risk reads its request from stdin".into());
                }
                break Mode::Risk;
            }
            Some("verify-plan") => {
                if args.next().is_some() {
                    return Err("verify-plan reads its request from stdin".into());
                }
                break Mode::VerifyPlan;
            }
            Some("verify-analyze") => {
                if args.next().is_some() {
                    return Err("verify-analyze reads its request from stdin".into());
                }
                break Mode::VerifyAnalyze;
            }
            Some("diagnostics") => {
                if args.next().is_some() {
                    return Err("diagnostics reads its request from stdin".into());
                }
                break Mode::Diagnostics;
            }
            Some("contract-check") => {
                if args.next().is_some() {
                    return Err("contract-check reads its request from stdin".into());
                }
                break Mode::ContractCheck;
            }
            Some("session-export") => {
                if args.next().is_some() {
                    return Err("session-export reads its request from stdin".into());
                }
                break Mode::SessionExport;
            }
            Some("session-history") => {
                if args.next().is_some() {
                    return Err("session-history reads its request from stdin".into());
                }
                break Mode::SessionHistory;
            }
            Some("model-select") => {
                if args.next().is_some() {
                    return Err("model-select reads its request from stdin".into());
                }
                break Mode::ModelSelect;
            }
            Some("review-gate") => {
                if args.next().is_some() {
                    return Err("review-gate reads its request from stdin".into());
                }
                break Mode::ReviewGate;
            }
            Some("review-parse") => {
                if args.next().is_some() {
                    return Err("review-parse reads its request from stdin".into());
                }
                break Mode::ReviewParse;
            }
            Some("run") => {
                let mut rest: Vec<_> = args.collect();
                if rest.first().is_some_and(|arg| arg == "--") {
                    rest.remove(0);
                }
                break Mode::Run(rest);
            }
            Some("chat") => {
                let mut rest = Vec::new();
                let mut jsonl = false;
                let mut resume = None;
                while let Some(arg) = args.next() {
                    if arg == "--" {
                        rest.extend(args);
                        break;
                    }
                    match arg.to_str() {
                        Some("--jsonl") => jsonl = true,
                        Some("--resume") => {
                            let id = utf8(args.next(), "--resume requires a session ID")?;
                            sessions::validate_id(&id)?;
                            resume = Some(id);
                        }
                        Some(flag) if flag.starts_with("--resume=") => {
                            let id = flag.strip_prefix("--resume=").unwrap();
                            sessions::validate_id(id)?;
                            resume = Some(id.to_owned());
                        }
                        _ => rest.push(arg),
                    }
                }
                stream::validate_args(&rest)?;
                if let Some(id) = resume {
                    rest.extend([OsString::from("--resume"), id.into()]);
                }
                if !timeout_set {
                    timeout = Duration::from_secs(300);
                }
                break Mode::Chat { args: rest, jsonl };
            }
            Some("render") => {
                let jsonl = match args.next().as_ref().and_then(|a| a.to_str()) {
                    None => false,
                    Some("--jsonl") => true,
                    _ => return Err("Usage: render [--jsonl] < EVENTS.jsonl".into()),
                };
                if args.next().is_some() {
                    return Err("Unexpected render argument".into());
                }
                break Mode::Render(jsonl);
            }
            Some("verify") => {
                let mut root: Option<PathBuf> = None;
                let mut file: Option<String> = None;
                let mut no_checks = false;
                let usage = "Usage: verify [--root DIR] [--file PATH] [--no-checks]";
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--root") => root = Some(PathBuf::from(utf8(args.next(), usage)?)),
                        Some("--file") => file = Some(utf8(args.next(), usage)?),
                        Some("--no-checks") => no_checks = true,
                        _ => return Err(usage.into()),
                    }
                }
                break Mode::Verify {
                    root,
                    file,
                    no_checks,
                };
            }
            Some("delivery") => {
                let usage =
                    "Usage: delivery [--ci-target FILE [--delivery-commit SHA [--delivery-repo OWNER/REPO]]] [--require-ci] < REQUEST.json";
                let mut ci_target = None;
                let mut delivery_commit = None;
                let mut delivery_repo = None;
                let mut require_ci = false;
                while let Some(flag) = args.next() {
                    match flag.to_str() {
                        Some("--ci-target") if ci_target.is_none() => {
                            let file = args.next().filter(|v| !v.is_empty()).ok_or(usage)?;
                            ci_target = Some(PathBuf::from(file));
                        }
                        Some("--delivery-commit") if delivery_commit.is_none() => {
                            let sha = utf8(args.next(), usage)?;
                            if !ci_check::is_commit_sha(&sha) {
                                return Err("delivery: --delivery-commit needs a full 40-character lowercase commit SHA".into());
                            }
                            delivery_commit = Some(sha);
                        }
                        Some("--delivery-repo") if delivery_repo.is_none() => {
                            let repo = utf8(args.next(), usage)?;
                            if !ci_check::is_repo_slug(&repo) {
                                return Err(
                                    "delivery: --delivery-repo needs OWNER/REPO, not a URL".into(),
                                );
                            }
                            delivery_repo = Some(repo);
                        }
                        Some("--require-ci") if !require_ci => require_ci = true,
                        _ => return Err(usage.into()),
                    }
                }
                if require_ci
                    && (ci_target.is_none() || delivery_commit.is_none() || delivery_repo.is_none())
                {
                    return Err("delivery: --require-ci requires --ci-target, --delivery-commit and --delivery-repo".into());
                }
                if delivery_commit.is_some() && ci_target.is_none() {
                    return Err("delivery: --delivery-commit requires --ci-target".into());
                }
                if delivery_repo.is_some() && delivery_commit.is_none() {
                    return Err(
                        "delivery: --delivery-repo requires --delivery-commit and --ci-target"
                            .into(),
                    );
                }
                break Mode::Delivery {
                    ci_target,
                    delivery_commit,
                    delivery_repo,
                    require_ci,
                };
            }
            Some("backtest") => {
                let first = args.next().and_then(|v| v.into_string().ok());
                let second = args.next().and_then(|v| v.into_string().ok());
                if first.as_deref() != Some("--input") || second.is_none() || args.next().is_some()
                {
                    return Err("Usage: backtest --input data.json".into());
                }
                break Mode::Backtest(PathBuf::from(second.unwrap_or_default()));
            }
            Some("contract") => {
                if args.next().is_some() {
                    return Err("Usage: contract < REQUEST.json".into());
                }
                break Mode::Contract;
            }
            Some("providers") => {
                let rest: Vec<String> = args
                    .map(|a| {
                        a.into_string()
                            .map_err(|_| "providers arguments must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let cmd = parse_providers_args(&rest)?;
                break Mode::Providers(cmd);
            }
            Some("daemon") => {
                let mut parts = Vec::new();
                for arg in args {
                    parts.push(
                        arg.into_string()
                            .map_err(|_| "daemon arguments must be UTF-8".to_string())?,
                    );
                }
                break Mode::Daemon(parts.join(" "));
            }
            Some("app") => {
                let opts = engine::app_mode::parse_app_args(args)?;
                break Mode::App(opts);
            }
            Some("stream") => {
                let opts = engine::stream_mode::parse_stream_args(args)?;
                break Mode::Stream(opts);
            }
            Some("exec") => {
                let (prompt, rest, jsonl) = stream::parse_exec_argv(args)?;
                if !timeout_set {
                    timeout = if stream::args_request_local(&rest) {
                        Duration::from_secs(stream::LOCAL_EXEC_TIMEOUT_SECS)
                    } else {
                        Duration::from_secs(300)
                    };
                }
                break Mode::Exec {
                    prompt,
                    args: rest,
                    jsonl,
                };
            }
            Some("config") => {
                let action = args.next().unwrap_or_else(|| "show".into());
                let paths = match action.to_str() {
                    Some("paths") => true,
                    Some("show") => false,
                    _ => return Err("Usage: config [paths|show]".into()),
                };
                if args.next().is_some() {
                    return Err("Unexpected config argument".into());
                }
                break Mode::Config(paths);
            }
            Some("doctor") => {
                let mut json = false;
                let mut network = false;
                for flag in args.by_ref() {
                    match flag.to_str() {
                        Some("--json") => json = true,
                        Some("--network") => network = true,
                        _ => return Err("Usage: doctor [--json] [--network]".into()),
                    }
                }
                break Mode::Doctor { json, network };
            }
            Some("review") => {
                let mut parts: Vec<String> = Vec::new();
                let mut json = false;
                let mut fail_on: Option<u8> = None;
                while let Some(arg) = args.next() {
                    let text = arg
                        .into_string()
                        .map_err(|_| "review arguments must be UTF-8")?;
                    match text.as_str() {
                        "--json" => json = true,
                        "--fail-on" => {
                            let val = args
                                .next()
                                .ok_or("--fail-on requires P0, P1, P2, or P3")?
                                .into_string()
                                .map_err(|_| "--fail-on value must be UTF-8")?;
                            fail_on = Some(engine::review::parse_fail_on(&val)?);
                        }
                        other => parts.push(other.to_owned()),
                    }
                }
                break Mode::Review {
                    target_arg: parts.join(" "),
                    json,
                    fail_on,
                };
            }
            Some("eval") => {
                let mut parts: Vec<String> = Vec::new();
                let mut allow_write = false;
                let mut json = false;
                for arg in args.by_ref() {
                    match arg.to_str() {
                        Some("--allow-write") => allow_write = true,
                        Some("--json") => json = true,
                        Some(other) if !other.starts_with('-') => parts.push(other.to_owned()),
                        _ => return Err(
                            "Usage: eval [smoke|coding|list|run SUITE] [--allow-write] [--json]"
                                .into(),
                        ),
                    }
                }
                let suite = if parts.is_empty() {
                    "smoke".to_owned()
                } else {
                    parts.join(" ")
                };
                break Mode::Eval {
                    suite,
                    allow_write,
                    json,
                };
            }
            Some("handoff") => {
                let sub = utf8(
                    args.next(),
                    "Usage: handoff save --goal TEXT [...] | handoff load [--id ID] [--json]",
                )?;
                match sub.as_str() {
                    "save" => {
                        let usage = "Usage: handoff save --goal TEXT [--platform NAME] [--id ID] [--decision TEXT]... [--next TEXT]... [--json]";
                        let mut goal: Option<String> = None;
                        let mut platform: Option<String> = None;
                        let mut handoff_id: Option<String> = None;
                        let mut decisions = Vec::new();
                        let mut next_steps = Vec::new();
                        let mut json = false;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--goal") => goal = Some(utf8(args.next(), usage)?),
                                Some("--platform") => platform = Some(utf8(args.next(), usage)?),
                                Some("--id") => handoff_id = Some(utf8(args.next(), usage)?),
                                Some("--decision") => decisions.push(utf8(args.next(), usage)?),
                                Some("--next") => next_steps.push(utf8(args.next(), usage)?),
                                Some("--json") => json = true,
                                _ => return Err(usage.into()),
                            }
                        }
                        let goal = goal.filter(|s| !s.trim().is_empty()).ok_or(usage)?;
                        break Mode::HandoffSave {
                            goal,
                            platform,
                            handoff_id,
                            decisions,
                            next_steps,
                            json,
                        };
                    }
                    "load" => {
                        let usage = "Usage: handoff load [--id ID] [--json]";
                        let mut handoff_id: Option<String> = None;
                        let mut json = false;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--id") => handoff_id = Some(utf8(args.next(), usage)?),
                                Some("--json") => json = true,
                                _ => return Err(usage.into()),
                            }
                        }
                        break Mode::HandoffLoad { handoff_id, json };
                    }
                    _ => return Err(
                        "Usage: handoff save --goal TEXT [...] | handoff load [--id ID] [--json]"
                            .into(),
                    ),
                }
            }
            Some("executions") => {
                let usage = "Usage: executions list | executions show ID";
                let action = utf8(args.next(), usage)?;
                let id = match action.as_str() {
                    "list" => None,
                    "show" => {
                        let id = utf8(args.next(), usage)?;
                        sessions::validate_id(&id)?;
                        Some(id)
                    }
                    _ => return Err(usage.into()),
                };
                if args.next().is_some() {
                    return Err(usage.into());
                }
                break Mode::Executions { id };
            }
            Some("proof") => {
                let sub = args.next();
                if sub.as_deref().and_then(|s| s.to_str()) != Some("verify") {
                    return Err("Usage: proof verify [<PATH>|--latest] [--json]".into());
                }
                let mut path: Option<PathBuf> = None;
                let mut json = false;
                for arg in args.by_ref() {
                    match arg.to_str() {
                        Some("--json") => json = true,
                        Some("--latest") => path = None,
                        Some(other) if !other.starts_with('-') => path = Some(PathBuf::from(other)),
                        _ => return Err("Usage: proof verify [<PATH>|--latest] [--json]".into()),
                    }
                }
                break Mode::ProofVerify { path, json };
            }
            Some("receipt") => {
                let usage = "Usage: receipt [latest|show <ID>|verify [<ID>|latest]] [--json]";
                let mut action = "latest".to_owned();
                let mut id: Option<String> = None;
                let mut json = false;
                let mut positional: Vec<String> = Vec::new();
                for arg in args.by_ref() {
                    match arg.to_str() {
                        Some("--json") => json = true,
                        Some(other) if !other.starts_with('-') => positional.push(other.to_owned()),
                        _ => return Err(usage.into()),
                    }
                }
                match positional.as_slice() {
                    [] => {}
                    [a] if a == "latest" => action = "latest".to_owned(),
                    [a] if a == "verify" => action = "verify".to_owned(),
                    [a, target] if a == "show" || a == "verify" => {
                        action = a.clone();
                        id = Some(target.clone());
                    }
                    [single] => {
                        action = "show".to_owned();
                        id = Some(single.clone());
                    }
                    _ => return Err(usage.into()),
                }
                break Mode::Receipt { action, id, json };
            }
            Some("scan") => {
                if args.next().is_some() {
                    return Err("Usage: scan".into());
                }
                break Mode::Scan;
            }
            Some("setup") => {
                let mut provider = None;
                let mut model = None;
                let mut api_key = None;
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--provider") => {
                            provider =
                                Some(utf8(args.next(), "Missing provider after --provider")?);
                        }
                        Some("--model") => {
                            model = Some(utf8(args.next(), "Missing model after --model")?);
                        }
                        Some("--api-key") => {
                            api_key = Some(utf8(args.next(), "Missing value after --api-key")?);
                        }
                        _ => return Err(
                            "Usage: setup [--provider PROVIDER] [--model MODEL] [--api-key KEY]"
                                .into(),
                        ),
                    }
                }
                break Mode::Setup {
                    provider,
                    model,
                    api_key,
                };
            }
            Some("health") => {
                let mut ollama_url = env::var("OLLAMA_HOST")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned());
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--url") => {
                            ollama_url = utf8(args.next(), "Missing URL after --url")?;
                        }
                        _ => return Err("Usage: health [--url URL]".into()),
                    }
                }
                break Mode::Health { ollama_url };
            }
            Some("mcp-tools") => {
                let program = utf8(args.next(), "Usage: mcp-tools PROGRAM [ARGS...]")?;
                let rest = args
                    .map(|s| {
                        s.into_string()
                            .map_err(|_| "MCP args must be UTF-8".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                break Mode::McpTools {
                    program,
                    args: rest,
                };
            }
            Some("bridge") => {
                let mut workspace: Option<PathBuf> = None;
                let mut approve_tool: Option<String> = None;
                let usage = "Usage: bridge --workspace DIR [--approve-tool TOOL]";
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--workspace") => {
                            workspace = Some(PathBuf::from(utf8(args.next(), usage)?));
                        }
                        Some("--approve-tool") => {
                            let tool = utf8(args.next(), usage)?;
                            if !engine::bridge::is_supported_approve_tool(&tool) {
                                return Err(
                                    "bridge requires --workspace and optionally one supported --approve-tool"
                                        .into(),
                                );
                            }
                            approve_tool = Some(tool);
                        }
                        _ => return Err(usage.into()),
                    }
                }
                break Mode::Bridge {
                    workspace,
                    approve_tool,
                };
            }
            Some("mcp") | Some("mcp-serve") => {
                let mut allow_write = false;
                let mut http_addr: Option<String> = None;
                let mut show_version = false;
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--version") | Some("-V") if !allow_write && http_addr.is_none() => {
                            show_version = true;
                        }
                        Some("--allow-write") if !show_version => allow_write = true,
                        Some("--http") if !show_version => {
                            http_addr = Some(utf8(
                                args.next(),
                                "Usage: mcp [--allow-write] [--http ADDR]",
                            )?);
                        }
                        _ => return Err("Usage: mcp [--allow-write] [--http ADDR]".into()),
                    }
                }
                if show_version {
                    break Mode::McpVersion;
                }
                break Mode::McpServe {
                    allow_write,
                    http_addr,
                };
            }
            Some("proxy") => {
                let mut listen: Option<String> = None;
                let mut upstream: Option<String> = None;
                let mut max_tokens: Option<usize> = None;
                let mut keep_recent: Option<usize> = None;
                let mut print_config: Option<String> = None;
                let usage = "Usage: proxy [--listen ADDR] [--upstream URL] [--max-tokens N] [--keep-recent N] [--print-config claude|cursor|cline|openai|all]";
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--listen") => listen = Some(utf8(args.next(), usage)?),
                        Some("--upstream") => upstream = Some(utf8(args.next(), usage)?),
                        Some("--max-tokens") => {
                            let val = utf8(args.next(), usage)?;
                            max_tokens = Some(val.parse::<usize>().map_err(|_| usage)?);
                        }
                        Some("--keep-recent") => {
                            let val = utf8(args.next(), usage)?;
                            keep_recent = Some(val.parse::<usize>().map_err(|_| usage)?);
                        }
                        Some("--print-config") => {
                            print_config = Some(utf8(args.next(), usage)?);
                        }
                        _ => return Err(usage.into()),
                    }
                }
                break Mode::Proxy {
                    listen,
                    upstream,
                    max_tokens,
                    keep_recent,
                    print_config,
                };
            }
            Some("pack") => {
                let sub = utf8(
                    args.next(),
                    "Usage: pack init [DIR] [--name NAME] [--category CAT] | pack validate|inspect [PATH]",
                )?;
                match sub.as_str() {
                    "init" => {
                        let mut dir: Option<PathBuf> = None;
                        let mut name: Option<String> = None;
                        let mut category = "custom".to_owned();
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--name") => {
                                    name = Some(utf8(args.next(), "Missing value after --name")?);
                                }
                                Some("--category") => {
                                    category = utf8(args.next(), "Missing value after --category")?;
                                }
                                Some(other) if !other.starts_with('-') && dir.is_none() => {
                                    dir = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack init [DIR] [--name NAME] [--category coding|logistics|finance|custom]".into(),
                                    )
                                }
                            }
                        }
                        break Mode::Pack(PackAction::Init {
                            dir,
                            name,
                            category,
                        });
                    }
                    "create" => {
                        let mut dir: Option<PathBuf> = None;
                        let mut idea: Option<String> = None;
                        let mut name: Option<String> = None;
                        let mut category: Option<String> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--idea") => {
                                    idea = Some(utf8(args.next(), "Missing value after --idea")?);
                                }
                                Some("--name") => {
                                    name = Some(utf8(args.next(), "Missing value after --name")?);
                                }
                                Some("--category") => {
                                    category =
                                        Some(utf8(args.next(), "Missing value after --category")?);
                                }
                                Some(other) if !other.starts_with('-') && dir.is_none() => {
                                    dir = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack create [DIR] --idea TEXT [--name NAME] [--category CAT]".into(),
                                    )
                                }
                            }
                        }
                        let idea = idea.ok_or(
                            "Usage: pack create [DIR] --idea TEXT [--name NAME] [--category CAT]",
                        )?;
                        break Mode::Pack(PackAction::Create {
                            dir,
                            idea,
                            name,
                            category,
                        });
                    }
                    "validate" | "test" => {
                        let is_test = sub == "test";
                        let mut path: Option<PathBuf> = None;
                        let mut json = false;
                        for arg in args.by_ref() {
                            match arg.to_str() {
                                Some("--json") => json = true,
                                Some(other) if !other.starts_with('-') && path.is_none() => {
                                    path = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(format!("Usage: pack {sub} [PATH] [--json]"));
                                }
                            }
                        }
                        if is_test {
                            break Mode::Pack(PackAction::Test { path, json });
                        }
                        break Mode::Pack(PackAction::Validate { path, json });
                    }
                    "inspect" => {
                        let path = args.next().map(PathBuf::from);
                        if args.next().is_some() {
                            return Err("Usage: pack inspect [PATH]".into());
                        }
                        break Mode::Pack(PackAction::Inspect(path));
                    }
                    "export-docker" => {
                        let mut path: Option<PathBuf> = None;
                        let mut out: Option<PathBuf> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--out") => {
                                    out = Some(PathBuf::from(utf8(
                                        args.next(),
                                        "Missing directory after --out",
                                    )?));
                                }
                                Some(other) if !other.starts_with('-') && path.is_none() => {
                                    path = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack export-docker [PATH] [--out DIR]".into()
                                    )
                                }
                            }
                        }
                        break Mode::Pack(PackAction::ExportDocker { path, out });
                    }
                    "export-cursor" => {
                        let mut path: Option<PathBuf> = None;
                        let mut out: Option<PathBuf> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--out") => {
                                    out = Some(PathBuf::from(utf8(
                                        args.next(),
                                        "Missing directory after --out",
                                    )?));
                                }
                                Some(other) if !other.starts_with('-') && path.is_none() => {
                                    path = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack export-cursor [PATH] [--out DIR]".into()
                                    )
                                }
                            }
                        }
                        break Mode::Pack(PackAction::ExportCursor { path, out });
                    }
                    "export-mcp" => {
                        let mut path: Option<PathBuf> = None;
                        let mut out: Option<PathBuf> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--out") => {
                                    out = Some(PathBuf::from(utf8(
                                        args.next(),
                                        "Missing directory after --out",
                                    )?));
                                }
                                Some(other) if !other.starts_with('-') && path.is_none() => {
                                    path = Some(PathBuf::from(other));
                                }
                                _ => return Err("Usage: pack export-mcp [PATH] [--out DIR]".into()),
                            }
                        }
                        break Mode::Pack(PackAction::ExportMcp { path, out });
                    }
                    "promo" => {
                        let mut path: Option<PathBuf> = None;
                        let mut out: Option<PathBuf> = None;
                        let mut brief: Option<String> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--out") => {
                                    out = Some(PathBuf::from(utf8(
                                        args.next(),
                                        "Missing directory after --out",
                                    )?));
                                }
                                Some("--brief") => {
                                    brief = Some(utf8(args.next(), "Missing text after --brief")?);
                                }
                                Some(other) if !other.starts_with('-') && path.is_none() => {
                                    path = Some(PathBuf::from(other));
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack promo [PATH] [--out DIR] [--brief TEXT]"
                                            .into(),
                                    )
                                }
                            }
                        }
                        break Mode::Pack(PackAction::Promo { path, out, brief });
                    }
                    "issue-license" => {
                        let mut customer: Option<String> = None;
                        let mut package: Option<String> = None;
                        let mut seats = 5_u32;
                        let mut days = 365_u64;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--customer") => {
                                    customer =
                                        Some(utf8(args.next(), "Missing value after --customer")?);
                                }
                                Some("--package") => {
                                    package =
                                        Some(utf8(args.next(), "Missing value after --package")?);
                                }
                                Some("--seats") => {
                                    let raw = utf8(args.next(), "Missing value after --seats")?;
                                    seats = raw
                                        .parse::<u32>()
                                        .map_err(|_| format!("Invalid --seats: {raw}"))?;
                                }
                                Some("--days") => {
                                    let raw = utf8(args.next(), "Missing value after --days")?;
                                    days = raw
                                        .parse::<u64>()
                                        .map_err(|_| format!("Invalid --days: {raw}"))?;
                                }
                                _ => {
                                    return Err(
                                        "Usage: pack issue-license --customer NAME --package PKG [--seats N] [--days N]".into(),
                                    )
                                }
                            }
                        }
                        let customer = customer.ok_or(
                            "Usage: pack issue-license --customer NAME --package PKG [--seats N] [--days N]",
                        )?;
                        let package = package.ok_or(
                            "Usage: pack issue-license --customer NAME --package PKG [--seats N] [--days N]",
                        )?;
                        break Mode::Pack(PackAction::IssueLicense {
                            customer,
                            package,
                            seats,
                            days,
                        });
                    }
                    "verify-license" => {
                        let mut token: Option<String> = None;
                        let mut package: Option<String> = None;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--token") => {
                                    token = Some(utf8(args.next(), "Missing value after --token")?);
                                }
                                Some("--package") => {
                                    package =
                                        Some(utf8(args.next(), "Missing value after --package")?);
                                }
                                _ => return Err(
                                    "Usage: pack verify-license [--token TOKEN] [--package PKG]"
                                        .into(),
                                ),
                            }
                        }
                        break Mode::Pack(PackAction::VerifyLicense { token, package });
                    }
                    "audit" => {
                        let mut limit = 20_usize;
                        let mut json = false;
                        while let Some(arg) = args.next() {
                            match arg.to_str() {
                                Some("--limit") => {
                                    let raw = utf8(args.next(), "Missing number after --limit")?;
                                    limit = raw
                                        .parse::<usize>()
                                        .map_err(|_| format!("Invalid --limit: {raw}"))?;
                                }
                                Some("--json") => json = true,
                                _ => return Err("Usage: pack audit [--limit N] [--json]".into()),
                            }
                        }
                        break Mode::Pack(PackAction::Audit { limit, json });
                    }
                    "usage" => {
                        let mut json = false;
                        for arg in args.by_ref() {
                            match arg.to_str() {
                                Some("--json") => json = true,
                                _ => return Err("Usage: pack usage [--json]".into()),
                            }
                        }
                        break Mode::Pack(PackAction::Usage { json });
                    }
                    _ => {
                        return Err(
                            "Usage: pack init|validate|inspect|export-docker|audit ...".into()
                        );
                    }
                }
            }
            Some("export") => {
                let input = PathBuf::from(utf8(args.next(), "Usage: export INPUT OUTPUT")?);
                let output = PathBuf::from(utf8(args.next(), "Usage: export INPUT OUTPUT")?);
                if args.next().is_some() {
                    return Err("Usage: export INPUT OUTPUT".into());
                }
                break Mode::Export { input, output };
            }
            Some("agent") => {
                let mut provider = env::var("ARIA_PROVIDER")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "ollama".to_owned());
                let mut model = env::var("ARIA_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "qwen2.5:7b".to_owned());
                let mut ollama_url = env::var("OLLAMA_HOST")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned());
                let mut allow_write = false;
                let mut prompt_parts: Vec<String> = Vec::new();
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--provider") => {
                            provider = utf8(args.next(), "Missing provider after --provider")?;
                        }
                        Some("--model") => {
                            model = utf8(args.next(), "Missing model after --model")?;
                        }
                        Some("--url") => {
                            ollama_url = utf8(args.next(), "Missing URL after --url")?;
                        }
                        Some("--allow-write") => allow_write = true,
                        Some(other) => prompt_parts.push(other.to_owned()),
                        None => return Err("Prompt must be valid UTF-8".into()),
                    }
                }
                let prompt = prompt_parts.join(" ");
                if prompt.trim().is_empty() {
                    return Err(
                        "Usage: agent [--provider PROVIDER] [--model MODEL] [--url URL] [--allow-write] PROMPT".into(),
                    );
                }
                break Mode::Agent {
                    provider,
                    model,
                    ollama_url,
                    allow_write,
                    prompt,
                };
            }
            Some("ask") => {
                let mut provider = env::var("ARIA_PROVIDER")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "ollama".to_owned());
                let mut model = env::var("ARIA_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "qwen2.5:7b".to_owned());
                let mut ollama_url = env::var("OLLAMA_HOST")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "http://127.0.0.1:11434".to_owned());
                let mut prompt_parts: Vec<String> = Vec::new();
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--provider") => {
                            provider = utf8(args.next(), "Missing provider after --provider")?;
                        }
                        Some("--model") => {
                            model = utf8(args.next(), "Missing model after --model")?;
                        }
                        Some("--url") => {
                            ollama_url = utf8(args.next(), "Missing URL after --url")?;
                        }
                        Some(other) => prompt_parts.push(other.to_owned()),
                        None => return Err("Prompt must be valid UTF-8".into()),
                    }
                }
                let prompt = prompt_parts.join(" ");
                if prompt.trim().is_empty() {
                    return Err(
                        "Usage: ask [--provider PROVIDER] [--model MODEL] [--url URL] PROMPT"
                            .into(),
                    );
                }
                break Mode::Ask {
                    provider,
                    model,
                    ollama_url,
                    prompt,
                };
            }
            Some("completions") => {
                break Mode::Completions(utf8(args.next(), "Usage: completions bash|zsh|fish")?);
            }
            Some("sessions") => {
                let action = utf8(args.next(), "sessions requires list, search or show")?;
                let argument = match action.as_str() {
                    "list" => None,
                    "search" | "show" => Some(utf8(
                        args.next(),
                        "sessions search/show requires an argument",
                    )?),
                    _ => return Err("Usage: sessions list|search QUERY|show ID".into()),
                };
                let mut limit = 20;
                while let Some(arg) = args.next() {
                    if action == "show" || arg != "--limit" {
                        return Err("Unexpected sessions argument".into());
                    }
                    limit = utf8(args.next(), "--limit requires a number")?
                        .parse()
                        .map_err(|_| "Invalid session limit")?;
                    if !(1..=1000).contains(&limit) {
                        return Err("Session limit must be 1..1000".into());
                    }
                }
                break Mode::Sessions {
                    action,
                    argument,
                    limit,
                };
            }
            Some("resume") => {
                let id = utf8(args.next(), "resume requires a session ID")?;
                sessions::validate_id(&id)?;
                let mut rest: Vec<_> = args.collect();
                if rest.first().is_some_and(|v| v == "--") {
                    rest.remove(0);
                }
                if rest.iter().any(|v| {
                    v.to_str().is_some_and(|s| {
                        s == "--session" || s == "--resume" || s.starts_with("--session=")
                    })
                }) {
                    return Err("resume cannot forward another session selector".into());
                }
                break Mode::Resume { id, args: rest };
            }
            Some("update") => {
                let first = args.next();
                let first_str = first.as_ref().and_then(|a| a.to_str());
                if first_str == Some("rollback") {
                    if args.next().is_some() {
                        return Err("Usage: update rollback".into());
                    }
                    break Mode::UpdateRollback;
                }
                if first_str == Some("install") {
                    if args.next().as_deref() != Some(std::ffi::OsStr::new("--to")) {
                        return Err("Usage: update install --to VERSION".into());
                    }
                    let version = utf8(args.next(), "--to requires a stable release version")?;
                    if args.next().is_some() {
                        return Err("Usage: update install --to VERSION".into());
                    }
                    break Mode::UpdateInstall(version);
                }
                if first_str == Some("auto-install") {
                    if args.next().as_deref() != Some(std::ffi::OsStr::new("--current")) {
                        return Err("Usage: update auto-install --current VERSION".into());
                    }
                    let version = utf8(args.next(), "--current requires the product version")?;
                    if args.next().is_some() {
                        return Err("Usage: update auto-install --current VERSION".into());
                    }
                    break Mode::UpdateAutoInstall(version);
                }
                let mut is_check = false;
                let mut check = updates::Check {
                    current: String::new(),
                    channel: env::var("ARIA_CODE_INSTALL_CHANNEL")
                        .unwrap_or_else(|_| "native".into()),
                    offline: false,
                    refresh: false,
                    timeout: Duration::from_secs(8),
                };
                let mut current_opt = first;
                while let Some(arg) = current_opt.take().or_else(|| args.next()) {
                    match arg.to_str() {
                        Some("check") | Some("--check") => is_check = true,
                        Some("--current") => {
                            check.current =
                                utf8(args.next(), "--current requires the product version")?
                        }
                        Some("--channel") => {
                            check.channel = utf8(args.next(), "--channel requires a channel")?
                        }
                        Some("--offline") => check.offline = true,
                        Some("--refresh") => check.refresh = true,
                        _ => return Err("Unexpected update argument".into()),
                    }
                }
                if check.offline && check.refresh {
                    return Err("--offline and --refresh are mutually exclusive".into());
                }
                if is_check {
                    if check.current.is_empty() {
                        return Err(
                            "--current is required; use your installed aria-code --version".into(),
                        );
                    }
                    break Mode::Update(check);
                } else {
                    if check.current.is_empty() {
                        check.current = env!("ARIA_PRODUCT_VERSION").to_string();
                    }
                    if !check.offline {
                        check.refresh = true;
                    }
                    break Mode::UpdateAuto(check);
                }
            }
            Some("tool") => {
                let (name, params, approved) = parse_tool_invocation(&mut args, true)?;
                break Mode::Tool {
                    name,
                    params,
                    approved,
                };
            }
            Some("native-tool") => {
                let (name, params, _) = parse_tool_invocation(&mut args, false)?;
                break Mode::NativeTool { name, params };
            }
            _ => {
                return Err(format!(
                    "Unknown argument: {}. Use --help.",
                    arg.to_string_lossy()
                ))
            }
        }
    };
    // A relative interpreter path belongs to the caller's cwd, before -C.
    let interpreter = PathBuf::from(&python);
    if !interpreter.is_absolute() && interpreter.components().count() > 1 {
        python = env::current_dir()
            .map_err(|e| e.to_string())?
            .join(interpreter)
            .into_os_string();
    }
    Ok(Options {
        python,
        python_explicit,
        workspace,
        worktree,
        trust_workspace_config,
        timeout,
        mode,
    })
}

fn parse_tool_invocation(
    args: &mut impl Iterator<Item = OsString>,
    allow_approve_flag: bool,
) -> Result<(String, Value, bool), String> {
    let mut name = args.next().ok_or("tool requires NAME and JSON")?;
    let approved = allow_approve_flag && name == "--approve-write";
    if approved {
        name = args.next().ok_or("tool requires NAME and JSON")?;
    }
    let name = name.into_string().map_err(|_| "Tool name must be UTF-8")?;
    let raw = args.next().ok_or("tool requires NAME and JSON")?;
    let raw = raw.to_str().ok_or("Tool JSON must be UTF-8")?;
    if raw.len() > worker::MAX_MESSAGE {
        return Err("Tool request exceeds 1 MiB".into());
    }
    let params: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid tool JSON: {e}"))?;
    if !params.is_object() {
        return Err("Tool parameters must be a JSON object".into());
    }
    if args.next().is_some() {
        return Err("Unexpected argument after tool JSON".into());
    }
    Ok((name, params, approved))
}

fn utf8(value: Option<OsString>, message: &str) -> Result<String, String> {
    value
        .ok_or_else(|| message.to_string())?
        .into_string()
        .map_err(|_| "Argument must be UTF-8".into())
}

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
            println!("aria-native {} (experimental)", env!("CARGO_PKG_VERSION"));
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
        Mode::Executions { id } => {
            let value = match id {
                Some(id) => engine::journal::show(&options.workspace, &id)?,
                None => engine::journal::list(&options.workspace)?,
            };
            println!("{value}");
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
        Mode::ProofVerify { path, json } => {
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
            println!("aria-native mcp {}", env!("CARGO_PKG_VERSION"));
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
        Mode::Providers(cmd) => match cmd {
            ProvidersCmd::List { json: _ } => {
                let rows: Vec<Value> = engine::provider_presets::PROVIDER_PRESETS
                    .iter()
                    .map(|p| {
                        let key_set = p.env_key.is_empty()
                            || env::var(p.env_key)
                                .map(|v| !v.trim().is_empty())
                                .unwrap_or(false);
                        json!({
                            "id": p.id,
                            "name": p.name,
                            "base_url": p.base_url,
                            "model": p.model,
                            "env_key": p.env_key,
                            "key_set": key_set,
                            "key_url": p.key_url,
                            "source": "preset",
                        })
                    })
                    .collect();
                let custom: Vec<Value> = engine::cloud::load_custom_providers(&options.workspace)
                    .into_values()
                    .map(|c| {
                        let key_set = c.api_key_is_set().unwrap_or(true);
                        json!({
                            "id": c.id,
                            "name": c.name,
                            "base_url": c.base_url,
                            "protocol": c.protocol,
                            "api_key_env": c.api_key_env,
                            "default_model": c.default_model,
                            "key_set": key_set,
                            "source": "custom",
                        })
                    })
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "providers": rows,
                        "custom_providers": custom,
                    }))
                    .unwrap_or_default()
                );
                Ok(0)
            }
            ProvidersCmd::Add(cfg) => {
                let path = state::root()?.join("config.json");
                engine::cloud::save_custom_provider_to_file(&path, &cfg)?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "action": "add",
                        "id": cfg.id.trim().to_ascii_lowercase(),
                        "protocol": cfg.protocol,
                        "base_url": cfg.base_url,
                        "api_key_env": cfg.api_key_env,
                        "default_model": cfg.default_model,
                        "config": path.display().to_string(),
                    }))
                    .unwrap_or_default()
                );
                Ok(0)
            }
            ProvidersCmd::Remove(id) => {
                let path = state::root()?.join("config.json");
                let removed = engine::cloud::remove_custom_provider_from_file(&path, &id)?;
                if !removed {
                    return Err(format!(
                        "Custom provider `{id}` not found in {}",
                        path.display()
                    ));
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "action": "remove",
                        "id": id.trim().to_ascii_lowercase(),
                        "config": path.display().to_string(),
                    }))
                    .unwrap_or_default()
                );
                Ok(0)
            }
        },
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

fn has_native_subcommand(args: &[OsString]) -> bool {
    let mut i = 0;
    let mut cmd = None;
    let mut saw_python_flag = false;
    while i < args.len() {
        let s = args[i].to_str().unwrap_or("");
        if s == "--python" || s.starts_with("--python=") {
            saw_python_flag = true;
        }
        if matches!(s, "-C" | "--cd" | "--python" | "--timeout-ms") {
            i += 2;
        } else if s.starts_with("--cd=")
            || s.starts_with("--python=")
            || s.starts_with("--timeout-ms=")
        {
            i += 1;
        } else if saw_python_flag && matches!(s, "--version" | "-V" | "--help" | "-h") {
            return true;
        } else if s.starts_with('-') {
            break;
        } else {
            cmd = Some(s);
            break;
        }
    }
    cmd.is_some_and(|cmd| {
        matches!(
            cmd,
            "app"
                | "chat"
                | "run"
                | "tool"
                | "exec"
                | "review"
                | "setup"
                | "update"
                | "stream"
                | "bridge"
                | "session-history"
                | "session-export"
                | "index"
                | "mcp-serve"
                | "mcp-tools"
                | "executions"
                | "doctor"
                | "eval"
                | "handoff"
                | "proof"
                | "receipt"
                | "verify"
                | "delivery"
                | "proxy"
                | "pack"
                | "export"
                | "providers"
                | "daemon"
                | "backtest"
                | "contract"
                | "completions"
                | "physical"
                | "render"
                | "config"
                | "sessions"
                | "agent"
                | "ask"
                | "version"
                | "resume"
        )
    })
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
            eprintln!("aria-native: {error}");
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
                eprintln!("aria-native: {error}");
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
            eprintln!("aria-native: {error}");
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
            Mode::Providers(ProvidersCmd::List { json: true })
        ));
        assert!(matches!(
            options(&["providers", "list"]).unwrap().mode,
            Mode::Providers(ProvidersCmd::List { json: false })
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
            Mode::Providers(ProvidersCmd::Add(ref cfg))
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
            Mode::Providers(ProvidersCmd::Remove(ref id)) if id == "lan-ollama"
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
