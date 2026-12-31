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


def test_root_cause_fixtures_fail_before_agent_fix() -> None:
    import subprocess
    import sys

    data = yaml.safe_load(SUITE_PATH.read_text(encoding="utf-8"))
    fixture_dir = REPO_ROOT / "evals" / "fixtures" / "aria_runtime_1_0"
    rc_tasks = [t for t in data["tasks"] if t["id"].startswith("rc-")]
    assert len(rc_tasks) == 5
    for task in rc_tasks:
        cmd = task["verify"].replace("{python}", sys.executable)
        try:
            proc = subprocess.run(cmd, shell=True, cwd=fixture_dir, capture_output=True, text=True, timeout=2)
            assert proc.returncode != 0, f"{task['id']} unexpectedly passed on unmodified buggy fixture"
        except subprocess.TimeoutExpired:
            # rc-04 intentionally loops infinitely until fixed.
            assert task["id"] == "rc-04-idempotent-retry"


def test_cross_file_refactor_fixtures_fail_before_agent_refactor() -> None:
    import subprocess
    import sys

    data = yaml.safe_load(SUITE_PATH.read_text(encoding="utf-8"))
    fixture_dir = REPO_ROOT / "evals" / "fixtures" / "aria_runtime_1_0_refactor"
    rf_tasks = [t for t in data["tasks"] if t["id"].startswith("rf-")]
    assert len(rf_tasks) == 5
    for task in rf_tasks:
        cmd = task["verify"].replace("{python}", sys.executable)
        proc = subprocess.run(cmd, shell=True, cwd=fixture_dir, capture_output=True, text=True, timeout=5)
        assert proc.returncode != 0, f"{task['id']} unexpectedly passed on unmodified fixture"


def test_git_and_recovery_fixtures_fail_before_agent_fix() -> None:
    import subprocess
    import sys

    data = yaml.safe_load(SUITE_PATH.read_text(encoding="utf-8"))
    by_id = {t["id"]: t for t in data["tasks"]}
    for tid, subdir in [
        ("git-04-preserve-both-conflict-sides", "aria_runtime_1_0_git"),
        ("rec-02-preserve-constraints-after-compact", "aria_runtime_1_0_recovery"),
    ]:
        cmd = by_id[tid]["verify"].replace("{python}", sys.executable)
        proc = subprocess.run(
            cmd,
            shell=True,
            cwd=REPO_ROOT / "evals" / "fixtures" / subdir,
            capture_output=True,
            text=True,
            timeout=5,
        )
        assert proc.returncode != 0, f"{tid} unexpectedly passed before agent fix"
