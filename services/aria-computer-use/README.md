# Aria Computer Use (TypeScript / Playwright MCP)

First-class Node.js/TypeScript stdio MCP browser automation server for Aria Code, Claude Code, and Codex — zero Python runtime required.

## Capabilities (17 MCP Tools)
- **Observation & Navigation**: `browser_capabilities`, `browser_open`, `browser_observe` (Shadow DOM + same-origin iframe piercing, Set-of-Marks + virtual cursor HUD, optional compact AXTree snapshot), `browser_scroll`, `browser_wait`, `browser_hover`, `browser_history`, `browser_tabs`
- **Human-Approved Mutations**: `browser_click`, `browser_fill`, `browser_press` (including `Meta/Control+a/c/v/z` chords), `browser_select`, `browser_upload` (confined to `ARIA_COMPUTER_UPLOAD_DIR`), `browser_drag`, `browser_batch` (1..10 steps under one native approval dialog)
- **Approval Modes**: `ARIA_COMPUTER_APPROVAL_MODE=strict` (default: prompt per mutation) or `tiered` (bounded low-risk session budget on already-approved origins; sensitive actions, password fields, navigation, and uploads always require explicit native approval).
- **Diagnostics & Recording**: `browser_export_recording`, `browser_close`, plus automatic console error, HTTP 4xx/5xx, and prompt-injection warnings.

## Quick Start

```bash
cd services/aria-computer-use
npm install
npx playwright install chromium
npm run build
npm test
```

Set `ARIA_COMPUTER_ORIGINS="https://example.com,http://localhost:3000"` in your host environment before starting.

### Verified clicks and isolated browser capture

- Supply `expect_visible_text` with `browser_click` to wait up to 3.5 seconds for a **new, uniquely visible exact text** in the main page. The receipt separates `verified` from `unconfirmed` and retains the post-click observation. Never automatically replay an unconfirmed action. This verifies a visible UI outcome, not a backend transaction.
- To record an explicitly authorized local demo, set `ARIA_COMPUTER_CAPTURE_DIR` on the **host** and install Playwright Chromium and FFmpeg. Capture requires a single literal loopback origin, an isolated fresh profile, and no downloads. The recorder blocks requests outside that origin and disables uploads and new tabs. It records browser content only, not the desktop, and closes after six minutes. `browser_close` finalizes the local WebM and returns the recording receipt. This is distinct from the existing screenshot trail export. Do not use recording mode on local pages containing private data.
- For text-only models, set `ARIA_COMPUTER_TEXT_ONLY=1`; the MCP response keeps semantic observations, while suppressing screenshot attachments. The local video is independent of what the model receives.

### Form verification and latency

`browser_fill` compares the live field value to the requested text after a short settle period, including Unicode, spaces, and line breaks (normalizing CRLF to LF). The receipt is value-free and scopes verification to the visible UI field: it does not imply backend persistence. A mismatch, detached field, or ambiguous dispatch is `unconfirmed`; observe the current UI before making another change. Known-sensitive fields do not return a full post-fill observation, cannot be filled while recording, and must be handled individually rather than through a batch.

A click without a postcondition is `dispatched`, not `verified`. A batch stops on a navigation, ambiguous dispatch, or failed field readback before any later step. The Go runtime carries the structured receipt into its tool event and delivery report; a successful protocol call is not a successful UI outcome.

Run `npm run bench:form -- 50` after installing Playwright Chromium. Optionally set `ARIA_COMPUTER_TEXT_ONLY=1` in the environment to isolate semantic operation latency. The local fixture is read-only outside the disposable browser profile. Output separates preflight, approval, dispatch, verification, observation and tool round-trip using a monotonic timer, with P50/P95/P99 for each. This is a warm headless browser benchmark: it does not time model inference, human approval, remote networks, or native desktop input. The CI matrix uses the same browser suite and reports its samples without enforcing a hardware-independent latency threshold.

### Read-only acceptance checks

Use `browser_verify` with a fresh observation, one unique **visible scope** and up to eight bounded checks. It supports exact editable-field value comparison, rendered text present/absent, and hidden elements. A blank, missing or hidden scope cannot pass an absence check. The service returns a value-free indexed receipt (also surfaced by the Aria Code runtime); it does not return the expected or actual field values. Password and one-time-code fields cannot be probed. To test persistence, reload and reopen the edited view before checking it. To test visitor privacy, use the visitor view and an independently isolated profile. A UI receipt alone does not prove backend privacy or publication status.
