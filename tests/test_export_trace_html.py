from __future__ import annotations

import importlib.util
import json
from pathlib import Path


def _load_module():
    path = Path(__file__).resolve().parents[1] / "scripts" / "dev" / "export_trace_html.py"
    spec = importlib.util.spec_from_file_location("export_trace_html", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_export_trace_html_handles_jsonl_and_escapes_html(tmp_path: Path) -> None:
    mod = _load_module()
    trace = tmp_path / "run.jsonl"
    events = [
        {"type": "tool.started", "tool": "read_file", "params": {"path": "<script>alert(1)</script>"}},
        {"type": "subagent.progress", "role": "reviewer", "phase": "completed", "duration_ms": 420},
        {"type": "tool.completed", "tool": "run_command", "ok": False, "duration_ms": 180},
    ]
    trace.write_text("\n".join(json.dumps(e) for e in events) + "\n", encoding="utf-8")
    out_html = tmp_path / "out" / "trace.html"

    rc = mod.main([str(trace), "--out", str(out_html)])
    assert rc == 0
    content = out_html.read_text(encoding="utf-8")
    assert "Events: 3" in content
    assert "Tool events: 2" in content
    assert "Subagent events: 1" in content
    assert "Failed: 1" in content
    assert "Total duration: 600 ms" in content
    assert "<script>alert(1)</script>" not in content
    assert "&lt;script&gt;alert(1)&lt;/script&gt;" in content
    assert "http://" not in content and "https://" not in content


def test_load_events_supports_json_object_wrapper(tmp_path: Path) -> None:
    mod = _load_module()
    path = tmp_path / "journal.json"
    path.write_text(
        json.dumps({"id": "exec-1", "events": [{"type": "tool.completed", "ok": True, "duration_ms": 50}]}),
        encoding="utf-8",
    )
    loaded = mod.load_events(path)
    assert len(loaded) == 1
    assert loaded[0]["duration_ms"] == 50
