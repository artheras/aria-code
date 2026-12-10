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


def timestep_run(steps, midpoint, final, *, midpoint_time=1.0, actuators=0):
    return {
        "actuator_count": actuators,
        "sensor_count": 0,
        "first_contact": {"time_s": 0.228 if steps == 1000 else 0.227},
        "samples": [
            {"step": 0, "time_s": 0.0, "center_height_m": 0.3, "vertical_speed_m_s": 0},
            {"step": steps // 2, "time_s": midpoint_time,
             "center_height_m": midpoint, "vertical_speed_m_s": 0},
            {"step": steps, "time_s": 2.0, "center_height_m": final, "vertical_speed_m_s": 0},
        ],
    }


def test_timestep_comparison_reports_observations_not_convergence():
    result = smoke.summarize_timestep_difference(
        timestep_run(1000, 0.055, 0.05), timestep_run(2000, 0.053, 0.0501)
    )

    assert result["coarse"]["timestep_s"] == 0.002
    assert result["fine"]["timestep_s"] == 0.001
    assert result["common_sample_count"] == 3
    assert result["absolute_first_contact_difference_s"] == 0.001
    assert result["absolute_final_height_difference_m"] == 0.0001
    assert result["max_sampled_height_difference_m"] == 0.002
    assert "converged" not in result


@pytest.mark.parametrize(("kwargs", "midpoint", "match"), [
    ({"midpoint_time": 1.5}, 0.05, "sample schedule"),
    ({"midpoint_time": 0.0}, 0.05, "sample schedule"),
    ({"actuators": 1}, 0.05, "passive"),
    ({}, float("inf"), "non-finite"),
])
def test_rejects_noncomparable_timestep_runs(kwargs, midpoint, match):
    with pytest.raises(ValueError, match=match):
        smoke.summarize_timestep_difference(
            timestep_run(1000, 0.055, 0.05),
            timestep_run(2000, midpoint, 0.05, **kwargs),
        )


def test_comparison_error_emits_no_result(monkeypatch, capsys):
    def failed_comparison():
        raise ValueError("run did not settle")

    monkeypatch.setattr("sys.argv", [str(SCRIPT), "--compare-timesteps"])
    monkeypatch.setattr(smoke, "make_timestep_comparison", failed_comparison)
    with pytest.raises(SystemExit) as failure:
        smoke.main()
    assert failure.value.code == 1
    result = capsys.readouterr()
    assert not result.out
    assert "run did not settle" in result.err


@pytest.mark.parametrize(("budget", "expected_code"), [
    ("0.001", 0), ("0.000981", 0), ("0.0005", 3),
])
def test_opt_in_budget_reports_decision(budget, expected_code, monkeypatch, capsys):
    script_args = [
        str(SCRIPT), "--compare-timesteps", "--max-height-difference-m", budget,
    ]
    monkeypatch.setattr("sys.argv", script_args)
    base = {"max_sampled_height_difference_m": 0.000981, "simulation_only": True}
    monkeypatch.setattr(smoke, "make_timestep_comparison", lambda: dict(base))
    assert smoke.main() == expected_code
    report = json.loads(capsys.readouterr().out)
    assert report.pop("regression_gate") == {
        "max_height_difference_m": float(budget),
        "observed_max_sampled_height_difference_m": 0.000981,
        "within_budget": expected_code == 0,
    }
    assert report == base


@pytest.mark.parametrize("budget", ["0", "-0.125", "nan", "inf", "1e999", "no"])
def test_budget_requires_positive_finite_number(budget, monkeypatch, capsys):
    monkeypatch.setattr(
        "sys.argv", [str(SCRIPT), "--compare-timesteps", "--max-height-difference-m", budget],
    )
    with pytest.raises(SystemExit) as failure:
        smoke.main()
    assert failure.value.code == 2
    result = capsys.readouterr()
    assert not result.out
    assert "positive finite value in meters" in result.err


@pytest.mark.parametrize("mode", [[], ["--verify", "receipt.json"]])
def test_budget_requires_comparison_mode(mode, monkeypatch, capsys):
    monkeypatch.setattr("sys.argv", [str(SCRIPT), *mode, "--max-height-difference-m", "0.001"])
    with pytest.raises(SystemExit) as failure:
        smoke.main()
    assert failure.value.code == 2
    result = capsys.readouterr()
    assert not result.out
    assert "requires --compare-timesteps" in result.err
