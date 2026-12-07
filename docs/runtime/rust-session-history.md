# Saved session history conversion in Rust

`aria-session::history::legacy_contents` now owns the legacy saved-message
conversion formerly implemented in `go/runtime/history.go`. It translates text,
OpenAI-style function calls/results and supported OpenAI/Anthropic attachment
blocks into the retained runtime's Google-SDK-compatible content representation.
The library has no filesystem, network, model, tool-dispatch or approval access.
Rust callers link the library directly.

## Production callers

The Go runtime calls the native `session-history` bridge when restoring saved
history at startup, resuming/switching a session, importing a conversation, or
reconstructing history for undo/regeneration. This is one conversion at a saved
history boundary, not a process per token or live tool call. Import reuses the
validated conversion instead of invoking it twice.

Rust also validates cached `provider_contents` roles/parts and settles saved
pending calls without regenerating their IDs. Go retains native SDK decoding, live
pending-call settlement, UI history projection, host-generated random IDs and
all persistence/permission orchestration. The former Go conversion is retained
only in `history_oracle_test.go` as an independent compatibility reference.
There is no production fallback to that implementation when Rust is missing.

Native client bundles expose this through `aria-native session-history`.
The bot container instead carries `aria-session-history`, a small stdio host of
the same Rust library. It needs no TUI or Python conversion implementation.
Go honors an explicit `ARIA_NATIVE_BINARY`; otherwise it checks for the small
helper beside the runtime/in `_internal`, then on PATH, before falling back to
normal frontend discovery. A broken explicit override remains an error.

## Compatibility

- Supplied function-call IDs, result identity/order and opaque decoded thought
  signatures retain their meaning. Missing IDs use a fresh cryptographic prefix
  supplied by the Go host plus a sequence suffix; callers must treat IDs as opaque.
- Pending calls get the existing failed response stating that the operation was
  not executed or was interrupted. They are not replayed, certified successful,
  or turned into execution proof. Late unmatched results remain textual history.
- Base64 handling preserves Go's CR/LF and trailing-pad-bit behavior and returns
  canonical encoded bytes for the SDK. Attachments retain the 12 MiB encoded and
  8 MiB decoded limits. HTTPS/GS image URLs stay references; conversion never
  downloads them. Signatures are opaque and use the overall transport bound.
- Unknown/invalid attachment blocks, malformed arguments and corrupt signatures
  fail conversion instead of disappearing. System messages retain their saved
  instruction prefix. Tool-result fallback text uses the legacy JSON escaping
  and numeric conventions.
- Conversion does not mutate the saved messages. Existing message/provider
  metadata remains in the original snapshot; conversion consumes the same
  supported fields as the former Go implementation.

## Process contract

```sh
aria-native session-history < request.json
```

Input is JSON with `schema_version: 1`, a `messages` array and an `id_prefix` when
calls without IDs need one. Existing IDs require no prefix. The response contains
the matching `schema_version` and a `contents` array. For example:

```json
{"schema_version":1,"id_prefix":"native_example","messages":[{"role":"user","content":"你好"}]}
```

Schema 2 instead takes `provider_contents`, canonicalized by the host SDK before
conversion. It preserves signatures and supported SDK fields while validating
roles/parts and adding failed results for interrupted calls. An older helper
rejects schema 2 explicitly. Null and empty native caches retain their SDK
representation locally and require no helper.

Schema 3 recognizes external ChatGPT/Claude Code/Codex conversation text for
the real `/import` caller; see [external import contracts](rust-session-import.md).

Schema 4 returns pure undo/regen/fork plans for the actual command callers;
see [conversation edits](rust-conversation-edits.md).

Requests are bounded to 32 MiB and response JSON to 64 MiB. The Go adapter also
bounds stderr, enforces a 15-second conversion timeout, propagates available
caller cancellation, and validates response schema and SDK content structure.
Empty histories need no helper process. A missing/outdated converter, malformed
response or cancellation is an explicit failure before the existing restore/
import/undo state changes; it does not silently clear the conversation.
Session files, approvals and actual writes remain governed by the Go host.

## Verification and remaining work

Tests compare the actual Rust executable with the retained Go oracle across
Unicode, binary attachments, signed and duplicate calls, result ordering,
interrupted batches, numeric fallback strings and invalid inputs. Additional
tests exercise generated identities, transport failure, cancellation after helper
startup, payload limits and a real CLI conversion with no workspace writes.
Actual application-process tests restore signed/image history and verify that
failed converter discovery preserves original session/config bytes.
Native-cache cases compare SDK output against the frozen Go implementation,
including optional IDs, duplicate calls, corrupt parts and empty caches.
The bot-image smoke test restores legacy and native-cache sessions using its bundled Go
runtime and dedicated Rust helper, without model requests or external services.

This replaces saved-history conversion and recovery, not the whole Go server, Google SDK,
native cached-history parser, live execution loop or storage layer. Those remain
separate migration boundaries.
