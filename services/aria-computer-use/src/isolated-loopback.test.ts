import assert from "node:assert/strict";
import http from "node:http";
import {once} from "node:events";
import test from "node:test";
import {BrowserSession} from "./server.js";
const sample="http://127.0.0.1:8172";
const opts={headless:true,isolatedLoopback:true,captureRoot:null};
test("isolated non-recording fixtures cannot open a public origin or reuse a profile",()=>{
 assert.throws(()=>new BrowserSession(["https://example.org"],opts),/literal loopback/);
 assert.throws(()=>new BrowserSession([sample,"http://127.0.0.1:8173"],opts),/one literal loopback/);
 assert.throws(()=>new BrowserSession([sample],{...opts,profileDir:"/tmp"}),/fresh profile/);
 assert.throws(()=>new BrowserSession([sample],{...opts,downloadDir:"/tmp"}),/downloads disabled/);
 assert.throws(()=>new BrowserSession([sample],{...opts,captureRoot:"/tmp"}),/without recording/);
 assert.throws(()=>new BrowserSession([sample],{...opts,headless:false}),/headless/);
});
async function listen(s:http.Server){
 s.listen(0,"127.0.0.1");
 await once(s,"listening");
 const addr=s.address();
 assert(addr&&typeof addr==="object");
 return "http://127.0.0.1:"+addr.port;
}
test("headless loopback run blocks other-origin resources while leaving capture off",async()=>{
 let outbound=0;
 const sink=http.createServer((_,res)=>{outbound++;res.end("bad");});
 const outside=await listen(sink);
 const local=http.createServer((_,res)=>res.end(`<title>Loopback fixture</title><img src="${outside}/blocked"><button>Use local fixture</button>`));
 const origin=await listen(local);
 const session=new BrowserSession([origin],{...opts,approval:(prompt)=>prompt===`Open a page in Aria's isolated browser?\n${origin}`});
 try{
   const obs=await session.call("browser_open",{url:origin});
   assert.equal(obs.title,"Loopback fixture");
   assert.equal(outbound,0);
   assert.equal(obs._image,"");
   await assert.rejects(session.call("browser_open",{url:outside}),/not in/);
   await assert.rejects(session.call("browser_upload",{}),/disabled in isolated loopback/);
   await assert.rejects(session.call("browser_export_recording",{}),/export is disabled/);
   const cap=await session.call("browser_capabilities",{});
   assert.equal(cap.continuous_browser_video_opt_in,false);
   assert.equal(cap.isolated_loopback_fixture,true);
   await session.call("browser_observe",{});
   const closed=await session.call("browser_close",{});
   assert.equal(closed.video_recording, undefined);
 }finally{await session.close();local.close();sink.close();}
});
