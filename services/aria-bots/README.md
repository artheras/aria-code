# aria-bots

Aria's chat bots, split out of the Python core:

| Module | What it is |
| --- | --- |
| `aria_bots.feishu_bot` | Feishu (Lark) bot: commands, chat, approval cards, attachments |
| `aria_bots.telegram_bot` | Telegram long-polling client |
| `aria_bots.relay_client` | Connects to the Go relay and hands Feishu events to the bot |
| `aria_bots.channels` | Conversation store (chat ↔ shipper binding), approvals, shipper digests |
| `aria_bots.erp_logistics` | Logistics MCP server (`aria-logistics-mcp`): freight analysis, carrier scoring, and inventory policy scoped per shipper (`ARIA_OWNER_SCOPE`), using `erp-service` when installed or the built-in deterministic `aria_bots.logistics_builtin` engine out of the box |
| `aria_bots.engine` | Runs a chat turn on `aria-runtime stream` |
| `aria_bots.market` | `/price`, `/brief`, `/alert`, `/alerts`, `/status` through `aria-runtime daemon` |

The package does not import `aria_code`. Until the Python core is removed,
`aria_code` keeps shims at the old paths (`aria_feishu_bot`,
`aria_code.apps.channels.conversation`, `aria_code.tools.logistics_*`, …) and
its wheel ships `aria_bots` too, so existing deployments keep working.

## How a chat turn runs

The bot runs `aria-runtime stream` (the Go engine) in `~/.aria/bots/workspace`
and reads its JSONL until `turn.completed`:

- **Engine:** `ARIA_RUNTIME`, else `aria-runtime` on `PATH`. The image carries
  one. Without an engine the bot falls back to `aria_cli.py -p` while aria-code
  still ships it.
- **Approvals:** the turn is headless, so a tool that needs approval is
  refused. `ARIA_BOT_ALLOW_TOOLS=web_fetch,...` grants named tools.
- **Logistics tools:** the bot registers `aria-logistics-mcp` through
  `ARIA_MCP_EXTRA_CONFIG` (`~/.aria/bots/mcp_servers.json`, rewritten each
  turn). The user's own `mcp_servers.json` is untouched, and an entry of the
  same name there wins.
- **Shipper scope:** a chat bound to a shipper (`/owner ACME`) runs its turn
  with `ARIA_OWNER_SCOPE=ACME`. The engine passes its environment to the MCP
  server, and `logistics.tenancy` refuses anything else. The model cannot lift
  it.
- **Files:** the MCP server reads `file_path` only inside
  `ARIA_LOGISTICS_DATA_DIR`. If that isn't set, it takes inline records only.

The model and provider are whatever the engine is configured with
(`~/.aria/config.json`, or `ARIA_HOME`).

## Run

```bash
pip install -e services/aria-bots
aria-relay-client                     # or: python -m aria_bots.relay_client
python -m aria_bots.feishu_bot 8888   # standalone webhook server
```

or, from the repository root:

```bash
docker build -f services/aria-bots/Dockerfile -t aria-bots .
```

Credentials come from the environment (or `~/.aria/.env`): `ARIA_RELAY_URL`,
`ARIA_RELAY_CLIENT_ID`/`ARIA_RELAY_CLIENT_TOKEN` (or a one-time
`ARIA_RELAY_BIND_CODE`), `FEISHU_APP_ID`, `FEISHU_APP_SECRET`,
`FEISHU_VERIFICATION_TOKEN`/`FEISHU_ENCRYPT_KEY`, `FEISHU_ALLOWED_USER_IDS`.

## Market commands

`/price`, `/brief`, `/alert add`, `/alerts` and `/status` run `aria-runtime
daemon quote|once|alert|status`. Quotes come from financial-service. Alerts go
into the same `daemon.db` (`ARIA_DAEMON_DIR`, else `~/.aria`) that a running
`aria-runtime daemon` watches and notifies from. `/report SYMBOL` is an engine
turn that uses the financial-service tools. `/screen` is gone: it was the
Python daemon's A-share screener, which has no replacement.

## Telegram

```bash
TELEGRAM_BOT_TOKEN=... TELEGRAM_ALLOWED_IDS=123,456 aria-telegram-bot
```

It has the same market commands, plus `/report` and free text through the
engine. An empty `TELEGRAM_ALLOWED_IDS` refuses every chat. The Python daemon
also answers with this handler while it still starts the Telegram bot, so run
only one of them per token.

## Removed

`/screen` (the Python A-share screener), `/football`, `/swarm`, and the
yfinance commodity and market-snapshot shortcuts. The engine answers those
questions with the financial-service tools.

## Session compatibility

The container carries the Go runtime and a small `aria-session-history` Rust
helper for legacy saved conversations. The helper uses the same `aria-session`
library as the native CLI. Restoring legacy or cached history needs no external conversion
service; tools in saved history are not replayed.

The helper also recognizes external ChatGPT, Claude Code and Codex text exports
for `/import`. The Go host retains read authorization and saves a new independent
session; foreign checkpoint metadata does not become local write authority.

Conversation undo, regeneration and fork also use the helper's Rust plans. The
host retains state commits, fresh fork IDs, model requests and file restoration.
