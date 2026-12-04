# Shared Rust agent core: first extraction

`aria-core` is the deterministic part of the native agent. It is a library,
linked into `aria-native`, with only `serde_json` as a direct dependency. It does
not start a process, read a workspace, resolve API keys or make a provider call.

| Responsibility | Shared library | Host adapter retained in `rust/cli` |
| --- | --- | --- |
| Tool calls | `ToolCall` with lossless JSON arguments | Tool registry and actual execution |
| Model responses | Ollama/OpenAI/Messages/Gemini response parsing and schema conversion | HTTP, SSE/NDJSON IO, credentials, timeouts and cancellation |
| Conversation presentation | Initial history construction and Unicode output clipping | Workspace instructions, memories, skills and terminal rendering |
| Tool-loop state | Duplicate detection, read-only scheduling hints and verification state | Policy loading/evaluation, hooks, MCP, LSP, thread dispatch and event callbacks |
| Evidence | Shared command outcome and verification-success predicates | File hashing, command evidence, persisted proof bundles |

All existing native tool-calling backends use the extracted functions. Cloud
text streaming also uses the shared SSE decoders. Rust callers invoke the library
directly; this change adds no Rust-to-Rust subprocess bridge and no new Go shim.

## Verification and batching behavior

A successfully dispatched `verify_workspace` can contain a failing command under
`data`. It is verified only when the dispatch succeeded, `passed` is true and
`exit_code` is zero. Failed/malformed verification remains unverified; a later
write invalidates prior verification and a failed check can trigger another
repair reminder. Proof generation uses the same predicate and records nested
command exit codes instead of treating a successful dispatch as exit zero.

Serial and parallel built-in calls now use the same host preflight and completion
paths. Each call is checked against the existing deny rules before running
pre-tool hooks or executing a tool. Allowed parallel completions apply post-tool
hooks, evidence collection and duplicate tracking in input order. A denial for
one read does not suppress unrelated allowed reads or expose denied file contents
to the subsequent model request.

Read-only classification is a scheduling/capability hint, not authorization or an
OS sandbox. The host still owns all permission decisions and execution. External
MCP tools and mixed read/write batches retain their existing serial path.
This extraction preserves existing host approval-mode semantics; it does not
introduce a new interactive approval protocol.

## Library use

```rust
use aria_core::{response::parse_ollama_turn, tool_loop::ToolLoopState};
use serde_json::json;

fn inspect_turn() -> Result<bool, String> {
    let (_, calls) = parse_ollama_turn(
        r#"{"message":{"tool_calls":[{"function":{"name":"list_files","arguments":{}}}]}}"#
    )?;
    let mut state = ToolLoopState::default();
    // The host authorizes and executes the selected call first.
    let outcome = json!({"ok": true, "data": {"files": []}});
    Ok(state.record_result(&calls[0], &outcome))
}
```

The host does not record denied calls as executions. State is per turn, never a
process-wide singleton. Existing parser shapes, tool-call IDs, history filtering
and provider-specific defaults remain compatible in this extraction. Typed
session/protocol persistence and complete agent-loop transport abstraction remain
next steps; the entire native `engine/` has not been moved into this crate.

## Evidence

- An external Rust integration-test client imports only `aria-core`, exercising
  all provider families, schema translation, Unicode, batch decisions and state
  transitions without starting a host process.
- Host tests read actual allowed/denied files in a parallel batch, exercise
  post-tool hooks and compare recorded command/proof state after a failed check.
- A two-round loopback model test verifies the full agent path: denied contents
  never reach the model, while the permitted read is included in the next request.
- Existing native agent/provider/permission/proof tests remain active.
