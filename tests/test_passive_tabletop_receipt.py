"""Receipt contract tests run without MuJoCo or any other optional dependency."""

import copy
import importlib.util
import json
from pathlib import Path

import pytest


SCRIPT = Path(__file__).resolve().parents[1] / "examples/passive-tabletop-smoke/smoke.py"
SPEC = importlib.util.spec_from_file_location("tabletop_smoke", SCRIPT)
smoke = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(smoke)


@pytest.fixture
def fresh():
    return {
        "schema": "arthera.passive_tabletop_smoke.v1",
        "engine": "MuJoCo",
        "engine_version": "3.17.0",
        "scene_sha256": "a" * 64,
        "steps": 1000,
        "simulation_only": True,
        "first_contact": {"time_s": 0.228, "step": 114},
        "samples": [{"center_height_m": 0.04963, "vertical_speed_m_s": 0.0, "contact_count": 1}],
    }


def test_bounded_float_difference_passes(fresh):
    saved = copy.deepcopy(fresh)
    saved["samples"][0]["center_height_m"] += 0.5e-6
    saved["samples"][0]["vertical_speed_m_s"] -= 0.5e-5
    smoke.verify_receipt(saved, fresh)


@pytest.mark.parametrize(("field", "value"), [
    ("engine_version", "wrong"),
    ("scene_sha256", "b" * 64),
    ("simulation_only", False),
    ("simulation_only", 1),
    ("first_contact", {"step": 115, "time_s": 0.230}),
    ("samples", []),
])
def test_rejects_receipt_mismatch(fresh, field, value):
    with pytest.raises(ValueError, match=field):
        smoke.verify_receipt({**fresh, field: value}, fresh)


@pytest.mark.parametrize(("field", "value"), [
    ("center_height_m", 0.04964),
    ("vertical_speed_m_s", float("nan")),
    ("vertical_speed_m_s", True),
    ("vertical_speed_m_s", 2e-5),
    ("contact_count", 2),
])
def test_rejects_state_mismatch(fresh, field, value):
    saved = copy.deepcopy(fresh)
    saved["samples"][0][field] = value
    with pytest.raises(ValueError, match=field):
        smoke.verify_receipt(saved, fresh)


@pytest.mark.parametrize(("data", "message"), [
    ('{"steps": 1000, "steps": 1}', "duplicate receipt field"),
    (" " * (smoke.MAX_RECEIPT_BYTES + 1), "exceeds 64 KiB"),
])
def test_rejects_ambiguous_or_oversized_receipt(tmp_path, data, message):
    path = tmp_path / "replay.json"
    path.write_text(data)
    with pytest.raises(ValueError, match=message):
        smoke.load_receipt(path)


def test_cli_stdout_only_asserts_success_after_validation(
    fresh, tmp_path, monkeypatch, capsys
):
    path = tmp_path / "replay.json"
    monkeypatch.setattr(smoke, "make_receipt", lambda: fresh)
    monkeypatch.setattr("sys.argv", [str(SCRIPT), "--verify", str(path)])

    path.write_text(json.dumps(fresh))
    smoke.main()
    result = json.loads(capsys.readouterr().out)
    assert result["verified"] and result["simulation_only"]

    path.write_text(json.dumps({**fresh, "simulation_only": False}))
    with pytest.raises(SystemExit) as failure:
        smoke.main()
    assert failure.value.code == 1
    result = capsys.readouterr()
    assert not result.out
    assert "$.simulation_only" in result.err
