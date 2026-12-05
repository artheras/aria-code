# Shared Rust session contracts

`aria-session::SessionSnapshot` validates stored JSON envelopes and decodes legacy
JSONL history without filesystem or clock access. The native CLI's actual session
show, list, search, resume and append paths now call the library. File selection,
8 MiB bounded reads, timestamps and writes remain in the CLI host.

The envelope requires a matching safe ID and a messages array. Messages remain
lossless JSON rather than a closed role/content schema: attachments, tool-call
IDs, provider state and future fields survive reading and appending. JSONL removes
only its record `type` marker, preserves other fields, and supplies legacy role
and content defaults when absent. It retains the existing recovery policy of
skipping malformed/unknown records, including an interrupted final line; JSON
snapshots remain strict. JSON snapshots still take precedence over JSONL and only
JSON snapshots are resumable.

Appending to a corrupt or mismatched snapshot now returns an error instead of
silently replacing history with an empty conversation. Public library contracts
cover rich content round trips, JSONL recovery, IDs and invalid envelopes; host
tests exercise actual files and verify rejected writes leave their bytes intact.

This slice does not change either transcript export envelope, add an application
server, or replace the remaining Go persistence implementation. Shared streaming
and application protocol types remain the next separate migration slice.

Legacy saved-message conversion for the Go runtime now also uses the shared
library; see [history normalization and its retained host boundaries](rust-session-history.md).

Native host writes now use locked private atomic replacement; see
[local state reliability and compatibility](local-state-reliability.md).
