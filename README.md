<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/aria-code-mark-dark.svg">
    <img src="docs/assets/aria-code-mark-light.svg" alt="Aria Code icon" width="72">
  </picture>
</p>

<h1 align="center">Aria Code</h1>

<p align="center">An open-source terminal AI coding agent, MCP server &amp; context-hygiene proxy for software engineering, financial analysis, and 3PL logistics.<br>
Numbers you can check, client data kept apart, actions a person approves.<br>
artheras/aria-code is an open-source terminal coding agent. It asks for approval before file edits and shell commands, and <code>aria-code review --base main --fail-on P1</code> fails CI on high-severity findings.</p>

<p align="center"><a href="README_CN.md">简体中文</a> · English · <a href="https://artheras.github.io/aria-code/">Docs</a></p>

<p align="center">
  <a href="https://www.npmjs.com/package/@artheras/aria-code"><img src="https://img.shields.io/npm/v/@artheras/aria-code/latest?style=flat-square&logo=npm&label=npm" alt="npm version"></a>
  <!-- Release automation pins PyPI: the default endpoint still selects legacy 4.x. -->
  <a href="https://pypi.org/project/aria-code/0.172.0/"><img src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fpypi.org%2Fpypi%2Faria-code%2F0.172.0%2Fjson&amp;query=%24.info.version&amp;prefix=v&amp;style=flat-square&amp;logo=pypi&amp;label=PyPI&amp;color=blue&amp;cacheSeconds=300" alt="PyPI version"></a>
  <a href="https://github.com/artheras/aria-code/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/artheras/aria-code/ci.yml?branch=main&style=flat-square&logo=githubactions&label=CI" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-64748b?style=flat-square" alt="Apache License 2.0"></a>
</p>

<p align="center"><code>npm install -g @artheras/aria-code</code> · <code>pip install "aria-code&gt;=0.171.0"</code></p>

<p align="center"><img src="docs/assets/demo-coding.gif" alt="Aria Code v0.171.0 TUI session showing native tool execution, compact diff summary, and safety envelope verification" width="860"></p>

## What Aria Code does

**Writes code and builds projects.** Describe the task in plain words. Aria reads the project, writes and edits files, runs commands and tests, and shows every change before it lands — nothing is written or run until you say yes. [`/review`](docs/code-review.md) reviews a change the way a careful colleague would: prioritised findings (P0–P3) with file and line, and a verdict; `aria-code review --base main --fail-on P1` gates a pull request in CI. Use a local Ollama model, Gemini on Google Cloud (Vertex AI, with nothing more than a `gcloud` login), or another supported provider.

**Analyses markets, valuations, and deliverables.** Quotes, technical indicators, backtests with an HTML report, SEC filings, deterministic **DCF / WACC / Peer Comps / Monte Carlo VaR & CVaR** (with an optional C++20 numerical kernel), and zero-dependency native `.xlsx` (live formulas + `Audit_Provenance`), 16:9 `.pptx`, `.docx`, and SVG chart exports. Results name their data source, period, and any gaps.

**Runs logistics operations.** For third-party logistics: reorder points, safety stock, ABC/XYZ classes, dead stock, carrier scorecards and freight anomalies — and in Feishu, a daily digest per shipper with approval cards.

## How it works

A general-purpose assistant aims for an answer that reads well. In code, markets and warehouses the result gets acted on — a rounding rule in a currency function, one purchase order left out of a reorder quantity. Three rules follow from that.

**Numbers you can check.** Reorder points, safety stock, carrier rankings and backtests come from stated formulas and named data, with the formula and every assumption in the result — as does stablecoin settlement reconciliation, from the [Artheras skills](https://github.com/artheras/skills) Aria Code can install. When the data cannot support an answer — under 14 days of demand history, rows that name no shipper — it says so instead of estimating. The [`operations` eval suite](docs/verifiable-evals.md) checks exactly these traps.

**Client data kept apart.** A third-party logistics provider holds many clients' stock side by side. A chat group bound to one shipper confines every analysis to that shipper, and the logistics tools themselves refuse another shipper's data or an unattributable file — the rule holds below the prompt, whatever the model asks for.

**Actions a person approves.** In the native terminal, every file write and non-readonly shell command defaults to per-action approval (`ask`): you see the bounded diff or exact command and risk level before choosing **Allow once**, **Allow for this session** (scoped to that exact path or command), or **Deny**. You can opt into prompt-free writes with `/write-mode on` (shown as `write mode: on (no prompts)`), though destructive git commands (`git reset --hard`, `git clean`, `git checkout --`, `git restore`) and `.aria/settings.json` `ask` rules still prompt unless explicitly allowed. Workspace `.aria/policy.yaml` change contracts (allow/restrict/forbid/max_level plus optional `max_files` / `max_changed_lines` diff budgets) are enforced fail-closed before every write; repo-supplied `.aria/hooks.json` and `.mcp.json` require content-hash trust (`/hooks trust`, `/mcp trust`, or `--trust-workspace-config` in CI); context compaction restores open `/plan` steps, `/todo` items, handoff decisions, loaded skills, and verbatim user constraints via `[Session Anchor]` (inspectable with `/context`); every turn writes a verifiable receipt under `.aria/receipts/<turn_id>.json` (`aria receipt latest|show|verify`); headless/CI runs accept `--approval ask|deny|allow-listed` (defaulting to `deny` without a TTY and emitting `policy.effective` as the first JSONL event) and `--worktree [name]` for isolated execution. See [docs/aria-code-safety.md](docs/aria-code-safety.md). In Feishu, `/补货` turns the reorder list into a purchase-order draft card; nothing happens until an authorised approver presses approve, and what runs is exactly what was shown. The draft is a file for your own purchasing system — Aria Code places no orders.

A fresh install has no live business data: the logistics tools read your exports (CSV or JSON), market data comes from public sources, and the chat features need a Feishu app or the Aria relay.

## Architecture & Ecosystem MCP Services

Aria Code keeps its core CLI zero-dependency while auto-discovering sibling/workspace MCP services for specialized workflows:

```mermaid
flowchart LR
    U[User / Terminal / Feishu] --> CLI[aria<br/>Rust CLI & Diff/Summary Renderer]
    CLI --> RT[aria-runtime<br/>Go Sandbox, OOXML, Quant + Optional C++20 Kernel]
    CLI --> MCP1[arthera-doc-studio<br/>Tier-2 Office + LibreOffice/Poppler Visual QA]
    CLI --> MCP2[career-service<br/>Resume Parsing, JD Match, ATS Feeds, SQLite Tracker]
    CLI --> MCP3[financial-service & aria-computer-use<br/>Market Data & Host-Approved Browser Automation]
```

| Service | Repository / Path | Role |
| :--- | :--- | :--- |
| **Document Studio** | [`artheras/arthera-doc-studio`](https://github.com/artheras/arthera-doc-studio) | Tier-2 high-design `.xlsx`/`.pptx`/`.docx`, LibreOffice formula audit, and `pdftoppm` visual self-inspection |
| **Career Copilot** | [`artheras/career-service`](https://github.com/artheras/career-service) | Honest resume parsing, JD matching, Greenhouse/Lever/Ashby & job-alert ingestion, SQLite tracker |
| **Financial Service** | [`artheras/financial-service`](https://github.com/artheras/financial-service) | Statements, Piotroski F / Altman Z'', portfolio backtests, and Bearer-protected `streamable-http` |
| **Computer Use** | [`artheras/aria-computer-use`](https://github.com/artheras/aria-computer-use) | Controlled browser & macOS automation with host approval hooks |
| **Bots & Relay** | [`services/aria-bots`](services/aria-bots/README.md) & [`services/go/relay`](services/go/relay/README.md) | Feishu/Telegram 3PL & market bots with multi-turn `--resume` |

When many MCP tools are connected (above `mcp.lazySchemaThreshold`, default `12`, or when `mcp.schemaMode` is `"lazy"` in `.aria/settings.json`), Aria Code injects a compact MCP tool catalog instead of dumping every full JSON schema into every turn and loads full parameter schemas on demand via `describe_mcp_tools` (cached for the session; set `"eager"` to always send all schemas). Long-running MCP `tools/call` requests automatically attach a `progressToken` and stream `notifications/progress` updates live in the interactive TUI and as structured `mcp.progress` JSONL events in `aria exec` / `aria stream`.

## Quick start

Install the standalone CLI on macOS or Linux without Python, Node.js, or npm:

```bash
curl -fsSL https://raw.githubusercontent.com/artheras/aria-code/main/scripts/install.sh | sh
~/.local/bin/aria
```

On Windows x64, run this in PowerShell:

```powershell
irm https://raw.githubusercontent.com/artheras/aria-code/main/scripts/install.ps1 | iex
aria
```

The installer downloads the binary for your OS from the latest [GitHub release](https://github.com/artheras/aria-code/releases/latest), checks its SHA-256 digest, and installs it in your user account. Open a new terminal to start the interactive CLI with `aria`, `aria code`, or `aria-code`. Set `ARIA_CODE_VERSION=v0.55.0` to pin a release.

Alternative package-manager installs: `npm install -g @artheras/aria-code` (requires npm) or `python3 -m pip install --upgrade "aria-code<4"` (requires Python 3.10+; the `<4` skips an older 4.x numbering that PyPI still lists). For development from source, see [CONTRIBUTING.md](CONTRIBUTING.md).

The pip base install supports coding and chat without the financial data stack. Add it with `python3 -m pip install "aria-code[finance]<4"`; `full`, `all`, and `dev` retain finance dependencies. Native/npm releases retain their bundled financial tools. See [optional finance installation](docs/optional-finance.md).

### Updates

Aria checks for a newer stable version in the background at startup, at most once per day. Cached notices appear immediately; network checks never delay the prompt. It checks GitHub Releases, or scoped npm for npm installs. Pip updates pin the GitHub version and verify that version is available on PyPI, avoiding the older 4.x numbering still listed as PyPI's latest. Source checkouts receive Git update instructions.

```bash
aria update --check  # check without installing
aria update          # install the newest stable version for this install channel
aria update --to 0.110.0  # choose a specific stable release
aria update --rollback   # native macOS/Linux: restore the previous managed release offline
```

In an interactive session, use `/update --check` or `/update`, then restart Aria. Native updates verify SHA-256 and the downloaded binary's version before switching the command; a failed download or verification leaves the existing command in place. Startup checks only notify. To disable them, set `check_for_update_on_startup` to `false` in `~/.aria-code/config.json`.

For GitHub notifications, open [this repository](https://github.com/artheras/aria-code), select **Watch → Custom → Releases**, and save. Notifications follow your GitHub notification settings. Published stable releases appear on the [release page](https://github.com/artheras/aria-code/releases/latest) once the platform assets and package publishing have completed.

Native macOS/Linux updates retain interrupted transfers and can use the verified official npm platform artifact when GitHub downloads fail. For recovery and a model generation check (`aria health --model --tools --json`), see [updates and model diagnostics](docs/update-and-model-diagnostics.md).

For the native interactive terminal, install [Ollama](https://ollama.com/download), pull a model, and use `--local`. This mode uses an Ollama server on loopback, not a cloud model. Copy the exact installed tag from `ollama list`. Set `--url` if your server uses a different address or port; this overrides `OLLAMA_HOST`.

```bash
ollama pull qwen2.5-coder:7b
aria-code --local --model ollama/qwen2.5-coder:7b --url http://127.0.0.1:11434
```

Without a model argument, Aria uses an installed Ollama model when available. A raw model file is not a running Ollama server. The installed Rust terminal can also use LM Studio: start it with `aria-code --local --provider lmstudio --url http://127.0.0.1:1234/v1`, then use `/model` to select a model by its exact ID. llama.cpp and vLLM still require the Go-backed command-line route described in [updates and model diagnostics](docs/update-and-model-diagnostics.md), not the native interactive terminal. `--local` applies to model routing, not to separately authorized commands, tools, or integrations.

Inside the session, switch to the tag you pulled. These three commands select the same local model:

```text
/model qwen2.5-coder:7b
/model ollama/qwen2.5-coder:7b
/model ollama qwen2.5-coder:7b
```

`/doctor` and `aria health` report when the default model has no credentials, and they name this local path. A fresh install does not stop on a raw Google credential error.

The checks are the same on a local model:

- `/review` has an independent reviewer read your uncommitted change and lists prioritised findings with file and line (including a deterministic **P1** rule that flags deleted, weakened, or newly skipped test assertions in the same diff, while loading `AGENTS.md` alongside `ARIA.md`). `/verify` runs the project's checks first, then that review ([code review](docs/code-review.md)).
- When a turn used a tool that returns a provenance envelope, the answer ends with a short **Sources you can check** note: the source, the as-of time, and whether the envelope says verified, stale or market quote. financial-service stamps an envelope on every result, Aria's own quant tools do when served over MCP, and the built-in quant tools such as `dcf_valuation` mark their results `source: aria-quant`, which is listed the same way. The note follows the language of the answer, so an English session gets it in English, and it never pastes the raw JSON. A claim in the answer with no matching record is still marked unverified as before.

Or run a single task in an existing project:

```bash
aria-code -C ~/Projects/my-app -p "Inspect this project, fix the failing tests, run them, and summarize the diff."
```

Aria may request approval before editing files or running commands, according to the configured permission mode. Review changes and test results before committing them.

Google Cloud models can use Aria's local file and command tools: inference stays in the cloud while edits and tests run on your computer. Use `--read-dir DIR` for additional file-reading locations and `--add-dir DIR` for additional writable directories. Command-line directory grants last for this invocation only. See [local projects and file access](docs/local-workspace.md) for permissions and Google authentication.

In a script or CI job, `--json` prints one JSON result and `--format jsonl` prints one JSON event per line as the turn runs (`turn.started`, `tool.started`, `tool.completed`, `turn.completed`). Only JSON goes to stdout, and a failed turn exits 1. With no one there to approve, pass `--allow-tools edit_file,run_command` for the tools the job may use.

```bash
aria-code -p "Fix the failing tests and run them" --format jsonl --allow-tools edit_file,run_command > events.jsonl
```

## Models and accounts

| Route | What it needs |
| --- | --- |
| Local Ollama | An installed and running Ollama model; no cloud account for local inference. |
| Direct cloud provider | That provider's API credentials and network access. |
| Direct Google Cloud Vertex AI | `GOOGLE_CLOUD_PROJECT` and either a `gcloud auth login` (Aria uses Vertex AI's OpenAI-compatible endpoint with that login's token) or Application Default Credentials with `aria-code[google]`. `GOOGLE_CLOUD_LOCATION` defaults to `global`. Any model your project can use works without an API key: `/model google/gemini-3.8-flash`, the Gemini 3 previews (served only from `global`), or Gemma and other Model Garden managed models by their id (`/model google/<id>`), which go through Vertex's OpenAI-compatible endpoint. |
| Arthera hosted service | Install `aria-code[google]` and sign in through `/login` in the CLI. Arthera account sign-in does not grant Vertex AI credentials to your own machine. |

Install extras only for features you use; see [pyproject.toml](pyproject.toml) for the current package options. Local inference can work offline, but live market data, remote integrations, sign-in, and cloud models cannot.

## Explore the project

| Topic | Start here |
| --- | --- |
| Source tree, deployment files and documentation placement | [Repository layout](docs/development/repository-layout.md) · [Documentation index](docs/README.md) |
| Cross-platform Anti-Context-Rot Proxy (`aria proxy`) & MCP Handoff (`aria mcp-serve`) | [Context Hygiene Guide](docs/context-hygiene.md) |
| Custom `model_providers` (third-party, Ollama, self-hosted / Aria models) & `/status` | [Model Providers](docs/model-providers.md) |
| Code-first 3D modeling (`/skill 3d-modeling`: OpenSCAD/CadQuery, Blender `bpy`, Three.js HTML) | [3D Modeling Guide](docs/3d-modeling.md) |
| Plugin & Skill repository specification (`aria-skills`, `aria-plugins`, MCP repos) | [Plugin Repository Spec](docs/plugin-repository-spec.md) |
| Architecture and runtime | [Architecture](docs/architecture.md) |
| Opt-in Rust CLI prototype and migration stages | [Rust CLI migration](docs/migrations/rust-cli-migration.md) |
| Tool permissions and data boundaries | [Safety notes](docs/aria-code-safety.md) |
| Warehouse agents and their read-only data contract | [Warehouse ERP agents](docs/warehouse-erp-agents.md) |
| Strategy and backtesting workflows | [Strategy workspace](docs/strategy_workspace.md) |
| More examples | [Examples](examples/README.md) |
| Releases and changes | [Changelog](CHANGELOG.md) |

For the current command-line flags, run `aria-code --help`. For help inside the interactive CLI, run `/help`. These are preferable to a copied command inventory that can drift from the product.

If the Python launcher reports an invalid `ARIA_NATIVE_BINARY`, point the variable at the executable file (not its directory), or unset it to let Aria discover the installed runtime. The override accepts absolute paths, paths relative to the current directory, and paths starting with `~/`. A bad explicit override does not silently launch a different binary.

## Contributing and license

Contributions are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md). Aria Code is open source under the [Apache License, Version 2.0](LICENSE).

Releases 4.2.0 through 4.4.5 were published under the Business Source License 1.1 and remain available under those terms; releases up to and including 4.1.2 were MIT. A license grant cannot be withdrawn from someone who already has it, so each version keeps the license it shipped with — see [NOTICE](NOTICE).

Shared financial tools can also run independently through the [Financial Service MCP integration](docs/financial-service.md), with a reusable Finance workflow in [Aria Plugins](https://github.com/artheras/aria-plugins). Legacy financial commands remain available.
