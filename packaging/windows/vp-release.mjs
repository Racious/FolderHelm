// The installer already contains the exact full package as its suffix.
// Ship only encrypted bytes between jobs. Bind the two hashes to this workflow run.
import assert from 'node:assert/strict';
import { createPrivateKey, createPublicKey, sign, verify } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { productionKey, sha256, versionOf } from './verify-update.mjs';
import { open, seal, takeTransportKey } from './release-transport.mjs';

const feedName = 'releases.win.json';
const setupName = 'FolderHelm-win-Setup.exe';
const repo = 'Racious/FolderHelm';
const message = feed => Buffer.concat([Buffer.from('FolderHelm\nwin\n'), feed]);
const output = (name, value) => fs.appendFileSync(process.env.GITHUB_OUTPUT, name + '=' + value + '\n');

export function inspect(tag, setup, feed) {
  const version = versionOf(tag);
  assert.ok(feed.length > 0 && feed.length <= 1024 * 1024);
  const { Assets: assets } = JSON.parse(feed.toString('utf8'));
  assert.ok(Array.isArray(assets) && assets.length === 1);
  const a = assets[0];
  const file = 'FolderHelm-' + version + '-full.nupkg';
  assert.equal(a.PackageId, 'FolderHelm');
  assert.equal(a.Version, version);
  assert.equal(a.FileName, file);
  assert.equal(a.Type, 'Full');
  assert.ok(typeof a.NotesMarkdown === 'string' && a.NotesMarkdown.trim().length > 0);
  assert.ok(Number.isSafeInteger(a.Size) && a.Size > 0 && a.Size <= 128 * 1024 * 1024 && a.Size < setup.length);
  const pkg = setup.subarray(-a.Size);
  assert.equal(sha256(pkg), a.SHA256.toLowerCase());
  return { [setupName]: setup, [file]: pkg, [feedName]: feed };
}

export function verifyFeed(feed, signature, publicKey) {
  const key = createPublicKey({ format: 'jwk', key: { kty: 'OKP', crv: 'Ed25519', x: publicKey.toString('base64url') } });
  assert.ok(signature.length === 64 && verify(null, message(feed), key, signature), 'wrong feed signature');
}

function main(mode) {
  const env = process.env;
  const tag = env.GITHUB_REF_NAME;
  const version = versionOf(tag);
  assert.equal(env.GITHUB_REPOSITORY, repo);
  assert.equal(env.GITHUB_REF, 'refs/tags/' + tag);
  assert.equal(env.GITHUB_EVENT_NAME, 'push');
  assert.equal(env.GITHUB_WORKFLOW_REF, repo + '/.github/workflows/release.yml@refs/tags/' + tag);
  const binding = { repository: repo, tag, commit: env.GITHUB_SHA, run: env.GITHUB_RUN_ID, attempt: env.GITHUB_RUN_ATTEMPT };
  const encrypted = path.join(env.RUNNER_TEMP, 'transfer', 'package.enc');
  if (mode === 'seal') {
    const folder = path.join('target', 'vp-release', version);
    const setup = fs.readFileSync(path.join(folder, setupName));
    const feed = fs.readFileSync(path.join(folder, feedName));
    inspect(tag, setup, feed);
    const stats = { size: String(setup.length), sha256: sha256(setup), payloadSize: String(feed.length), payloadSha256: sha256(feed) };
    fs.mkdirSync(path.dirname(encrypted));
    fs.writeFileSync(encrypted, seal({ ...binding, ...stats }, setup, feed), {flag:'wx'});
    output('stats', JSON.stringify(stats));
    return;
  }
  const {size, sha256: hash, payloadSize, payloadSha256} = JSON.parse(env.FH_STATS);
  const {msi: setup, payload: feed} = open(takeTransportKey(), { ...binding, size, sha256: hash, payloadSize, payloadSha256 }, fs.readFileSync(encrypted));
  const assets = inspect(tag, setup, feed);
  const pinned = productionKey();
  if (mode === 'sign') {
    const key = createPrivateKey({format:'der', type:'pkcs8', key: Buffer.from(env.FOLDERHELM_UPDATE_ED25519_PKCS8_B64, 'base64')});
    assert.equal(key.asymmetricKeyType,'ed25519');
    const signature = sign(null, message(feed), key);
    verifyFeed(feed, signature, pinned);
    output('signature', signature.toString('base64'));
    return;
  }
  assert.equal(mode,'prepare');
  const signature = Buffer.from(env.FH_SIGNATURE,'base64');
  verifyFeed(feed, signature, pinned);
  assets[feedName + '.sig'] = signature;
  const dir = path.join(env.RUNNER_TEMP,'approved');
  fs.mkdirSync(dir);
  for (const [filename, bytes] of Object.entries(assets)) fs.writeFileSync(path.join(dir,filename),bytes,{flag:'wx'});
}
if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) main(process.argv[2]);
