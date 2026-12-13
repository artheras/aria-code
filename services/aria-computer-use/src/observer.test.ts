import assert from "node:assert/strict";
import test from "node:test";
import { chromium } from "playwright";
import { EXTRACT_ELEMENTS_SCRIPT } from "./observer.js";

test("browser observation includes disclosures and distinct sibling controls without showing input values",async()=>{
 const browser=await chromium.launch({headless:true});
 try{
  const page=await browser.newPage();
  await page.setContent(`<section id="alpha"><button>Save alpha</button><details><summary>Expand</summary><button>Not yet visible</button></details></section>
   <section id="beta"><button>Save beta</button><label for="intro">Introduction</label><input id="intro" value="private fixture text">
   <div inert><button>Unavailable</button></div><div aria-hidden="true"><button>Hidden label</button></div></section>`);
  const controls=await page.evaluate<Array<{selector:string;label:string}>>(EXTRACT_ELEMENTS_SCRIPT);
  assert(!JSON.stringify(controls).includes("private fixture text"));
  assert.deepEqual(controls.map(x=>x.label),["Save alpha","Expand","Save beta","Introduction"]);
  for(const el of controls)assert.equal(await page.locator(el.selector).count(),1);
  await page.locator(controls[1].selector).click();
  const expanded=await page.evaluate<Array<{label:string}>>(EXTRACT_ELEMENTS_SCRIPT);
  assert(expanded.some(x=>x.label==="Not yet visible"));
 }finally{await browser.close();}
});
