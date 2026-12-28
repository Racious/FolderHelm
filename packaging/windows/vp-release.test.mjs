import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { inspect } from './vp-release.mjs';
import { sha256 } from './verify-update.mjs';

const pkg = Buffer.from('test archive');
const setup = Buffer.concat([Buffer.from('setup'),pkg]);
const asset = {PackageId:'FolderHelm',Version:'0.1.1',FileName:'FolderHelm-0.1.1-full.nupkg',
  Size:pkg.length,Type:'Full',SHA256:sha256(pkg),NotesMarkdown:'測試'};
const feed = overrides => Buffer.from(JSON.stringify({Assets:[{...asset,...overrides}]}));
test('validate tag, name, size, digest and notes', () => {
  for (const change of [{Size:0},{SHA256:'invalid'},{NotesMarkdown:''},{Version:'0.1.2'},{FileName:'../package'}])
    assert.throws(()=>inspect('v0.1.1',setup,feed(change)));
  assert.throws(()=>inspect('v0.1.2',setup,feed()));
});
test('seal, sign and prepare only matching bytes and run', t => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(),'fh-test-'));
  t.after(()=>fs.rmSync(cwd,{recursive:true,force:true}));
  const rsa = generateKeyPairSync('rsa',{modulusLength:3072});
  const ed = generateKeyPairSync('ed25519');
  const key = pair => pair.privateKey.export({type:'pkcs8',format:'der'}).toString('base64');
  const pin = rsa.publicKey.export({type:'spki',format:'der'}).toString('base64');
  const put = (file,data) => {
    const dest = path.join(cwd,file);
    fs.mkdirSync(path.dirname(dest),{recursive:true});
    fs.writeFileSync(dest,data);
  };
  for (const name of ['vp-release.mjs','verify-update.mjs','release-transport.mjs'])
    put('packaging/windows/'+name,fs.readFileSync(path.join(import.meta.dirname,name),'utf8')
      .replace(/const PUBLIC_KEY = '[^']*';/,"const PUBLIC_KEY = '"+pin+"';"));
  put('src/update/verify/production-public-key.hex',Buffer.from(ed.publicKey.export({format:'jwk'}).x,'base64url').toString('hex'));
  put('target/vp-release/0.1.1/FolderHelm-win-Setup.exe',setup);
  put('target/vp-release/0.1.1/releases.win.json',feed());
  const env = {SystemRoot:process.env.SystemRoot,RUNNER_TEMP:cwd,GITHUB_OUTPUT:path.join(cwd,'out'),
    GITHUB_REF_NAME:'v0.1.1',GITHUB_REF:'refs/tags/v0.1.1',GITHUB_EVENT_NAME:'push',
    GITHUB_REPOSITORY:'Racious/FolderHelm',GITHUB_SHA:'a'.repeat(40),GITHUB_RUN_ID:'1',GITHUB_RUN_ATTEMPT:'1',
    GITHUB_WORKFLOW_REF:'Racious/FolderHelm/.github/workflows/release.yml@refs/tags/v0.1.1'};
  function run(mode, extra={}, ok=true){
    const result = spawnSync(process.execPath,['packaging/windows/vp-release.mjs',mode],
      {cwd,env:{...env,...extra},encoding:'utf8'});
    assert.equal(result.status, ok?0:1,ok?result.stderr:mode);
  }
  run('seal');
  env.FH_STATS = fs.readFileSync(env.GITHUB_OUTPUT,'utf8').trim().slice(6);
  env.FOLDERHELM_TRANSPORT_RSA_PKCS8_B64 = key(rsa);
  const signing = {FOLDERHELM_UPDATE_ED25519_PKCS8_B64:key(ed)};
  run('sign',{...signing,GITHUB_RUN_ATTEMPT:'2'},false);
  run('sign',{FOLDERHELM_UPDATE_ED25519_PKCS8_B64:key(generateKeyPairSync('ed25519'))},false);
  run('sign',signing);
  env.FH_SIGNATURE = fs.readFileSync(env.GITHUB_OUTPUT,'utf8').trim().split('signature=')[1];
  run('prepare',{FH_SIGNATURE:Buffer.alloc(64).toString('base64')},false);
  run('prepare');
  assert.deepEqual(fs.readFileSync(path.join(cwd,'approved',asset.FileName)),pkg);
  assert.equal(fs.readdirSync(path.join(cwd,'approved')).length,4);
  const bytes = fs.readFileSync(path.join(cwd,'transfer/package.enc'));
  bytes[bytes.length-1]^=1;
  put('transfer/package.enc',bytes);
  run('sign',signing,false);
});
