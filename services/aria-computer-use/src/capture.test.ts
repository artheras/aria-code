import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { once } from "node:events";
import test from "node:test";
import { BrowserSession, dispatch } from "./server.js";

test("recording cannot use a public origin, downloads, or a persistent profile", () => {
  const root = os.tmpdir();
  assert.throws(() => new BrowserSession(["https://example.org"], { captureRoot: root }), /literal loopback/);
  assert.throws(() => new BrowserSession(["http://127.0.0.1:4096"], { captureRoot: root, profileDir: root }), /fresh profile/);
  assert.throws(() => new BrowserSession(["http://127.0.0.1:4096"], { captureRoot: root, downloadDir: root }), /downloads disabled/);
});

test("text-only MCP transport does not attach screenshot bytes", async () => {
  const session = new BrowserSession([]);
  session.call = async () => ({ _image: "preview", title: "Sandbox" });
  const request = { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "browser_observe" } };
  assert.doesNotMatch(JSON.stringify(await dispatch(session, request, { includeImages: false })), /preview|"image"/);
  assert.match(JSON.stringify(await dispatch(session, request)), /"image"/);
});

test("real Chromium: validate a delayed result, reject pre-existing text, mark no-op unconfirmed, finalize video", async (t) => {
  const { chromium } = await import("playwright");
  if (!fs.existsSync(chromium.executablePath()) && process.env.ARIA_COMPUTER_E2E_REQUIRED !== "1") {
    t.skip("Install Playwright Chromium plus FFmpeg for the video integration test");
    return;
  }
  const html = `<title>Verification sample</title>
    <button id="open">Open</button><button id="noop">No op</button>
    <h2 id="panel" hidden>Verified panel</h2><output>Already here</output>
    <svg aria-hidden="true" width="20" height="20"><circle cx="4" cy="5" r="3" /></svg>
    <script>
     let frame = 0;
     setInterval(() => {
       document.querySelector('circle').setAttribute('cx', String(++frame % 16));
       document.querySelector('svg').style.transform = 'translateX(' + frame % 9 + 'px)';
     }, 20);
     document.querySelector('#open').onclick=()=>setTimeout(()=>document.querySelector('#panel').hidden=false,220);
     document.querySelector('#noop').onclick=()=>document.body.dataset.clicked='once';
    </script>`;
  const httpd = http.createServer((_req, res) => res.end(html));
  httpd.listen(0, "127.0.0.1");
  await once(httpd, "listening");
  const addr = httpd.address();
  assert(addr && typeof addr === "object");
  const origin = `http://127.0.0.1:${addr.port}`;
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "aria-recording-test-"));
  const approval = (summary: string) =>
    summary === `Open a page in Aria's isolated browser?\n${origin}` ||
    [ "#open", "#noop" ].some((x) => summary.includes(`\nSite: ${origin}\nTarget: ${x}\n`));
  const session = new BrowserSession([origin], { captureRoot: root, headless: true, approval });
  try {
    const open = await session.call("browser_open", { url: origin });
    await assert.rejects(session.call("browser_click", { observation_id: open.observation_id, selector: "#open", expect_visible_text: "Already here" }), /already visible/);
    await assert.rejects(session.call("browser_upload", {}), /disabled while recording/);
    // Decorative animation is ongoing, but an actual label change still
    // invalidates the old observation in recording mode.
    await session.page!.evaluate("document.querySelector('#open').setAttribute('aria-label', 'Open panel')");
    await assert.rejects(session.call("browser_click", { observation_id: open.observation_id, selector: "#open", expect_visible_text: "Verified panel" }), /stale/);
    const refreshed = await session.call("browser_observe");
    const click = await session.call("browser_click", { observation_id: refreshed.observation_id, selector: "#open", expect_visible_text: "Verified panel" });
    assert.equal((click.action_verification as { state: string }).state, "verified");
    const noop = await session.call("browser_click", { observation_id: click.observation_id, selector: "#noop", expect_visible_text: "Not present" });
    assert.equal((noop.action_verification as { state: string }).state, "unconfirmed");
    const closed = await session.call("browser_close");
    const recording = closed.video_recording as { state: string; path: string };
    assert.equal(recording.state, "finalized");
    assert.ok(recording.path.startsWith(root + path.sep));
    assert.ok(fs.statSync(recording.path).size > 1000);
  } finally {
    await session.close();
    httpd.close();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
