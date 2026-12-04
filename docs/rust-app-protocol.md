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

This does not replace the Go application server or produce generated schemas and
language bindings. Next, move bounded execution/turn orchestration into shared
Rust services using these contracts, then validate approvals, cancellation and
interrupted-turn recovery against actual filesystem and process effects before
switching the default application backend.
