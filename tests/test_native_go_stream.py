"""Headless Go binary with the actual Google SDK and a local protocol fixture."""
import json
import os
import queue
from pathlib import Path
import shutil
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import socketserver
import struct
import subprocess
import threading
import zipfile

import pytest


class LocalServer(ThreadingHTTPServer):
    """A loopback server that skips HTTPServer's reverse lookup of its own
    address, which can stall past the test timeout on macOS runners."""

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = "localhost", self.server_address[1]


@pytest.fixture
def stream(tmp_path):
    binary = os.environ.get("ARIA_GO_RUNTIME_BINARY")
    if not binary:
        pytest.skip("Build the native Go application before checking its public stream")
    project = tmp_path / "project"
    state = tmp_path / "state"
    project.mkdir()
    state.mkdir()
    (state / "config.json").write_text(json.dumps(dict(local_provider="google", model="gemini-test",
                                                       use_vertexai=False, api_key="fixture-only-key")), encoding="utf-8")
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append(body)
            parts = body["contents"][-1]["parts"]
            response = parts[0].get("functionResponse")
            if response:
                result = response["response"]
                if result["success"]:
                    text = result.get("data", {}).get("content", "Actual write completed.")
                else:
                    text = "Operation declined: " + result["error"]
                output = [{"text": text}]
            else:
                text = parts[0]["text"]
                if text == "read note.txt":
                    output = [dict(functionCall=dict(name="read_file", args=dict(path="note.txt")))]
                elif text == "write note.txt":
                    output = [dict(functionCall=dict(name="write_file", args=dict(path="note.txt", content="Actual SDK native write.\n")))]
                elif text.startswith(("Profile tabular ", "Group tabular ")):
                    group = text.startswith("Group tabular ")
                    path = text.split(" ", 2)[2]
                    args = dict(path=path)
                    if path.endswith(".xlsx"):
                        args["sheet"] = "Evidence"
                    if group:
                        args.update(group_by="Desk", metric="Amount", function="sum")
                    else:
                        args["head"] = 0
                    output = [dict(functionCall=dict(name="aggregate_data" if group else "inspect_data",
                                                     args=args))]
                elif text.startswith("Inspect fixture "):
                    output = [dict(functionCall=dict(name="inspect_3d_asset", args={
                        "path": text.removeprefix("Inspect fixture "),
                    }))]
                elif text == "Inspect demo geometry":
                    output = [dict(functionCall=dict(name="solve_spatial_constraints", args={
                        "operation": "distance_matrix",
                        "objects": [{"name": "left", "position": [0, 0, 0]},
                                    {"name": "right", "position": [0.5, 0, 0]}],
                    }))]
                else:
                    output = [{"text": "你好！"}]
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            record = dict(candidates=[dict(content=dict(role="model", parts=output), finishReason="STOP")])
            self.wfile.write(("data: " + json.dumps(record) + "\n\n").encode())
            self.wfile.flush()

    server = LocalServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    env = dict(os.environ, ARIA_HOME=str(state), ARIA_PYTHON="missing-python-for-this-test",
               GOOGLE_GEMINI_BASE_URL=f"http://127.0.0.1:{server.server_port}", GOOGLE_GENAI_USE_VERTEXAI="false",
               NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost")

    def call(prompt, *args, rust=False):
        if rust:
            native = os.environ.get("ARIA_NATIVE_BINARY")
            if not native:
                pytest.skip("Build the Rust frontend for the complete execution boundary")
            command = [native, "-C", str(project), "exec", "--jsonl", prompt, "--", *args]
            call_env = dict(env, ARIA_RUNTIME=binary)
            data = None
        else:
            command = [binary, "stream", "--format=jsonl", "--quiet", "--no-banner", "--prompt="+prompt, *args]
            call_env = env
            data = "\n"
        process = subprocess.run(command, cwd=project, env=call_env, input=data,
                                 capture_output=True, text=True, encoding="utf-8", timeout=10)
        events = [json.loads(line) for line in process.stdout.splitlines()]
        assert events, (process.returncode, process.stderr)
        assert events[0]["type"] == "turn.started"
        assert events[-1]["type"] == "turn.completed"
        assert sum(e["type"] == "turn.completed" for e in events) == 1
        return process, events
    call.env = env
    yield project, state, requests, call
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)


def test_real_app_forks_undoes_and_regenerates_without_replaying_saved_tools(stream):
    project, state, requests, call = stream
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the native session helper first")
    sessions = state / "sessions"
    sessions.mkdir()
    messages = [dict(role="user", content="first"), dict(role="assistant", content="one"),
                dict(role="user", content="second"), dict(role="assistant", content="two")]
    cache = [
        dict(role="user", parts=[dict(text="first")]),
        dict(role="model", parts=[dict(thoughtSignature="c2lnbmVk", functionCall=dict(
            id="past", name="write_file", args=dict(path="never.txt", content="not replayed"),
        ))]),
        dict(role="user", parts=[dict(functionResponse=dict(id="past", name="write_file", response=dict(success=False)))]),
        dict(role="model", parts=[dict(text="one")]),
        dict(role="user", parts=[dict(text="second")]),
        dict(role="model", parts=[dict(text="two")]),
    ]
    (sessions / "saved.json").write_text(json.dumps(dict(
        id="saved", messages=messages, provider_contents=cache, metadata=dict(title="Original", future="keep"),
    )), encoding="utf-8")
    process = subprocess.Popen(
        [os.environ["ARIA_GO_RUNTIME_BINARY"], "app", "--resume=saved"], cwd=project,
        env=dict(call.env, ARIA_NATIVE_BINARY=native), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, text=True, encoding="utf-8",
    )
    events = queue.Queue()

    def read():
        for line in process.stdout:
            events.put(json.loads(line))

    def until(kind):
        while True:
            event = events.get(timeout=20)
            assert event["type"] not in ("protocol.error", "session.failed", "input.requested", "tool.started"), event
            if event["type"] == kind:
                return event

    def command(text):
        process.stdin.write(json.dumps(dict(protocol=1, type="turn.submit", turn_id=text.split()[0][1:], text=text)) + "\n")
        process.stdin.flush()
        assert until("turn.completed")["status"] == "ok"
        return until("session.state")

    threading.Thread(target=read, daemon=True).start()
    try:
        process.stdin.write("\n")
        process.stdin.flush()
        assert until("session.ready")["session_id"] == "saved"
        command("/fork Copy")
        copies = [json.loads(path.read_text(encoding="utf-8")) for path in sessions.glob("*.json") if path.stem != "saved"]
        assert len(copies) == 1
        fork = copies[0]
        assert fork["messages"] == messages and fork["provider_contents"] == cache
        assert fork["metadata"]["title"] == "Copy" and fork["metadata"]["forked_from"] == "saved"
        assert fork["metadata"]["future"] == "keep"
        assert not requests
        command("/undo")
        active = json.loads((sessions / "saved.json").read_text(encoding="utf-8"))
        assert active["messages"] == messages[:2] and active["provider_contents"] == cache[:4]
        assert not requests
        command("/regen")
        active = json.loads((sessions / "saved.json").read_text(encoding="utf-8"))
        assert active["messages"][0] == messages[0]
        assert active["messages"][-1]["content"] == "你好！"
        assert len(active["messages"]) == 2 and len(requests) == 1
        assert requests[0]["contents"][-1]["parts"][0]["text"] == "first"
        assert not (project / "never.txt").exists()
        process.stdin.write(json.dumps(dict(protocol=1, type="shutdown")) + "\n")
        process.stdin.flush()
        until("session.closed")
        assert process.wait(timeout=10) == 0
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)


def test_native_stream_reads_actual_file_and_saves_session(stream):
    project, state, requests, call = stream
    evidence = "unpredictable-file-marker-" + os.urandom(8).hex()
    (project / "note.txt").write_text(evidence, encoding="utf-8")
    process, events = call("read note.txt")
    assert process.returncode == 0, process.stderr
    assert evidence in events[-1]["response"]
    assert len(requests) == 2
    assert [e["tool"] for e in events if e["type"] == "tool.started"] == ["read_file"]
    session_id = events[-1]["session_id"]
    saved = json.loads((state / "sessions" / (session_id + ".json")).read_text(encoding="utf-8"))
    assert evidence in saved["messages"][-1]["content"]


def test_native_stream_refuses_unapproved_write_then_accepts_explicit_grant(stream):
    project, _, _, call = stream
    process, events = call("write note.txt")
    assert process.returncode == 0, process.stderr
    assert "approval required" in events[-1]["response"]
    assert not (project / "note.txt").exists()
    assert not any(e["type"] == "approval.requested" for e in events)
    process, events = call("write note.txt", "--allow-tools", "write_file")
    assert process.returncode == 0, process.stderr
    assert (project / "note.txt").read_text(encoding="utf-8") == "Actual SDK native write.\n"
    assert events[-1]["success"] is True
    # The headless result ends with the delivery report, written from what ran.
    delivery = events[-1]["delivery"]
    assert delivery["status"] == "done"
    [changed] = delivery["changed"]
    assert os.path.samefile(changed.pop("path"), project / "note.txt")
    assert changed == dict(added=1, removed=0, created=True, symbols=[], tested_by=[])
    assert delivery["text"].startswith("DONE\n\nChanged\n  A note.txt  +1\n")
    assert "Review the changes — no check ran" in delivery["text"]


def test_native_stream_greeting_has_no_tools_and_prompt_is_literal(stream):
    project, _, requests, call = stream
    process, events = call("你好")
    assert process.returncode == 0, process.stderr
    assert events[-1]["response"] == "你好！"
    assert not requests[0].get("tools")
    assert not any(e["type"] == "tool.started" for e in events)
    process, _ = call("literal ; $(touch SHOULD_NOT_EXIST)")
    assert process.returncode == 0, process.stderr
    assert not (project / "SHOULD_NOT_EXIST").exists()


def test_native_stream_nonzero_shell_exit_remains_failure(stream):
    _, _, requests, call = stream
    process, events = call("!echo actual-command-output & exit 7" if os.name == "nt" else "!printf actual-command-output; exit 7",
                           "--allow-tools", "run_command")
    assert process.returncode == 1
    result = next(e for e in events if e["type"] == "tool.completed")
    assert result["exit_code"] == 7 and result["success"] is False
    assert "actual-command-output" in result["output"]
    assert not requests


def test_rust_exec_and_go_sdk_keep_existing_jsonl_contract(stream):
    _, _, _, call = stream
    process, events = call("你好", rust=True)
    assert process.returncode == 0, process.stderr
    assert events[-1]["response"] == "你好！" and events[-1]["success"] is True


def test_packaged_exec_applies_rust_local_route_before_network(tmp_path):
    native = os.environ.get("ARIA_NATIVE_BINARY")
    runtime = os.environ.get("ARIA_GO_RUNTIME_BINARY")
    if not native or not runtime:
        pytest.skip("Build the Rust launcher and Go runtime first")
    tag = "research-team/model:Q4"
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, data, content_type):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            requests.append((self.command, self.path, None))
            self.reply(json.dumps({"data": [{"id": tag}]}).encode(), "application/json")

        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append((self.command, self.path, body["model"]))
            event = {"choices": [{"index": 0, "delta": {"content": "LOCAL_OK"}, "finish_reason": "stop"}]}
            message = ("data: " + json.dumps(event) + "\n\ndata: [DONE]\n\n").encode()
            self.reply(message, "text/event-stream")

    server = LocalServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    user_state = tmp_path / "state"
    user_state.mkdir()
    (user_state / "config.json").write_text(json.dumps({
        "local_provider": "openai", "model": "openai/cloud", "base_url": "https://example.invalid/v1",
    }), encoding="utf-8")
    env = dict(os.environ, ARIA_HOME=str(user_state), ARIA_RUNTIME=runtime,
               OLLAMA_HOST="http://192.0.2.1:19011", HTTP_PROXY="http://127.0.0.1:1",
               HTTPS_PROXY="http://127.0.0.1:1", NO_PROXY="", no_proxy="",
               ARIA_HOST_MODEL_POLICY=str(tmp_path / "not-an-executable"))
    endpoint = f"http://127.0.0.1:{server.server_port}/v1"

    def invoke(model, url):
        return subprocess.run(
            [native, "-C", str(tmp_path), "exec", "--jsonl", "hello", "--",
             "--local", "--url", url, "--model", model],
            env=env, cwd=tmp_path, capture_output=True, text=True, encoding="utf-8", timeout=20,
        )

    try:
        # The legacy Go path did not interpret the local/ shorthand. Success
        # proves the real Rust launcher supplied the new hosted helper.
        good = invoke("local/" + tag, endpoint)
        assert good.returncode == 0, (good.stdout, good.stderr)
        assert "LOCAL_OK" in good.stdout
        assert ("POST", "/v1/chat/completions", tag) in requests
        assert ("GET", "/v1/models", None) in requests
        n = len(requests)
        bad_model = invoke("openai/cloud", endpoint)
        bad_url = invoke("ollama/" + tag, "http://192.0.2.1:19001")
        assert bad_model.returncode != 0 and "model prefix" in bad_model.stderr
        assert bad_url.returncode != 0 and "loopback" in bad_url.stderr
        assert len(requests) == n
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


@pytest.mark.parametrize(("profile", "api_path"), [
    ("local", "/v1"),
    ("lmstudio", "/v1"),
    ("llamacpp", "/v1"),
    ("vllm", "/v1"),
])
@pytest.mark.parametrize(("tool", "arguments", "error"), [
    ("price_option", {"s": 100, "k": 100, "t": 1, "r": 0.05}, None),
    ("run_backtest", {"bars": [{"close": 100, "signal": 1}, {"close": 110, "signal": 0}]}, None),
    ("price_option", {"s": 100, "k": 100, "t": 1, "is_call": "no"}, "is_call must be a boolean"),
    ("inspect_data", {"path": "review.xlsx", "sheet": "Evidence"}, None),
    ("aggregate_data", {"path": "review.xlsx", "sheet": "Evidence", "group_by": "Desk", "metric": "Amount", "function": "sum"}, None),
], ids=["option", "backtest", "tool-error", "excel-inspect", "excel-aggregate"])
def test_packaged_local_tool_round_trip(tmp_path, profile, api_path, tool, arguments, error):
    # This fixture exercises the OpenAI-compatible protocol, not model quality.
    required = ("ARIA_NATIVE_BINARY", "ARIA_GO_RUNTIME_BINARY", "ARIA_QUANT_BINARY")
    if not all(os.environ.get(key) for key in required):
        pytest.skip("Build the Rust launcher, Go runtime and quant companion first")
    suffix = ".exe" if os.name == "nt" else ""
    bundle = tmp_path / "installed Aria"
    internal = bundle / "_internal"
    internal.mkdir(parents=True)
    launcher = bundle / ("aria-code-bin" + suffix)
    for env_key, target in zip(required, (
        launcher, bundle / ("aria-runtime" + suffix), internal / ("aria-quant" + suffix)
    )):
        shutil.copy2(Path(os.environ[env_key]).resolve(strict=True), target)
    project = tmp_path / "workspace"
    project.mkdir()
    excel = tool in {"inspect_data", "aggregate_data"}
    workbook = project / "review.xlsx"
    if excel:
        shutil.copy2(launcher, internal / ("aria-native" + suffix))
        write_tabular_book(workbook)
    workbook_bytes = workbook.read_bytes() if excel else None
    state = tmp_path / "state"
    state.mkdir()
    # Intentionally configure a cloud default; --local must win before any request.
    (state / "config.json").write_text(json.dumps({
        "local_provider": "openai", "model": "openai/cloud", "base_url": "https://example.invalid/v1",
    }), encoding="utf-8")

    # Preserve a locally served, case-sensitive operator-chosen model ID.
    model = "Research-Team/Local-Quant:Q4"
    call_id = "quant-case-1"
    requests = []
    completions = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, body, content_type):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            requests.append(("GET", self.path))
            self.reply(json.dumps({"data": [{"id": model}]}).encode(), "application/json")

        def do_POST(self):
            requests.append(("POST", self.path))
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            completions.append(body)
            if len(completions) == 1:
                raw = json.dumps(arguments)
                cut = len(raw) // 2
                deltas = [
                    ({"tool_calls": [{"index": 0, "id": call_id, "type": "function",
                                      "function": {"name": tool, "arguments": raw[:cut]}}]}, None),
                    ({"tool_calls": [{"index": 0, "function": {"arguments": raw[cut:]}}]}, "tool_calls"),
                ]
            else:
                deltas = [({"content": "LOCAL_TOOL_DONE"}, "stop")]
            payload = "".join("data: " + json.dumps({
                "choices": [{"index": 0, "delta": delta, "finish_reason": reason}],
            }) + "\n\n" for delta, reason in deltas)
            self.reply((payload + "data: [DONE]\n\n").encode(), "text/event-stream")

    # There is no quant binary on PATH and no override. The installed launcher
    # must find the adjacent Go runtime and it must find the bundled quant helper.
    empty_path = tmp_path / "empty PATH"
    empty_path.mkdir()
    env = dict(os.environ, PATH=str(empty_path), ARIA_HOME=str(state), ARIA_OFFLINE="1",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
               NO_PROXY="", no_proxy="")
    for key in (*required, "ARIA_RUNTIME", "ARIA_HOST_MODEL_POLICY"):
        env.pop(key, None)
    server = LocalServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        def run(selected):
            return subprocess.run(
                [str(launcher), "-C", str(project), "exec", "--jsonl", "Do a local tool check.",
                 "--", "--local", "--url", f"http://127.0.0.1:{server.server_port}{api_path}",
                 "--model", f"{profile}/{selected}"],
                cwd=project, env=env, capture_output=True, text=True, encoding="utf-8", timeout=20,
            )

        if tool == "price_option" and error is None:
            missing = run(model.lower())
            assert missing.returncode != 0, (missing.stdout, missing.stderr)
            assert model in missing.stderr + missing.stdout
            assert requests == [("GET", api_path + "/models")]

        result = run(model)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
    assert result.returncode == 0, (result.stdout, result.stderr)
    events = [json.loads(line) for line in result.stdout.splitlines()]
    tools = [e for e in events if e["type"] == "tool.completed"]
    assert [(e["tool"], e["success"]) for e in tools] == [(tool, error is None)], events
    assert not any(e["type"] in {"approval.requested", "input.requested", "protocol.error"} for e in events)
    assert events[-1]["type"] == "turn.completed"
    final = events[-1]["response"]
    assert final.splitlines()[0] == "LOCAL_TOOL_DONE"
    if not error and not excel:
        assert f"aria-quant ({tool}) | verified | not a market quote" in final
    elif error:
        assert "Sources you can check" not in final
    assert ("GET", api_path + "/models") in requests
    assert [path for method, path in requests if method == "POST"] == [api_path + "/chat/completions"] * 2
    first, second = completions
    assert first["model"] == second["model"] == model
    assert tool in {t["function"]["name"] for t in first["tools"]}
    assistant, response = second["messages"][-2:]
    assert assistant["role"] == "assistant"
    assert assistant["tool_calls"][0]["id"] == response["tool_call_id"] == call_id
    assert json.loads(assistant["tool_calls"][0]["function"]["arguments"]) == arguments
    assert response["role"] == "tool"
    output = json.loads(response["content"])
    if error:
        assert output == {"success": False, "error": error}
    else:
        assert output["success"] is True
        data = output["data"]
        if tool == "inspect_data":
            assert data["sheet"] == "Evidence" and data["formula_count"] == 1
            assert data["row_count"] == 2 and data["columns"] == ["Desk", "Amount"]
            assert "avg: 6.00" in data["summary"]
        elif tool == "aggregate_data":
            assert data["top_results"] == [{"count": 2, "group": "Research", "value": 12}]
        elif tool == "price_option":
            assert data["source"] == "aria-quant"
            assert data["greeks"]["price"] == pytest.approx(10.4506, abs=0.001)
        else:
            assert data["source"] == "aria-quant"
            assert data["total_return_pct"] > 0 and data["total_trades"] == 2
            assert len(data["recent_trades"]) == 2
    if excel:
        assert list(project.iterdir()) == [workbook]
        assert workbook.read_bytes() == workbook_bytes
    else:
        assert not list(project.iterdir())

def test_packaged_exec_uses_rust_for_the_spatial_tool(stream):
    project, _, requests, call = stream
    process, events = call("Inspect demo geometry", rust=True)
    assert process.returncode == 0, (process.stdout, process.stderr)
    assert any(e["type"] == "tool.completed" and e["tool"] == "solve_spatial_constraints"
               and e["success"] for e in events)
    result = next(part["functionResponse"]["response"]
                  for record in requests
                  for turn in record["contents"]
                  for part in turn["parts"]
                  if part.get("functionResponse", {}).get("name") == "solve_spatial_constraints")
    assert result["success"] is True
    assert result["data"]["min_clearance_m"] == 0.4
    assert result["data"]["pairs"][0]["center_distance_m"] == 0.5
    assert not list(project.iterdir())


def write_tabular_book(path):
    workbook = ('<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
                '<sheets><sheet name="Cover" sheetId="1" r:id="rId1"/>'
                '<sheet name="Evidence" sheetId="2" r:id="rId2"/></sheets></workbook>')
    rel_type = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"
    rels = (f'<Relationships><Relationship Id="rId1" Type="{rel_type}" Target="worksheets/sheet1.xml"/>'
            f'<Relationship Id="rId2" Type="{rel_type}" Target="worksheets/sheet2.xml"/></Relationships>')
    cover = ('<worksheet><sheetData><row><c r="A1" t="inlineStr"><is><t>Cover only</t></is></c>'
             '</row></sheetData></worksheet>')
    evidence = ('<worksheet><sheetData><row><c r="A1" t="inlineStr"><is><t>Desk</t></is></c>'
                '<c r="B1" t="inlineStr"><is><t>Amount</t></is></c></row>'
                '<row><c r="A2" t="inlineStr"><is><t>Research</t></is></c>'
                '<c r="B2"><f>2+3</f><v>5</v></c></row>'
                '<row><c r="A3" t="inlineStr"><is><t>Research</t></is></c>'
                '<c r="B3"><v>7</v></c></row></sheetData></worksheet>')
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as book:
        book.writestr("xl/workbook.xml", workbook)
        book.writestr("xl/_rels/workbook.xml.rels", rels)
        book.writestr("xl/worksheets/sheet1.xml", cover)
        book.writestr("xl/worksheets/sheet2.xml", evidence)


@pytest.mark.parametrize("fmt", ["csv", "csv-crlf", "jsonl", "xlsx"])
@pytest.mark.parametrize("op", ["inspect_data", "aggregate_data"])
def test_packaged_tabular_tools_use_rust(stream, fmt, op):
    project, _, requests, call = stream
    name = f"sample.{fmt.removesuffix('-crlf')}"
    source = project / name
    if fmt in ("csv", "csv-crlf"):
        payload = b'Desk,Amount,Note\nResearch,5,"two\nlines"\nResearch,7,plain\n'
        source.write_bytes(payload.replace(b"\n", b"\r\n") if fmt == "csv-crlf" else payload)
    elif fmt == "jsonl":
        source.write_text('{"Desk":"Research","Amount":5}\n{"Desk":"Research","Amount":7}\n', encoding="utf-8")
    else:
        write_tabular_book(source)
    original = source.read_bytes()
    prompt = ("Profile" if op == "inspect_data" else "Group") + " tabular " + name
    process, events = call(prompt, rust=True)
    assert process.returncode == 0, (process.stdout, process.stderr)
    assert any(e["type"] == "tool.completed" and e["tool"] == op and e["success"] for e in events), (process.stdout, process.stderr)
    data = next(part["functionResponse"]["response"]["data"] for record in requests
                for turn in record["contents"] for part in turn["parts"]
                if part.get("functionResponse", {}).get("name") == op)
    if op == "inspect_data":
        assert data["row_count"] == 2 and {"Desk", "Amount"}.issubset(data["columns"])
        assert "avg: 6.00" in data["summary"] and "Sample Rows" not in data["summary"]
        if fmt == "xlsx":
            assert (data["sheet"], data["sheets"], data["formula_count"]) == ("Evidence", ["Cover", "Evidence"], 1)
            assert "Cover only" not in data["summary"]
    else:
        assert data["total_rows"] == 2 and data["groups_count"] == 1
        assert data["top_results"] == [{"count": 2, "group": "Research", "value": 12}]
    assert source.read_bytes() == original
    assert sorted(p.name for p in project.iterdir()) == [name]


def asset_fixture(kind):
    obj = b"v 0 0 0\nv 2 0 0\nv 0 3 0\nusemtl plain\nf 1 2 3\n"
    ascii_stl = b"solid tri\nvertex 0 0 0\nvertex 2 0 0\nvertex 0 3 0\nendfacet\nendsolid tri\n"
    binary_stl = bytes(80) + struct.pack("<I12fH", 1, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0)
    gltf = json.dumps({"asset": {"version": "2.0"},
                       "buffers": [{"uri": "not-read.bin", "byteLength": 36}],
                       "accessors": [{"min": [0, 0, 0], "max": [2, 3, 0], "count": 3}],
                       "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
                       "materials": [{}]}).encode()
    chunk = gltf + b" " * (-len(gltf) % 4)
    glb = struct.pack("<4sIII4s", b"glTF", 2, 20 + len(chunk), len(chunk), b"JSON") + chunk
    return {"obj": ("triangle.OBJ", obj, 1), "ascii-stl": ("triangle.stl", ascii_stl, 0),
            "binary-stl": ("binary.stl", binary_stl, 0), "gltf": ("triangle.gltf", gltf, 1),
            "glb": ("triangle.glb", glb, 1)}[kind]


@pytest.mark.parametrize("kind", ["obj", "ascii-stl", "binary-stl", "gltf", "glb"])
def test_packaged_exec_inspects_3d_assets_through_rust(stream, kind):
    project, _, requests, call = stream
    name, payload, materials = asset_fixture(kind)
    (project / name).write_bytes(payload)
    process, events = call("Inspect fixture " + name, rust=True)
    assert process.returncode == 0, (process.stdout, process.stderr)
    assert any(e["type"] == "tool.completed" and e["tool"] == "inspect_3d_asset"
               and e["success"] for e in events)
    response = next(part["functionResponse"]["response"] for record in requests
                    for turn in record["contents"] for part in turn["parts"]
                    if part.get("functionResponse", {}).get("name") == "inspect_3d_asset")
    dt = "." + name.rsplit(".", 1)[1].lower()
    assert response["success"] is True
    assert response["data"] == {
        "format": dt, "file_size_bytes": len(payload), "vertex_count": 3, "triangle_count": 1,
        "bounding_box_min": [0, 0, 0], "bounding_box_max": [2, 3, 0], "center": [1, 1.5, 0],
        "dimensions": [2, 3, 0], "material_count": materials, "texture_count": 0,
        "animation_count": 0, "recommendations": None,
        "summary": f"{dt[1:].upper()} 3D model | 1 triangles | 3 vertices | BoundingBox: [2.00, 3.00, 0.00]m | Size: {len(payload) / 1024:.1f} KB",
    }
    assert sorted(p.name for p in project.iterdir()) == [name]


def test_3d_asset_packaged_exec_returns_rust_error(stream):
    project, _, requests, call = stream
    (project / "broken.glb").write_bytes(b"NOPE" + bytes(16))
    process, events = call("Inspect fixture broken.glb", rust=True)
    assert process.returncode == 0
    assert any(e["type"] == "tool.completed" and e["tool"] == "inspect_3d_asset"
               and not e["success"] for e in events)
    response = next(part["functionResponse"]["response"] for record in requests
                    for turn in record["contents"] for part in turn["parts"]
                    if part.get("functionResponse", {}).get("name") == "inspect_3d_asset")
    assert response == {"success": False, "error": "failed to inspect 3D asset: invalid GLB magic header"}


@pytest.mark.parametrize("paired", [False, True], ids=["compatibility-host", "rust-startup-restore"])
def test_app_startup_resume_then_cancel_and_decline(stream, paired):
    project, state, _, call = stream
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the Rust history converter first")
    session_dir = state / "sessions"
    session_dir.mkdir(exist_ok=True)
    original = [{"role": "user", "content": "saved startup evidence"}]
    path = session_dir / "resumeme.json"
    path.write_text(json.dumps({"id": "resumeme", "messages": original, "metadata": {"future": "kept"}}),
                    encoding="utf-8")
    runtime = os.environ["ARIA_GO_RUNTIME_BINARY"]
    env = dict(call.env, ARIA_NATIVE_BINARY=native)
    env.pop("ARIA_HOST_SESSION_RESTORE", None)
    if paired:
        env.update(ARIA_RUNTIME=runtime, ARIA_HOST_SESSION_RESTORE=str(state / "undesired-helper"))
        argv = [native, "-C", str(project), "chat", "--jsonl", "--resume", "resumeme"]
    else:
        argv = [runtime, "app", "--resume=resumeme"]
    process = subprocess.Popen(
        argv, cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, text=True, encoding="utf-8",
    )
    events = queue.Queue()

    def read():
        for line in process.stdout:
            events.put(json.loads(line))
        events.put(None)

    def send(kind, **payload):
        process.stdin.write(json.dumps({"type": kind, "protocol": 1, **payload}) + "\n")
        process.stdin.flush()

    def until(kind):
        while True:
            event = events.get(timeout=20)
            if event is None:
                raise AssertionError(f"app closed waiting for {kind}: {process.stderr.read()}")
            assert event["type"] not in ("protocol.error", "session.failed"), event
            if event["type"] == kind:
                return event

    threading.Thread(target=read, daemon=True).start()
    try:
        if not paired:
            process.stdin.write("\n")
            process.stdin.flush()
        assert until("session.ready")["messages"] == original

        send("turn.submit", turn_id="cancel-me", text="write note.txt")
        assert until("approval.requested")["turn_id"] == "cancel-me"
        send("turn.cancel", turn_id="cancel-me")
        assert until("turn.completed")["status"] == "cancelled"
        until("session.state")
        assert not (project / "note.txt").exists()

        send("turn.submit", turn_id="decline-me", text="write note.txt")
        menu = until("approval.requested")
        send("dialog.respond", turn_id="decline-me", request_id=menu["request_id"], choice=2)
        followup = until("input.requested")
        send("dialog.respond", turn_id="decline-me", request_id=followup["request_id"], text="No file changes.")
        assert until("turn.completed")["turn_id"] == "decline-me"
        until("session.state")
        assert not (project / "note.txt").exists()
        send("shutdown")
        until("session.closed")
        assert process.wait(timeout=10) == 0
        saved = json.loads(path.read_text(encoding="utf-8"))
        assert saved["messages"][0] == original[0]
        assert saved["metadata"]["future"] == "kept"
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)


def test_paired_restore_does_not_fall_back_after_helper_failure(stream):
    project, state, _, call = stream
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the paired Rust frontend first")
    session_dir = state / "sessions"
    session_dir.mkdir(exist_ok=True)
    config = state / "config.json"
    settings = json.loads(config.read_text(encoding="utf-8"))
    settings["last_session_id"] = "saved"
    config.write_text(json.dumps(settings), encoding="utf-8")
    saved = session_dir / "saved.json"
    saved.write_text(json.dumps({"id": "saved", "messages": [{"role": "user", "content": "prior work"}]}),
                     encoding="utf-8")
    runtime = os.environ["ARIA_GO_RUNTIME_BINARY"]
    env = dict(call.env, ARIA_RUNTIME=runtime, ARIA_NATIVE_BINARY=native,
               ARIA_HOST_SESSION_RESTORE=str(state / "undesired-helper"))
    before = saved.read_bytes(), config.read_bytes()
    failure = subprocess.run([runtime, "app", "--resume=saved"], cwd=project, env=env, input="\n",
                             capture_output=True, text=True, encoding="utf-8", timeout=25)
    assert failure.returncode != 0
    assert any(json.loads(line)["type"] == "session.failed" for line in failure.stdout.splitlines())
    assert (saved.read_bytes(), config.read_bytes()) == before


def test_paired_restore_invalid_session_keeps_local_config_and_files(stream):
    project, state, requests, call = stream
    native = os.environ.get("ARIA_NATIVE_BINARY")
    if not native:
        pytest.skip("Build the paired Rust frontend first")
    config = state / "config.json"
    (state / "sessions").mkdir()
    invalid = state / "sessions" / "saved.json"
    invalid.write_text(json.dumps({"id": "saved", "messages": [{"role": "not-a-role", "content": "keep"}]}),
                       encoding="utf-8")
    before = invalid.read_bytes(), config.read_bytes()
    runtime = os.environ["ARIA_GO_RUNTIME_BINARY"]
    env = dict(call.env, ARIA_NATIVE_BINARY=native, ARIA_HOST_SESSION_RESTORE=os.path.abspath(native))
    result = subprocess.run([runtime, "app", "--resume=saved", "--local", "--model=ollama/user:tag",
                             "--url=http://127.0.0.1:12193"], cwd=project, env=env, input="\n",
                            capture_output=True, text=True, encoding="utf-8", timeout=25)
    assert result.returncode != 0
    events = [json.loads(line) for line in result.stdout.splitlines()]
    assert events[0]["type"] == "session.failed"
    assert "invalid message role" in events[0]["error"]
    assert (invalid.read_bytes(), config.read_bytes()) == before
    assert list((state / "sessions").iterdir()) == [invalid]
    assert not requests
