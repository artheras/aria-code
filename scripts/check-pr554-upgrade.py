"""Verify packaged Aria CLI upgrade/rollback in a disposable workspace."""
import argparse
from contextlib import contextmanager
import http.server
import json
import os
from pathlib import Path
import queue
import subprocess
import tempfile
import threading

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--stable-dir", type=Path, required=True, help="Extracted official v0.171.0 package")
parser.add_argument("--candidate-dir", type=Path, required=True, help="Extracted candidate package")
args = parser.parse_args()
suffix = ".exe" if os.name == "nt" else ""
def binary(root, name):
    candidates = [x.resolve() for x in root.rglob(name + suffix)
                  if x.is_file() and not x.is_symlink()]
    if len(candidates) != 1:
        raise RuntimeError(f"Expected exactly one {name} in the specified package.")
    return candidates[0]
stable = binary(args.stable_dir, "aria-runtime")
native = binary(args.candidate_dir, "aria-native")
requests = []
old_prompt = "Synthetic v0.171.0 question: orchard-391"
new_prompt = "Synthetic candidate follow-up: orchard-584"
class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass
    def reply(self, text, content_type):
        body = text.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        self.reply('{"models":[{"model":"fixture-model","name":"fixture-model"}],"data":[{"id":"fixture-model"}]}', "application/json")
    def do_POST(self):
        requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        if self.path.startswith("/v1/"):
            rows = [
                dict(id="fixture", object="chat.completion.chunk", created=0, model="fixture-model", choices=[dict(index=0, delta=dict(content="LOCAL FIXTURE ACK"), finish_reason=None)]),
                dict(id="fixture", object="chat.completion.chunk", created=0, model="fixture-model", choices=[dict(index=0, delta={}, finish_reason="stop")]),
            ]
            self.reply("".join("data: "+json.dumps(row)+"\n\n" for row in rows)+"data: [DONE]\n\n", "text/event-stream")
        else:
            rows = [
                dict(model="fixture-model", message=dict(role="assistant",content="LOCAL FIXTURE ACK"), done=False),
                dict(model="fixture-model", message=dict(role="assistant",content=""), done=True, done_reason="stop", prompt_eval_count=1, eval_count=1),
            ]
            self.reply("\n".join(map(json.dumps, rows))+"\n", "application/x-ndjson")

class FixtureServer(http.server.ThreadingHTTPServer):
    # Let server_close join request handlers instead of abandoning them.
    daemon_threads = False


@contextmanager
def running_fixture():
    with FixtureServer(("127.0.0.1", 0), Fixture) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            # Stop selecting before closing the listening socket (Windows).
            server.shutdown()
            thread.join()


with tempfile.TemporaryDirectory(prefix="aria-packaged-session-check-") as work, running_fixture() as server:
    root = Path(work)
    state = root / "state"
    project = root / "project"
    home = root / "home"
    tmp = root / "tmp"
    for folder in (state, home, project, tmp):
        folder.mkdir()
    config = state / "config.json"
    config.write_text(json.dumps(dict(model="fixture-model", local_provider="ollama", auto_save_sessions=True, check_for_update_on_startup=False, task_isolation="off")), encoding="utf-8")
    env = {k:v for k,v in os.environ.items() if k.upper() in {"SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT"}}
    env.update(dict(HOME=str(home), USERPROFILE=str(home), ARIA_HOME=str(state),
                    XDG_CONFIG_HOME=str(home/"config"), XDG_CACHE_HOME=str(home/"cache"),
                    XDG_DATA_HOME=str(home/"data"), APPDATA=str(home/"roaming"),
                    LOCALAPPDATA=str(home/"local"), TEMP=str(tmp), TMP=str(tmp), TMPDIR=str(tmp),
                    PATH=(str(Path(env["SYSTEMROOT"])/"System32") if os.name=="nt" and "SYSTEMROOT" in env else "/usr/bin:/bin"),
                    NO_PROXY="127.0.0.1"))
    url = f"http://127.0.0.1:{server.server_port}"
    def exchange(cmd, *, turn=None, barrier=False):
        p = subprocess.Popen([str(x) for x in cmd], cwd=project, env=env,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
        events = queue.Queue()
        def read():
            for line in p.stdout:
                events.put(line)
            events.put(None)
        threading.Thread(target=read, daemon=True).start()
        def send(kind, **data):
            p.stdin.write(json.dumps(dict(protocol=1,type=kind,**data))+"\n")
            p.stdin.flush()
        def until(kind):
            while True:
                line = events.get(timeout=45)
                if line is None:
                    raise RuntimeError(f"Runtime closed before {kind} (exit {p.poll()})")
                evt = json.loads(line)
                if evt["type"] == "protocol.error":
                    raise RuntimeError(evt.get("error", "Protocol error"))
                if evt["type"] == kind:
                    return evt
        try:
            if barrier:
                p.stdin.write("\n")
                p.stdin.flush()
            ready = until("session.ready")
            if turn:
                send("turn.submit", turn_id="test-turn", text=turn)
                completed = until("turn.completed")
                assert completed.get("status") == "ok", completed
            send("shutdown")
            until("session.closed")
            assert p.wait(timeout=12) == 0
            return ready
        finally:
            if p.poll() is None:
                p.kill()
                p.wait(timeout=12)
    stable_cmd = [stable,"app","--local","--provider","ollama","--model","fixture-model","--url",url]
    first = exchange(stable_cmd, turn=old_prompt, barrier=True)
    sid = first["session_id"]
    assert any(old_prompt in json.dumps(request) for request in requests), "Stable provider did not receive its test turn"
    checkpoint = config.read_bytes()
    before = len(requests)
    candidate = exchange([native,"chat","--jsonl","--resume",sid,"--","--local","--model","ollama/fixture-model","--url",url], turn=new_prompt)
    assert candidate["session_id"] == sid and candidate.get("restored_messages", 0) >= 2, "Candidate did not restore prior history before ready"
    assert any(old_prompt in json.dumps(request) and new_prompt in json.dumps(request) for request in requests[before:]), "Candidate did not send old and new context together"
    rollback = exchange(stable_cmd+["--resume",sid], barrier=True)
    assert rollback["session_id"] == sid and all(p in json.dumps(rollback) for p in (old_prompt,new_prompt)), "Stable runtime did not reopen both turns after rollback"
    assert config.read_bytes() == checkpoint, "Back-to-back candidate and rollback changed config bytes"

print("PASS: same session, both turns, config unchanged; no publish or network provider calls")
