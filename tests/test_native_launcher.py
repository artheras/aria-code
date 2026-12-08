"""Exercise the Python entry point without a native distribution or network."""

import os
import subprocess
import sys

import pytest


def _cli(tmp_path, configured):
    return subprocess.run(
        [sys.executable, "-m", "aria_code.apps.cli.main", "config", "paths"],
        cwd=tmp_path,
        env={**os.environ, "ARIA_NATIVE_BINARY": configured, "HOME": str(tmp_path)},
        text=True, capture_output=True,
    )


def test_missing_configured_binary_names_override(tmp_path):
    result = _cli(tmp_path, "missing-native")
    assert result.returncode == 1
    assert "ARIA_NATIVE_BINARY" in result.stderr
    assert "missing-native" in result.stderr
    assert "unset" in result.stderr
    assert "Traceback" not in result.stderr


@pytest.mark.skipif(os.name == "nt", reason="Uses Unix executable scripts")
def test_tilde_override_launches_binary_with_arguments(tmp_path):
    binary = tmp_path / "aria local"
    binary.write_text("#!/bin/sh\nprintf '%s\\n' \"$@\"\nexit 7\n")
    binary.chmod(0o755)
    result = _cli(tmp_path, "~/aria local")
    assert result.returncode == 7
    assert result.stdout.splitlines() == ["config", "paths"]


@pytest.mark.skipif(os.name == "nt", reason="Uses Unix executable mode")
def test_unlaunchable_native_binary_has_actionable_error(tmp_path):
    binary = tmp_path / "aria-native"
    binary.write_text("not an executable format\n")
    binary.chmod(0o755)
    result = _cli(tmp_path, str(binary))
    assert result.returncode == 1
    assert "could not start" in result.stderr
    assert binary.name in result.stderr
    assert "Traceback" not in result.stderr
