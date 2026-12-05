# Shared Rust execution cancellation foundation

`aria-core::execution::CancellationToken` is a cloneable cooperative cancellation
signal. Cancellation is monotonic: a worker's token can be cancelled repeatedly
but cannot be reset. Each dispatched native chat turn retires/cancels the previous
token and allocates a fresh one. Old worker clones therefore remain cancelled
when a new turn starts. The existing native chat cancellation, external signal,
shutdown and timeout paths request cancellation through this shared contract.

The cancelable Ollama coding loop now passes its cancellation predicate into the
actual tool batch dispatcher. The dispatcher checks before starting a serial tool,
after its start callback, after permission/pre-tool-hook preflight and between
serial calls. Cancellation after a completed write stops the next call and returns
the existing `cancelled` outcome; a normal final answer is not produced from the
aborted batch. A cancellation during the last tool is also checked before returning
the batch as successful.

Read-only parallel batches check cancellation during start callbacks/preflight
and immediately before admission. Once admitted, the read-only batch is allowed
to drain: already dispatched results still receive normal completion bookkeeping
in input order, then cancellation is reported. These scheduling checks do not
grant permissions; existing denials and hooks remain in the same execution path.

This is cooperative cancellation at dispatch boundaries, not forced interruption
of an in-progress filesystem operation, shell command, HTTP read or MCP request.
An operation admitted just before cancellation may finish, and completed writes
are not automatically rolled back. Completed tool callbacks and in-memory proof
state are retained. Write-enabled batches now also checkpoint a
[durable tool-batch journal](rust-execution-journal.md); full interrupted-turn
conversation/proof recovery remains separate work. This slice does not change approval-mode semantics or implement a new
approval dialog engine. Interactive OpenAI-compatible, Anthropic and Gemini tool loops now share these
checks; see [cloud cancellation and transport limits](rust-cloud-cancellation.md).
Legacy non-cancelable entrypoints retain compatibility wrappers.

Public core tests cover shared cross-thread visibility, monotonic cancellation
and independent new turns. Host tests exercise token retirement in actual turn
dispatch, no execution for pre-cancelled batches, cancellation from tool-start
callbacks (before hooks or side effects), and stopping later writes after one
completed write. A real loopback model response drives the production Ollama agent
through a two-write batch and verifies that the second file is never created.
