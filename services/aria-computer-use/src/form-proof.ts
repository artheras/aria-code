import assert from "node:assert/strict";
import http from "node:http";
import { once } from "node:events";
import { BrowserSession, dispatch } from "./server.js";

const fixture = `<!doctype html>
<html lang="zh"><head><meta charset="utf-8"><title>本地表单验收</title></head>
<body><textarea id="notes" aria-label="备注"></textarea>
<button id="preview">只预览</button><h2 id="ok" hidden>预览已就绪</h2>
<input id="rewritten" type="text" aria-label="格式化字段">
<div id="rich" role="textbox" aria-label="富文本" contenteditable="true"></div>
<input id="k" type="password" aria-label="测试字段">
<button id="no-op">无预期反馈</button><span id="counter">0</span>
<script>
  document.querySelector("#preview").onclick = () => { document.querySelector("#ok").hidden = false };
  document.querySelector("#no-op").onclick = () => { const c=document.querySelector("#counter");c.textContent=String(Number(c.textContent)+1); };
  document.querySelector("#rewritten").oninput = (event) => {const el=event.target;setTimeout(()=>{el.value=el.value.toUpperCase()},30)};
</script></body></html>`;

type Receipt = { state: string; action: string; scope: string; reason: string; timings_ms: Record<string, number> };
export async function openFormProof() {
  const host = http.createServer((_req, res) => {
    res.setHeader("Content-Type", "text/html; charset=utf-8");
    res.end(fixture);
  });
  host.listen(0, "127.0.0.1");
  await once(host, "listening");
  const address = host.address();
  assert(address && typeof address === "object");
  const origin = `http://127.0.0.1:${address.port}`;
  const targets = ["#notes", "#preview", "#rewritten", "#rich", "#no-op", "#k"];
  // The only automatic approval in this harness is for its inert loopback
  // fixture, never for arbitrary sites or the real desktop.
  const session = new BrowserSession([origin], {
    headless: true, approvalMode: "strict", approval: (prompt) =>
      prompt === `Open a page in Aria's isolated browser?\n${origin}` ||
      prompt === `Batch (2 steps)\nSite: ${origin}\n1. Fill 6 characters (text hidden) -> #rewritten\n2. Click -> #no-op\nThis may submit or publish content. Approve only after reviewing the page.` ||
      (prompt.startsWith("Fill ") || prompt.startsWith("Click\n")) &&
      targets.some((sel) => prompt.includes(`\nSite: ${origin}\nTarget: ${sel}\n`)),
  });
  let id = 1;
  async function call(name: string, args: Record<string, unknown> = {}) {
    const r = await dispatch(session, { jsonrpc: "2.0", id: id++, method: "tools/call", params: { name, arguments: args } }, { includeImages: false });
    const result = r?.result as { isError: boolean; content: { text: string }[] };
    if (result.isError) throw new Error(result.content[0]?.text);
    return JSON.parse(result.content[0]!.text) as { observation_id: string; observation_available?: boolean; text?: string; aria_browser_receipt?: Receipt; action_verification?: { state: string } };
  }
  return { call, session, origin, close: async () => { await session.close(); host.close(); }};
}
