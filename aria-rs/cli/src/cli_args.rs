use crate::{ci_check, engine, providers_cli, runtime, sessions, stream, updates, worker};
use serde_json::Value;
use std::{env, ffi::OsString, path::PathBuf, time::Duration};

pub(crate) const HELP: &str = "aria — experimental Rust entry point (Python runtime required for tools/chat)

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
pub(crate) struct Options {
    pub(crate) python: OsString,
    pub(crate) python_explicit: bool,
    pub(crate) workspace: PathBuf,
    pub(crate) worktree: Option<Option<String>>,
    pub(crate) trust_workspace_config: bool,
    pub(crate) timeout: Duration,
    pub(crate) mode: Mode,
}

#[derive(Debug, PartialEq)]
pub(crate) enum IndexKind {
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
pub(crate) enum PackAction {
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

#[derive(Debug)]
pub(crate) enum Mode {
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
        trace: bool,
        out: Option<PathBuf>,
    },
    ProofVerify {
        path: Option<PathBuf>,
        json: bool,
        markdown: bool,
    },
    ProofBundle {
        paths: Vec<PathBuf>,
        json: bool,
        markdown: bool,
    },
    TournamentJudge {
        path: PathBuf,
        json: bool,
        markdown: bool,
        export_dpo: Option<PathBuf>,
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
    Providers(providers_cli::ProvidersCmd),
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

pub(crate) fn parse(args: Vec<OsString>) -> Result<Options, String> {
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
                let cmd = providers_cli::parse_args(&rest)?;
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
                let usage =
                    "Usage: executions list | executions show ID | executions trace ID [--out PATH]";
                let action = utf8(args.next(), usage)?;
                let (id, trace, out) = match action.as_str() {
                    "list" => {
                        if args.next().is_some() {
                            return Err(usage.into());
                        }
                        (None, false, None)
                    }
                    "show" => {
                        let id = utf8(args.next(), usage)?;
                        sessions::validate_id(&id)?;
                        if args.next().is_some() {
                            return Err(usage.into());
                        }
                        (Some(id), false, None)
                    }
                    "trace" => {
                        let id = utf8(args.next(), usage)?;
                        sessions::validate_id(&id)?;
                        let mut out: Option<PathBuf> = None;
                        while let Some(arg) = args.next() {
                            if arg.to_str() == Some("--out") {
                                let path = utf8(args.next(), usage)?;
                                out = Some(PathBuf::from(path));
                            } else {
                                return Err(usage.into());
                            }
                        }
                        (Some(id), true, out)
                    }
                    _ => return Err(usage.into()),
                };
                break Mode::Executions { id, trace, out };
            }
            Some("proof") => {
                let usage = "Usage: proof verify [<PATH>|--latest] [--json|--markdown] | proof bundle <PATH>... [--json|--markdown]";
                let sub = args.next();
                match sub.as_deref().and_then(|s| s.to_str()) {
                    Some("verify") => {
                        let mut path: Option<PathBuf> = None;
                        let mut json = false;
                        let mut markdown = false;
                        for arg in args.by_ref() {
                            match arg.to_str() {
                                Some("--json") => json = true,
                                Some("--markdown") | Some("--md") => markdown = true,
                                Some("--latest") => path = None,
                                Some(other) if !other.starts_with('-') => {
                                    path = Some(PathBuf::from(other))
                                }
                                _ => return Err(usage.into()),
                            }
                        }
                        break Mode::ProofVerify {
                            path,
                            json,
                            markdown,
                        };
                    }
                    Some("bundle") => {
                        let mut paths: Vec<PathBuf> = Vec::new();
                        let mut json = false;
                        let mut markdown = false;
                        for arg in args.by_ref() {
                            match arg.to_str() {
                                Some("--json") => json = true,
                                Some("--markdown") | Some("--md") => markdown = true,
                                Some(other) if !other.starts_with('-') => {
                                    paths.push(PathBuf::from(other))
                                }
                                _ => return Err(usage.into()),
                            }
                        }
                        if paths.is_empty() {
                            return Err(usage.into());
                        }
                        break Mode::ProofBundle {
                            paths,
                            json,
                            markdown,
                        };
                    }
                    _ => return Err(usage.into()),
                }
            }
            Some("tournament") => {
                let usage =
                    "Usage: tournament judge <CANDIDATES_JSON> [--json|--markdown] [--export-dpo PATH]";
                let sub = args.next();
                if sub.as_deref().and_then(|s| s.to_str()) != Some("judge") {
                    return Err(usage.into());
                }
                let mut path: Option<PathBuf> = None;
                let mut json = false;
                let mut markdown = false;
                let mut export_dpo: Option<PathBuf> = None;
                while let Some(arg) = args.next() {
                    match arg.to_str() {
                        Some("--json") => json = true,
                        Some("--markdown") | Some("--md") => markdown = true,
                        Some("--export-dpo") => {
                            let out = utf8(args.next(), usage)?;
                            export_dpo = Some(PathBuf::from(out));
                        }
                        Some(other) if !other.starts_with('-') && path.is_none() => {
                            path = Some(PathBuf::from(other));
                        }
                        _ => return Err(usage.into()),
                    }
                }
                let path = path.ok_or(usage)?;
                break Mode::TournamentJudge {
                    path,
                    json,
                    markdown,
                    export_dpo,
                };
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

pub(crate) fn parse_tool_invocation(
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

pub(crate) fn utf8(value: Option<OsString>, message: &str) -> Result<String, String> {
    value
        .ok_or_else(|| message.to_string())?
        .into_string()
        .map_err(|_| "Argument must be UTF-8".into())
}

pub(crate) fn has_native_subcommand(args: &[OsString]) -> bool {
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
                | "tournament"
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
