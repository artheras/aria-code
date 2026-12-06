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
        (state / "config.json").write_text(
            json.dumps(
                dict(
                    local_provider="google",
                    model="fixture",
                    api_key="fixture-only",
                    use_vertexai=False,
                    network_enabled=False,
                )
            ),
            encoding="utf-8",
        )
        messages = [dict(role="user", content="legacy bot history")]
        path = state / "sessions/saved.json"
        path.write_text(json.dumps(dict(id="saved", messages=messages, metadata={})), encoding="utf-8")
        env = {key: value for key, value in os.environ.items() if key != "ARIA_NATIVE_BINARY"}
        env["ARIA_HOME"] = str(state)
        # The first restore converts messages; the second restores the provider
        # cache persisted by the first. Both must use the image's Rust helper.
        for mode in ("legacy", "provider-cache"):
            result = subprocess.run(
                ["aria-runtime", "app", "--resume=saved"], cwd=project, env=env,
                input="\n" + json.dumps(dict(protocol=1, type="shutdown")) + "\n",
                capture_output=True, text=True, encoding="utf-8", timeout=20,
            )
            assert result.returncode == 0, mode + ": " + result.stderr + result.stdout
            saved = json.loads(path.read_text(encoding="utf-8"))
            assert saved["messages"] == messages
            assert saved["provider_contents"][0]["parts"][0]["text"] == "legacy bot history"
            assert not list(project.iterdir())
        print("Bundled Rust helper restored legacy and provider-cached bot sessions.")


if __name__ == "__main__":
    main()
