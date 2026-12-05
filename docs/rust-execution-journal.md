# Durable tool-batch journals

Write-enabled native Ollama and cloud agent batches now checkpoint a separate
execution journal before dispatch. This is tool-batch evidence, not a resumable
model conversation or a new ExecutionProof format. Existing proof serialization
and its hash contract are unchanged.

`aria-core::journal` owns the bounded state transitions. The native host owns
filesystem IO under `.aria/executions/<id>.json`. IDs are unique across processes
and batches. A record contains the ordered planned tool names, argument/result
SHA-256 fingerprints, result-success summaries and the batch status. Result
fingerprints cover the original tool return before host-added diagnostics/notes. Argument and result bodies—including command, prompt or credential values they
carry—are not copied into the journal.
Fingerprints identify payloads; they are not signatures or task-verification proof.

## Dispatch and uncertainty

| Call state | Durable meaning |
| --- | --- |
| `pending` | The dispatcher has not begun this call's preflight. |
| `preflight` | Permission/hook processing has been entered; effects may be uncertain. |
| `started` | Dispatch intent was persisted; the operation may or may not have finished. |
| `completed` | A returned result was checkpointed; `succeeded` may still be false. |
| `blocked` | Preflight blocked dispatch and its result was checkpointed. |

The entire batch is planned before its first tool. Preflight and dispatch intent
are persisted before entering those stages. Completion is persisted after the
actual tool and completion bookkeeping. Cancellation records completed calls and
leaves later undispatched calls pending. A batch marked `completed` means all its
call results were processed; it does not mean the agent's overall task passed.

Checkpoint errors before dispatch block tool execution. If a tool effect occurred
but its result cannot be saved, execution stops and reports a journal error rather
than treating the batch as successful or retrying the operation. The last durable
preflight/started record stays uncertain. Normal scope unwinding attempts to mark
an unfinished batch `interrupted`; a hard process exit may leave it `running`.
`running` alone cannot distinguish a live owner from a crashed process.

Pure built-in read batches and write-disabled callers create no journal. This
slice therefore covers write-enabled batches with at least one tool outside the
built-in read-only classification, including opaque MCP calls. It is not a complete
audit of remote effects from legacy write-disabled adapters or user-defined hooks.
Serial cloud adapters remain serial; existing read-only parallel scheduling is
unchanged.

## Storage and inspection

Writes use the existing per-file OS lock and atomic replacement helper, sync before
replacement, and use Unix mode 0600. Windows uses inherited ACLs. Each record is
limited to 8 MiB and each batch to 1024 calls. Keep this runtime directory out of
source control when configuring workspace ignore rules. No automatic retention
or deletion is performed.

```sh
aria-native -C /workspace executions list
aria-native -C /workspace executions show RECORD_ID
```

These native commands emit JSON without Python or provider access. Inspection is
read-only and preserves unknown fields. Malformed/truncated/oversized records are
not repaired or overwritten: explicit show reports an error; list counts skipped
records. Listing scans at most 10,000 directory entries and returns the latest 100
records with a truncation indicator.

Inspection classifies preflight/started calls as `unknown`, pending calls as
`not_dispatched`, and always sets replay policy to `manual_review`. It never treats
an unfinished record as verified, rewinds the workspace, or automatically repeats
a shell/MCP/write operation. Full turn correlation, live-owner detection, approval
revalidation and interrupted-conversation resume remain separate migration work.

## Verification

Public state-machine tests cover illegal transitions, unresolved completion and
terminal immutability. Host tests cover private payload-free records, malformed
input preservation, uniqueness, read-only behavior and storage failures before
and after a real file write. A child test executes the production tool dispatcher
and exits immediately after the first write, before recording its result. Its
persisted record remains unknown for the first call and undispatched for the
second. Existing loopback-model cancellation tests inspect actual journal records
for all cloud wire formats. Real executable tests verify read-only inspection,
uncertain outcomes, safe IDs and corrupt-record handling.
