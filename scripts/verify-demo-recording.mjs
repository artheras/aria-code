// Node 20+ and FFmpeg/ffprobe. Usage: node scripts/verify-demo-recording.mjs CAPTURE_DIRECTORY OUTPUT.mp4
// Validates integrity and the synthetic UI receipts. This is not attestation of model autonomy.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

function tool(command,args) {
 const result=spawnSync(command,args,{encoding:'utf8',stdio:['ignore','pipe','pipe'],timeout:120_000,maxBuffer:1024*1024});
 if(result.error)throw result.error;
 if(result.status!==0)throw new Error(`${command} failed: ${(result.stderr??'').slice(-500)}`);
 return result.stdout;
}
function regularFile(file,max) {
 const info=fs.lstatSync(file);
 assert(info.isFile()&&info.size>0&&info.size<=max,`Missing, invalid or oversized file: ${path.basename(file)}`);
 return info.size;
}
async function sha256(file){
 const hash=createHash('sha256');
 for await(const chunk of fs.createReadStream(file))hash.update(chunk);
 return hash.digest('hex');
}
export async function verifyAndExport(bundle,dest){
 const root=fs.realpathSync(bundle);
 const meta=path.join(root,'receipt.json');
 regularFile(meta,64*1024);
 const r=JSON.parse(fs.readFileSync(meta,'utf8'));
 assert(r.schema==='aria.demo.capture.v1'&&r.source==='computer-use-browser'&&r.execution==='scripted-synthetic-fixture','Unsupported capture receipt');
 assert(r.recording==='recording.webm','Receipt must point to recording.webm');
 assert(r.checks?.fill==='verified'&&r.checks?.preview==='verified','Both UI checks must be verified');
 assert(typeof r.sha256==='string'&&/^[a-f0-9]{64}$/.test(r.sha256),'Invalid video hash');
 const input=path.join(root,r.recording);
 assert.equal(regularFile(input,150*1024*1024),r.bytes,'Recording size mismatch');
 assert.equal(await sha256(input),r.sha256,'Recording hash mismatch');
 const output=path.resolve(dest);
 assert.equal(path.extname(output),'.mp4','Output must be an .mp4 file');
 assert(!fs.existsSync(output),'Refusing to overwrite an existing output');
 const temp=fs.mkdtempSync(path.join(path.dirname(output),'.aria-demo-'));
 try{
  const encoded=path.join(temp,'preview.mp4');
  tool('ffmpeg',['-nostdin','-v','error','-xerror','-i',input,'-map','0:v:0','-an','-c:v','libx264','-pix_fmt','yuv420p','-movflags','+faststart',encoded]);
  const probe=JSON.parse(tool('ffprobe',['-v','error','-select_streams','v:0','-show_entries','stream=width,height:format=duration','-of','json',encoded]));
  const duration=Number(probe.format?.duration);
  const stream=probe.streams?.[0];
  assert(Number.isFinite(duration)&&duration>0&&stream?.width>0&&stream?.height>0,'Export is not a playable video');
  tool('ffmpeg',['-nostdin','-v','error','-xerror','-i',encoded,'-f','null','-']);
  fs.linkSync(encoded,output); // Atomic publication, never replaces an existing file.
  return {passed:true,execution:r.execution,checks:r.checks,duration_seconds:duration,width:stream.width,height:stream.height,output};
 }finally{fs.rmSync(temp,{recursive:true,force:true});}
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
 try{
  assert.equal(process.argv.length,4,'Usage: node scripts/verify-demo-recording.mjs CAPTURE_DIRECTORY OUTPUT.mp4');
  console.log(JSON.stringify(await verifyAndExport(process.argv[2],process.argv[3])));
 }catch(error){console.error(error.message);process.exitCode=1;}
}
