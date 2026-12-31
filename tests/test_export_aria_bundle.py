"""Tests for scripts/dev/export_aria_bundle.py."""

import importlib.util
import pathlib

SCRIPT = pathlib.Path(__file__).resolve().parent.parent / "scripts" / "dev" / "export_aria_bundle.py"


def _load_module():
    spec = importlib.util.spec_from_file_location("export_aria_bundle", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    assert spec and spec.loader
    spec.loader.exec_module(mod)
    return mod


def test_export_bundle_writes_manifest_and_blocks_secrets(tmp_path):
    mod = _load_module()
    secret = tmp_path / ".env"
    secret.write_text("OPENAI_API_KEY=sk-nope\n", encoding="utf-8")
    report = tmp_path / "baseline.json"
    report.write_text('{"passed": 1, "total": 4}\n', encoding="utf-8")

    out_dir = tmp_path / "bundle"
    exported = mod.export_bundle(out_dir, [secret, report])

    assert "README.md" in exported
    assert "docs/ecosystem-overview.md" in exported
    assert "evals/suites/physical_3d.yaml" in exported
    assert "reports/baseline.json" in exported
    assert "reports/.env" not in exported
    assert not (out_dir / "reports" / ".env").exists()
    manifest = (out_dir / "MANIFEST.md").read_text(encoding="utf-8")
    assert "Aria Knowledge Bundle" in manifest
    assert "reports/baseline.json" in manifest
