# Code tools and logistics data boundaries

`CoderAgent` reads and writes only within its configured `output_dir`. File tool paths and command working directories must be relative to that directory. A symlink that resolves outside it is rejected. `run_command` uses an argument list without a shell and requires a host-supplied `command_approval(argv, cwd)` callback for every invocation. Without approval, the tool returns an error and runs nothing. The host is responsible for presenting the exact command to the user and deciding whether to grant execution. `ask_user` only returns an actual answer supplied by `on_user_question`; without that callback it returns an unavailable error. Screenshot capture is currently unavailable and is reported as such.

`tool_analyze_logistics_data` accepts either `waybills` or a CSV/JSON `file_path`. If neither is provided, it reads an existing `~/.aria/erp_warehouse.db` in read-only mode. Missing or empty sources return an error. Each waybill requires a non-negative numeric `total_cost`; missing delivery status is excluded from the on-time denominator. A billed weight more than 20% above actual weight is flagged for review, not called proven overbilling: dimensional-weight and contract terms must be checked separately. The tool does not estimate savings without contract rates. Its `source` field identifies the records used for the report.

## Native CLI safety controls

The native Rust CLI (`aria`) enforces layered controls below the prompt:

1. **Per-action approvals and scoped session grants (interactive default: `ask`).**
   - Every file write (`write_file`, `edit_file`, `multi_edit`, `restore_checkpoint`), non-readonly `run_command`, and `.aria/settings.json` `ask` rule pauses and presents an approval card showing the bounded diff or exact command text and computed risk level.
   - Choices are **Allow once**, **Allow for this session** (in-memory only, keyed by exact tool + command/path, cleared on `/new` or exit), and **Deny**.
   - `/write-mode on` explicitly opts into `write mode: on (no prompts)`; `/write-mode off` switches to `read-only`; `/write-mode ask` returns to per-action prompting. AI auto-approval is never enabled by default.
   - Headless runs (`aria exec`, `aria stream`, non-TTY) never prompt. They accept `--approval ask|deny|allow-listed` (defaulting to `deny` without a TTY), emit `policy.effective` (mode + source) as the first JSONL event, and report the effective policy in `aria doctor --json`.

2. **Fail-closed change contracts (`.aria/policy.yaml`).**
   - Loaded per turn and enforced before every mutating native tool call against `allow`, `restrict` (takes precedence inside `allow`), `forbid` capabilities, `max_level`, and optional diff budgets (`max_files`, `max_changed_lines`).
   - If `.aria/policy.yaml` is unreadable or malformed, writes and mutating commands fail closed while reads and checks remain available. Calls exceeding diff budgets are refused and recorded as parked follow-ups in the turn receipt.

3. **Destructive git guard.**
   - `git reset --hard`, `git clean` (non-dry-run), `git checkout -- <path>`, and working-tree `git restore` (including inside chained commands or `sh -c` / `bash -c`) always prompt even in write mode, and are refused in headless mode unless an explicit `allow` rule in `.aria/settings.json` matches. Use `/rewind` or file checkpoints for recovery.

4. **Content-hash trust gate for repo-supplied hooks and MCP configs.**
   - User-level `~/.aria/hooks.json` and `~/.aria/mcp.json` stay trusted.
   - Workspace `<workspace>/.aria/hooks.json` and `<workspace>/.mcp.json` are hashed (SHA-256) against `~/.aria-code/trust.json`. Untrusted or modified configs do not execute until trusted interactively (`/hooks trust`, `/mcp trust`, or approval card) or explicitly enabled in headless runs with `--trust-workspace-config`. Trust state is shown in `/hooks` and `aria doctor --json`.

5. **Deterministic compaction anchor (`[Session Anchor]`).**
   - Whenever conversation compaction runs, Aria inserts a bounded `[Session Anchor]` system block right after the summary containing open `/plan` steps (`.aria/plan.json`), open `/todo` items (`.aria/todos.json`), `.aria/handoffs/latest.json` decisions and next steps, loaded skill names (with a reminder to call `read_skill`), and verbatim user constraint lines from dropped turns (`do not`, `don't`, `never`, `only`, `must`, `不要`, `别`). Inspect the current anchor with `/context`.

6. **Per-turn receipts and verification (`aria receipt`).**
   - Each turn with activity writes `.aria/receipts/<turn_id>.json` (and updates `latest.json`) recording changed files with line counts and SHA-256 digests, redacted commands and exit codes, approver provenance per action, contract refusals, blocked calls, checks run, compaction status, and linked proof hashes.
   - A compact receipt line is printed under replies (disable with `"receipt": false` in `.aria/settings.json`). Inspect or verify with `aria receipt [latest|show <id>|verify [<id>|latest]] [--json]`.

7. **Isolated worktree sessions (`--worktree [name]`).**
   - `aria --worktree [name]`, `aria chat --worktree [name]`, and `aria exec --worktree [name] "prompt"` create or reuse `.aria/worktrees/<name>` on branch `aria-wt/<name>`, run directly inside it, and print the worktree path and branch at exit.

8. **Bounded headless 429 rate-limit waits (`--max-retry-wait <sec>`).**
   - Headless runs (`aria exec`, `aria stream`) cap HTTP 429 `Retry-After` waits to `--max-retry-wait` (or `ARIA_MAX_RETRY_WAIT`, default `300` seconds) so unattended jobs never hang for hours.
   - When an upstream `Retry-After` exceeds the cap, Aria aborts cleanly with exit code `75`, emits a structured `rate_limit.aborted` JSONL event, persists a resumable checkpoint to `.aria/handoffs/latest.json`, and prints explicit fallback commands (`--local --model <ollama-model>` or `--model <provider/model>`) without ever silently switching models.

9. **Unified network and command permission controls.**
   - `web_fetch`, `web_search`, and other network tools share the same deny > ask > allow evaluation, specifier matching, and receipt audit labels as `run_command` / `Bash` / mutating `process` actions.
   - Rules accept native names and aliases (`WebFetch(https://docs.example/*)`, `WebSearch(*secret*)`, `Network(http://*)`, `Bash(cargo test*)`). Command aliases also cover mutating `process` starts so a `Bash(rm -rf*)` deny cannot be bypassed by `process`.
   - Session grants and approval cards key off the same specifier (`url`, `query`, or `command`).
   - Invalid `.aria/settings.json` or `.aria/tool_policy.json` fails closed for network, command, and other mutating tools; local reads remain available so the file can be inspected and repaired. `write_file` of those documents reuses the harness JSON validator and also checks permission schema (`allow`/`deny`/`ask` arrays).

10. **MCP argument-level rules and default local credential hiding.**
   - `.aria/settings.json` `deny`, `ask`, and `allow` rules support argument-level matching for MCP tool calls in both `mcp:server:tool(key=pattern)` and `mcp__server__tool(key=pattern)` syntax (as well as structured `{"tool": "...", "args": {"key": "pattern"}}` entries), with `~/` and `$HOME/` path normalization. Blocked or prompted MCP calls are recorded in turn receipts.
   - Common local credential paths (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.config/gcloud`, `~/.azure`, `~/.netrc`, `~/.git-credentials`, `~/.npmrc`, `~/.pypirc`) are hidden and blocked by default across file tools, MCP path arguments, and OS sandboxes (`bwrap` tmpfs/devnull overlays on Linux, Seatbelt `file-read*` denies on macOS) unless explicitly allowlisted via `permissions.allowCredentialPaths` or a matching `allow` rule in `.aria/settings.json`.

11. **Deterministic test-assertion weakening review rule and `AGENTS.md` support.**
    - `/review` and `aria review` flag deleted or weakened test assertions (for example replacing `toBe(401)` with `toBeDefined()`, `assert resp.status_code == 200` with `assert resp is not None`, or adding `@pytest.mark.skip` / `#[ignore]` / `.skip(`) in the same diff as **P1** findings.
    - Both the agent loop and `/review` / `aria review` automatically load `AGENTS.md` alongside `ARIA.md` (with `ARIA.md` taking precedence on conflicts, and symlinked duplicates loaded only once).
