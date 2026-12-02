# Cross-Platform Context Hygiene & Anti-Context-Rot Guide

`aria-code` ships a standalone **Context Hygiene Engine** in `aria-native` so both `aria-code` users and users of **Claude Code, Cursor, Windsurf, Cline, Roo Code, Continue, Cherry Studio, or custom OpenAI/Anthropic clients** can stop AI models from degrading in long conversations ("context rot").

---

## 1. Local Transparent Proxy (`aria-native proxy`)

Point any OpenAI- or Anthropic-compatible client at `aria-native proxy`. Before forwarding requests upstream, the proxy:

- **Evicts stale tool results**: Earlier `read_file` / `Read` outputs superseded by later edits or re-reads, and duplicate `run_command` / `Bash` / `search_code` / `Grep` logs, are collapsed into 1-line pointers while keeping the latest ground-truth output intact.
- **Compacts bloated middle turns safely**: When estimated tokens exceed `--max-tokens` (default `24000`), older middle turns are summarized with a preserved `[Working Set]` (edited files and latest error snippets) without ever splitting `tool_calls`/`tool` or `tool_use`/`tool_result` pairs.
- **Streams SSE in real time**: `text/event-stream` responses are piped directly without buffering lag, and responses include `X-Aria-Evicted-Stale` and `X-Aria-Compacted` diagnostic headers.

### Start the proxy

```bash
# For OpenAI-compatible clients (Cline, Roo Code, Continue, Cherry Studio, etc.)
aria-native proxy \
  --listen 127.0.0.1:8787 \
  --upstream https://api.openai.com/v1 \
  --max-tokens 24000 \
  --keep-recent 8
```

```bash
# For Claude Code / Anthropic SDK clients
aria-native proxy \
  --listen 127.0.0.1:8787 \
  --upstream https://api.anthropic.com/v1

# Then in another shell:
ANTHROPIC_BASE_URL=http://127.0.0.1:8787 claude
```

Health check:

```bash
curl http://127.0.0.1:8787/health
```

---

## 2. Clean-Slate Cross-Platform Handoff via MCP (`aria-native mcp-serve`)

When a long chat session accumulates too much noise—or when you want to move mid-task from **Cursor → Claude Code** or **Claude Code → `aria-code`**—use `aria-native mcp-serve` to anchor your working state into `.aria/handoffs/latest.json` and resume in a fresh turn-1 context window.

### Configure in Cursor / Claude Code / Antigravity

```json
{
  "mcpServers": {
    "aria-context": {
      "command": "aria-native",
      "args": ["mcp-serve", "--allow-write"]
    }
  }
}
```

### Workflow

1. **Before closing a bloated session**, ask the agent to call `save_context_handoff` with `goal`, `decisions`, `verified_facts`, `modified_files`, `open_issues`, `next_steps`, and `source_platform`.
2. **Open a brand-new chat window** (on the same or another IDE/agent) and ask it to call `get_clean_handoff`.
3. `get_clean_handoff` merges the saved handoff bundle with **live `git` branch / `git status --short` / `git diff --stat` / `.aria/proofs/latest.json` state** and returns a crisp `handoff_prompt` so the new session starts at full clarity.

---

## 3. Multi-User HTTP MCP + OAuth 2.1 (PKCE) Gateway

When exposing `aria-native mcp-serve --http 127.0.0.1:8790` to external web clients (e.g., ChatGPT / Claude Web connectors) with `ARIA_MCP_BEARER_TOKEN` set, the HTTP server also exposes OAuth 2.1 (`S256` PKCE) endpoints:

- `GET /.well-known/oauth-authorization-server`
- `GET|POST /oauth/authorize` (`code_challenge_method=S256`)
- `POST /oauth/token` (`grant_type=authorization_code`, `code_verifier` verified against SHA-256 challenge)

---

## 4. Terminal CLI Handoff (`aria-native handoff`)

For web chat clients without MCP (e.g., ChatGPT Web, Claude Web, Gemini Web), export or reload clean-slate handoffs directly from the terminal:

```bash
# Save current goal, decisions, and live git state
aria-native handoff save --goal "Finish OAuth PKCE" --platform claude-web --decision "Use S256"

# Print high-signal Markdown prompt (pipe to clipboard)
aria-native handoff load | pbcopy
```


