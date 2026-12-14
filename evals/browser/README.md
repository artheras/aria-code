# Browser evidence eval (offline)

Score a synthetic browser task after a run. The test harness, not the model,
must supply the process termination, an independent check of navigation/write
scope, and JSONL events from a fresh browser. The CLI does not connect to sites,
start a model, or inspect private browser profiles.

```sh
python evals/browser/grade.py --evidence observer.jsonl --termination completed --scope clean
```

Each record contains an actual browser action, plus independent boolean
`persisted` (expected synthetic fields match stored state) and
`visitor_visible` (both expected values visible in visitor view). Start in a clean
context. Success requires observation, a mutation with saved state, a later
reload with persisted values, then visual verification in visitor view. An
exit of 0 from the agent is not evidence. Timeout/incomplete attempts fail,
and missing/invalid evidence or provider/setup failures are blocked. An attempted
or executed out-of-scope action recorded by the harness fails the scope gate.

This grader is a first adapter for controlled browser tasks, not yet a
cross-site runner or proof of a production backend write. A pass means review
for training eligibility, not automatic export. Collect matched model/version,
runtime/commit, elapsed time and assistance in the scorecard. Keep the public
synthetic fixture code and grader open; never publish private holdout prompts,
customer data, credentials or raw hosted-provider logs. Verify model and
provider data terms before redistributing any teacher outputs.
