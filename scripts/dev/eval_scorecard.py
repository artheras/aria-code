"""Render a unified Markdown or JSON comparison scorecard from Aria eval result JSON files.

Usage:
    python3 scripts/dev/eval_scorecard.py run_a.json run_b.json
    python3 scripts/dev/eval_scorecard.py --format json --out scorecard.json run_a.json
"""

from __future__ import annotations

import argparse
import json
from collections import Counter
from pathlib import Path
from typing import Any


def classify_failure(entry: dict[str, Any]) -> str:
    """Bucket a failed eval entry into a coarse diagnostic category."""
    if entry.get("passed"):
        return "pass"
    tail = str(entry.get("agent_tail") or "")
    err = str(entry.get("verify_error") or "")
    combined = f"{tail}\n{err}".lower()
    if "timeout" in combined or entry.get("agent_rc") == -1:
        return "timeout"
    if "indentationerror" in combined or "syntaxerror" in combined:
        return "syntax_error"
    if "jsondecodeerror" in combined or "invalid json" in combined:
        return "invalid_json"
    if "filenotfounderror" in combined or "no such file or directory" in combined:
        return "missing_file"
    if "non_manifold" in combined or "watertight" in combined or "boundary_edges" in combined:
        return "mesh_invalid"
    if "assertionerror" in combined or "assert " in combined:
        return "assertion_failed"
    return "other"


def summarize_run(path: Path, payload: dict[str, Any]) -> dict[str, Any]:
    """Compute aggregate metrics for a single eval result file."""
    results = list(payload.get("results") or [])
    total = int(payload.get("total") if payload.get("total") is not None else len(results))
    passed = int(
        payload.get("passed")
        if payload.get("passed") is not None
        else sum(1 for r in results if r.get("passed"))
    )
    elapsed_vals = [float(r["elapsed_s"]) for r in results if isinstance(r.get("elapsed_s"), (int, float))]
    avg_elapsed = round(sum(elapsed_vals) / len(elapsed_vals), 2) if elapsed_vals else 0.0
    total_elapsed = round(sum(elapsed_vals), 2) if elapsed_vals else 0.0
    categories = Counter(classify_failure(r) for r in results if not r.get("passed"))
    label = str(payload.get("model") or path.stem)
    if path.stem and path.stem not in label:
        label = f"{label} ({path.stem})"
    return {
        "label": label,
        "model": str(payload.get("model") or "unknown"),
        "source": str(path),
        "passed": passed,
        "total": total,
        "pass_rate_pct": round((passed / total) * 100.0, 1) if total else 0.0,
        "avg_elapsed_s": avg_elapsed,
        "total_elapsed_s": total_elapsed,
        "failures": dict(sorted(categories.items())),
        "tasks": {
            str(r.get("id") or f"task_{i}"): {
                "passed": bool(r.get("passed")),
                "elapsed_s": r.get("elapsed_s"),
                "category": classify_failure(r),
            }
            for i, r in enumerate(results)
        },
    }


def build_scorecard(paths: list[Path]) -> dict[str, Any]:
    if not paths:
        raise ValueError("at least one eval result JSON file is required")
    runs: list[dict[str, Any]] = []
    all_task_ids: list[str] = []
    seen: set[str] = set()
    for p in paths:
        payload = json.loads(p.read_text(encoding="utf-8"))
        if not isinstance(payload, dict):
            raise ValueError(f"{p}: expected a JSON object")
        summary = summarize_run(p, payload)
        runs.append(summary)
        for tid in summary["tasks"]:
            if tid not in seen:
                seen.add(tid)
                all_task_ids.append(tid)
    return {"runs": runs, "task_ids": all_task_ids}


def render_markdown(scorecard: dict[str, Any]) -> str:
    runs = scorecard["runs"]
    task_ids = scorecard["task_ids"]
    lines = [
        "# Aria Eval Scorecard",
        "",
        "| Run / Model | Pass Rate | Passed / Total | Avg Time (s) | Total Time (s) | Failure Breakdown |",
        "|---|---:|---:|---:|---:|---|",
    ]
    for r in runs:
        fail_str = (
            ", ".join(f"{k}={v}" for k, v in r["failures"].items())
            if r["failures"]
            else "none"
        )
        lines.append(
            f"| `{r['label']}` | {r['pass_rate_pct']:.1f}% | {r['passed']} / {r['total']} | "
            f"{r['avg_elapsed_s']:.2f} | {r['total_elapsed_s']:.2f} | {fail_str} |"
        )
    if task_ids:
        lines.extend(["", "## Per-Task Matrix", ""])
        header = "| Task | " + " | ".join(f"`{r['label']}`" for r in runs) + " |"
        sep = "|---|" + "|".join(":---:" for _ in runs) + "|"
        lines.extend([header, sep])
        for tid in task_ids:
            cells = []
            for r in runs:
                info = r["tasks"].get(tid)
                if not info:
                    cells.append("—")
                elif info["passed"]:
                    cells.append("PASS")
                else:
                    cells.append(f"FAIL ({info['category']})")
            lines.append(f"| `{tid}` | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", nargs="+", type=Path, help="Eval result JSON files")
    parser.add_argument(
        "--format",
        choices=("markdown", "json"),
        default="markdown",
        help="Output format (default: markdown)",
    )
    parser.add_argument("--out", type=Path, default=None, help="Optional output file path")
    args = parser.parse_args(argv)

    scorecard = build_scorecard(args.inputs)
    output = (
        json.dumps(scorecard, indent=2, ensure_ascii=False) + "\n"
        if args.format == "json"
        else render_markdown(scorecard)
    )
    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(output, encoding="utf-8")
    else:
        print(output, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
