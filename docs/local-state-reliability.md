# Native local state reliability

Native chat and authentication now use the same state-root resolver as `config
paths` and the runtime transport: explicit `ARIA_HOME` (including `~` expansion),
otherwise an existing `~/.arthera`, otherwise `~/.aria-code`. Sessions live under
that root's `sessions` directory. This changes the former native chat-only
`~/.aria/sessions` path.

With no explicit `ARIA_HOME`, opening native session commands copies a valid old
`~/.aria/sessions/native.json` into the unified directory only when the target
does not exist. The old file is never changed. Unknown fields survive. Invalid
legacy data reports an error and is not replaced with empty history. Explicit
`ARIA_HOME` isolates state and disables this automatic import. Existing aggregate
`native` histories are preserved as-is; they cannot retrospectively be separated
by workspace.

New native TUI sessions and `/new` receive distinct filesystem-safe IDs. Changing
models retains the session ID. Resume selects a JSON snapshot, retains its ID for
subsequent appends, and checks stored workspace metadata before changing the UI.
Implicit resume searches up to the latest 1000 listed sessions for a matching
workspace; JSONL-only records remain viewable but cannot resume. Legacy snapshots
without workspace metadata remain readable/resumable. Displayed model history
still uses the existing text projection; this does not implement full attachment
or interrupted-tool replay.

Session appends and native auth login/logout acquire a per-target OS advisory lock
before reading. The lock has a five-second contention deadline. Its persistent
`.filename.lock` sidecar must not be deleted while clients are running; holding an
open lock file is what coordinates atomic target replacements. Process exit
releases the OS lock. Other runtimes or external editors that do not acquire this
same lock are outside this coordination guarantee.

Writes serialize first and reject data above the same 8 MiB read limit. A private
temporary file is created in the destination directory, synced, then atomically
persisted over the destination. Unix file mode is set to 0600 before content is
written, and the parent directory is synced after replacement. Windows uses the
platform's inherited ACLs; this change does not install a custom Windows ACL.
Symlink/non-regular targets are rejected. A failure after replacement (such as a
parent-directory sync failure) is reported as an unconfirmed save, since bytes
may already have reached the destination.

Malformed, oversized, unreadable or non-object existing auth configs are errors,
not empty defaults. Only a missing file starts with an empty object. Updates retain
unrelated keys. Native chat reports an unconfirmed save as a visible system notice,
without exposing filesystem paths or adding the notice to model history.

Regression coverage includes simultaneous appends from four actual processes,
lock contention/release, size rejection without changing the old file, Unix
permissions, symlink rejection, corrupt-config preservation, concurrent auth
updates, workspace-aware resume and actual CLI home/legacy compatibility.
