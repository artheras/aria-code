import assert from "node:assert/strict";
import test from "node:test";
import { callMacosTool, findMacosBridgeBinary, runMacosBridge } from "./macos.js";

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
