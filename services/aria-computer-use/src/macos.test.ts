import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import test from "node:test";
import {
  callMacosTool,
  findMacosBridgeBinary,
  NotchHudClient,
  runMacosBridge,
} from "./macos.js";
import { BrowserSession } from "./session.js";

test("findMacosBridgeBinary returns null off darwin", () => {
  assert.equal(findMacosBridgeBinary("linux", {}), null);
  assert.equal(findMacosBridgeBinary("win32", {}), null);
});

test("runMacosBridge parses JSON and surfaces bridge errors", () => {
  const ok = runMacosBridge("permissions", [], {
    binary: "/fake/aria-macos-bridge",
    exec: () => JSON.stringify({ ok: true, accessibility_trusted: true }),
  });
  assert.equal(ok.accessibility_trusted, true);

  assert.throws(
    () =>
      runMacosBridge("observe", [], {
        binary: "/fake/aria-macos-bridge",
        exec: () => JSON.stringify({ ok: false, error: "Accessibility permission not granted" }),
      }),
    /Accessibility permission not granted/,
  );
});

test("callMacosTool requires approval for destructive actions and forwards args", async () => {
  const calls: Array<{ bin: string; args: string[] }> = [];
  const approvals: Array<{ action: string; target: string }> = [];
  const exec = (bin: string, args: string[]) => {
    calls.push({ bin, args });
    return JSON.stringify({ ok: true });
  };
  const approve = async (action: string, target: string) => {
    approvals.push({ action, target });
  };

  await callMacosTool("macos_windows", {}, { binary: "/fake/bridge", exec, approve });
  assert.equal(approvals.length, 0);

  await callMacosTool(
    "macos_click",
    { x: 120, y: 240, button: "right" },
    { binary: "/fake/bridge", exec, approve },
  );
  assert.deepEqual(approvals, [{ action: "macOS right click", target: "(120, 240)" }]);
  assert.deepEqual(calls[1].args, ["click", "--x", "120", "--y", "240", "--button", "right"]);

  await callMacosTool(
    "macos_press",
    { key: "c", modifiers: ["cmd"] },
    { binary: "/fake/bridge", exec, approve },
  );
  assert.deepEqual(calls[2].args, ["press", "--key", "c", "--modifiers", "cmd"]);
});

function makeFakeHudProcess() {
  const proc = new EventEmitter() as EventEmitter & {
    stdin: PassThrough;
    stdout: PassThrough;
    stderr: PassThrough;
    kill: () => void;
  };
  proc.stdin = new PassThrough();
  proc.stdout = new PassThrough();
  proc.stderr = new PassThrough();
  proc.kill = () => {
    proc.emit("exit", 0);
  };
  const written: Record<string, unknown>[] = [];
  proc.stdin.setEncoding("utf8");
  proc.stdin.on("data", (chunk: string) => {
    for (const line of chunk.split("\n")) {
      if (line.trim()) written.push(JSON.parse(line));
    }
  });
  return { proc, written };
}

test("NotchHudClient confirmAction handles approve, deny, kill_switch, and timeout", async () => {
  const { proc, written } = makeFakeHudProcess();
  const hud = new NotchHudClient("/fake/bridge", () => proc as never);
  assert.equal(hud.start(), true);
  assert.equal(hud.isRunning(), true);

  const p1 = hud.confirmAction("Allow click?", 500);
  await new Promise((r) => setTimeout(r, 10));
  const req1 = written.find((m) => m.op === "confirm");
  assert.ok(req1 && typeof req1.id === "string");
  proc.stdout.write(`${JSON.stringify({ event: "confirm_decision", id: req1.id, approved: true })}\n`);
  assert.equal(await p1, true);

  const p2 = hud.confirmAction("Allow type?", 500);
  await new Promise((r) => setTimeout(r, 10));
  const req2 = written.filter((m) => m.op === "confirm")[1];
  proc.stdout.write(`${JSON.stringify({ event: "confirm_decision", id: req2.id, approved: false })}\n`);
  assert.equal(await p2, false);

  // Timeout fails closed
  const pTimeout = hud.confirmAction("Timeout?", 25);
  assert.equal(await pTimeout, false);

  // Kill switch aborts pending confirm and marks hud.aborted
  const pKill = hud.confirmAction("Pending during kill", 500);
  await new Promise((r) => setTimeout(r, 10));
  proc.stdout.write(`${JSON.stringify({ event: "kill_switch" })}\n`);
  assert.equal(await pKill, false);
  assert.equal(hud.aborted, true);
  assert.equal(hud.isRunning(), false);
  hud.close();
});

test("BrowserSession uses Notch HUD as single approval entry without duplicate native popup", async () => {
  const { proc, written } = makeFakeHudProcess();
  const hud = new NotchHudClient("/fake/bridge", () => proc as never);
  hud.start();
  const session = new BrowserSession(["https://example.com"], { notchHud: hud });

  // Deny via HUD -> PermissionDeniedError without touching osascript
  const callPromise = session.call("macos_click", { x: 10, y: 20 });
  await new Promise((r) => setTimeout(r, 15));
  const confirmReq = written.find((m) => m.op === "confirm");
  assert.ok(confirmReq && typeof confirmReq.id === "string");
  proc.stdout.write(`${JSON.stringify({ event: "confirm_decision", id: confirmReq.id, approved: false })}\n`);
  await assert.rejects(callPromise, /macOS Notch HUD/);
  await session.close();
});

test("callMacosTool macos_screenshot maps image_base64 to _image", async () => {
  const res = await callMacosTool(
    "macos_screenshot",
    { window_id: 42 },
    {
      binary: "/fake/bridge",
      exec: (_bin, args) => {
        assert.deepEqual(args, ["screenshot", "--window-id", "42"]);
        return JSON.stringify({
          ok: true,
          image_base64: "AQID",
          width_points: 1512,
          height_points: 982,
          scale: 2,
        });
      },
    },
  );
  assert.equal(res._image, "AQID");
  assert.equal("image_base64" in res, false);
  assert.equal(res.width_points, 1512);
});

test("callMacosTool handles macos_scroll, macos_drag, and macos_clipboard", async () => {
  const calls: string[][] = [];
  const approvals: string[] = [];
  const exec = (_bin: string, args: string[]) => {
    calls.push(args);
    return JSON.stringify({ ok: true });
  };
  const approve = async (action: string) => {
    approvals.push(action);
  };

  await callMacosTool("macos_scroll", { dx: 0, dy: -120, x: 100, y: 200 }, { binary: "/fake/bridge", exec, approve });
  assert.equal(approvals.length, 0);
  assert.deepEqual(calls[0], ["scroll", "--dx", "0", "--dy", "-120", "--x", "100", "--y", "200"]);

  await callMacosTool(
    "macos_drag",
    { from_x: 10, from_y: 20, to_x: 110, to_y: 220, steps: 5 },
    { binary: "/fake/bridge", exec, approve },
  );
  assert.deepEqual(approvals, ["macOS drag"]);
  assert.deepEqual(calls[1], ["drag", "--from-x", "10", "--from-y", "20", "--to-x", "110", "--to-y", "220", "--steps", "5"]);

  await callMacosTool(
    "macos_clipboard",
    { action: "write", text: "hello" },
    { binary: "/fake/bridge", exec, approve },
  );
  assert.deepEqual(approvals, ["macOS drag", "macOS clipboard write"]);
  assert.deepEqual(calls[2], ["clipboard", "--action", "write", "--text", "hello"]);
});
