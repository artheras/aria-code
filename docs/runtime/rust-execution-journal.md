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
`running` alone cannot distinguish a live owner from a crashed process. Inspection
now samples the existing OS lock to help distinguish these cases (see below).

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

### Owner observation

Both commands derive `inspection.owner_lock` from a nonblocking exclusive-lock
probe of the existing sidecar. Inspection never creates a sidecar, changes its
contents, uses PID liveness as evidence, or waits for the writer to finish.

| `owner_lock` | Meaning at inspection time |
| --- | --- |
| `held` | Another handle holds the lock; it may be the executing host or another inspector. |
| `available` | The probe acquired the lock and holds it until this record has been read. No cooperating execution owner holds it during that read. |
| `missing` | No sidecar exists, so ownership is unknown (for example a copied record). |
| `unavailable` | The sidecar cannot be safely opened/locked, so ownership is unknown. |

A `running` record with an available lock has `running_without_owner: true` and
`may_be_active: false`. Missing or unavailable locks keep `may_be_active: true`
for running records. This is a point-in-time observation of cooperating handles,
not proof of a crash, completion, or whether an external subprocess/service is
still acting. A simultaneous inspector can conservatively produce `held`.
Terminal records retain `may_be_active: false` regardless of the lock observation.
The saved status, fingerprints and uncertain outcomes are never rewritten.

Inspection classifies preflight/started calls as `unknown`, pending calls as
`not_dispatched`, and always sets replay policy to `manual_review`. It never treats
an unfinished record as verified, rewinds the workspace, or automatically repeats
a shell/MCP/write operation. Full turn correlation, approval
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
Ownership regressions cover a live production journal, cross-process CLI probes,
missing/unreadable lock structures, noncreating inspection and OS lock release
after the dispatcher child's hard exit. Detecting an absent owner leaves the real
first write unknown and the second write undispatched; it never authorizes replay.
