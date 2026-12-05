"""Exercise relocated tools from independent directories without building/publishing."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

import pytest

ROOT = Path(__file__).resolve().parents[1]


def load(relative):
    spec = importlib.util.spec_from_file_location("relocated_tool", ROOT / relative)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_relocated_packaging_helpers_find_their_own_repository(tmp_path):
    bump = load("scripts/release/bump_version.py")
    hooks = load("scripts/release/pyinstaller_collect_args.py")
    assert bump.ROOT == ROOT
    assert hooks.ROOT == ROOT
    checked = subprocess.run(
        [sys.executable, str(ROOT / "scripts/release/bump_version.py"), "--check"],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=15,
    )
    assert checked.returncode == 0, checked.stdout + checked.stderr
    directory = hooks.write_hook(tmp_path / "hooks")
    contents = (directory / "hook-aria_code.py").read_text(encoding="utf-8")
    assert "aria_code.apps.cli.main" in contents
    assert "aria_bots" in contents


@pytest.mark.skipif(os.name == "nt", reason="Bash development launcher")
def test_native_dev_launcher_resolves_root_with_spaces_from_another_cwd(tmp_path):
    tree = tmp_path / "checkout with spaces"
    script = tree / "scripts/dev/run_native.sh"
    script.parent.mkdir(parents=True)
    shutil.copy2(ROOT / "scripts/dev/run_native.sh", script)
    (tree / "go/runtime").mkdir(parents=True)
    native = tree / "rust/target/debug/aria-native"
    native.parent.mkdir(parents=True)
    tools = tmp_path / "tools"
    tools.mkdir()
    for name in ("go", "cargo"):
        tool = tools / name
        tool.write_text('#!/bin/sh\nprintf "%s\\n" "$PWD" >> "$TOOL_LOG"\n')
        tool.chmod(0o755)
    log = tmp_path / "tool.log"
    env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"], TOOL_LOG=str(log))
    # Match the interpreter used for the test rather than an unrelated python3.
    native.write_text(
        "#!"
        + sys.executable
        + '\nimport json,os,sys\nprint(json.dumps({"runtime":os.environ["ARIA_RUNTIME"],"args":sys.argv[1:]}))\n'
    )
    native.chmod(0o755)
    for args, expected in (([], ["chat"]), (["-C", "项目 folder", "--help"], ["-C", "项目 folder", "--help"])):
        result = subprocess.run(
            ["bash", str(script), *args], cwd=tmp_path, env=env, capture_output=True, text=True, timeout=10
        )
        assert result.returncode == 0, result.stderr
        value = json.loads(result.stdout)
        assert value["runtime"] == str(tree / "build/native-dev/aria-runtime")
        assert value["args"] == expected
    assert log.read_text().splitlines()[0] == str(tree / "go/runtime")


def test_prototype_requires_explicit_output_and_preserves_published_assets(tmp_path):
    script = ROOT / "scripts/demos/prototype_tui_artwork.py"
    assets = [ROOT / "docs/assets" / name for name in ("aria-tui-home.png", "demo-coding.gif", "demo-coding.png")]
    before = {p: hashlib.sha256(p.read_bytes()).digest() for p in assets}
    missing = subprocess.run([sys.executable, str(script)], cwd=tmp_path, capture_output=True, text=True, timeout=15)
    assert missing.returncode == 2
    assert "--output-dir" in missing.stderr
    assert not list(tmp_path.iterdir())
    output = tmp_path / "prototype"
    rendered = subprocess.run(
        [sys.executable, str(script), "--output-dir", str(output)],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert rendered.returncode == 0, rendered.stderr
    assert {p.name for p in output.iterdir()} == {"prototype-tui.gif", "prototype-tui.png"}
    for p, digest in before.items():
        assert hashlib.sha256(p.read_bytes()).digest() == digest


def test_real_terminal_renderer_still_consumes_recordings(tmp_path):
    pytest.importorskip("pyte", reason="optional terminal-demo renderer dependency")
    cast = tmp_path / "recording.cast"
    cast.write_text(
        json.dumps({"version": 2, "width": 40, "height": 4})
        + "\n"
        + json.dumps([0.0, "o", "Ready\r\n"])
        + "\n"
        + json.dumps([0.1, "m", "start fixture"])
        + "\n"
        + json.dumps([0.2, "o", "Actual fixture output\r\n"])
        + "\n"
        + json.dumps([0.3, "m", "end fixture"])
        + "\n",
        encoding="utf-8",
    )
    output = tmp_path / "recorded.gif"
    result = subprocess.run(
        [sys.executable, str(ROOT / "scripts/demos/render.py"), "--cast", str(cast), "--gif", str(output)],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert result.returncode == 0, result.stderr
    assert output.read_bytes().startswith((b"GIF87a", b"GIF89a"))
