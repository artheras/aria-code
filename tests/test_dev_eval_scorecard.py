from __future__ import annotations

import importlib.util
import json
from pathlib import Path

import pytest


def _load_scorecard_module():
    path = Path(__file__).resolve().parents[1] / "scripts" / "dev" / "eval_scorecard.py"
    spec = importlib.util.spec_from_file_location("eval_scorecard", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_build_and_render_scorecard(tmp_path: Path) -> None:
    mod = _load_scorecard_module()
    run_a = tmp_path / "baseline.json"
    run_b = tmp_path / "rerun.json"
    run_a.write_text(
        json.dumps(
            {
                "model": "ollama/qwen2.5:7b",
                "passed": 1,
                "total": 4,
                "results": [
                    {"id": "cube", "passed": False, "elapsed_s": 120.0, "agent_rc": -1, "agent_tail": "TIMEOUT"},
                    {"id": "aabb", "passed": False, "elapsed_s": 20.0, "agent_rc": 0, "verify_error": "JSONDecodeError"},
                    {"id": "urdf", "passed": False, "elapsed_s": 10.0, "agent_rc": 0, "verify_error": "FileNotFoundError"},
                    {"id": "html", "passed": True, "elapsed_s": 15.0, "agent_rc": 0},
                ],
            }
        ),
        encoding="utf-8",
    )
    run_b.write_text(
        json.dumps(
            {
                "model": "ollama/qwen2.5:7b",
                "passed": 2,
                "total": 4,
                "results": [
                    {"id": "cube", "passed": False, "elapsed_s": 60.0, "agent_rc": 0, "verify_error": "non_manifold_edges=4"},
                    {"id": "aabb", "passed": False, "elapsed_s": 18.0, "agent_rc": 0, "verify_error": "AssertionError"},
                    {"id": "urdf", "passed": True, "elapsed_s": 12.0, "agent_rc": 0},
                    {"id": "html", "passed": True, "elapsed_s": 10.0, "agent_rc": 0},
                ],
            }
        ),
        encoding="utf-8",
    )

    sc = mod.build_scorecard([run_a, run_b])
    assert len(sc["runs"]) == 2
    assert sc["runs"][0]["pass_rate_pct"] == 25.0
    assert sc["runs"][0]["failures"] == {
        "invalid_json": 1,
        "missing_file": 1,
        "timeout": 1,
    }
    assert sc["runs"][1]["pass_rate_pct"] == 50.0
    assert sc["runs"][1]["failures"] == {
        "assertion_failed": 1,
        "mesh_invalid": 1,
    }

    md = mod.render_markdown(sc)
    assert "# Aria Eval Scorecard" in md
    assert "PASS" in md
    assert "FAIL (timeout)" in md
    assert "FAIL (mesh_invalid)" in md

    out_path = tmp_path / "out" / "scorecard.json"
    rc = mod.main(["--format", "json", "--out", str(out_path), str(run_a), str(run_b)])
    assert rc == 0
    assert json.loads(out_path.read_text(encoding="utf-8"))["task_ids"] == [
        "cube",
        "aabb",
        "urdf",
        "html",
    ]


def test_build_scorecard_requires_inputs() -> None:
    mod = _load_scorecard_module()
    with pytest.raises(ValueError, match="at least one"):
        mod.build_scorecard([])
