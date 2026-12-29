"""Integration tests against the real compiled executable on all three OSes."""
import errno
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import locale
import os
from pathlib import Path
import queue
import select
import shutil
import signal
import subprocess
import sys
import threading
import time

import pytest

pytestmark = pytest.mark.skipif(not os.environ.get("ARIA_NATIVE_BINARY"), reason="build the opt-in Rust CLI first")


@pytest.fixture
def native(tmp_path):
    binary = os.environ["ARIA_NATIVE_BINARY"]
    env = {**os.environ, "ARIA_HOME": str(tmp_path / "state"),
           "ARIA_USER_OUTPUT_ROOT": str(tmp_path / "outputs"), "PYTHONIOENCODING": "utf-8"}

    def call(*args, **kwargs):
        # The wire is UTF-8 even when Windows' default text encoding is not.
        if kwargs.get("text") or kwargs.get("universal_newlines"):
            kwargs.setdefault("encoding", "utf-8")
        return subprocess.run([binary, "--python", sys.executable, "-C", str(tmp_path), *args],
                              capture_output=True, env=env, timeout=20, **kwargs)
    return binary, env, call


def test_fast_commands_do_not_need_python(tmp_path):
    binary = os.environ["ARIA_NATIVE_BINARY"]
    for argument in ("--version", "--help"):
        result = subprocess.run([binary, "--python", "nonexistent-python", argument], capture_output=True, timeout=3)
        assert result.returncode == 0
        assert b"experimental" in result.stdout


@pytest.mark.skipif(os.name == "nt", reason="POSIX interactive terminal")
def test_installed_local_terminal_switches_models_without_rewriting_defaults(tmp_path):
    import fcntl
    import pty
    import re
    import struct
    import termios

    first = "Research-Team/Original:Q4"
    second = "Research-Team/Personal:Q4"
    catalog = {"models": [first, second], "status": 200}
    requests = queue.Queue()
    turns = queue.Queue()

    class Ollama(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, payload, status=200):
            body = (json.dumps(payload) + "\n").encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            requests.put(("GET", self.path, None))
            status = catalog["status"]
            self.reply({"models": [{"name": name} for name in catalog["models"]]}, status)

        def do_POST(self):
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.put(("POST", self.path, payload["model"]))
            turns.put(payload)
            answer = "PERSONAL_REPLY" if payload["model"] == second else "ORIGINAL_REPLY"
            self.reply({"message": {"content": answer}, "done": True})

    server = ThreadingHTTPServer(("127.0.0.1", 0), Ollama)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    state = tmp_path / "state"
    state.mkdir()
    config = state / "config.json"
    original = b'{"local_provider":"google","model":"google/example","use_vertexai":true}\n'
    config.write_bytes(original)
    launcher = tmp_path / "aria-code-bin"
    shutil.copy2(os.environ["ARIA_NATIVE_BINARY"], launcher)
    env = {
        "HOME": str(tmp_path), "ARIA_HOME": str(state), "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8", "ARIA_MODEL": "google/example", "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1", "NO_PROXY": "",
    }
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 34, 146, 0, 0))
    process = subprocess.Popen(
        [str(launcher), "--local", "--url", f"http://127.0.0.1:{server.server_port}",
         "--model", f"ollama/{first}"],
        stdin=slave, stdout=slave, stderr=slave, cwd=tmp_path, env=env, start_new_session=True,
    )
    os.close(slave)
    output = b""
    ansi = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")

    def wait_for(marker):
        nonlocal output
        end = time.monotonic() + 12
        while time.monotonic() < end:
            if marker in b"".join(ansi.sub(b"", output).split()):
                output = b""
                return
            if select.select([master], [], [], 0.1)[0]:
                try:
                    output += os.read(master, 65536)
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    break
            if process.poll() is not None:
                break
        pytest.fail(f"Missing {marker!r} in terminal: {ansi.sub(b'', output)[-3500:]!r}; "
                    f"requests: {list(requests.queue)!r}")

    try:
        wait_for(b"Original:Q4")
        # Starting a local session must not overwrite the ordinary default.
        assert config.read_bytes() == original
        os.write(master, b"/model\r")
        wait_for(second.encode())
        os.write(master, b"\x1b[B\r")
        wait_for(b"forthissession")
        os.write(master, b"Explain the local context marker ALPHA\r")
        wait_for(b"PERSONAL_REPLY")
        catalog["models"] = [first]
        os.write(master, b"Wait, the selected model was removed\r")
        wait_for(b"isnotinstalled")
        assert turns.qsize() == 1
        catalog["status"] = 503
        os.write(master, b"Try while the local model catalog is unavailable\r")
        wait_for(b"cannotverifyinstalledOllamamodels")
        assert turns.qsize() == 1
        catalog["status"] = 200
        os.write(master, f"/model ollama/{first}\r".encode())
        wait_for(b"forthissession")
        os.write(master, b"Summarize our previous turn\r")
        wait_for(b"ORIGINAL_REPLY")
        os.write(master, b"\x04")
        assert process.wait(timeout=8) == 0
        assert config.read_bytes() == original
        assert [row for row in list(requests.queue) if row[0] == "POST"] == [
            ("POST", "/api/chat", second), ("POST", "/api/chat", first),
        ]
        assert "Explain the local context marker ALPHA" in json.dumps(list(turns.queue)[1]["messages"])
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=5)
        os.close(master)
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def test_relative_interpreter_is_resolved_before_changing_workspace(native, tmp_path):
    binary, env, _ = native
    env["PYTHONPATH"] = fake_package(tmp_path, "main", "def main():\n    print('relative interpreter works')\n")
    caller = Path(sys.executable).parent.parent
    relative = os.path.relpath(sys.executable, caller)
    result = subprocess.run([binary, "--python", relative, "-C", str(tmp_path), "run"],
                            cwd=caller, capture_output=True, env=env, timeout=10)
    assert result.returncode == 0, result.stderr
    assert b"relative interpreter works" in result.stdout


def fake_package(tmp_path, module, code):
    root = tmp_path / "fake"
    package = root / "aria_code" / "apps" / "cli"
    package.mkdir(parents=True)
    for parent in (root / "aria_code", root / "aria_code" / "apps", package):
        (parent / "__init__.py").write_text("")
    (package / (module + ".py")).write_text(code, encoding="utf-8")
    return str(root)


def test_run_preserves_cwd_arguments_stdin_and_exit_status(native, tmp_path):
    binary, env, _ = native
    env["PYTHONPATH"] = fake_package(tmp_path, "main", """
import json, os, sys
def main():
    print(json.dumps({'args': sys.argv[1:], 'cwd': os.getcwd(), 'input': sys.stdin.read()}, ensure_ascii=True))
    sys.exit(17)
""")
    literal = "你好; $(touch SHOULD_NOT_EXIST)"
    result = subprocess.run([binary, "--python", sys.executable, "-C", str(tmp_path), "run", "--", literal, "--model", "google/gemini"],
                            input="你好\n".encode(), capture_output=True, env=env, timeout=10)
    assert result.returncode == 17
    response = json.loads(result.stdout)
    assert response["args"] == [literal, "--model", "google/gemini"]
    assert Path(response["cwd"]).resolve() == tmp_path.resolve()
    assert response["input"] == "你好\n"
    assert not (tmp_path / "SHOULD_NOT_EXIST").exists()


@pytest.mark.parametrize("body", ["print('not json')", "print('{\"jsonrpc\":\"2.0\",\"id\":42,\"result\":{\"success\":true}}')",
                                 "print('x' * 1048577)", "import sys; sys.exit(9)"])
def test_malformed_crashed_or_oversized_worker_fails(native, tmp_path, body):
    binary, env, _ = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "native_bridge", body)
    result = subprocess.run([binary, "--python", sys.executable, "-C", str(tmp_path), "tool", "read_file", "{}"], capture_output=True, env=env, timeout=10)
    assert result.returncode == 2
    assert not result.stdout
    assert b"aria-native:" in result.stderr


def test_timeout_kills_worker_and_descendants(native, tmp_path):
    binary, env, _ = native
    marker = tmp_path / "descendant-survived"
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "native_bridge", f"""
import subprocess, sys, time
subprocess.Popen([sys.executable, '-c', {repr('import time; from pathlib import Path; time.sleep(1); Path(' + repr(str(marker)) + ').touch()')}])
print('ready', file=sys.stderr, flush=True)
time.sleep(60)
""")
    process = subprocess.Popen([binary, "--python", sys.executable, "-C", str(tmp_path), "--timeout-ms", "500", "tool", "read_file", "{}"],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    output, errors = process.communicate(timeout=5)
    assert b"ready" in errors  # child was actually started before the timeout
    assert process.returncode == 2 and b"timed out" in errors
    assert not output
    time.sleep(1.1)
    assert not marker.exists()


@pytest.mark.skipif(os.name == "nt", reason="POSIX signal injection; Windows timeout exercises the Job Object")
def test_ctrl_c_cancels_instead_of_waiting_for_tool(native, tmp_path):
    binary, env, _ = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "native_bridge", "import sys,time; print('ready',file=sys.stderr,flush=True); time.sleep(60)")
    process = subprocess.Popen([binary, "--python", sys.executable, "-C", str(tmp_path), "tool", "read_file", "{}"],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    try:
        assert process.stderr.readline().strip() == b"ready"
        process.send_signal(signal.SIGINT)
        output, errors = process.communicate(timeout=5)
        assert process.returncode == 130
        assert not output and b"Cancelled" in errors
    finally:
        if process.poll() is None:
            process.kill()
        process.wait()


def test_app_protocol_preserves_future_events_and_request_payloads(native, tmp_path, monkeypatch):
    # Reproduce a Windows legacy locale on every OS. Explicit UTF-8 must keep
    # both the child input and the Rust stdout correct without ASCII-only data.
    monkeypatch.setattr(locale, "getencoding", lambda: "cp1252", raising=False)
    monkeypatch.setattr(locale, "getpreferredencoding", lambda do_setlocale=True: "cp1252")
    _, env, call = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "app_server", """
import json, sys

def emit(value):
    print(json.dumps(value), flush=True)

def main():
    emit({"protocol": 1, "type": "session.ready", "session_id": "fixture"})
    emit({"protocol": 1, "type": "extension.future", "opaque": {"signature": "keep", "content": [{"type": "image", "data": "opaque"}]}})
    for line in sys.stdin:
        request = json.loads(line)
        if request["type"] == "shutdown":
            emit({"protocol": 1, "type": "session.closed"})
            return
        emit({"protocol": 1, "type": "extension.echo", "request": request})
""")
    request = {"protocol": 1, "type": "extension.request", "future": {"text": "你好\n\0", "calls": [{"args": {"unknown": None}}]}}
    records = [request, {"protocol": 1, "type": "shutdown"}]
    result = call("chat", "--jsonl", input="".join(json.dumps(record) + "\n" for record in records), text=True)
    assert result.returncode == 0, result.stderr
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert next(event for event in events if event["type"] == "extension.echo")["request"] == request
    future = next(event for event in events if event["type"] == "extension.future")
    assert future["opaque"]["content"][0]["data"] == "opaque"
    assert events[-1]["type"] == "session.closed"


def test_app_protocol_rejects_unsupported_worker_version(native, tmp_path):
    _, env, call = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "app_server", """
def main():
    print('{"protocol":2,"type":"session.ready"}', flush=True)
""")
    result = call("chat", "--jsonl", input='{"protocol":1,"type":"shutdown"}\n', text=True)
    assert result.returncode != 0
    assert "Unsupported runtime protocol" in result.stderr
    assert '"protocol":2' not in result.stdout


def test_app_protocol_rejects_invalid_request_before_forwarding(native, tmp_path):
    _, env, call = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "app_server", """
from pathlib import Path
import sys

def main():
    print('{"protocol":1,"type":"session.ready","session_id":"fixture"}', flush=True)
    for line in sys.stdin:
        Path("forwarded-request.txt").write_text(line)
        print('{"protocol":1,"type":"session.closed"}', flush=True)
        return
""")
    result = call("chat", "--jsonl", input='{"protocol":2,"type":"extension.request"}\n', text=True)
    assert result.returncode != 0
    assert "Unsupported runtime protocol" in result.stderr
    assert not (tmp_path / "forwarded-request.txt").exists()


def test_app_protocol_bounds_actual_worker_output(native, tmp_path):
    _, env, call = native
    env["ARIA_ENGINE"] = "python"
    env["PYTHONPATH"] = fake_package(tmp_path, "app_server", """
import json

def main():
    print(json.dumps({"protocol":1,"type":"extension.future","payload":"x" * 1048576}), flush=True)
""")
    result = call("chat", "--jsonl", input='{"protocol":1,"type":"shutdown"}\n', text=True)
    assert result.returncode != 0
    assert "Event exceeds 1 MiB" in result.stderr
    assert not result.stdout


def test_formal_aria_name_runs_native_commands_without_python(tmp_path):
    """Verify the formal `aria` executable name stays native and never falls back to Python."""
    formal = tmp_path / ("aria.exe" if os.name == "nt" else "aria")
    shutil.copy2(os.environ["ARIA_NATIVE_BINARY"], formal)
    env = {
        **os.environ,
        "HOME": str(tmp_path),
        "ARIA_HOME": str(tmp_path / "state"),
        "PYTHONIOENCODING": "utf-8",
    }

    for flag in ("--help", "--version", "version"):
        res = subprocess.run([str(formal), flag], capture_output=True, text=True, env=env, timeout=10)
        assert res.returncode == 0, f"{flag} failed: {res.stderr}"
        assert "ModuleNotFoundError" not in res.stderr

    add = subprocess.run(
        [
            str(formal), "providers", "add", "lan-ollama",
            "--base-url", "http://127.0.0.1:11434",
            "--protocol", "ollama",
            "--default-model", "qwen2.5:7b",
        ],
        capture_output=True, text=True, env=env, timeout=10,
    )
    assert add.returncode == 0, add.stderr
    listed = subprocess.run(
        [str(formal), "providers", "list", "--json"],
        capture_output=True, text=True, env=env, timeout=10,
    )
    assert listed.returncode == 0, listed.stderr
    data = json.loads(listed.stdout)
    assert any(p["id"] == "lan-ollama" and p["protocol"] == "ollama" for p in data["custom_providers"])

    removed = subprocess.run(
        [str(formal), "providers", "remove", "lan-ollama"],
        capture_output=True, text=True, env=env, timeout=10,
    )
    assert removed.returncode == 0, removed.stderr

    cube = tmp_path / "cube.obj"
    cube.write_text(
        "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n"
        "v 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\n"
        "f 1 3 2\nf 1 4 3\nf 5 6 7\nf 5 7 8\n"
        "f 1 2 6\nf 1 6 5\nf 2 3 7\nf 2 7 6\n"
        "f 3 4 8\nf 3 8 7\nf 4 1 5\nf 4 5 8\n",
        encoding="utf-8",
    )
    inspect = subprocess.run(
        [str(formal), "-C", str(tmp_path), "tool", "inspect_3d_asset", '{"path":"cube.obj"}'],
        capture_output=True, text=True, env=env, timeout=10,
    )
    assert inspect.returncode == 0, inspect.stderr
    mesh = json.loads(inspect.stdout)["data"]
    assert mesh["is_watertight"] is True
    assert mesh["volume_m3"] == 1.0
    assert mesh["surface_area_m2"] == 6.0

    spatial_req = json.dumps({
        "operation": "collision_check",
        "frame_id": "base_link",
        "up_axis": "z",
        "objects": [
            {"name": "panel_a", "type": "box", "position": [0, 0, 0], "size": [0.04, 1, 1]},
            {"name": "panel_b", "type": "box", "position": [0.2, 0, 0], "size": [0.04, 1, 1]},
        ],
    })
    spatial = subprocess.run(
        [str(formal), "-C", str(tmp_path), "tool", "solve_spatial_constraints", spatial_req],
        capture_output=True, text=True, env=env, timeout=10,
    )
    assert spatial.returncode == 0, spatial.stderr
    sp = json.loads(spatial.stdout)["data"]
    assert sp["has_collision"] is False
    assert sp["min_clearance_m"] == 0.16
    assert sp["frame_id"] == "base_link"
    assert sp["up_axis"] == "z"

    phys = subprocess.run(
        [str(formal), "physical", "solve"],
        input=spatial_req, capture_output=True, text=True, env=env, timeout=10,
    )
    assert phys.returncode == 0, phys.stderr
    assert json.loads(phys.stdout)["result"]["min_clearance_m"] == 0.16
