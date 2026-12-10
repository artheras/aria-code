# Updates and model diagnostics

Startup checks only notify and run in the background. Installing an update is
an explicit action; a notice never replaces a running CLI.

```sh
aria --version
aria update --check
aria update
aria update --to 0.110.0
```

The updater selects published stable releases. Pip installs pin that version
after verifying it exists on PyPI, rather than selecting PyPI's historical
4.x line. The known historical releases 4.1.3–4.4.2 can migrate to the current
0.x line. This exception does not apply to hypothetical future major versions.
The check prints the executable path so an outdated installation on PATH can
be identified. Restart Aria after an update.

## Native downloads and recovery

On macOS and Linux, `aria update` retains interrupted downloads beneath
`~/.local/share/aria-code/downloads/`, or `$ARIA_CODE_HOME/downloads/`. A new
attempt requests the remaining byte range; a server ignoring that request
starts a fresh transfer. Downloads have bounded attempts and a total deadline,
and display progress in a terminal. A lock prevents concurrent downloads from
appending to the same file.

The updater validates GitHub's SHA-256 checksum before unpacking. If the GitHub
transfer fails, it tries the official `@artheras/aria-code-<platform>` npm
artifact of the same version and validates its SHA-512 integrity; npm itself is
not required for this fallback. An invalid checksum or unexpected archive path
stops installation. The new executable must report the expected version before
the command switches to it. Download and verification failures leave the old
executable in place.

After a successful native update from a managed release:

```sh
aria update --rollback
```

This validates and restores the previous managed executable without a network
request. Release directories are retained. If no managed previous release was
recorded, use `--to VERSION` or the installer. Pip/npm installs use their package
manager to select a version. Windows native installs continue to use
`scripts/install.ps1`; the resumable native updater and offline rollback above
apply to macOS/Linux.

The shell installer also retries, resumes interrupted transfers during retries,
and limits stalled downloads. Its temporary download files are removed on exit.
The persistent download cache and automatic npm artifact fallback belong to
`aria update`, not the shell installer.

## Check the model actually works

A successful service health response does not verify model generation or
function calling. Use an explicit probe for the currently selected route:

```sh
aria health --model
aria health --model --tools --json
aria health --model-id google/gemini-3.8-flash --model --timeout 45
```

The model override applies only to the probe. It does not change saved settings.
In an interactive session use `/health` for connection checks,
`/health --model` for text generation, or `/health --model --tools --json` for
text and tool protocol diagnostics.

The probe sends a short diagnostic prompt through the selected transport. It
does not read project files, use the agent's tools, or fall back to another
provider. `--tools` asks for one inert echo call, supplies its result, and verifies
that the model returns visible text afterward. It does not run a file/command
tool. This checks the protocol, not the model's ability to solve a project task.
These requests use the configured model account and can incur inference usage.

The JSON result uses schema `aria.model_probe.v1` and records `model`, `route`,
`provider`, `category`, `text_verified`, `tools_verified`, `duration_ms`, and
`first_token_ms`. The latter is null if text arrives only in the final event.
The standalone command exits 0 on success, 1 on failure, or 2 when no generation
probe was requested. The default total probe deadline is 30 seconds; `--timeout`
accepts 1–60. Expiration cancels the active request.

| Category | Next step |
| --- | --- |
| `auth` | Check credentials and project permissions; verify Google Cloud login/ADC. |
| `configuration` | Set `gcp_project` in Aria or `GOOGLE_CLOUD_PROJECT` for your Google Cloud project. |
| `model_unavailable` | Check the model ID and serving region with `/model`. |
| `rate_limited` | Check quota or wait for the cooldown. |
| `timeout` | Check network/provider latency or increase the probe deadline. |
| `no_data` | Check the selected route's streaming/model configuration. |
| `protocol_unsupported` / `tool_protocol` | Check backend protocol support or use a direct provider for local tools. |

Reports omit raw provider error bodies and credentials. A 403 `generateContent`
error is an authentication/permission failure; a 404 model error is model
availability. Neither should be retried as a quota problem.

## Native Ollama model picker

In a native interactive session, `/model` lists the tags returned by the configured
Ollama server. The picker does not run inference. To check a discovered tag
without switching to it, close the picker and run:

```text
/model check research-team/qwen-custom:work
```

Reopen `/model` to see separate chat and tool results. For the active Ollama model,
`/health --model` checks chat only; `/health --model --tools` also checks one synthetic
echo call and the reply after its result. Append `--json` for structured native
output (`aria.native_model_check.v1`). No workspace data or real tools are used.

Checks run only when requested and only against a loopback Ollama endpoint.
Results apply to the exact server and tag in this terminal, expire after five
minutes, and are not an assessment of coding quality. “Not passed” means the
probe did not pass, not that the model can never use tools.

## Shared local-route startup policy

The native interactive shell and the packaged Go runtime use the same Rust
policy for explicit provider prefixes, exact model IDs and explicit endpoint
overrides. For Ollama, a local URL may be the origin or end in `/v1`; both
resolve to the same local server and port. Keep the full tag, including its
namespace and letter case. To use a downloaded model with a cloud-looking
name, qualify it with the actual local provider, such as
`ollama/openai/gpt-oss:20b`.

The native interactive shell supports Ollama directly. The installed Rust terminal
can also start an LM Studio session with `aria-code --local --provider lmstudio`;
that session sends its requests through the bundled Go transport for
OpenAI-compatible local models. llama.cpp and vLLM are not supported in the
native interactive terminal and still require the Go-backed command-line route
below. Go retains its other
local adapters and versioned API paths. Model listing and API transport stay
in their respective runtime; Go retains local-only compatibility for older
launchers that do not provide the Rust policy helper. A helper refusal is a
failure, not a reason to retry against a different model or provider.

## Go-backed local model execution

Downloading a model file is not enough for Aria to use it. Start the model in
a local inference server that supports its format. For Ollama, copy the full
installed ID (including its tag) from `ollama list`; for LM Studio, llama.cpp,
or vLLM, use the ID returned by that server's `/v1/models` endpoint. Aria does
not open GGUF files itself.

When the bundled Go runtime backs the native `exec` command, pass the prompt
before local flags for compatibility with older parsers:

```sh
aria-native exec --jsonl "Reply with OK" -- --local --model ollama/qwen2.5-coder:7b --url http://127.0.0.1:11434
aria-native exec --jsonl "Reply with OK" -- --local --model lmstudio/MODEL_ID --url http://127.0.0.1:1234/v1
aria-native exec --jsonl "Reply with OK" -- --local --model llamacpp/MODEL_ID --url http://127.0.0.1:8080/v1
```

In this Go runtime, `--local` restricts **model traffic** to the selected
Ollama, LM Studio, llama.cpp, or vLLM server on loopback. It does not use
cloud fallbacks, role-specific model overrides, proxies, or redirects. This
argument is not a network sandbox for separately enabled tools. The local
TUI/provider selector is a different code path; these commands do not verify
its provider support. Each model still needs separate text and tool checks.
