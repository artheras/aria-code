# Developer demo: approval, receipt, local model, CI review

This is a short, reproducible path for trying Aria Code as a terminal coding
agent. It uses only capabilities that ship in the current CLI.

`aria` is the native binary. `aria-code` is the same command installed by npm,
pip, and the install scripts.

## 1. Install

```bash
npm install -g @artheras/aria-code
# or:
python3 -m pip install --upgrade "aria-code>=0.172.0,<4"
```

PyPI still lists a historical `4.x` line. Keep the `<4` upper bound so pip does
not select those older packages. Pin `>=0.172.0` for the current Apache-2.0 CLI.

Standalone install (no Python/npm):

```bash
curl -fsSL https://raw.githubusercontent.com/artheras/aria-code/main/scripts/install.sh | sh
```

## 2. Local model (optional for the receipt check)

```bash
ollama pull qwen2.5-coder:7b
aria-code --local --model ollama/qwen2.5-coder:7b --url http://127.0.0.1:11434
```

LM Studio: `aria-code --local --provider lmstudio --url http://127.0.0.1:1234/v1`.

In the session, file writes and non-readonly commands default to per-action
approval: **Allow once**, **Allow for this session**, or **Deny**.

A coding turn can be:

```text
Add a greet(name) helper in hello.py and run it.
```

## 3. Verify the sample receipt (no model required)

The repository includes a dated sample receipt from **2027-01-02**
(`timestamp_ms`: `1798876800000`, 08:00:00 UTC). It records one approved write of
`hello.py` and one approved `python3 hello.py` command. The fixture is stored
with LF line endings so the recorded SHA-256 stays the same on Windows.

```bash
aria -C examples/developer-trial receipt show turn-20270102-demo
aria -C examples/developer-trial receipt verify turn-20270102-demo
```

Captured `aria receipt show` output:

```text
Turn Receipt: turn-20270102-demo
Approval policy: ask (source: default)
Files changed (1):
  - hello.py (+7/-0) [approved by: user:allow-once]
Commands run (1):
  - `python3 hello.py` (exit 0) [approved by: user:allow-once]
```

Captured `aria receipt verify` output:

```text
Receipt verified OK: examples/developer-trial/.aria/receipts/turn-20270102-demo.json (turn turn-20270102-demo)
```

`aria receipt verify --json` returns `"ok": true` when every recorded file hash
still matches the workspace file. Edit `hello.py` and the same command fails.

The sample JSON is
[`examples/developer-trial/.aria/receipts/turn-20270102-demo.json`](../examples/developer-trial/.aria/receipts/turn-20270102-demo.json).
After a live turn, use `aria receipt latest` and `aria receipt verify` in that
project.

## 4. CI review gating

Native `aria review` / `aria-code review` inspects a git diff with the built-in
reviewer and can fail the process with `--fail-on P1`.

Reproduce the dated sample (**2027-01-02**) in a throwaway repository:

```bash
demo=$(mktemp -d)
cd "$demo"
git init -q
git checkout -q -b main
printf 'def add(a, b):\n    return a + b\n' > calc.py
git add calc.py
git -c user.name='demo' -c user.email='demo@example.invalid' commit -q -m 'baseline add()'
git checkout -q -b trial
printf 'def add(a, b):\n    return a + b\n\ndef mul(a, b):\n    return a * b\n' > calc.py
git add calc.py
git -c user.name='demo' -c user.email='demo@example.invalid' commit -q -m 'add mul()'
aria-code review --base main --fail-on P1
```

Captured output from that fixture on 2027-01-02:

```text
### Native Rust `/review` — ✓ Approved
- Target: changes against main · 1 files · +3 −0
- No static or security findings.
```

Exit code `0` means nothing at or above P1. Exit code `1` means a finding at or
above the threshold. `--json` prints the same report as structured JSON
(`target`, `verdict`, `files`, `added`, `removed`, `findings`).

On a real pull request, fetch history first (`fetch-depth: 0` in GitHub Actions)
so `--base main` can find the merge base. See [code review](code-review.md) and
[safety notes](aria-code-safety.md).
