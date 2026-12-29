//! Formal aria / aria-code argument routing. Legacy/headless commands retain
//! their output contracts; supported interactive invocations use the Rust UI.
use crate::{runtime, Mode, Options};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

pub fn formal_executable(path: &Path) -> bool {
    path.file_stem().is_some_and(|name| {
        ["aria", "aria-code", "aria-code-bin"]
            .iter()
            .any(|expected| name == *expected)
    })
}

pub fn options(mut args: Vec<OsString>, terminal: bool) -> Result<Options, String> {
    let original = args.clone();
    let python = runtime::default_python();
    let invocation = env::current_dir().map_err(|e| e.to_string())?;
    let mut workspace = invocation.clone();
    let mut worktree: Option<Option<String>> = None;
    let mut trust_workspace_config = false;
    let mut forwarded = Vec::new();
    if args.first().is_some_and(|s| s == "code") {
        args.remove(0);
    }
    let strict_local = args.iter().any(|arg| arg == "--local");
    let mut iter = args.into_iter();
    let native_frontend = env::var("ARIA_FRONTEND").as_deref() != Ok("python");
    let mut interactive = terminal && native_frontend;
    while let Some(arg) = iter.next() {
        let Some(flag) = arg.to_str() else {
            interactive = false;
            break;
        };
        let (name, inline) = flag
            .split_once('=')
            .map_or((flag, None), |(k, v)| (k, Some(v)));
        match name {
            // Explicit local execution must take the same native route from
            // the installed command as it does from the helper executable.
            // Other product subcommands retain the Python compatibility route.
            "exec" if inline.is_none() && strict_local && native_frontend => {
                let (prompt, args, jsonl) =
                    crate::stream::parse_exec_argv(forwarded.into_iter().chain(iter))?;
                return Ok(Options {
                    python,
                    python_explicit: false,
                    workspace,
                    worktree,
                    trust_workspace_config,
                    timeout: Duration::from_secs(crate::stream::LOCAL_EXEC_TIMEOUT_SECS),
                    mode: Mode::Exec {
                        prompt,
                        args,
                        jsonl,
                    },
                });
            }
            "--thinking" | "--local" | "--no-banner" | "--dangerously-skip-permissions"
                if inline.is_none() =>
            {
                forwarded.push(arg)
            }
            "--trust-workspace-config" if inline.is_none() => {
                trust_workspace_config = true;
                forwarded.push(arg);
            }
            "--worktree" => {
                if let Some(v) = inline {
                    if v.trim().is_empty() {
                        return Err("--worktree=NAME requires a non-empty name".into());
                    }
                    worktree = Some(Some(v.to_owned()));
                    forwarded.push(arg);
                } else {
                    worktree = Some(None);
                    forwarded.push(arg);
                }
            }
            "--resume" if inline.is_none() => forwarded.push("--resume-last".into()),
            "--provider" if !strict_local => {
                interactive = false;
                break;
            }
            "--model" | "--provider" | "--url" | "--session" | "--banner" | "--allow-tools"
            | "--approval" | "--add-dir" | "--read-dir" | "-C" | "--cd" => {
                let value = if let Some(value) = inline {
                    OsString::from(value)
                } else {
                    iter.next()
                        .ok_or_else(|| format!("{name} requires a value"))?
                };
                let value = if matches!(name, "--add-dir" | "--read-dir" | "-C" | "--cd") {
                    // Resolve before chdir, exactly like the Python entrypoint.
                    let path = PathBuf::from(&value);
                    if path.starts_with("~") {
                        interactive = false;
                        break;
                    }
                    if path.is_absolute() {
                        path
                    } else {
                        invocation.join(path)
                    }
                    .into_os_string()
                } else {
                    value
                };
                match name {
                    "-C" | "--cd" => workspace = value.into(),
                    "--session" => forwarded.extend(["--resume".into(), value]),
                    _ => forwarded.extend([name.into(), value]),
                }
            }
            _ => {
                interactive = false;
                break;
            }
        }
    }
    Ok(Options {
        python,
        python_explicit: false,
        workspace: if interactive { workspace } else { invocation },
        worktree,
        trust_workspace_config,
        timeout: Duration::from_secs(300),
        mode: if interactive {
            Mode::Chat {
                args: forwarded,
                jsonl: false,
            }
        } else {
            Mode::Run(original)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_names_select_the_formal_frontend() {
        for name in [
            "aria",
            "aria-code",
            "aria-code-bin",
            "aria-code.exe",
            "aria-code-bin.exe",
        ] {
            assert!(formal_executable(Path::new(name)), "{name}");
        }
        for name in ["aria-native", "aria-native.exe", "python3", "other"] {
            assert!(!formal_executable(Path::new(name)), "{name}");
        }
    }
    fn args(values: &[&str], terminal: bool) -> Options {
        options(values.iter().map(OsString::from).collect(), terminal).unwrap()
    }
    #[test]
    fn aliases_and_preferences_open_native_chat() {
        for input in [
            vec![],
            vec!["code"],
            vec!["--thinking", "--model", "google/gemini-3.5-flash"],
            vec![
                "--model=google/gemini-3.5-flash",
                "--resume",
                "--banner",
                "off",
            ],
        ] {
            assert!(matches!(args(&input, true).mode, Mode::Chat { .. }));
        }
    }
    #[test]
    fn headless_commands_and_pipes_keep_the_python_contract() {
        for input in [
            vec!["-p", "hello"],
            vec!["exec", "hello without an explicit local route"],
            vec!["--help"],
            vec!["update"],
            vec!["health"],
            vec!["quote", "AAPL"],
            vec!["review"],
            vec!["--unknown"],
        ] {
            assert!(matches!(args(&input, true).mode, Mode::Run(_)));
        }
        assert!(matches!(args(&[], false).mode, Mode::Run(_)));
    }
    #[test]
    fn explicit_local_exec_uses_native_mode_without_a_terminal() {
        for values in [
            vec![
                "-C",
                "project",
                "exec",
                "--jsonl",
                "hello",
                "--",
                "--local",
                "--model",
                "local/qwen",
            ],
            vec![
                "code",
                "--local",
                "--model=local/qwen",
                "--cd=project",
                "exec",
                "--jsonl",
                "hello",
            ],
        ] {
            let out = args(&values, false);
            assert_eq!(out.workspace, env::current_dir().unwrap().join("project"));
            assert_eq!(
                out.timeout,
                Duration::from_secs(crate::stream::LOCAL_EXEC_TIMEOUT_SECS)
            );
            let Mode::Exec {
                prompt,
                args,
                jsonl,
            } = out.mode
            else {
                panic!("formal local exec did not select the native mode");
            };
            assert_eq!(prompt, "hello");
            assert_eq!(args, ["--local", "--model", "local/qwen"]);
            assert!(jsonl);
        }
    }

    #[test]
    fn project_roots_resolve_relative_to_invocation() {
        let out = args(
            &[
                "-C",
                "project",
                "--read-dir",
                "reference",
                "--session",
                "abcd",
            ],
            true,
        );
        assert_eq!(out.workspace, env::current_dir().unwrap().join("project"));
        let Mode::Chat { args, .. } = out.mode else {
            panic!()
        };
        assert_eq!(args[1], env::current_dir().unwrap().join("reference"));
        assert_eq!(args[2], "--resume");
    }
}
