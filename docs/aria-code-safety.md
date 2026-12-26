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
