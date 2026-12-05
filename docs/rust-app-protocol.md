# Shared Rust application protocol foundation

`aria-protocol` is the first shared application-wire contract. It depends only
on `serde_json`; it owns no provider, process, permission, terminal or persistence
state. Real native callers link it directly.

## Contracts and callers

- `EnvelopeRef` validates application `protocol: 1` and a string `type`, and
  provides event scope and turn-ownership validation. The actual interactive
  reducer and JSONL application loop use this header contract.
- `Request` constructs shutdown, session new/resume, turn submit/steer/cancel,
  task cancellation, dialog responses and reference completion requests. The
  frontend uses these constructors rather than duplicating their wire objects.
  Null dialog fields, negative decline choices, Unicode and original text bytes
  retain their existing meaning. Dialog text is not added to model history.
- `encode_request` serializes each outbound request exactly once, verifies its
  application header and returns a newline-terminated record. The existing
  bounded nonblocking request queue now carries those bytes. It still reports
  queue-full/disconnected errors rather than blocking the UI on pipe writes.
- `decode_message` validates inbound application headers at the worker boundary.
  Unknown kinds and fields stay as lossless JSON; it does not project rich tool,
  attachment or provider payloads into a closed schema.
- `read_record` supplies the previous bounded JSONL reader. Both application
  transport and the single-turn renderer use it, but the single-turn renderer
  keeps its distinct schema and state machine. JSON-RPC tool-worker messages
  likewise remain a separate protocol.
- `TurnOwner` captures a producer's immutable turn ID. It stamps known turn-scoped
  events before enqueueing them, rejects conflicting IDs, and preserves opaque
  fields and session event payloads. Missing or blank producer IDs are invalid.

## Native background-event ownership

The native TUI now gives each dispatched producer a sender bound to the submitted
turn. Source identity travels in an internal queue envelope, including for session
notices produced during that turn. Before applying an event, the receiver compares
that origin with the active turn and discards retired events. It no longer fills
missing IDs with whichever turn is current at receive time.

This prevents late answer replacements, tool results, dialogs, warnings, model or
session notices and duplicate completion events from mutating a newer turn or
clearing its execution deadline. A stale dispatch request cannot change write mode
or reset the active cancellation token. Creating a new native session cancels the
old native worker; external effects that have already started remain subject to
the existing cancellation and execution-journal limits.

Global discovery/completion notices keep their existing session-level rules.
Retired events are not rewritten, replayed, or inserted into model history. Queue
origin metadata is local to the native host and adds no fields to the application
wire format. Go/Python worker protocol validation and lifecycle behavior remain
unchanged.

Records are limited to 1 MiB including framing. Request JSON must be strictly
below 1 MiB so its appended newline fits. Readers retain CRLF and allow a final
record without a newline. Invalid versions fail before being forwarded or
presented; incoming invalid application headers consistently report unsupported
runtime protocol at the transport boundary.

Turn-scoped namespaces remain `answer.*`, `tool.*`, `turn.*`, `approval.*`,
`input.*`, plus `dialog.closed`. They require the frontend's active turn ID.
Session notices, completion events and future extension namespaces retain their
existing consumer rules. Scope is not authorization: the host/backend still
validates session IDs, approvals, request IDs, payload semantics and tool access.
The headless JSONL relay retains its existing passthrough lifecycle behavior;
this change does not add a headless approval engine or turn registry.

## Evidence and remaining migration

Public contract tests compare every frontend request shape against legacy wire
fixtures, preserve unknown rich payloads, reject stale/missing turn ownership,
and exercise malformed JSON, reader errors and exact message-size boundaries.
Real executable tests relay future fields through a Python fixture worker,
reject invalid request versions before writing to that worker, reject oversized
worker output, and run the Rust host against the actual Go application worker.
The existing single-turn renderer and app reducer regressions remain active.
Native regression tests use a gated background producer: after a cancelled turn
has completed and a new turn has started, the old producer sends answer, tool,
dialog, session, warning and completion events. The new answer, session, dialog
state and turn ownership stay unchanged; current-turn completion still works.
Tests also exercise the actual native dispatcher sender and reject stale
requests, unowned events and conflicting IDs.

This does not replace the Go application server or produce generated schemas and
language bindings. Next, move bounded execution/turn orchestration into shared
Rust services using these contracts, then validate approvals, cancellation and
interrupted-turn recovery against actual filesystem and process effects before
switching the default application backend.
