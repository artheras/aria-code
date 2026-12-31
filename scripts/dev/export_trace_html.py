"""Export an Aria execution journal (JSON) or event stream (JSONL) to a self-contained HTML trace viewer.

Usage:
    python3 scripts/dev/export_trace_html.py trace.jsonl --out trace.html
    python3 scripts/dev/export_trace_html.py execution.json --out trace.html
"""

from __future__ import annotations

import argparse
import html
import json
from pathlib import Path
from typing import Any


def load_events(path: Path) -> list[dict[str, Any]]:
    raw = path.read_text(encoding="utf-8").strip()
    if not raw:
        return []
    if path.suffix.lower() == ".jsonl":
        events = []
        for line in raw.splitlines():
            line = line.strip()
            if not line:
                continue
            item = json.loads(line)
            if isinstance(item, dict):
                events.append(item)
        return events
    payload = json.loads(raw)
    if isinstance(payload, list):
        return [x for x in payload if isinstance(x, dict)]
    if isinstance(payload, dict):
        for key in ("events", "steps", "trace", "entries"):
            val = payload.get(key)
            if isinstance(val, list):
                return [x for x in val if isinstance(x, dict)]
        return [payload]
    raise ValueError(f"{path}: unsupported JSON shape")


def summarize_events(events: list[dict[str, Any]]) -> dict[str, Any]:
    tool_events = 0
    subagent_events = 0
    failed = 0
    total_ms = 0
    max_ms = 0
    for ev in events:
        etype = str(ev.get("type") or ev.get("event") or ev.get("kind") or "event")
        if etype.startswith("tool."):
            tool_events += 1
        if etype.startswith("subagent."):
            subagent_events += 1
        if ev.get("ok") is False or ev.get("status") in ("failed", "error") or ev.get("phase") == "failed":
            failed += 1
        ms = ev.get("duration_ms")
        if isinstance(ms, (int, float)) and ms > 0:
            val = int(ms)
            total_ms += val
            if val > max_ms:
                max_ms = val
    return {
        "count": len(events),
        "tool_events": tool_events,
        "subagent_events": subagent_events,
        "failed": failed,
        "total_duration_ms": total_ms,
        "max_duration_ms": max_ms,
    }


def render_trace_html(title: str, events: list[dict[str, Any]]) -> str:
    stats = summarize_events(events)
    max_ms = max(stats["max_duration_ms"], 1)
    rows: list[str] = []
    for idx, ev in enumerate(events, start=1):
        etype = str(ev.get("type") or ev.get("event") or ev.get("kind") or "event")
        label = str(ev.get("tool") or ev.get("role") or ev.get("name") or "")
        phase = str(ev.get("phase") or ev.get("status") or ("ok" if ev.get("ok") is True else ""))
        ms = ev.get("duration_ms")
        ms_val = int(ms) if isinstance(ms, (int, float)) and ms >= 0 else None
        bar_pct = round((ms_val / max_ms) * 100.0, 1) if ms_val is not None else 0.0
        is_fail = ev.get("ok") is False or phase in ("failed", "error", "cancelled")
        cls = "row fail" if is_fail else "row"
        badge_cls = "badge fail" if is_fail else ("badge sub" if etype.startswith("subagent.") else "badge")
        payload = html.escape(json.dumps(ev, indent=2, ensure_ascii=False))
        label_html = f'<span class="label">{html.escape(label)}</span>' if label else ""
        phase_html = f'<span class="phase">{html.escape(phase)}</span>' if phase else ""
        ms_html = f"{ms_val} ms" if ms_val is not None else "—"
        rows.append(
            f'<div class="{cls}">'
            f'<div class="meta"><span class="idx">#{idx}</span>'
            f'<span class="{badge_cls}">{html.escape(etype)}</span>'
            f'{label_html}{phase_html}'
            f'<span class="ms">{ms_html}</span></div>'
            f'<div class="bar-track"><div class="bar" style="width:{bar_pct}%"></div></div>'
            f'<details><summary>payload</summary><pre>{payload}</pre></details>'
            f'</div>'
        )
    body_rows = "\n".join(rows) if rows else '<p class="empty">No trace events found.</p>'
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>{html.escape(title)}</title>
<style>
  body {{ margin: 0; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; background: #0a0a0c; color: #e8e8ec; padding: 24px; }}
  h1 {{ margin: 0 0 12px; font-size: 18px; font-weight: 600; }}
  .stats {{ display: flex; flex-wrap: wrap; gap: 12px; margin-bottom: 20px; font-size: 13px; }}
  .stat {{ background: #141418; border: 1px solid #26262e; border-radius: 6px; padding: 8px 12px; }}
  .row {{ background: #121216; border: 1px solid #24242c; border-radius: 6px; padding: 10px 12px; margin-bottom: 8px; }}
  .row.fail {{ border-color: #7a2d36; }}
  .meta {{ display: flex; flex-wrap: wrap; align-items: center; gap: 8px; font-size: 12px; }}
  .idx {{ color: #8c8c9a; }}
  .badge {{ background: #1e2d3f; color: #9ad1ff; padding: 2px 6px; border-radius: 4px; }}
  .badge.sub {{ background: #2a213d; color: #d3b8ff; }}
  .badge.fail {{ background: #3f1d24; color: #ff99a8; }}
  .label {{ color: #f4f4f6; font-weight: 600; }}
  .phase {{ color: #a7f3d0; }}
  .ms {{ margin-left: auto; color: #b4b4c0; }}
  .bar-track {{ height: 4px; background: #1f1f26; border-radius: 2px; margin-top: 8px; overflow: hidden; }}
  .bar {{ height: 100%; background: #4f9cf9; }}
  .row.fail .bar {{ background: #ef4444; }}
  details {{ margin-top: 6px; font-size: 11px; color: #9a9aa8; }}
  pre {{ background: #0d0d10; border: 1px solid #202028; padding: 8px; border-radius: 4px; overflow-x: auto; color: #d6d6de; }}
  .empty {{ color: #8c8c9a; }}
</style>
</head>
<body>
  <h1>{html.escape(title)}</h1>
  <div class="stats">
    <div class="stat">Events: {stats['count']}</div>
    <div class="stat">Tool events: {stats['tool_events']}</div>
    <div class="stat">Subagent events: {stats['subagent_events']}</div>
    <div class="stat">Failed: {stats['failed']}</div>
    <div class="stat">Total duration: {stats['total_duration_ms']} ms</div>
  </div>
  {body_rows}
</body>
</html>
"""


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path, help="Execution journal (.json) or event stream (.jsonl)")
    parser.add_argument("--out", type=Path, required=True, help="Output HTML path")
    parser.add_argument("--title", default=None, help="Optional HTML page title")
    args = parser.parse_args(argv)

    events = load_events(args.input)
    title = args.title or f"Aria Trace — {args.input.name}"
    html_out = render_trace_html(title, events)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(html_out, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
