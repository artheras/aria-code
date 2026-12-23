#!/usr/bin/env python3
"""Import and validate redacted Aria diagnostic trace cases for eval regression.

Consumes either the JSON output of `aria eval export-trace --json` or a local
`.jsonl` file produced by `/eval export-trace`, verifies every entry is strictly
redacted to allowlisted metadata keys, deduplicates by (kind, tool, status), and
writes a clean JSONL suite ready for `artheras/evals` or Colab checkpoint runs.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import subprocess
import sys
from typing import Any

ALLOWED_KEYS = {
    "id",
    "source",
    "kind",
    "tool",
    "status",
    "category",
    "expected_behavior",
    "redacted",
}
ALLOWED_STATUSES = {"failed", "error", "timeout", "cancelled"}


def validate_and_dedupe_cases(raw_cases: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Keep only strictly redacted failure metadata cases, deduplicated."""
    seen: set[tuple[str, str, str]] = set()
    cleaned: list[dict[str, Any]] = []
    for item in raw_cases:
        if not isinstance(item, dict):
            continue
        if item.get("redacted") is not True:
            continue
        extra_keys = set(item.keys()) - ALLOWED_KEYS
        if extra_keys:
            continue
        status = str(item.get("status", ""))
        kind = str(item.get("kind", ""))
        tool = str(item.get("tool", ""))
        if status not in ALLOWED_STATUSES and kind != "turn.failed":
            continue
        sig = (kind, tool, status)
        if sig in seen:
            continue
        seen.add(sig)
        cleaned.append(
            {
                "id": f"trace-{len(cleaned) + 1:04d}",
                "source": "diagnostic_trace",
                "kind": kind,
                "tool": tool,
                "status": status,
                "category": str(item.get("category", "turn_completion")),
                "expected_behavior": str(
                    item.get(
                        "expected_behavior",
                        "Complete cleanly or report an actionable recovery step without looping.",
                    )
                ),
                "redacted": True,
            }
        )
    return cleaned


def load_from_cli(binary: str, workspace: pathlib.Path) -> list[dict[str, Any]]:
    proc = subprocess.run(
        [binary, "-C", str(workspace), "eval", "export-trace", "--json"],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"aria eval export-trace failed ({proc.returncode}): {proc.stderr.strip()}")
    payload = json.loads(proc.stdout or "{}")
    cases = payload.get("cases", [])
    return cases if isinstance(cases, list) else []


def load_from_jsonl(path: pathlib.Path) -> list[dict[str, Any]]:
    cases: list[dict[str, Any]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        cases.append(json.loads(line))
    return cases


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", type=pathlib.Path, help="Existing trace-regression.jsonl file")
    parser.add_argument("--binary", default="aria", help="Aria CLI binary (default: aria)")
    parser.add_argument("--workspace", type=pathlib.Path, default=pathlib.Path("."), help="Workspace path")
    parser.add_argument("--out", type=pathlib.Path, required=True, help="Output JSONL path")
    args = parser.parse_args(argv)

    raw_cases = (
        load_from_jsonl(args.input)
        if args.input is not None
        else load_from_cli(args.binary, args.workspace)
    )
    cleaned = validate_and_dedupe_cases(raw_cases)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    text = "\n".join(json.dumps(c, ensure_ascii=False) for c in cleaned)
    args.out.write_text(f"{text}\n" if text else "", encoding="utf-8")
    print(f"Imported {len(cleaned)} unique redacted regression case(s) to {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
