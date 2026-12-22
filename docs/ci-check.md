# Check a historical CI result

Native, npm, Python, and repository launchers support:

```sh
aria-code ci-check --target target.json --text
```

This read-only command uses the installed GitHub CLI's existing `github.com`
login. It does not download a model, send a prompt, or trigger GitHub Actions.

Provide an exact repository, commit, run ID, attempt number, job name, test
step, command and summary format (`pytest`, `vitest` or `tap`).
See [the example target](../tests/fixtures/ci_check/target.json).
It never substitutes the latest attempt. If there is no matching test evidence,
it returns no count. A verified count is for the specified step only; it does
not imply every job or every test in the project passed.

Without `--text`, stdout is JSON. Use `outcome` to distinguish confirmed CI
failure, unavailable logs, mismatched evidence, incomplete CI and unreadable
GitHub records. Exit status 0 means verified; 3 means pass not verified.
The JSON `status` is `verified` or `unverified`; skip counts are shown separately.

For a local native build on Linux or macOS, run the npm dispatcher smoke test
against the binary. It uses mock GitHub CLI responses and does not publish a package:

```sh
node npm/tests/ci-check.test.js rust/target/debug/aria-native
```

### Attach historical CI evidence to an existing delivery report

With the native CLI (or its npm launcher), pass the locally generated delivery
report JSON on stdin and choose the exact CI target separately:

```sh
aria-code delivery --ci-target target.json < delivery-report.json
```

The response has the unchanged workspace `report`, a separate `github_ci`
object obtained via the existing read-only GitHub CLI flow, and a combined
`text` report. The external result never modifies the workspace report's
status, checks or verified flag. It is historical, not verification of any
current uncommitted edits. A GitHub failure or unavailable log does not invent
a test count; a missing log can still link to the confirmed job page.

This is explicit opt-in. Normal report rendering does not use the network or
run an external command. A successful delivery-render command (`ok: true`,
exit code 0) means the report was produced, **not** that CI passed. CI status
comes from `github_ci.outcome`.

When the GitHub CLI returns a recognizable HTTP error, the JSON includes the
numeric `http` status and a `read_failure` category. HTTP 404 can mean
missing **or** hidden from the authenticated account; HTTP 403 can reflect
access restrictions or API limits. HTTP 429 is shown separately. Local
timeouts are labeled without assuming a CI failure. These errors never return
test counts, never reuse another attempt, and do not expose raw CLI stderr.

The command and its summary must both occur within the target checkout's log
span. If a different checkout starts before the summary, the result is not
verified. A later checkout after a complete summary does not invalidate the
earlier test. For Bash-based pytest jobs that first check out dependencies into workspace
subdirectories, pin the command exactly as emitted by the step, for example:
`cd -- "$GITHUB_WORKSPACE" && pwd -P && pytest --ignore=tests/e2e -q --timeout=60`.
The checkout paths, the printed physical workspace path, and the selected
repository and revision must agree. Existing logs without that path evidence
remain unverified; a workflow success badge never replaces it.

To compare native and Python outcomes using the same local
fixtures, add the absolute Python executable to the npm smoke test:

```sh
node npm/tests/ci-check.test.js rust/target/debug/aria-native "$(command -v python3)"
```

For a delivery for a specific commit, pass the full expected SHA separately from
the historical CI target file:

```sh
aria-code delivery --ci-target target.json --delivery-commit SHA < delivery-report.json
```

Both inputs must name the same commit before the command starts GitHub CLI
authentication or sends any request. A mismatch reports
`delivery_commit_mismatch` with no test counts. A matching input only permits
the usual verification; it does not turn an unavailable or failed CI run
into a pass. The CLI does not infer the delivery SHA from the report or from
your local checkout. Even when a historical result is verified for the same
commit, uncommitted changes are not covered; workspace status is unchanged.

For a delivery whose repository matters (for example when a fork shares the
same commit), pass the expected GitHub slug as well:

```sh
aria-code delivery --delivery-repo OWNER/REPO --delivery-commit SHA --ci-target target.json < delivery-report.json
```

Repository input comparison is case-insensitive. A different repository is
reported as `delivery_repo_mismatch`, even if the commit inputs agree; no
GitHub request or test count is produced. A match only allows the original
read-only verification to proceed and does not verify any uncommitted files.

For automation, opt into strict mode:

```sh
aria-code delivery --require-ci --delivery-repo OWNER/REPO --delivery-commit SHA --ci-target target.json < delivery-report.json
```

All three identity inputs are mandatory. In strict mode the command still prints
the report. `ok: true` means it was rendered; `ci_requirement_met` is the
separate verdict for the specified step. Exit code 0 means that step passed
verification, 3 means the requirement was not met, and 2 means invalid
invocation or an unreadable report. The workspace's checks and status do
not change. This is not permission to publish, merge, or rerun anything.
