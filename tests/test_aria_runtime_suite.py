"""Contract validation tests for the frozen 30-task Aria Runtime 1.0 benchmark suite."""

from __future__ import annotations

import pathlib

import yaml

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
SUITE_PATH = REPO_ROOT / "evals" / "suites" / "aria_runtime_1_0.yaml"

EXPECTED_DOMAINS = {
    "root_cause",
    "cross_file_refactor",
    "security_sandbox",
    "git_worktree",
    "recovery_checkpoint",
    "multi_agent",
}


def test_aria_runtime_1_0_suite_has_30_balanced_tasks() -> None:
    data = yaml.safe_load(SUITE_PATH.read_text(encoding="utf-8"))
    assert data["suite"] == "aria_runtime_1_0"
    tasks = data["tasks"]
    assert len(tasks) == 30

    ids = [t["id"] for t in tasks]
    assert len(ids) == len(set(ids)), "task IDs must be unique"

    domain_counts = {d: 0 for d in EXPECTED_DOMAINS}
    for task in tasks:
        assert task["prompt"].strip()
        assert "{python}" in task["verify"]
        fixture_dir = REPO_ROOT / "evals" / "fixtures" / task["fixture"]
        assert fixture_dir.is_dir(), f"missing fixture dir: {fixture_dir}"
        tags = set(task["tags"])
        assert "runtime_1_0" in tags
        matched = tags & EXPECTED_DOMAINS
        assert len(matched) == 1, f"{task['id']} must belong to exactly one domain, got {matched}"
        domain_counts[next(iter(matched))] += 1

    assert domain_counts == {d: 5 for d in EXPECTED_DOMAINS}
