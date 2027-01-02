# @artheras/aria-code

**Open-source (Apache-2.0) terminal coding agent.** The default loop asks before each file write and command, writes a per-turn receipt, runs local Ollama or LM Studio models, and can fail CI with `aria-code review --base main --fail-on P1`.

- **Coding & CI Code Review**: Read, search, edit, test, and run prioritised P0–P3 code reviews (`aria-code review --base main --fail-on P1`).
- **Receipts**: Each active turn writes `.aria/receipts/<turn_id>.json`; check it with `aria receipt verify`.
- **Context-Hygiene Proxy & Handoff**: Guard Claude Code, Cursor, Cline, and OpenAI/Anthropic clients against context rot via `aria proxy` and `aria handoff save|load`.
- **MCP Server**: Expose workspace tools, verification proofs, and read-only SQL over stdio/HTTP with `aria mcp-serve`.
- **Optional domain tools**: Finance, document export, and 3PL logistics workflows remain available after the coding loop.

`aria` and `aria-code` launch the same CLI.

## Install

```bash
npm install -g @artheras/aria-code
# or run without installing:
npx @artheras/aria-code --help
```

Python users: keep the `<4` upper bound so pip does not select the historical 4.x line, and prefer the current 0.172.0 release:

```bash
pip install "aria-code>=0.172.0,<4"
```

## Links

- GitHub Repository: https://github.com/artheras/aria-code
- Documentation: https://artheras.github.io/aria-code/
- Issues: https://github.com/artheras/aria-code/issues

## Verify a historical GitHub Actions result

`aria-code ci-check --target FILE --text` uses your existing GitHub CLI
(`gh`) login. The command reads one explicitly selected run attempt and never
triggers CI. See [the target format and exit codes](https://github.com/artheras/aria-code/blob/main/docs/ci-check.md).
