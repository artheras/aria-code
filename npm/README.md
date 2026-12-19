# @artheras/aria-code

**Open-source terminal-first AI coding agent, MCP server, and context-hygiene proxy — built with Rust (`aria-native`) and Go (`aria-runtime`).**

- **Coding & CI Code Review**: Read, search, edit, test, and run prioritised P0–P3 code reviews (`aria-code review --base main --fail-on P1`).
- **Context-Hygiene Proxy & Handoff**: Guard Claude Code, Cursor, Cline, and OpenAI/Anthropic clients against context rot via `aria-native proxy` and `aria-native handoff save|load`.
- **MCP Server**: Expose workspace tools, verification proofs, and read-only SQL over stdio/HTTP with `aria-native mcp-serve`.
- **Financial Analysis & 3PL Logistics**: Deterministic DCF/WACC/Monte Carlo VaR, native `.xlsx`/`.pptx`/`.docx` deliverables, and tenant-isolated 3PL logistics operations.

## Install

```bash
npm install -g @artheras/aria-code
# or run without installing:
npx @artheras/aria-code --help
```

Python users (note: pin `>=0.170.0` to avoid legacy 4.x):

```bash
pip install "aria-code>=0.170.0"
```

## Links

- GitHub Repository: https://github.com/artheras/aria-code
- Documentation: https://artheras.github.io/aria-code/
- Issues: https://github.com/artheras/aria-code/issues

## Verify a historical GitHub Actions result

`aria-code ci-check --target FILE --text` uses your existing GitHub CLI
(`gh`) login. The command reads one explicitly selected run attempt and never
triggers CI. See [the target format and exit codes](https://github.com/artheras/aria-code/blob/main/docs/ci-check.md).
