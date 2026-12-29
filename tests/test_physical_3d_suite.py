"""Validation tests for evals/suites/physical_3d.yaml."""

import json
import os
import pathlib
import subprocess
import sys

import yaml

SUITE_PATH = pathlib.Path(__file__).resolve().parent.parent / "evals" / "suites" / "physical_3d.yaml"


def _load_tasks():
    data = yaml.safe_load(SUITE_PATH.read_text(encoding="utf-8"))
    assert data["suite"] == "physical_3d"
    return {task["id"]: task for task in data["tasks"]}


def test_physical_3d_suite_schema_is_valid():
    tasks = _load_tasks()
    assert {
        "watertight-cube-obj",
        "aabb-panel-clearance",
        "urdf-metadata-inspect",
        "orbfolk-canvas-scene",
    }.issubset(tasks.keys())
    for task in tasks.values():
        assert task["prompt"].strip()
        assert "{python}" in task["verify"]
        assert task["tags"]


def test_physical_3d_verifiers_accept_valid_and_reject_broken_artifacts(tmp_path):
    tasks = _load_tasks()
    env = {**os.environ}
    if pathlib.Path("/Users/mac/.local/bin/aria").exists():
        env["PATH"] = f"/Users/mac/.local/bin:{env.get('PATH', '')}"

    def run_verify(task_id: str):
        cmd = tasks[task_id]["verify"].replace("{python}", sys.executable)
        return subprocess.run(cmd, shell=True, cwd=tmp_path, env=env, capture_output=True, text=True, timeout=15)

    # 1. Valid vs broken OBJ (only when explicitly testing the native binary, never blocking Python wrapper in CI)
    cube = tmp_path / "beacon.obj"
    cube.write_text(
        "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n"
        "v 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\n"
        "f 1 3 2\nf 1 4 3\nf 5 6 7\nf 5 7 8\n"
        "f 1 2 6\nf 1 6 5\nf 2 3 7\nf 2 7 6\n"
        "f 3 4 8\nf 3 8 7\nf 4 1 5\nf 4 5 8\n",
        encoding="utf-8",
    )
    if os.environ.get("ARIA_NATIVE_BINARY"):
        assert run_verify("watertight-cube-obj").returncode == 0
        cube.write_text("v 0 0 0\nv 1 0 0\ne 1 2 3 4\n", encoding="utf-8")
        assert run_verify("watertight-cube-obj").returncode != 0

    # 2. AABB clearance JSON
    (tmp_path / "clearance.json").write_text(
        json.dumps({"has_collision": False, "min_clearance_m": 0.16, "frame_id": "base_link", "up_axis": "z"}),
        encoding="utf-8",
    )
    assert run_verify("aabb-panel-clearance").returncode == 0

    # 3. URDF metadata JSON
    (tmp_path / "arm_info.json").write_text(
        json.dumps({"robot_name": "aria_arm", "link_count": 3, "joint_count": 2}),
        encoding="utf-8",
    )
    assert run_verify("urdf-metadata-inspect").returncode == 0

    # 4. Orbfolk HTML scene: reject dead updateAvatar(), accept wired loop
    html = tmp_path / "orbfolk_planet.html"
    html.write_text(
        "<body style='background:#050505'><canvas></canvas><script>"
        "function updateAvatar(){} function loop(){requestAnimationFrame(loop);} loop();"
        "</script></body>",
        encoding="utf-8",
    )
    assert run_verify("orbfolk-canvas-scene").returncode != 0

    html.write_text(
        "<body style='background:#050505'><canvas></canvas><script>"
        "function updateAvatar(){} function loop(){updateAvatar(); requestAnimationFrame(loop);} loop();"
        "</script></body>",
        encoding="utf-8",
    )
    assert run_verify("orbfolk-canvas-scene").returncode == 0
