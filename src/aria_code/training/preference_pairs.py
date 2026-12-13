"""DPO preference-pair builder for Aria routing and eval trajectories.

Pairs verified passing runs (``chosen``) with failed runs (``rejected``) for
the same prompt/task, enforcing strict split isolation, privacy filtering, and
exposure caps so preference tuning obeys the same backtest discipline as SFT.
"""

from __future__ import annotations

import argparse
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path
from typing import Optional

from aria_code.training.sft_dataset import (
    DEFAULT_HOLDOUT,
    load_tasks,
    load_trajectories,
    split_of,
    to_example,
    why_excluded,
)
from aria_code.training.trajectory_dataset import ROUTING_SYSTEM, residual_secret

TRAIN_SPLITS = ("train", "validation")
DEFAULT_MAX_PAIRS_PER_KEY = 3


def _load_jsonl(path: Path) -> list[dict]:
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            try:
                obj = json.loads(line)
                if isinstance(obj, dict):
                    rows.append(obj)
            except ValueError:
                continue
    return rows


def _tool_names(item: dict) -> list[str]:
    return [str(step.get("tool") or "") for step in (item.get("tools") or []) if isinstance(step, dict)]


def _routing_answer(item: dict) -> str:
    return json.dumps({"tools": _tool_names(item)}, ensure_ascii=False)


def build_routing_pairs(
    positives: list[dict],
    negatives: list[dict],
    *,
    max_pairs_per_key: int = DEFAULT_MAX_PAIRS_PER_KEY,
) -> dict:
    """Pair passing and failing routing runs sharing split and normalized request."""
    drops: Counter = Counter()
    pairs: dict[str, list[dict]] = {split: [] for split in TRAIN_SPLITS}
    neg_by_key: dict[tuple[str, str], list[dict]] = defaultdict(list)

    for neg in negatives:
        split = str(neg.get("split") or "")
        if split not in TRAIN_SPLITS:
            drops["holdout_or_unknown_split"] += 1
            continue
        if residual_secret(neg):
            drops["residual_secret"] += 1
            continue
        req = str(neg.get("request") or "").strip().lower()
        if not req:
            drops["no_request"] += 1
            continue
        neg_by_key[(split, req)].append(neg)

    seen: set[tuple[str, str, tuple[str, ...], tuple[str, ...]]] = set()
    per_key: Counter = Counter()

    for pos in positives:
        split = str(pos.get("split") or "")
        if split not in TRAIN_SPLITS:
            drops["holdout_or_unknown_split"] += 1
            continue
        if residual_secret(pos):
            drops["residual_secret"] += 1
            continue
        req = str(pos.get("request") or "").strip().lower()
        if not req:
            drops["no_request"] += 1
            continue
        pos_tools = tuple(_tool_names(pos))
        if not pos_tools:
            drops["no_tools"] += 1
            continue
        for neg in neg_by_key.get((split, req), []):
            neg_tools = tuple(_tool_names(neg))
            if not neg_tools:
                drops["no_tools"] += 1
                continue
            if pos_tools == neg_tools:
                drops["identical_tools"] += 1
                continue
            sig = (split, req, pos_tools, neg_tools)
            if sig in seen:
                drops["duplicate"] += 1
                continue
            if per_key[(split, req)] >= max_pairs_per_key:
                drops["per_key_cap"] += 1
                continue
            seen.add(sig)
            per_key[(split, req)] += 1
            pairs[split].append({
                "kind": "routing",
                "split": split,
                "system": ROUTING_SYSTEM,
                "prompt": pos["request"],
                "chosen": _routing_answer(pos),
                "rejected": _routing_answer(neg),
                "chosen_outcome": pos.get("outcome", "success"),
                "rejected_outcome": neg.get("outcome", "failure"),
            })
    return {"splits": pairs, "drops": drops}


def build_eval_pairs(
    trajectories_root: Path,
    suites_root: Path,
    *,
    holdout: tuple[str, ...] = DEFAULT_HOLDOUT,
    max_pairs_per_task: int = DEFAULT_MAX_PAIRS_PER_KEY,
    system: str = "",
) -> dict:
    """Pair verified passing and failing eval trajectories for the same task_id."""
    drops: Counter = Counter()
    pairs: dict[str, list[dict]] = {split: [] for split in TRAIN_SPLITS}
    tasks = load_tasks(suites_root)
    by_task: dict[str, dict[str, list]] = defaultdict(lambda: {"pass": [], "fail": []})
    system = system or (
        "You are Aria, an AI agent for coding, financial analysis and logistics "
        "operations. Read the workspace first, compute every number with code from "
        "named data, keep each client's data apart, and check your work before you finish."
    )

    for traj in load_trajectories(trajectories_root):
        info = tasks.get(traj.task_id)
        reason = why_excluded(traj, info, holdout)
        if reason is None:
            by_task[traj.task_id]["pass"].append(traj)
        elif reason.startswith("outcome ") or reason == "its own checks failed":
            if traj.outcome.get("outcome") in ("fail", "error") or reason == "its own checks failed":
                by_task[traj.task_id]["fail"].append(traj)
            else:
                drops[reason] += 1
        else:
            drops[reason] += 1

    for task_id, bucket in sorted(by_task.items()):
        split = split_of(task_id)
        if split not in TRAIN_SPLITS:
            drops["holdout_or_unknown_split"] += 1
            continue
        if not bucket["pass"] or not bucket["fail"]:
            continue
        count = 0
        for pos in bucket["pass"]:
            pos_ex = to_example(pos, system)
            pos_sig = json.dumps(pos_ex["contents"], sort_keys=True, ensure_ascii=False)
            for neg in bucket["fail"]:
                if count >= max_pairs_per_task:
                    drops["per_task_cap"] += 1
                    break
                neg_ex = to_example(neg, system)
                neg_sig = json.dumps(neg_ex["contents"], sort_keys=True, ensure_ascii=False)
                if pos_sig == neg_sig:
                    drops["identical_trace"] += 1
                    continue
                if residual_secret(pos_ex) or residual_secret(neg_ex):
                    drops["residual_secret"] += 1
                    continue
                count += 1
                pairs[split].append({
                    "kind": "eval",
                    "split": split,
                    "task_id": task_id,
                    "suite": pos.suite,
                    "prompt": pos.prompt,
                    "chosen": pos_ex["contents"],
                    "rejected": neg_ex["contents"],
                })
    return {"splits": pairs, "drops": drops}


def write_pairs(result: dict, out: Path, *, rules: dict) -> dict:
    out.mkdir(parents=True, exist_ok=True)
    for split in TRAIN_SPLITS:
        items = result["splits"].get(split, [])
        (out / f"{split}.jsonl").write_text(
            "".join(json.dumps(item, ensure_ascii=False) + "\n" for item in items),
            encoding="utf-8",
        )
    manifest = {
        "schema": "aria.preference_pairs.v1",
        "rules": rules,
        "pairs": {split: len(result["splits"].get(split, [])) for split in TRAIN_SPLITS},
        "dropped": dict(result["drops"]),
    }
    (out / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return manifest


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--routing-dir", type=Path, help="Directory produced by trajectory_dataset")
    parser.add_argument("--trajectories", type=Path, help="Eval trajectories directory")
    parser.add_argument("--suites", type=Path, help="Eval suites directory (required with --trajectories)")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--max-pairs-per-key", type=int, default=DEFAULT_MAX_PAIRS_PER_KEY)
    args = parser.parse_args(argv)

    combined: dict[str, list[dict]] = {split: [] for split in TRAIN_SPLITS}
    drops: Counter = Counter()

    if args.routing_dir:
        positives = _load_jsonl(args.routing_dir / "train.jsonl") + _load_jsonl(args.routing_dir / "validation.jsonl")
        negatives = _load_jsonl(args.routing_dir / "negatives.jsonl")
        res = build_routing_pairs(positives, negatives, max_pairs_per_key=args.max_pairs_per_key)
        for split in TRAIN_SPLITS:
            combined[split].extend(res["splits"][split])
        drops.update(res["drops"])

    if args.trajectories:
        if not args.suites:
            raise SystemExit("--suites is required with --trajectories")
        res = build_eval_pairs(args.trajectories, args.suites, max_pairs_per_task=args.max_pairs_per_key)
        for split in TRAIN_SPLITS:
            combined[split].extend(res["splits"][split])
        drops.update(res["drops"])

    if not args.routing_dir and not args.trajectories:
        raise SystemExit("Provide --routing-dir and/or --trajectories")

    manifest = write_pairs(
        {"splits": combined, "drops": drops},
        args.out,
        rules={"splits": list(TRAIN_SPLITS), "max_pairs_per_key": args.max_pairs_per_key},
    )
    print(json.dumps(manifest, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
