# Conversation edit plans in Rust

`aria-session::edit::plan` owns the deterministic conversation transformations
for `/undo`, `/regen` and `/fork`. The Go command callers use schema 4 of the
existing bounded `session-history` bridge. Both the frontend and the small bot
helper expose the same library; Rust callers can link it directly.

## Behavior

- Undo removes the last visible user exchange. If a matching plain user prompt
  exists in the canonical provider cache, it retains the earlier cache with
  thought signatures and call IDs. Pending calls receive the existing failed
  interrupted response, never tool execution. If no cache boundary matches, the
  retained visible prefix is rebuilt by the shared legacy-history converter.
- Regen uses the same removal plan and returns the exact original prompt. Empty,
  whitespace-only and nontext last-user prompts retain the existing rejection.
  Go performs the new model request only after the complete plan succeeds.
- Fork copies messages, provider cache and local session metadata. It removes
  the old creation time, sets `forked_from` to the current session, and normalizes
  and bounds the title to 80 Unicode characters. Unlike external import, this is
  a same-workspace local fork, so existing checkpoint metadata is retained.
  Go supplies a fresh cryptographic destination ID and private atomic writes.

## Host commit boundary

The helper has no filesystem, model, tool, checkpoint or approval access. A
request contains only the needed snapshot fields and current SDK-canonical
provider content; it does not also transport a stale persisted cache. The host
supplies fresh ID entropy only for legacy calls needing generated identities.
Transport retains its request/output bounds, cancellation and timeout checks.

Go validates the response version, required change flag, SDK content and removal
counts before updating live state. A missing/older helper, malformed response,
timeout or cancellation leaves the live/saved session unchanged. Fork creation
also propagates caller cancellation and never saves before the plan succeeds.
Provider objects are decoded into fresh SDK values; pointer identity is not part
of the session contract, while serialized content and thought signatures are.

`/rewind both` prepares the conversation plan after approval and before checkpoint
restoration. A helper failure cannot restore files first and then fail to undo
the conversation. The host commits the prepared conversation only after file
restoration succeeds. Code restoration, persistent denials, approvals and
checkpoint storage remain host responsibilities; there is no subprocess call
in a per-token or per-tool live loop.

## Verification

Rust contract tests cover empty histories, signed/pending calls, legacy
reconstruction, attachment prompts, metadata and Unicode titles. Go host tests
commit validated Rust plans for undo/regen/fork and check all three commands
against missing, old, malformed and stalled helpers, preserving both live state
and session-file bytes. Checkpoint tests verify `/rewind both` on helper failure
and success. A real application process forks, undoes and regenerates a saved
signed session against a loopback model fixture, asserting that only regen
requests a model and no historical tool is replayed. The bot image smoke also
exercises schema 4 through its standalone helper. The former Go plan algorithms
are no longer retained as test oracles.
