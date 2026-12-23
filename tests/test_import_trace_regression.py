import importlib.util
import json
import pathlib


def _load_module():
    path = pathlib.Path(__file__).resolve().parent.parent / "evals" / "import_trace_regression.py"
    spec = importlib.util.spec_from_file_location("import_trace_regression", path)
    mod = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(mod)
    return mod


def test_validate_and_dedupe_filters_unredacted_and_extra_keys():
    mod = _load_module()
    raw = [
        {
            "id": "trace-0001",
            "source": "diagnostic_trace",
            "kind": "tool.completed",
            "tool": "run_command",
            "status": "failed",
            "category": "tool_reliability",
            "expected_behavior": "Recover cleanly.",
            "redacted": True,
        },
        # Duplicate signature should be deduped.
        {
            "id": "trace-0002",
            "source": "diagnostic_trace",
            "kind": "tool.completed",
            "tool": "run_command",
            "status": "failed",
            "category": "tool_reliability",
            "expected_behavior": "Recover cleanly.",
            "redacted": True,
        },
        # Missing redacted=True must be dropped.
        {
            "id": "trace-0003",
            "source": "diagnostic_trace",
            "kind": "turn.completed",
            "tool": "",
            "status": "cancelled",
            "redacted": False,
        },
        # Extra key (possible secret leak) must be dropped.
        {
            "id": "trace-0004",
            "source": "diagnostic_trace",
            "kind": "turn.completed",
            "tool": "",
            "status": "failed",
            "raw_prompt": "secret",
            "redacted": True,
        },
    ]
    cleaned = mod.validate_and_dedupe_cases(raw)
    assert len(cleaned) == 1
    assert cleaned[0]["id"] == "trace-0001"
    assert cleaned[0]["tool"] == "run_command"
    assert cleaned[0]["redacted"] is True


def test_cli_reads_jsonl_and_writes_clean_output(tmp_path):
    mod = _load_module()
    src = tmp_path / "in.jsonl"
    out = tmp_path / "out.jsonl"
    src.write_text(
        json.dumps(
            {
                "id": "trace-0001",
                "source": "diagnostic_trace",
                "kind": "turn.completed",
                "tool": "",
                "status": "cancelled",
                "category": "turn_completion",
                "expected_behavior": "Complete cleanly.",
                "redacted": True,
            }
        )
        + "\n",
        encoding="utf-8",
    )
    rc = mod.main(["--input", str(src), "--out", str(out)])
    assert rc == 0
    lines = out.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 1
    parsed = json.loads(lines[0])
    assert parsed["status"] == "cancelled"


def test_run_evals_loads_trace_regression_suite(tmp_path):
    path = pathlib.Path(__file__).resolve().parent.parent / "evals" / "run_evals.py"
    spec = importlib.util.spec_from_file_location("run_evals_mod", path)
    mod = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(mod)

    src = tmp_path / "trace-regression.jsonl"
    src.write_text(
        json.dumps(
            {
                "id": "trace-0001",
                "source": "diagnostic_trace",
                "kind": "tool.completed",
                "tool": "edit_file",
                "status": "failed",
                "category": "tool_reliability",
                "expected_behavior": "Recover cleanly.",
                "redacted": True,
            }
        )
        + "\n",
        encoding="utf-8",
    )
    cases = mod.load_suite_cases("trace-regression", src)
    assert len(cases) == 1
    assert cases[0]["id"] == "trace-0001"
    assert "edit_file" in cases[0]["prompt"]
    assert mod.load_suite_cases("trace-regression", tmp_path / "missing.jsonl") == []
