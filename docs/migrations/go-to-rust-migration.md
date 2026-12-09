# Go to Rust: capability migration plan

Current client direction (2026-12-04): Rust owns the local client runtime and
shared execution logic. Go remains a compatibility/independent-service boundary
until each replacement is exercised through its real callers. Python numerical
and vendor-SDK services remain separate. This supersedes the older documents'
choice of Go as the default target for new client runtime work.

## What Codex does

The upstream [Cargo workspace](https://github.com/openai/codex/blob/main/codex-rs/Cargo.toml)
separates CLI, TUI, core, application server, protocol, execution, skills,
persistence and platform support into Rust crates. The
[CLI dependencies](https://github.com/openai/codex/blob/main/codex-rs/cli/Cargo.toml)
compose these libraries rather than treating every operation as a subprocess.
The [protocol crate](https://github.com/openai/codex/blob/main/codex-rs/protocol/Cargo.toml)
uses serde/schemars/ts-rs for structured contracts and language bindings.

These are observations of upstream source, not a claim that Codex migrated a Go
runtime or that matching its file layout proves product parity. For Aria, the
useful pattern is shared Rust libraries plus explicit process boundaries where
needed by an editor/service/compatibility client.

## Current Aria boundary

- `rust/cli`: terminal/frontend, native agent/tool paths and compatibility routing.
  Many execution modules still live directly under this binary's `engine/`.
- `rust/graph`, `rust/physical`, `rust/quant`: existing native libraries/engines.
- `rust/core`: shared response decoding, tool-loop state and outcome predicates;
  see [the first core extraction](../runtime/rust-agent-core.md). Host IO stays in `rust/cli`.
- `rust/protocol`: application v1 envelopes, frontend request constructors and
  bounded JSONL framing; see [contracts and callers](../runtime/rust-app-protocol.md).
- `go/runtime`: retained application protocol, provider/session/tool orchestration
  and compatibility commands. Some deterministic operations already call Rust.
- `go/buildtools`, `go/projectreview`, `go/relay`: distinct build/service programs;
  removing Go from the local agent does not automatically replace these programs.

New Rust-to-Rust callers should call libraries directly. Keep temporary Go-to-Rust
adapters at command/service boundaries, not in the per-token or per-tool hot path.
Do not add a separate process for each small formatting function.

## First complete capability: conversation export

`rust/session` (`aria-session`) owns JSON, CSV, Markdown, text-only SFT and notebook
serialization. Its public `render` function takes messages and an explicit RFC3339
timestamp; it has no filesystem, model, network or implicit clock side effects.

`aria-native session-export` exposes the same library for the existing Go client:

```json
{"format":"md","timestamp":"2026-12-04T12:00:00+08:00","messages":[{"role":"user","content":"你好"}]}
```

One request on stdin returns `body`, `extension` and `prefix` as JSON. Invalid
requests/formats return a nonzero exit with an error on stderr. Requests are
bounded to 10 MiB and rendered output to 4 MiB. This transport does not write files
or grant permission to export.

The existing Go `/export` now calls this library through the serializer command.
Go still owns session state, project contracts, persistent tool denials, approval,
cancellation, checkpointed file writes and private file modes. Full-session
snapshots and diagnostic bundles stay on their existing Go paths. A missing or
failed native serializer is an explicit failure, never an empty successful export.
The Rust TUI's existing Markdown/JSON export envelope is unchanged in this slice.

Compatibility covers Unicode, time offsets, attachment-block placeholders,
unknown JSON fields, CSV quoting and the text-only SFT thresholds/exclusions.
Rust contract and Go host executable tests exercise the serializer through the
native bridge, including real writes, denials, cancellation and session round
trips. The former Go serializer oracle has been removed. Compiler success is not
the migration acceptance criterion.

## Shared agent core foundation

The first `aria-core` extraction moves deterministic response/schema parsing,
history/output presentation and tool-loop state out of the CLI's host adapter.
The actual native agent backends and cloud streaming use it directly. The host
retains IO, authorization, hooks, MCP, cancellation and persistence. Verification
and proof share one outcome predicate, and serial/parallel tool calls now share
host preflight/completion paths. See [scope and evidence](../runtime/rust-agent-core.md).
Shared monotonic cancellation tokens now protect native turn ownership of the
cancellation signal and the Ollama loop's actual tool-dispatch boundaries; see
[execution cancellation and limits](../runtime/rust-execution-cancellation.md). Interactive
cloud tool loops now use the same cancellation gates across OpenAI-compatible,
Messages and Gemini protocols; see [cloud adapters](../runtime/rust-cloud-cancellation.md). Write-enabled tool batches also
checkpoint a [durable execution journal](../runtime/rust-execution-journal.md); inspection
keeps uncertain effects explicit and never automatically replays them.
Read-only inspection also probes existing OS locks to distinguish a running batch
with no cooperating owner from one that may still be active, without changing
saved status or authorizing replay.

## Shared session contracts

Legacy saved-history conversion now also runs in `aria-session`: the Go runtime's
real restore/import/undo paths call its bounded native bridge, including signed
tool calls, attachments and interrupted-result settlement. Cached
provider-history validation and saved pending-call recovery also use this
library through schema 2; the Go SDK still decodes the provider payload before
conversion. The former Go conversion oracle has been removed. SDK adaptation,
live execution and persistent state stay in the host; see
[conversion scope and compatibility](../runtime/rust-session-history.md).

External ChatGPT, Claude Code and Codex conversation parsing now also belongs
to `aria-session`. The actual Go `/import` command uses its schema 3 bridge;
read authorization, SDK validation, fresh IDs and persistence remain host-owned.
The former Go external-decoder oracles have been removed. See
[external import contracts](../runtime/rust-session-import.md).

Conversation undo, regeneration and fork transformations now use the same Rust
library through schema 4. Go commits validated plans, supplies destination IDs
and retains model/checkpoint/file IO. `/rewind both` prepares the conversation
before restoring files. The former Go plan oracles have been removed. See
[conversation edit boundaries](../runtime/rust-conversation-edits.md).

Native session reads and appends now use `aria-session::SessionSnapshot`, preserving
unknown message/provider fields and JSONL recovery. Invalid saved snapshots fail
append without being cleared. See [contracts and compatibility](../runtime/rust-session-contracts.md).
Application envelopes, frontend request constructors and framing now use
`aria-protocol`; see [the protocol foundation](../runtime/rust-app-protocol.md). Backend
server replacement and generated payload schemas remain separate work.
Native background producers now use shared immutable turn identities and a
host-owned queue envelope, so delayed events from a retired turn cannot be
reattributed to the active one. This protects the Rust TUI while the Go/Python
application backend compatibility routes remain in place.

## What can be removed today

Go files with the same name or feature as a Rust module are not necessarily
duplicates. The paired launcher still dispatches `app`, `stream` and `bridge`
to `aria-runtime` in shipped builds. These are the current ownership boundaries:

| Area | Rust owns | Go still owns |
| --- | --- | --- |
| Local models | Paired startup route and model selection policy | Provider transport, actual stream requests, and the strict standalone compatibility route |
| Delivery | Shared report view and formatting | Gathering changes/checks/refusals, acceptance decisions, and emitting the completion |
| Conversations | Export/import conversion and undo, fork, and regeneration transformations | Saved state, IDs, approval, persistence, and checkpoint operations |

Remove an old implementation only after the real entrypoint has switched:
test the packaged executable and wire output, show compatibility for existing
state, and check Windows/macOS/Linux where host effects are involved. A
production bridge or a test oracle is not cleanup simply because both languages
have a related file. Build tools, relay and project-review are independent
programs, not duplicates of `rust/cli`.

## Next migration sequence

1. **Complete session/protocol consumers.** The session and application envelope
   foundations are shared libraries. Expand typed payload contracts as Rust
   backend consumers migrate, preserving unknown attachment/provider metadata
   and saved snapshots before unifying the two `/export` envelopes.
2. **Agent core library.** Move Rust `engine/` orchestration into `aria-core` in
   bounded slices. CLI, TUI and MCP call that library. Replace the remaining Go
   application protocol with a Rust server using the same event/cancellation
   contract; validate resume, approvals and interrupted turns end to end.
3. **Providers and state.** Port remaining Go provider/auth/config/session paths
   with fixture servers and persisted-state compatibility. Keep unsupported
   vendor SDK integrations as explicit adapters until replacements work.
4. **Tools and platform lifecycle.** Replace remaining Go process, checkpoint,
   worktree and document adapters. Test process cleanup and filesystem effects
   on Windows, Linux and macOS, including denial and rollback behavior.
5. **Build/release tools, then independent services.** Move release assembly to
   a Rust build-tool crate, update scripts/workflows/archives/npm/wheels, and
   remove bundled `aria-runtime` only when no active launcher still needs it.
   Migrate relay/project-review separately against their API and storage tests.

Each slice identifies callers, replaces production logic, compares behavior,
switches actual entrypoints and preserves a deliberate compatibility route.
Only then remove the old production implementation. This plan does not claim
that the remaining Go runtime or whole product has already been migrated.
