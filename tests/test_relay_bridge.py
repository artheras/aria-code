"""Unit tests for scripts/relay_bridge.py."""
from __future__ import annotations

import importlib.util
import json
import sys
import unittest
from pathlib import Path
from unittest import mock

_SCRIPT_PATH = Path(__file__).resolve().parents[1] / "scripts" / "relay_bridge.py"
_SPEC = importlib.util.spec_from_file_location("relay_bridge", _SCRIPT_PATH)
assert _SPEC and _SPEC.loader
relay_bridge = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(relay_bridge)


class _FakeResponse:
    def __init__(self, payload: dict) -> None:
        self._body = json.dumps(payload).encode("utf-8")

    def read(self) -> bytes:
        return self._body

    def __enter__(self) -> "_FakeResponse":
        return self

    def __exit__(self, *args: object) -> None:
        return None


class RelayBridgeTests(unittest.TestCase):
    def test_send_heartbeat_posts_device_metadata(self) -> None:
        captured = {}

        def fake_urlopen(req, timeout=15):
            captured["url"] = req.full_url
            captured["method"] = req.get_method()
            captured["auth"] = req.headers.get("Authorization")
            captured["user_id"] = req.headers.get("X-user-id")
            captured["body"] = json.loads(req.data.decode("utf-8"))
            return _FakeResponse({"ok": True})

        with mock.patch.object(relay_bridge.urllib.request, "urlopen", side_effect=fake_urlopen):
            relay_bridge.send_heartbeat(
                "https://api.arthera.test/",
                device_id="mac-1",
                hostname="dev-box",
                workspaces=["aria-code"],
                token="tok-123",
                user_id="usr-9",
            )

        self.assertEqual(captured["url"], "https://api.arthera.test/api/v2/code/devices/heartbeat")
        self.assertEqual(captured["method"], "POST")
        self.assertEqual(captured["auth"], "Bearer tok-123")
        self.assertEqual(captured["user_id"], "usr-9")
        self.assertEqual(captured["body"]["device_id"], "mac-1")
        self.assertEqual(captured["body"]["workspace_names"], ["aria-code"])

    def test_fetch_queued_tasks_filters_non_queued(self) -> None:
        payload = {
            "data": {
                "tasks": [
                    {"id": "t1", "status": "queued", "prompt": "hi"},
                    {"id": "t2", "status": "completed", "prompt": "old"},
                    "bad-entry",
                ]
            }
        }
        with mock.patch.object(
            relay_bridge.urllib.request, "urlopen", return_value=_FakeResponse(payload)
        ):
            queued = relay_bridge.fetch_queued_tasks(
                "https://api.arthera.test",
                device_id="mac-1",
                token=None,
                user_id=None,
            )
        self.assertEqual([t["id"] for t in queued], ["t1"])

    def test_update_task_status_patches_summary(self) -> None:
        captured = {}

        def fake_urlopen(req, timeout=15):
            captured["url"] = req.full_url
            captured["method"] = req.get_method()
            captured["body"] = json.loads(req.data.decode("utf-8"))
            return _FakeResponse({"ok": True})

        with mock.patch.object(relay_bridge.urllib.request, "urlopen", side_effect=fake_urlopen):
            relay_bridge.update_task_status(
                "https://api.arthera.test",
                task_id="task-42",
                status="completed",
                summary="done",
                token="tok",
                user_id=None,
            )

        self.assertEqual(captured["url"], "https://api.arthera.test/api/v2/code/tasks/task-42")
        self.assertEqual(captured["method"], "PATCH")
        self.assertEqual(captured["body"], {"status": "completed", "summary": "done"})

    def test_execute_local_task_handles_success_and_missing_binary(self) -> None:
        status, summary = relay_bridge.execute_local_task(
            "import sys; print('bridge-ok')",
            exec_bin=f"{sys.executable} -c",
        )
        self.assertEqual(status, "completed")
        self.assertEqual(summary, "bridge-ok")

        status_missing, summary_missing = relay_bridge.execute_local_task(
            "hello",
            exec_bin="definitely-missing-aria-binary-xyz",
        )
        self.assertEqual(status_missing, "failed")
        self.assertIn("Failed to launch", summary_missing)


if __name__ == "__main__":
    unittest.main()
