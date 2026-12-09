# Packaged startup session restore

When a paired Rust launcher starts Go's application worker with
`--resume` (or a saved target selected by `--resume-last`), the worker
authorizes the ID and reads its snapshot. One bounded Rust session-history
request (schema 5) validates the saved envelope and produces recovered model
history. This replaces the previous split between Go's snapshot validation and
Rust's history conversion in paired startup, without adding a second helper
process. Cached provider payloads still go through Go's SDK decoder before
recovery. Interrupted tool calls are settled as failures, never replayed.

The guarded host path is selected by the Rust launcher, not by workspace
configuration. An older/standalone Go worker without the paired host keeps its
existing startup path. If a paired host refuses or fails, the worker does not
silently create another session or rewrite the rejected snapshot. A fresh
session does not require this helper. In-session switching, configuration and
checkpoint storage, approvals, and execution remain with Go.

Tests cover the packaged `chat --jsonl` entrypoint and the standalone Go
application worker, with resume, cancelling an open approval,
and a separate denied write. The native runtime CI exercises these paths on
hosted Linux, macOS, and Windows; this is distinct from using a user's own
hardware.
