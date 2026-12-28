//! Rust terminal output with the selected runtime retaining inference/tools.
use crate::{render, state, worker::Worker};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{BufReader, Write},
    path::Path,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub(crate) const LOCAL_EXEC_TIMEOUT_SECS: u64 = 900;

pub fn validate_args(args: &[OsString]) -> Result<(), String> {
    let local = args_request_local(args);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg.to_str().ok_or("exec arguments must be UTF-8")?;
        let (name, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        match name {
            "--provider" if !local => {
                return Err("--provider requires --local in native execution".into())
            }
            "--thinking"
            | "--local"
            | "--dangerously-skip-permissions"
            | "--trust-workspace-config"
                if inline.is_none() => {}
            "--worktree" => {
                if let Some(v) = inline {
                    if v.is_empty() || v.starts_with('-') {
                        return Err("--worktree requires a non-empty name when given =VALUE".into());
                    }
                }
            }
            "--model"
            | "--provider"
            | "--url"
            | "--allow-tools"
            | "--add-dir"
            | "--read-dir"
            | "--approval"
            | "--max-retry-wait"
            | "--reasoning-effort"
            | "--effort"
            | "--reasoning-summary" => {
                let value = inline
                    .or_else(|| args.next().and_then(|v| v.to_str()))
                    .ok_or_else(|| format!("{name} requires a value"))?;
                if value.is_empty() || value.starts_with('-') {
                    return Err(format!("{name} requires a non-empty value"));
                }
                if matches!(name, "--reasoning-effort" | "--effort")
                    && crate::engine::cloud::normalize_reasoning_effort(value).is_none()
                {
                    return Err(
                        "reasoning-effort must be one of: low, medium, high, xhigh, max".into(),
                    );
                }
                if name == "--reasoning-summary"
                    && crate::engine::cloud::normalize_reasoning_summary(value).is_none()
                {
                    return Err(format!(
                        "reasoning-summary must be one of: {}",
                        crate::engine::cloud::REASONING_SUMMARY_VALUES
                    ));
                }
                if name == "--approval" {
                    crate::engine::approval::ApprovalPolicyMode::parse_cli(value)?;
                }
                if name == "--max-retry-wait" {
                    crate::engine::rate_limit::parse_max_retry_wait(value)?;
                }
            }
            _ => {
                return Err(format!(
                    "Unsupported exec option: {name}. Use run for the full Python CLI."
                ))
            }
        }
    }
    Ok(())
}

/// Parse `exec` argv into `(prompt, forwarded_flags, jsonl)`.
///
/// Accepts the same option shapes as interactive chat, before or after the
/// prompt, so headless `exec --local --model qwen… "prompt"` works the same as
/// `aria-code --local --model qwen…`.
pub fn parse_exec_argv(
    args: impl IntoIterator<Item = OsString>,
) -> Result<(String, Vec<OsString>, bool), String> {
    let mut jsonl = false;
    let mut forwarded = Vec::new();
    let mut prompt: Option<String> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let text = arg
            .to_str()
            .ok_or("exec arguments must be UTF-8")?
            .to_owned();
        if prompt.is_none() {
            match text.as_str() {
                "--jsonl" => {
                    jsonl = true;
                    continue;
                }
                "--" => continue,
                "--thinking"
                | "--local"
                | "--dangerously-skip-permissions"
                | "--trust-workspace-config" => {
                    forwarded.push(arg);
                    continue;
                }
                "--worktree" => {
                    forwarded.push(arg);
                    continue;
                }
                other => {
                    let (name, inline) = other
                        .split_once('=')
                        .map_or((other, None), |(k, v)| (k, Some(v)));
                    match name {
                        "--model"
                        | "--provider"
                        | "--url"
                        | "--allow-tools"
                        | "--add-dir"
                        | "--read-dir"
                        | "--approval"
                        | "--max-retry-wait"
                        | "--worktree"
                        | "--reasoning-effort"
                        | "--effort"
                        | "--reasoning-summary" => {
                            let value = if let Some(value) = inline {
                                OsString::from(value)
                            } else {
                                iter.next()
                                    .ok_or_else(|| format!("{name} requires a value"))?
                            };
                            let value_text = value
                                .to_str()
                                .ok_or_else(|| format!("{name} value must be UTF-8"))?;
                            if value_text.is_empty() || value_text.starts_with('-') {
                                return Err(format!("{name} requires a non-empty value"));
                            }
                            forwarded.push(OsString::from(name));
                            forwarded.push(value);
                            continue;
                        }
                        _ if other.starts_with('-') => {
                            return Err(format!(
                                "Unsupported exec option: {other}. Use run for the full Python CLI."
                            ));
                        }
                        _ => {
                            prompt = Some(text);
                            continue;
                        }
                    }
                }
            }
        }
        // After the prompt: optional `--` then more of the same flags.
        if text == "--" {
            continue;
        }
        match text.as_str() {
            "--jsonl" => jsonl = true,
            "--thinking"
            | "--local"
            | "--dangerously-skip-permissions"
            | "--trust-workspace-config" => forwarded.push(arg),
            "--worktree" => forwarded.push(arg),
            other => {
                let (name, inline) = other
                    .split_once('=')
                    .map_or((other, None), |(k, v)| (k, Some(v)));
                match name {
                    "--model"
                    | "--provider"
                    | "--url"
                    | "--allow-tools"
                    | "--add-dir"
                    | "--read-dir"
                    | "--approval"
                    | "--max-retry-wait"
                    | "--worktree"
                    | "--reasoning-effort"
                    | "--effort"
                    | "--reasoning-summary" => {
                        let value = if let Some(value) = inline {
                            OsString::from(value)
                        } else {
                            iter.next()
                                .ok_or_else(|| format!("{name} requires a value"))?
                        };
                        let value_text = value
                            .to_str()
                            .ok_or_else(|| format!("{name} value must be UTF-8"))?;
                        if value_text.is_empty() || value_text.starts_with('-') {
                            return Err(format!("{name} requires a non-empty value"));
                        }
                        forwarded.push(OsString::from(name));
                        forwarded.push(value);
                    }
                    _ if other.starts_with('-') => {
                        return Err(format!(
                            "Unsupported exec option: {other}. Use run for the full Python CLI."
                        ));
                    }
                    _ => {
                        return Err(
                            "exec accepts one prompt; put model/url/local flags around it".into(),
                        );
                    }
                }
            }
        }
    }
    let prompt = prompt.ok_or("exec requires a prompt")?;
    if prompt.trim().is_empty() || prompt.len() > 65_536 {
        return Err("exec prompt must be non-empty and at most 64 KiB".into());
    }
    validate_args(&forwarded)?;
    Ok((prompt, forwarded, jsonl))
}

pub fn args_request_local(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--local")
}

pub fn exec(
    python: &OsStr,
    workspace: &Path,
    prompt: &str,
    args: &[OsString],
    timeout: Duration,
    jsonl: bool,
) -> Result<i32, String> {
    validate_args(args)?;
    let workspace = workspace
        .canonicalize()
        .map_err(|e| format!("Workspace: {e}"))?;
    if !workspace.is_dir() {
        return Err("Workspace must be a directory".into());
    }
    let root = state::root()?;
    let root = if root.is_absolute() {
        root
    } else {
        env::current_dir().map_err(|e| e.to_string())?.join(root)
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancelled);
    ctrlc::set_handler(move || signal.store(true, Ordering::SeqCst))
        .map_err(|e| format!("Signal handler: {e}"))?;
    let mut command = crate::runtime::command(python, "stream");
    command
        .args(["--format=jsonl", "--quiet", "--no-banner"])
        .arg(format!("--prompt={prompt}"))
        .args(args)
        .current_dir(&workspace)
        .env("ARIA_HOME", root)
        .env("ARIA_EVENTS_STREAM", "1")
        // Short events by default. Whole parameters and results only when
        // the caller asks for them, as the eval runner does for trajectories.
        .env("ARIA_EVENTS_FULL", if full_events() { "1" } else { "0" })
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut worker = Worker::spawn(&mut command)?;
    let deadline = Instant::now() + timeout;
    let mut stdin = worker.child.stdin.take().ok_or("Missing worker stdin")?;
    stdin
        .write_all(b"\n")
        .map_err(|e| format!("Starting runtime: {e}"))?;
    drop(stdin); // Headless runtime sees EOF; it cannot wait for an input prompt.
    let stdout = worker.child.stdout.take().ok_or("Missing worker stdout")?;
    let (tx, rx) = mpsc::sync_channel(8); // Backpressure also bounds queued memory.
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let result = render::read_event(&mut reader);
            let done = !matches!(result, Ok(Some(_)));
            if tx.send(result).is_err() || done {
                break;
            }
        }
    });
    if !jsonl {
        eprintln!("[starting] Aria runtime (Ctrl+C to cancel)");
    }
    // Output may be a pipe whose consumer has stopped reading. Keep process
    // supervision on the main thread so blocked rendering cannot disable the
    // deadline or Ctrl+C cleanup.
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            let mut renderer = render::Renderer::new(jsonl);
            let mut out = std::io::stdout().lock();
            let mut diagnostics = std::io::stderr();
            loop {
                match rx.recv() {
                    Ok(Ok(Some(bytes))) => renderer.consume(&bytes, &mut out, &mut diagnostics)?,
                    Ok(Ok(None)) => break,
                    Ok(Err(error)) => return Err(error),
                    Err(_) => return Err("Event reader disconnected".into()),
                }
            }
            renderer.finish(&mut out)
        })();
        let _ = done_tx.send(result);
    });
    let turn_code = loop {
        interrupted(&cancelled, deadline, timeout)?;
        match done_rx.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => break result?,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return Err("Event renderer disconnected".into()),
        }
    };
    loop {
        interrupted(&cancelled, deadline, timeout)?;
        if let Some(status) = worker.child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                eprintln!("aria-native: Application runtime exited with {status}");
                return Ok(status.code().filter(|code| *code != 0).unwrap_or(1));
            }
            return Ok(turn_code);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn interrupted(cancelled: &AtomicBool, deadline: Instant, timeout: Duration) -> Result<(), String> {
    if cancelled.load(Ordering::SeqCst) {
        return Err("Cancelled".into());
    }
    if Instant::now() >= deadline {
        return Err(format!(
            "Application turn timed out after {} ms",
            timeout.as_millis()
        ));
    }
    Ok(())
}

fn full_events() -> bool {
    env::var("ARIA_EVENTS_FULL")
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
        .unwrap_or(false)
}
