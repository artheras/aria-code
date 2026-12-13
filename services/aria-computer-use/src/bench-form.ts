import assert from "node:assert/strict";
import os from "node:os";
import { performance } from "node:perf_hooks";
import { openFormProof } from "./form-proof.js";

const warmup = 5;
const measured = Number(process.argv[2] ?? "30");
assert(Number.isInteger(measured) && measured >= 10 && measured <= 200, "Run 10–200 measured iterations");
const phases = new Map<string, number[]>();
function record(key: string, ms: number, active: boolean) {
  if (!active) return;
  const list = phases.get(key) ?? [];
  list.push(ms);
  phases.set(key, list);
}
function stats(samples: number[]) {
  const a = [...samples].sort((a,b) => a-b);
  const pct = (q: number) => Math.round(1000 * a[Math.max(0,Math.ceil(q*a.length)-1)]!)/1000;
  return { n: a.length, p50_ms: pct(.50), p95_ms: pct(.95), p99_ms: pct(.99) };
}
const ctx = await openFormProof();
const errors: { iteration: number; stage: string }[] = [];
let fillVerified = 0;
let clickVerified = 0;
try {
  for (let i = 0; i < warmup + measured; i++) {
    let stage = "open";
    const counted = i >= warmup;
    try {
      const t0 = performance.now();
      const start = await ctx.call("browser_open", { url: ctx.origin });
      record("open_and_observe", performance.now()-t0, counted);
      stage = "fill";
      const t1 = performance.now();
      const f = await ctx.call("browser_fill", { observation_id: start.observation_id, selector: "#notes", text: `第 ${i} 次\n中文🚀` });
      record("fill_roundtrip", performance.now()-t1, counted);
      for (const [p, ms] of Object.entries(f.aria_browser_receipt?.timings_ms ?? {})) record("fill_"+p, ms, counted);
      const fillTiming = f.aria_browser_receipt?.timings_ms;
      if (fillTiming) record("fill_request_to_dispatch_complete_without_approval", fillTiming.preflight! + fillTiming.dispatch!, counted);
      assert.equal(f.aria_browser_receipt?.state, "verified");
      if (counted) fillVerified++;
      stage = "click";
      const t2 = performance.now();
      const c = await ctx.call("browser_click", { observation_id: f.observation_id, selector: "#preview", expect_visible_text: "预览已就绪" });
      record("click_roundtrip", performance.now()-t2, counted);
      for (const [p, ms] of Object.entries(c.aria_browser_receipt?.timings_ms ?? {})) record("click_"+p, ms, counted);
      const clickTiming = c.aria_browser_receipt?.timings_ms;
      if (clickTiming) record("click_request_to_dispatch_complete_without_approval", clickTiming.preflight! + clickTiming.dispatch!, counted);
      assert.equal(c.aria_browser_receipt?.state, "verified");
      if (counted) clickVerified++;
    } catch {
      errors.push({ iteration:i, stage });
    }
  }
} finally { await ctx.close(); }
const { chromium } = await import("playwright");
console.log(JSON.stringify({
  environment: { os: os.platform(), arch: os.arch(), node: process.version, cpu: os.cpus()[0]?.model },
  scope: "one headless Chromium browser, loopback synthetic form, no model/network/interactive approval; benchmark host permits only fixture actions",
  playright_chromium: chromium.executablePath().split("/").find((p)=>p.startsWith("chromium-")),
  warmup, measured, fill_verified: fillVerified, click_verified: clickVerified, errors,
  timings: Object.fromEntries([...phases].map(([k,a])=>[k,stats(a)])),
},null,2));
if (errors.length) process.exitCode = 1;
