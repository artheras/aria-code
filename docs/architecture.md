# Architecture

Aria Code follows a product architecture similar to modern coding agents:
a small launcher, terminal UI adapters, a reusable runtime, typed tools,
service packages, plugin boundaries, and explicit safety controls.

## Repository Layers

```text
apps/
  cli/          terminal adapter, command parsing, direct command routing
  daemon/       background/server entrypoints
  channels/     chat or webhook adapters

runtime/        agent loop, tool execution, approvals, traces, events
packages/
  aria_sdk/     public SDK surface
  aria_core/    architecture manifest and contracts
  aria_services/data, provider health, usage, registry
  aria_mcp/     MCP bridge and tool manifests
  quant_engine/ quantitative engines

ui/             terminal rendering, input, banner, image/glyph rendering
plugins/        shareable workflow bundles
docs/           architecture, operations, and release guidance
```

## CLI Rule

`aria_cli.py` remains the legacy compatibility adapter while the migration is in
progress. New reusable behavior should move to:

- `apps/cli/*` for CLI parsing and adapters;
- `runtime/*` for agent/tool/approval/streaming behavior;
- `packages/aria_services/*` for business services;
- `packages/aria_sdk/*` for public programmable APIs;
- `ui/*` for terminal rendering only.

## Runtime Rule

Tool execution, permissions, retries, result events, streaming callbacks, and
approval decisions should flow through runtime events. Terminal code consumes
events; it should not own core execution semantics.

## Plugin Rule

Product workflows that are not core platform behavior should be packaged under
`plugins/` first. If a plugin needs a reusable primitive, promote that primitive
into `runtime/` or `packages/` with tests.

## Open-Core Rule

The repository is Apache 2.0 (see `LICENSE` and `NOTICE`). That license is a
commitment about *this* layer, not about everything Arthera builds, and the
boundary between the two is an architectural constraint rather than a licensing
footnote.

```text
Open, Apache 2.0 — this repository
  apps/cli, apps/daemon, apps/channels    entrypoints and adapters
  runtime/                                agent loop, tool execution, approvals
  packages/aria_sdk                       public SDK surface
  packages/aria_core                      architecture manifest and contracts
  packages/aria_services                  provider health, settings, registry
  packages/aria_mcp                       MCP bridge and tool manifests
  ui/, plugins/, packs/                   rendering, workflows, domain packs
  evals/, tests/                           verifiable evals, acceptance gates
  domain interfaces                       the abstract shape of a domain pack

Closed — separate, private, not in this repository
  the quantitative engine                 pricing, calibration, factor models
  proprietary datasets and connectors
  institutional trading infrastructure
```

Two rules keep that boundary real:

1. **The open side must never hard-import the closed side.** Every call site
   goes through `packages/quant_engine/is_available()` and degrades when the
   engine is absent. A plain `import` would make the free shell unusable
   without a component that is not in the repository, which is the failure mode
   this boundary exists to prevent.

2. **Interfaces are open, implementations may be closed.** A domain pack's
   contract — what a pack is, how it registers tools, what a tool returns —
   belongs on the open side, so that someone can write a pack without access to
   ours. What a *particular* pack computes can be proprietary.

Most of that boundary is already drawn. Six of the engine's subpackages —
`services/`, `agent_runtime/`, `risk/`, `analysis/`, `strategies/` and
`mcp_server.py` — are not in this repository; the open side imports them under
rule 1 and degrades. What is still here (`stochastic/`, `sports/`, `backtest/`,
`portfolio/`) is published under Apache 2.0 along with everything else, and
`docs/archive/open-core-plan.md` explains why extracting it too is not worth doing:
it is implementations of published methods, not proprietary IP.

`tests/test_engine_boundary.py` holds the split, and its load-bearing assertion
is rule 1 — an *unguarded* import of an already-private subpackage is not a
degradation but a crash in every public checkout, on a path that works on a
developer machine with the private repository checked out beside it.

## Runtime Language Boundary (`aria-rs` Rust vs Python)

Consistent with production terminal coding agents (such as Codex CLI and Grok Build),
**end-user runtime execution is Rust-only** and **Python stays outside the shipping CLI**:

- **Rust (`aria-rs/`) — Single Source of Truth for Runtime & Distribution**:
  - Standalone CLI and Terminal UI (`aria-rs/cli/src/chat/`), headless JSONL streaming
    (`aria stream --format=jsonl`), and workspace `doctor` diagnostics.
  - Agent loop (`aria-rs/cli/src/engine/agent/`), tool execution (`tools.rs`, `web_tools.rs`),
    `edit_file` closest-line hints, structured multi-language failure diagnostics and targeted
    verification planning (`auto_verify.rs`), and local constraint persistence (`feedback.rs`).
  - Hard security boundaries: OS sandboxing (`sandbox.rs` Seatbelt/Bubblewrap with fail-closed
    defaults and protected `.aria/` configs), loopback domain-allowlist proxy (`sandbox_proxy.rs`),
    subprocess secret stripping, unified `redact_secrets` (`redact.rs`), and `mcp-serve`
    loopback/Origin guards (`mcp_serve.rs`).
  - Verifiable delivery: cross-repo `Proof of Work` verification (`proof.rs` for
    `ExecutionProof`, `doc_proof`, and `desktop_proof`), execution journal HTML trace export
    (`journal.rs`), and workspace checkpoint/rewind.
- **Python (`src/aria_code/evals/`, sibling repos) — Evals, Training & Vertical Services**:
  - Verifiable evaluation suites (`src/aria_code/evals/`, including `--runtime rust` adapter).
  - Private holdout suites and single-factor harness ablation (`artheras/aria-evals-holdout`).
  - Future Aria primary model training, data pipelines, and isolated MCP vertical services
    (e.g. `arthera-doc-studio`), decoupled via MCP / JSONL and verified through shared
    SHA-256 `Proof of Work` receipts.
- **Boundary Rule**:
  - Do not add new execution-loop features to the legacy Python `aria_cli.py`.
  - Keep all private/holdout eval suites and raw traces outside this public repository.
