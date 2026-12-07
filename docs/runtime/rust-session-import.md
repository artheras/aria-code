# External session import in Rust

`aria-session::import::external_session` now owns the external conversation
recognition and text extraction previously implemented in `session_import.go`.
The real Go `/import` path calls this library through schema 3 of the existing
`session-history` bridge. Both the native frontend and the small bot helper use
the same library; Rust callers can link it directly without a subprocess.

## Formats and compatibility

- ChatGPT exports: follow `current_node` and its parent chain, reverse it into
  chronological order and stop at repeated IDs. Unselected branches stay out.
  Without a current node, retain the legacy sorted-node fallback. For an array
  of conversations, select the first recognizable nonempty conversation.
- Claude Code JSONL: extract user/assistant rows with message content and retain
  the existing role fallback. Codex JSONL: extract `response_item` text content.
  Preserve user, assistant and system roles; ignore tool events and nontext
  blocks. Mixed JSONL keeps the first recognized source label.
- Text extraction preserves the old whitespace, block-field precedence,
  newline joining and Unicode title truncation conventions. These imports are
  text-only; they do not claim attachment or execution-journal fidelity.
- Native snapshots and message arrays return an explicit unrecognized result
  for the Go host's existing decoder. Malformed/unrecognized JSONL rows retain
  the old skip behavior. One deliberate tightening rejects an oversized JSONL
  record after recognized history, instead of importing a silently truncated
  prefix. Native JSON snapshots retain the 16 MiB input limit.

## Host and transport boundary

Schema 3 accepts `external_body` as a JSON string and returns `external` as either
null or a snapshot containing `messages` and source/title metadata. Both fields
and the response version are checked by Go. Older helpers fail explicitly.
Transport retains the 32 MiB request, 64 MiB response, 15-second timeout, bounded
stderr and caller cancellation checks used for saved-history conversion.

Go still controls project contracts, read approval, safe file reads and local
session discovery. After decoding it validates all visible messages and native
provider history through the shared Rust converters, enforces the 10,000-message
limit and creates a fresh random local session ID. It only retains allowed
import metadata, so foreign IDs/checkpoints cannot grant local write authority.
The current session stays open and unchanged. Failure never saves an imported
session, and historical tool calls are never dispatched.

## Verification

Rust contracts cover native fallback, ChatGPT ordering/cycles/missing nodes,
JSONL role and content variants, mixed sources, Unicode, first-conversation
selection, transport schema and oversized-record rejection. Go host tests import
supported external formats through the Rust bridge, refuse missing/legacy helpers
without saving, and reject oversized records without partial success. Real
application-process tests import all three external formats, check independent
persistence and confirm no historical writes. Bot-image smoke tests exercise
schema 3 through the bundled standalone helper. The former Go external decoders
are no longer retained as test oracles.
