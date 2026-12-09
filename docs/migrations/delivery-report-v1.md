# Native delivery report v1

The native runtime produces one structured report from its recorded changes and checks.
The report is optional: a turn without delivery evidence need not emit it.

- Native application and `aria exec --jsonl`: `turn.completed.delivery`.
- Desktop Gateway SSE (`/api/v2/events`): `turn.completed` event, with the same
  report under `data.delivery` in its gateway envelope. Match turns by
  `data.turn_id` rather than by arrival order.
- CLI text mode displays the delivery on stderr, so stdout is still the model
  response. The TUI and CLI prefer the host's existing `text` and can also render
  a structured-only report. `show: false` suppresses visual presentation, not
  the machine-readable record.

Use the [schema](../../contracts/delivery-report.v1.schema.json) and
[example](../../contracts/fixtures/delivery-report.v1.json) when implementing a
client. Ignore unfamiliar fields and keep the native event envelope unchanged.

`verified: null` (or absent in a legacy payload) is unverified; a passing check
can become stale after another edit. `verified: false` is a failed verification;
`not_run` lists skipped checks separately. The report's `status` and `next`
describe delivery, not an approval, a workspace permission, or the process
exit status. Use the host's existing turn status, acceptance and approvals
for those decisions. This contract is for the native gateway, not the hosted
Work or Chat API.
