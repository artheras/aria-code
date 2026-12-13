import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import { openFormProof } from "./form-proof.js";

test("real Chromium: Chinese multiline fill, value rewrite, editables, no duplicate clicks and no secret readback", async (t) => {
  const { chromium } = await import("playwright");
  if (!fs.existsSync(chromium.executablePath()) && process.env.ARIA_COMPUTER_E2E_REQUIRED !== "1") {
    return t.skip("Install Playwright Chromium for real-browser regression tests");
  }
  const ctx = await openFormProof();
  try {
    const loaded = await ctx.call("browser_open", { url: ctx.origin });
    const unicode = "中文第一行\n第二行🚀";
    const fill = await ctx.call("browser_fill", { observation_id: loaded.observation_id, selector: "#notes", text: unicode });
    assert.equal(fill.aria_browser_receipt?.state, "verified");
    assert.equal(fill.aria_browser_receipt?.scope, "ui_field");
    assert.ok(!JSON.stringify(fill.aria_browser_receipt).includes("中文"));
    assert.equal(await ctx.session.page?.evaluate("document.querySelector('#notes').value"), unicode);
    const click = await ctx.call("browser_click", { observation_id: fill.observation_id, selector: "#preview", expect_visible_text: "预览已就绪" });
    assert.equal(click.aria_browser_receipt?.state, "verified");
    const dispatched = await ctx.call("browser_click", { observation_id: click.observation_id, selector: "#preview" });
    assert.equal(dispatched.aria_browser_receipt?.state, "dispatched");
    const rewrite = await ctx.call("browser_fill", { observation_id: dispatched.observation_id, selector: "#rewritten", text: "original" });
    assert.equal(rewrite.aria_browser_receipt?.reason, "value_mismatch");
    assert.equal(rewrite.aria_browser_receipt?.state, "unconfirmed");
    assert.equal(await ctx.session.page?.evaluate("document.querySelector('#rewritten').value"), "ORIGINAL");
    const batch = await ctx.call("browser_batch", { observation_id: rewrite.observation_id, steps: [
      { action: "fill", selector: "#rewritten", text: "second" },
      { action: "click", selector: "#no-op" },
    ] });
    assert.equal(batch.aria_browser_receipt?.state, "unconfirmed");
    assert.equal(await ctx.session.page?.evaluate("document.querySelector('#counter').textContent"), "0");
    const rich = await ctx.call("browser_fill", { observation_id: batch.observation_id, selector: "#rich", text: "中文富文本" });
    assert.equal(rich.aria_browser_receipt?.state, "verified");
    const f = await ctx.call("browser_click", { observation_id: rich.observation_id, selector: "#no-op", expect_visible_text: "不会出现" });
    assert.equal(f.aria_browser_receipt?.state, "unconfirmed");
    assert.equal(await ctx.session.page?.evaluate("document.querySelector('#counter').textContent"), "1");
    const secret = await ctx.call("browser_fill", { observation_id: f.observation_id, selector: "#k", text: "fixture-only-83" });
    assert.equal(secret.aria_browser_receipt?.state, "verified");
    assert.equal(secret.observation_available, false);
    assert.ok(!JSON.stringify(secret).includes("fixture-only"));
  } finally {
    await ctx.close();
  }
});

test("scoped browser verification rejects a hidden scope and never echoes expected text", async (t) => {
  const { chromium } = await import("playwright");
  if (!fs.existsSync(chromium.executablePath()) && process.env.ARIA_COMPUTER_E2E_REQUIRED !== "1") {
    return t.skip("Install Playwright Chromium for real-browser regression tests");
  }
  const ctx = await openFormProof();
  try {
    const open = await ctx.call("browser_open", { url: ctx.origin });
    const absent = await ctx.call("browser_verify", { observation_id:open.observation_id,scope_selector:"body",
      checks:[{kind:"text_absent",expected:"fixture-needle-9320"},{kind:"element_hidden",selector:"#ok"}] });
    assert.equal((absent as unknown as { verification: string }).verification,"verified");
    assert(!JSON.stringify(absent).includes("fixture-needle-9320"));
    const falseAbsence = await ctx.call("browser_verify", { observation_id:open.observation_id,scope_selector:"body",
      checks:[{kind:"text_absent",expected:"只预览"}] });
    assert.equal((falseAbsence as unknown as { verification: string }).verification,"unconfirmed");
    await assert.rejects(ctx.call("browser_verify",{observation_id:open.observation_id,scope_selector:"#ok",
      checks:[{kind:"text_absent",expected:"hidden is not a valid scope"}]}), /exactly one visible element/);
    const forbidden = await ctx.call("browser_verify", { observation_id:open.observation_id,scope_selector:"body",
      checks:[{kind:"field_value_equals",selector:"#k",expected:""}] });
    assert.equal((forbidden as unknown as { verification: string }).verification,"unconfirmed");
  } finally { await ctx.close(); }
});
