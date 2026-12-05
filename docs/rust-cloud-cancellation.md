# Cancellation in native cloud tool loops

The interactive native cloud coding path now calls
`run_cloud_agent_with_history_cancelable` with its per-turn shared cancellation
token and separate tool-start/tool-completion callbacks. It handles `cancelled`
as a cancelled turn, without presenting a failure answer or saving a successful
conversation turn. A tool-start event now precedes actual execution instead of
being emitted from the completion callback.

OpenAI-compatible, Anthropic Messages and Gemini tool loops check cancellation
before provider rounds, after a returned response/body, before finalization and
at actual tool dispatch boundaries. They use the same permission/hook preflight
and cancelable execution helpers as Ollama. Serial result IDs and provider-specific
result envelopes remain intact. Gemini's existing read-only batching behavior is
preserved. Already admitted read-only batches drain with normal bookkeeping.

If cancellation is requested while a synchronous HTTP call is in progress, the
returned body is discarded before dispatching its tools or accepting a final
answer. A concurrent transport error is reported as cancellation when the token
is already cancelled; uncancelled transport errors remain failures with their
existing error prefixes. Cancellation after the final tool takes precedence over
round exhaustion. Completed writes remain on disk; later tools are not dispatched
once cancellation is observed.

This is cooperative cancellation, not an interruptible HTTP transport. Existing
network timeouts still bound blocking IO. It does not force-kill shell/MCP calls,
roll back completed work, implement approval dialogs, or replay interrupted turns. Write-enabled batches now also persist
[tool-batch journals](rust-execution-journal.md), with conservative inspection
rather than automatic resume. Older `run_cloud_agent` / `run_cloud_agent_with_history` callers
retain their signatures and delegate with a non-cancelling predicate; hosts that
need cancellation must use the explicit cancelable API.

Cloud tool endpoint construction now also distinguishes Gemini's non-streaming
`generateContent` from text streaming's `streamGenerateContent`. Gemini tool calls
honor the same configured base URL as text streaming (`GEMINI_BASE_URL`), retaining
the existing default Google endpoint and supporting local compatible services.
Other providers retain their existing endpoint construction.

Tests run actual HTTP requests and file tools against loopback fixtures for all
three protocol families. They verify pre-cancellation sends no request, cancellation
from start callbacks has no write effects, the second write does not run after
first-write cancellation, late tool/final responses are discarded, cancellation
wins over concurrent disconnects, and ordinary errors remain ordinary failures.
Two-round success tests verify tool-result IDs/order and endpoint paths; a retained
listening socket detects unexpected follow-up requests. No provider API key or
external model call is used by these fixtures.
