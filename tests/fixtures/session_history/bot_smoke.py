"""Run inside the bot image: legacy restore must use its bundled Rust helper."""

import json
import os
from pathlib import Path
import subprocess
import tempfile


def main():
    with tempfile.TemporaryDirectory(prefix="aria-bot-history-") as temporary:
        root = Path(temporary)
        state, project = root / "state", root / "project"
        (state / "sessions").mkdir(parents=True)
        project.mkdir()
        messages = [dict(role="user", content="legacy bot history")]
        path = state / "sessions/saved.json"
        path.write_text(json.dumps(dict(id="saved", messages=messages, metadata={})), encoding="utf-8")
        env = {key: value for key, value in os.environ.items() if key != "ARIA_NATIVE_BINARY"}
        env["ARIA_HOME"] = str(state)
        # CI starts this host in a network-disabled, capability-dropped container.
        # Once contained, acknowledge the host barrier before relaying JSONL.
        requests = (
            dict(protocol=1, type="session.resume", session_id="saved"),
            dict(protocol=1, type="shutdown"),
        )
        result = subprocess.run(
            ["aria-native", "app", "--local", "--provider=ollama", "--model=fixture"],
            cwd=project, env=env, input="\n" + "".join(json.dumps(req) + "\n" for req in requests),
            capture_output=True, text=True, encoding="utf-8", timeout=20,
        )
        assert result.returncode == 0, result.stderr + result.stdout
        events = [json.loads(line) for line in result.stdout.splitlines()]
        assert [event["type"] for event in events] == ["session.ready", "session.ready", "session.closed"], events
        restored = events[1]
        assert restored["runtime"] == "aria-native", restored
        assert restored["session_id"] == "saved", restored
        assert restored["restored_messages"] == len(messages), restored
        assert json.loads(path.read_text(encoding="utf-8"))["messages"] == messages
        assert not list(project.iterdir())
        imported = subprocess.run(
            ["aria-session-history"],
            input=json.dumps(dict(schema_version=3, external_body=json.dumps(dict(
                type="response_item", payload=dict(role="user", content=[dict(input_text="external bot history")]),
            )))), capture_output=True, text=True, encoding="utf-8", timeout=20,
        )
        assert imported.returncode == 0, imported.stderr
        decoded = json.loads(imported.stdout)
        assert decoded["schema_version"] == 3
        assert decoded["external"]["metadata"]["source"] == "codex"
        assert decoded["external"]["messages"] == [dict(role="user", content="external bot history")]
        edited = subprocess.run(
            ["aria-session-history"],
            input=json.dumps(dict(schema_version=4, operation="fork", snapshot=dict(
                id="bot-source", messages=messages, metadata=dict(title="Bot"),
            ), provider_contents=None)), capture_output=True, text=True, encoding="utf-8", timeout=20,
        )
        assert edited.returncode == 0, edited.stderr
        plan = json.loads(edited.stdout)
        assert plan["schema_version"] == 4 and plan["plan"]["changed"] is True
        assert plan["plan"]["metadata"]["forked_from"] == "bot-source"
        assert plan["plan"]["messages"] == messages
        print("Bundled Rust helper restored, imported and planned conversation edits.")


if __name__ == "__main__":
    main()
