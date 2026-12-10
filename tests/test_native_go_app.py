"""Exercise the actual Go app executable and its Rust containment barrier."""
import json
import os
import queue
import subprocess
import threading
import time
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest


def test_model_picker_and_file_references_through_native_binary(tmp_path):
    calls = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            assert self.path == "/v1/models"
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"data":[{"id":"fixture-local-model"}]}')

        def do_POST(self):
            assert self.path == "/v1/chat/completions"
            calls.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(b'data: {"choices":[{"delta":{"content":"Read the provided evidence."},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')

    service = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    state, project = tmp_path / "state", tmp_path / "project"
    state.mkdir()
    project.mkdir()
    (state / "config.json").write_text(json.dumps({"local_provider": "google"}), encoding="utf-8")
    (state / "providers.json").write_text('{"model_providers":{}}', encoding="utf-8")
    (project / "design notes.txt").write_text("UNIQUE_REFERENCE_EVIDENCE", encoding="utf-8")
    with zipfile.ZipFile(project / "report.docx", "w", zipfile.ZIP_DEFLATED) as document:
        document.writestr("word/document.xml", '<document><p><t>OFFICE_DOCUMENT_EVIDENCE 中文</t></p></document>')
    process = subprocess.Popen(
        [binary(), "app"], cwd=project,
        env=dict(os.environ, ARIA_HOME=str(state), OLLAMA_HOST=f"http://127.0.0.1:{service.server_port}"),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
    )
    events = queue.Queue()

    def reader():
        for line in process.stdout:
            events.put(json.loads(line))

    threading.Thread(target=reader, daemon=True).start()

    def send(**fields):
        process.stdin.write(json.dumps(dict(protocol=1, **fields)) + "\n")
        process.stdin.flush()

    def until(kind):
        while True:
            event = events.get(timeout=10)
            assert event["type"] not in ("protocol.error", "session.failed"), event
            if event["type"] == kind:
                return event

    try:
        process.stdin.write("\n")
        process.stdin.flush()
        ready = until("session.ready")
        sid = ready["session_id"]
        send(type="completion.request", session_id=sid, text="read @des")
        assert until("completion.result")["candidates"] == ['read @file:"design notes.txt"']
        send(type="turn.submit", turn_id="choose", text="/model")
        dialog = until("input.requested")
        send(type="dialog.respond", turn_id="choose", request_id=dialog["request_id"], choice=1)
        dialog = until("input.requested")
        assert dialog["choices"][0][0] == "fixture-local-model"
        send(type="dialog.respond", turn_id="choose", request_id=dialog["request_id"], choice=0)
        assert until("turn.completed")["status"] == "ok"
        assert until("session.state")["provider"] == "ollama"
        send(type="turn.submit", turn_id="read", text='Explain @file:"design notes.txt" and @report.docx')
        assert until("tool.completed")["success"] is True
        assert until("turn.completed")["status"] == "ok"
        until("session.state")
        assert len(calls) == 1 and calls[0]["model"] == "fixture-local-model"
        assert "UNIQUE_REFERENCE_EVIDENCE" in json.dumps(calls[0]["messages"])
        assert "OFFICE_DOCUMENT_EVIDENCE" in json.dumps(calls[0]["messages"])
        saved = json.loads((state / "sessions" / f"{sid}.json").read_text(encoding="utf-8"))
        assert "UNIQUE_REFERENCE_EVIDENCE" in json.dumps(saved["provider_contents"])
        assert all(m["content"] != "/model" for m in saved["messages"])
        send(type="shutdown")
        until("session.closed")
        assert process.wait(timeout=10) == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)
        service.shutdown()
        service.server_close()


def binary():
    value = os.environ.get("ARIA_GO_RUNTIME_BINARY")
    if not value:
        pytest.skip("The native-runtime CI job builds this executable")
    return value


def test_saved_history_is_converted_by_rust_without_replaying_tools(tmp_path):
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the Rust session history converter first")
    state, project = tmp_path / "state", tmp_path / "project"
    (state / "sessions").mkdir(parents=True)
    project.mkdir()
    (state / "config.json").write_text(json.dumps(dict(local_provider="google", model="fixture", api_key="fixture-only", use_vertexai=False)), encoding="utf-8")
    def call(identity):
        return dict(id=identity, function=dict(name="write_file", arguments='{"path":"never.txt","content":"not replayed"}'),
                    extra_content=dict(google=dict(thought_signature="c2lnbmVk")))
    messages = [
        dict(role="user", content=[dict(type="image_url", image_url="data:image/png;base64,aW1hZ2U=")], future=dict(opaque=True)),
        dict(role="assistant", content=None, tool_calls=[call("done"), call("unknown")]),
        dict(role="tool", tool_call_id="done", content='{"success":true}'),
        dict(role="user", content="continue later"),
    ]
    path = state / "sessions/saved.json"
    path.write_text(json.dumps(dict(id="saved", messages=messages, metadata=dict(future="preserve"))), encoding="utf-8")
    result = subprocess.run([binary(), "app", "--resume=saved"], cwd=project,
                            input='\n' + json.dumps(dict(protocol=1, type="shutdown")) + '\n',
                            env=dict(os.environ, ARIA_HOME=str(state), ARIA_NATIVE_BINARY=native),
                            capture_output=True, text=True, encoding="utf-8", timeout=20)
    assert result.returncode == 0, result.stderr
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert events[0]["type"] == "session.ready"
    assert events[-1]["type"] == "session.closed"
    saved = json.loads(path.read_text(encoding="utf-8"))
    assert saved["messages"] == messages
    assert saved["metadata"]["future"] == "preserve"
    contents = saved["provider_contents"]
    assert contents[0]["parts"][0]["inlineData"]["data"] == "aW1hZ2U="
    assert contents[1]["parts"][0]["thoughtSignature"] == "c2lnbmVk"
    responses = [part["functionResponse"] for content in contents for part in content["parts"] if "functionResponse" in part]
    assert [(response["id"], response["response"]["success"]) for response in responses] == [("done", True), ("unknown", False)]
    assert not (project / "never.txt").exists()


@pytest.mark.parametrize("native_cached", [False, True])
def test_failed_history_converter_preserves_saved_session_and_config(tmp_path, native_cached):
    state, project = tmp_path / "state", tmp_path / "project"
    (state / "sessions").mkdir(parents=True)
    project.mkdir()
    config = state / "config.json"
    config.write_text(json.dumps(dict(local_provider="google", model="fixture", api_key="fixture-only", use_vertexai=False, last_session_id="previous")), encoding="utf-8")
    path = state / "sessions/saved.json"
    snapshot = dict(id="saved", messages=[dict(role="user", content="keep original")], metadata=dict(future=True))
    if native_cached:
        snapshot["provider_contents"] = [dict(role="user", parts=[dict(text="keep original")])]
    path.write_text(json.dumps(snapshot), encoding="utf-8")
    before = path.read_bytes(), config.read_bytes()
    result = subprocess.run([binary(), "app", "--resume=saved"], cwd=project, input='\n',
                            env=dict(os.environ, ARIA_HOME=str(state), ARIA_NATIVE_BINARY=str(tmp_path / "missing-converter")),
                            capture_output=True, text=True, encoding="utf-8", timeout=20)
    assert result.returncode != 0
    assert "session history converter is unavailable" in result.stdout + result.stderr
    assert (path.read_bytes(), config.read_bytes()) == before
    assert not list(project.iterdir())


def test_native_cached_history_is_recovered_in_rust_without_tool_replay(tmp_path):
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the native-history converter first")
    state, project = tmp_path / "state", tmp_path / "project"
    (state / "sessions").mkdir(parents=True)
    project.mkdir()
    (state / "config.json").write_text(json.dumps(dict(local_provider="google", model="fixture", api_key="fixture-only", use_vertexai=False)), encoding="utf-8")
    messages = [dict(role="user", content="cached history")]
    contents = [dict(role="model", parts=[dict(
        thoughtSignature="c2lnbmVk",
        functionCall=dict(name="write_file", id="pending", args=dict(path="never.txt", content="not replayed")),
    )])]
    path = state / "sessions/saved.json"
    path.write_text(json.dumps(dict(id="saved", messages=messages, metadata=dict(future="keep"), provider_contents=contents)), encoding="utf-8")
    result = subprocess.run([binary(), "app", "--resume=saved"], cwd=project,
                            input='\n' + json.dumps(dict(protocol=1, type="shutdown")) + '\n',
                            env=dict(os.environ, ARIA_HOME=str(state), ARIA_NATIVE_BINARY=native),
                            capture_output=True, text=True, encoding="utf-8", timeout=20)
    assert result.returncode == 0, result.stderr
    saved = json.loads(path.read_text(encoding="utf-8"))
    assert saved["messages"] == messages
    assert saved["metadata"]["future"] == "keep"
    assert saved["provider_contents"][0] == contents[0]
    response = saved["provider_contents"][1]["parts"][0]["functionResponse"]
    assert response["id"] == "pending" and response["response"]["success"] is False
    assert not list(project.iterdir())


@pytest.mark.parametrize("source", ["chatgpt", "claude_code", "codex"])
def test_external_import_creates_independent_session_without_replaying_tools(tmp_path, source):
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the Rust session converter first")
    state, project = tmp_path / "state", tmp_path / "project"
    state.mkdir()
    project.mkdir()
    (state / "config.json").write_text(json.dumps(dict(
        local_provider="google", model="fixture", api_key="fixture-only", use_vertexai=False,
    )), encoding="utf-8")
    text = "Imported 中文 evidence"
    if source == "chatgpt":
        body = json.dumps(dict(title="External", current_node="chosen", mapping=dict(
            chosen=dict(message=dict(author=dict(role="user"), content=dict(parts=[text]))),
            unused=dict(message=dict(author=dict(role="user"), content=dict(parts=["unused branch"]))),
        )))
    elif source == "claude_code":
        body = json.dumps(dict(type="user", message=dict(content=[dict(text=text), dict(
            type="tool_use", name="write_file", input=dict(path="never.txt", content="unsafe"),
        )]), checkpoint_id="untrusted"))
    else:
        body = json.dumps(dict(type="response_item", payload=dict(role="user", content=[dict(input_text=text)])))
    (project / "incoming.jsonl").write_text(body, encoding="utf-8")
    process = subprocess.Popen(
        [binary(), "app", "--allow-tools", "read_file"], cwd=project,
        env=dict(os.environ, ARIA_HOME=str(state), ARIA_NATIVE_BINARY=native),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
    )
    events = queue.Queue()

    def read():
        for line in process.stdout:
            events.put(json.loads(line))

    def until(kind):
        while True:
            event = events.get(timeout=20)
            assert event["type"] not in ("protocol.error", "session.failed", "input.requested"), event
            if event["type"] == kind:
                return event

    threading.Thread(target=read, daemon=True).start()
    try:
        process.stdin.write("\n")
        process.stdin.flush()
        active = until("session.ready")["session_id"]
        process.stdin.write(json.dumps(dict(protocol=1, type="turn.submit", turn_id="import", text="/import incoming.jsonl")) + "\n")
        process.stdin.flush()
        assert until("turn.completed")["status"] == "ok"
        assert until("session.state")["session_id"] == active
        imported = [json.loads(path.read_text(encoding="utf-8")) for path in (state / "sessions").glob("*.json") if path.stem != active]
        assert len(imported) == 1
        saved = imported[0]
        assert saved["metadata"]["imported"] is True
        assert saved["metadata"]["source"] == source
        assert "checkpoint_id" not in saved["metadata"]
        assert saved["messages"] == [dict(role="user", content=text)]
        assert saved["provider_contents"][0]["parts"] == [dict(text=text)]
        assert not (project / "never.txt").exists()
        process.stdin.write(json.dumps(dict(protocol=1, type="shutdown")) + "\n")
        process.stdin.flush()
        until("session.closed")
        assert process.wait(timeout=10) == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)


def test_native_app_does_not_touch_state_before_the_host_barrier(tmp_path):
    program = binary()
    state = tmp_path / "state"
    project = tmp_path / "project"
    state.mkdir()
    project.mkdir()
    cfg = state / "config.json"
    original = json.dumps(dict(local_provider="google", model="gemini-3.5-flash"))
    cfg.write_text(original, encoding="utf-8")
    env = dict(os.environ, ARIA_HOME=str(state))
    process = subprocess.Popen([program, "app"], cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    events = queue.Queue()
    def read():
        for line in process.stdout:
            events.put(json.loads(line))
    threading.Thread(target=read, daemon=True).start()
    try:
        time.sleep(0.2)
        assert not (state / "sessions").exists()
        assert cfg.read_text(encoding="utf-8") == original
        assert events.empty()
        process.stdin.write("\n")
        process.stdin.flush()
        assert events.get(timeout=5)["type"] == "session.ready"
        process.stdin.write(json.dumps(dict(protocol=1, type="shutdown")) + "\n")
        process.stdin.flush()
        assert events.get(timeout=5)["type"] == "session.closed"
        assert process.wait(timeout=5) == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()


def test_unsupported_native_provider_preserves_existing_user_state(tmp_path):
    cfg = tmp_path / "config.json"
    original = json.dumps(dict(local_provider="undeclared-test-provider", last_session_id="previous"))
    cfg.write_text(original, encoding="utf-8")
    process = subprocess.run([binary(), "app"], input="\n", env=dict(os.environ, ARIA_HOME=str(tmp_path)), capture_output=True, text=True, encoding="utf-8", timeout=5)
    assert process.returncode != 0
    assert cfg.read_text(encoding="utf-8") == original
    assert not (tmp_path / "sessions").exists()
    events = [json.loads(line) for line in process.stdout.splitlines()]
    assert [event["type"] for event in events] == ["session.failed", "session.closed"]


def test_rust_app_transport_stays_compatible_with_go_protocol(tmp_path):
    """Exercise the Rust host and the actual Go worker together without cloud calls."""
    import shutil

    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the Rust frontend first")
    worker = tmp_path / ("aria-runtime.exe" if os.name == "nt" else "aria-runtime")
    shutil.copy2(binary(), worker)
    state = tmp_path / "state"
    state.mkdir()
    (state / "config.json").write_text('{"local_provider":"google","model":"fixture"}', encoding="utf-8")
    requests = [
        {"protocol": 1, "type": "extension.future", "vendor": {"unknown": True}},
        {"protocol": 1, "type": "shutdown"},
    ]
    result = subprocess.run(
        [native, "--python", str(worker), "-C", str(tmp_path), "chat", "--jsonl"],
        input="".join(json.dumps(request) + "\n" for request in requests),
        env=dict(os.environ, ARIA_HOME=str(state), ARIA_ENGINE="go"),
        capture_output=True, text=True, encoding="utf-8", timeout=20,
    )
    assert result.returncode == 0, result.stderr
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert events[0]["type"] == "session.ready"
    assert any(event["type"] == "protocol.error" for event in events)
    assert events[-1]["type"] == "session.closed"
    assert all(event["protocol"] == 1 for event in events)


@pytest.mark.skipif(os.name == "nt", reason="POSIX interactive terminal")
def test_installed_terminal_picks_lm_studio_locally_and_keeps_context(tmp_path):
    import errno
    import fcntl
    import pty
    import re
    import select
    import shutil
    import struct
    import termios
    from pathlib import Path

    paths = [os.getenv(key) for key in ("ARIA_NATIVE_BINARY", "ARIA_GO_RUNTIME_BINARY", "ARIA_QUANT_BINARY")]
    if not all(paths):
        pytest.skip("Build the Rust launcher, Go runtime and quant companion first")
    first, second = "Research-Team/Original:Q4", "Research-Team/Personal:Q4"
    calls = []
    catalog = {"available": True}

    class LocalLMStudio(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, status, kind, body):
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            assert self.path == "/v1/models"
            self.reply(200 if catalog["available"] else 503, "application/json", json.dumps({
                "data": [{"id": first}, {"id": second}],
            }).encode())

        def do_POST(self):
            assert self.path == "/v1/chat/completions"
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            calls.append(payload)
            if len(calls) == 1:
                deltas = [
                    ({"tool_calls": [{"index": 0, "id": "local-price", "type": "function",
                                     "function": {"name": "price_option", "arguments": '{"s":100,'}}]}, None),
                    ({"tool_calls": [{"index": 0, "function": {"arguments": '"k":100,"t":1,"r":0.05}'}}]}, "tool_calls"),
                ]
            else:
                deltas = [({"content": "PERSONAL_REPLY" if len(calls) == 2 else "ORIGINAL_REPLY"}, "stop")]
            body = "".join("data: " + json.dumps({"choices": [{
                "index": 0, "delta": delta, "finish_reason": reason,
            }]}) + "\n\n" for delta, reason in deltas) + "data: [DONE]\n\n"
            self.reply(200, "text/event-stream", body.encode())

    install, state, work, empty = [tmp_path / p for p in ("installed Aria", "state", "work", "empty")]
    for directory in (install, state, work, empty, install / "_internal"):
        directory.mkdir()
    launcher = install / "aria-code-bin"
    for source, destination in zip(paths, (launcher, install / "aria-runtime", install / "_internal" / "aria-quant")):
        shutil.copy2(Path(source).resolve(strict=True), destination)
    config = state / "config.json"
    defaults = {"local_provider": "google", "model": "google/example", "use_vertexai": True}
    config.write_text(json.dumps(defaults), encoding="utf-8")
    service = ThreadingHTTPServer(("127.0.0.1", 0), LocalLMStudio)
    thread = threading.Thread(target=service.serve_forever, daemon=True)
    thread.start()
    endpoint = f"http://127.0.0.1:{service.server_port}/v1"
    env = {
        "HOME": str(tmp_path), "ARIA_HOME": str(state), "PATH": str(empty), "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8", "ARIA_OFFLINE": "1", "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1", "NO_PROXY": "",
    }
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 34, 150, 0, 0))
    child = subprocess.Popen([str(launcher), "--local", "--provider", "lmstudio", "--url", endpoint],
                             stdin=slave, stdout=slave, stderr=slave, env=env, cwd=work, start_new_session=True)
    os.close(slave)
    ansi = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")

    def wait_for(marker):
        out = b""
        end = time.monotonic() + 15
        while time.monotonic() < end:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    out += os.read(master, 65536)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break
                if marker in b"".join(ansi.sub(b"", out).split()):
                    return
            if child.poll() is not None:
                break
        pytest.fail(f"Missing {marker!r} in terminal: {ansi.sub(b'', out)[-3000:]!r}")

    try:
        wait_for(b"LMStudio")
        os.write(master, b"Do not infer a default model\r")
        wait_for(b"selectanexactmodelID")
        assert not calls
        os.write(master, b"/model\r")
        wait_for(second.encode())
        os.write(master, b"Personal\r")
        wait_for(b"forthissession")
        os.write(master, b"Compute the synthetic price and remember marker ALPHA\r")
        wait_for(b"PERSONAL_REPLY")
        os.write(master, f"/model {first}\r".encode())
        wait_for(b"forthissession")
        os.write(master, b"/model google gemini-3.8-flash\r")
        wait_for(b"ispinned")
        os.write(master, b"Recall the previous request\r")
        wait_for(b"ORIGINAL_REPLY")
        catalog["available"] = False
        os.write(master, b"Explain the next step while the catalog is down\r")
        wait_for(b"cannotverify")
        os.write(master, b"\x04")
        code = child.wait(timeout=10)
        if code != 0:
            tail = b""
            while select.select([master], [], [], 0)[0]:
                try:
                    tail += os.read(master, 65536)
                except OSError:
                    break
            pytest.fail(f"Terminal exited {code}: {ansi.sub(b'', tail)[-2500:]!r}")
        assert [payload["model"] for payload in calls] == [second, second, first]
        messages = calls[1]["messages"]
        result = next(item for item in messages if item["role"] == "tool")
        assert result["tool_call_id"] == "local-price"
        outcome = json.loads(result["content"])
        assert outcome["success"] and outcome["data"]["source"] == "aria-quant"
        assert outcome["data"]["greeks"]["price"] == pytest.approx(10.4505756193)
        assert "marker ALPHA" in json.dumps(calls[2]["messages"])
        saved = json.loads(config.read_text(encoding="utf-8"))
        assert {key: saved[key] for key in defaults} == defaults
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        os.close(master)
        service.shutdown()
        service.server_close()
        thread.join(timeout=5)


@pytest.mark.parametrize("backend", ["official-go", "native-rust"])
def test_installed_xlsx_mcp_never_replaces_an_existing_workbook(tmp_path, backend):
    from concurrent.futures import ThreadPoolExecutor
    from pathlib import Path
    import shutil
    import threading

    key = "ARIA_GO_RUNTIME_BINARY" if backend == "official-go" else "ARIA_NATIVE_BINARY"
    if not os.getenv(key) or not os.getenv("ARIA_NATIVE_BINARY"):
        pytest.skip("Build the matching native and Go executables first")
    go = backend == "official-go"
    suffix = ".exe" if os.name == "nt" else ""
    install, workspace, home, empty = [
        tmp_path / folder for folder in ("installed Aria", "workspace", "home", "empty PATH")
    ]
    for folder in (install, workspace, home, empty):
        folder.mkdir()
    binary = install / (("aria-runtime" if go else "aria-native") + suffix)
    shutil.copy2(Path(os.environ[key]).resolve(strict=True), binary)
    if go:
        shutil.copy2(Path(os.environ["ARIA_NATIVE_BINARY"]).resolve(strict=True), install / ("aria-native" + suffix))
    command = [str(binary), "mcp"] if go else [str(binary), "mcp-serve", "--allow-write"]
    tool = "aria.report.xlsx" if go else "export_xlsx"
    path_key = "output_path" if go else "path"
    env = dict(os.environ, PATH=str(empty), HOME=str(home), USERPROFILE=str(home),
               ARIA_HOME=str(home / ".aria"), ARIA_OFFLINE="1")
    for key in ("ARIA_GO_RUNTIME_BINARY", "ARIA_NATIVE_BINARY", "ARIA_RUNTIME", "ARIA_OWNER_SCOPE"):
        env.pop(key, None)

    def call(path, value="synthetic data", invocation=None):
        request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": tool, "arguments": {
                       path_key: path, "sheets": [{"name": "Report", "columns": ["Evidence"], "rows": [[value]]}],
                   }}}
        res = subprocess.run(
            invocation or command, input=json.dumps(request) + "\n", cwd=workspace, env=env,
            capture_output=True, text=True, encoding="utf-8", timeout=20,
        )
        assert res.returncode == 0, (res.stdout, res.stderr)
        reply = next(event for event in map(json.loads, res.stdout.splitlines()) if event.get("id") == 1)
        return reply

    if not go:
        denied = call("without-write.xlsx", invocation=command[:-1])
        assert denied.get("error") or denied["result"]["isError"], denied
        assert not (workspace / "without-write.xlsx").exists()

    existing = workspace / "existing.xlsx"
    payload = b"existing user workbook"
    existing.write_bytes(payload)
    rejected = call("existing.xlsx")
    assert rejected["result"]["isError"] and "already exists" in json.dumps(rejected), rejected
    assert existing.read_bytes() == payload
    assert not any(path.name.startswith(".tmp") for path in workspace.iterdir())

    barrier = threading.Barrier(2)

    def competing_export(marker):
        barrier.wait(timeout=5)
        return call("same.xlsx", marker)

    markers = ["EXPORT_ALPHA", "EXPORT_BETA"]
    with ThreadPoolExecutor(max_workers=2) as pool:
        results = list(pool.map(competing_export, markers))
    winners = [marker for marker, response in zip(markers, results)
               if response.get("result", {}).get("isError") is False]
    assert len(winners) == 1, results
    loser = next(marker for marker in markers if marker not in winners)
    with zipfile.ZipFile(workspace / "same.xlsx") as book:
        assert book.testzip() is None
        text = b"".join(book.read(name) for name in book.namelist())
        assert winners[0].encode() in text and loser.encode() not in text
    assert not any(path.name.startswith(".tmp") for path in workspace.iterdir())
