// 測試發行的檢查與草稿。不連線：GitHub 由本檔的替身代替，金鑰是臨時產生的。
//
// node packaging/windows/test-release.mjs
//
// 正式入口沒有給測試用的選項。這裡把工具與需要的原始碼複製到 target/tmp 下自建的儲存庫，改成可以發行的
// 狀態後執行同一個入口。替身以 `node --import` 載入本檔，取代那個程序的 fetch，並記下每一次要求。

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createPublicKey, generateKeyPairSync } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { KEY_VARIABLE, OVERHEAD } from './release-transport.mjs';
import { MANIFEST, SIGNATURE, packageName, sha256 } from './verify-update.mjs';

const TOOLS = import.meta.dirname;
const REPOSITORY = path.join(TOOLS, '../..');
const VERSION = '0.1.1';
const TAG = `v${VERSION}`;
const ASSET = packageName(VERSION);
const NAMES = [ASSET, MANIFEST, SIGNATURE].sort();
const TOKEN = 'test-token-0123456789';
const NOTES = '新增\n- 可以在程式內更新。\n- 更新前會先驗證「簽章」與內容 ✓';

if (process.env.FH_FAKE_GITHUB) installFake(process.env.FH_FAKE_GITHUB);
else registerTests();

/** 假的 GitHub。狀態存在檔案，讓測試在程序結束後檢查。`faults` 指定要出錯的地方。 */
function installFake(file) {
  const state = JSON.parse(fs.readFileSync(file, 'utf8'));
  const { faults } = state;
  const base = '/repos/Racious/FolderHelm';
  const json = (status, body) => new Response(JSON.stringify(body), { status });
  const view = (release) => ({ ...release, assets: release.assets.map(({ content, ...asset }) => asset) });
  const answer = async (method, url, headers, body) => {
    if (url.host === 'release-assets.githubusercontent.com') {
      if (faults.vanish) throw new TypeError('fetch failed');
      const content = Buffer.from(state.releases.flatMap((r) => r.assets).find((a) => String(a.id) === url.searchParams.get('id')).content, 'base64');
      const { name } = state.releases.flatMap((r) => r.assets).find((a) => String(a.id) === url.searchParams.get('id'));
      if (faults.corrupt === name) content[content.length - 1] ^= 1;
      return new Response(faults.truncate === name ? content.subarray(1) : content);
    }
    if (headers.get('authorization') !== `Bearer ${TOKEN}`) return json(401, {});
    const route = `${method} ${url.pathname.replace(base, '')}`;
    if (url.host === 'uploads.github.com') {
      const release = state.releases.find((r) => route === `POST /releases/${r.id}/assets`);
      const name = url.searchParams.get('name');
      if (faults.upload === name) return json(502, {});
      if (faults.disconnect === name) throw new TypeError('fetch failed');
      const content = Buffer.from(body);
      if (faults.replace === name) content[0] ^= 1;
      const asset = { id: state.next++, name, size: content.length, state: faults.pending === name ? 'starter' : 'uploaded', content: content.toString('base64') };
      if (faults.drop !== name) release.assets.push(asset);
      if (faults.extra && name.endsWith('.sig')) release.assets.push({ ...asset, id: state.next++, name: faults.extra });
      return json(201, { ...asset, state: 'uploaded', content: undefined });
    }
    if (url.host !== 'api.github.com') return json(500, {});
    if (route === 'GET /actions/workflows/verify.yml/runs') return json(200, { workflow_runs: state.runs });
    if (route === `GET /git/ref/tags/${TAG}`) {
      state.tagReads = (state.tagReads ?? 0) + 1;
      if (!state.tag) return json(404, {});
      const moved = faults.moveTag && state.tagReads >= faults.moveTag;
      return json(200, { ref: `refs/tags/${TAG}`, object: moved ? { type: 'commit', sha: 'f'.repeat(40) } : { type: 'tag', sha: 'a'.repeat(40) } });
    }
    if (route === `GET /git/tags/${'a'.repeat(40)}`) return json(200, { object: { type: 'commit', sha: state.tag } });
    if (route === `GET /releases/tags/${TAG}`) {
      if (faults.lookup) return json(faults.lookup, {});
      const found = state.releases.find((r) => r.tag_name === TAG && !r.draft);
      return found ? json(200, view(found)) : json(404, {});
    }
    if (route === 'GET /releases') {
      const page = Number(url.searchParams.get('page'));
      return json(200, state.releases.slice((page - 1) * 100, page * 100).map(view));
    }
    if (route === 'POST /releases') {
      if (faults.create) return json(faults.create, {});
      const release = { id: state.next++, assets: [], ...JSON.parse(body) };
      state.releases.push(release);
      if (faults.rival) state.releases.push({ ...release, id: state.next++ });
      return json(201, view(release));
    }
    const asset = state.releases.flatMap((r) => r.assets).find((a) => route === `GET /releases/assets/${a.id}`);
    if (asset) {
      if (headers.get('accept') !== 'application/octet-stream') return json(200, {});
      const host = faults.redirect ?? 'https://release-assets.githubusercontent.com';
      return new Response(null, { status: 302, headers: { location: `${host}/github-production-release-asset/1?id=${asset.id}&sig=temporary-credential` } });
    }
    const release = state.releases.find((r) => route === `GET /releases/${r.id}`);
    if (release) {
      if (faults.publish) release.draft = false;
      if (faults.edit) release.body += '（已改）';
      if (faults.retag) release.tag_name = 'v9.9.9';
      return json(200, view(release));
    }
    return json(404, {});
  };
  globalThis.fetch = async (input, { method = 'GET', headers, body, redirect } = {}) => {
    const url = new URL(input);
    const sent = new Headers(headers);
    state.log.push({ method, host: url.host, path: url.pathname, token: sent.has('authorization'), redirect });
    try {
      return await answer(method, url, sent, body);
    } finally {
      fs.writeFileSync(file, JSON.stringify(state));
    }
  };
}

function registerTests() {
  const parent = path.join(REPOSITORY, 'target/tmp');
  fs.mkdirSync(parent, { recursive: true });
  const root = fs.mkdtempSync(path.join(parent, 'release-'));
  process.on('exit', () => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }));

  const { privateKey } = generateKeyPairSync('ed25519');
  const secret = privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64');
  const publicHex = Buffer.from(createPublicKey(privateKey).export({ format: 'jwk' }).x, 'base64url').toString('hex');
  /** 臨時的傳輸金鑰。預設與正式的規格相同。 */
  function transportPair(type = 'rsa', options = { modulusLength: 3072 }) {
    const pair = generateKeyPairSync(type, options);
    return {
      publicText: pair.publicKey.export({ format: 'der', type: 'spki' }).toString('base64'),
      privateText: pair.privateKey.export({ format: 'der', type: 'pkcs8' }).toString('base64'),
    };
  }
  const transport = transportPair();
  const otherTransport = transportPair();
  const work = path.join(root, '含 空白 與中文');
  const source = path.join(work, 'source');
  let count = 0;
  const fresh = (name) => path.join(work, `${name}-${++count}`);

  // 不沿用這台電腦的 git 設定、GitHub 執行環境與任何權杖。
  const clean = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(GITHUB_|GH_|GIT_|RUNNER_|FOLDERHELM_|PSMODULEPATH$)/i.test(name)));
  fs.mkdirSync(work, { recursive: true });
  fs.writeFileSync(path.join(work, 'gitconfig'), '[core]\n\tautocrlf = false\n[user]\n\tname = test\n\temail = test@example.invalid\n');
  Object.assign(clean, { GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: path.join(work, 'gitconfig') });

  function execute(program, args, env, options = {}) {
    const result = spawnSync(program, args, { env, encoding: 'utf8', windowsHide: true, maxBuffer: 64 * 1024 * 1024, ...options });
    return { status: result.status, stdout: result.stdout, log: `${result.stdout}${result.stderr}` };
  }
  function git(folder, ...args) {
    const result = execute('git', ['-C', folder, ...args], clean);
    assert.equal(result.status, 0, result.log);
    return result.stdout.trim();
  }
  function copyFile(name, folder = source) {
    const target = path.join(folder, name);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.copyFileSync(path.join(REPOSITORY, name), target);
  }
  function edit(folder, file, change) {
    const target = path.join(folder, file);
    const before = fs.readFileSync(target, 'utf8').replaceAll('\r\n', '\n');
    const after = change(before);
    assert.notEqual(after, before, `${file} 沒有改變`);
    fs.writeFileSync(target, after);
  }

  // 由目前的原始碼改成可以發行的樣子。不論正式的版本與開關日後是什麼，都得到相同的結果。
  for (const name of fs.readdirSync(TOOLS, { withFileTypes: true })) if (name.isFile()) copyFile(`packaging/windows/${name.name}`);
  for (const name of fs.readdirSync(path.join(TOOLS, 'tables'))) copyFile(`packaging/windows/tables/${name}`);
  for (const name of ['Cargo.toml', 'Cargo.lock', '.gitignore', 'src/update/download.rs', 'src/update/cleanup/startup.rs']) copyFile(name);
  const setVersion = (version) => (text) => text.replace(/^(name = "folderhelm"\nversion = ")[^"]*/m, `$1${version}`);
  const rewrite = (file, change) => {
    const target = path.join(source, file);
    fs.writeFileSync(target, change(fs.readFileSync(target, 'utf8').replaceAll('\r\n', '\n')));
  };
  for (const file of ['Cargo.toml', 'Cargo.lock']) rewrite(file, setVersion(VERSION));
  for (const file of ['src/update/download.rs', 'src/update/cleanup/startup.rs']) rewrite(file, (text) => text.replace(/^const ENABLED: bool = \w+;/m, 'const ENABLED: bool = true;'));
  rewrite('packaging/windows/release.mjs', (text) => text.replace(/version: '[^']*', evidence: '[^']*'/g, `version: '${VERSION}', evidence: '測試'`));
  rewrite('packaging/windows/release-transport.mjs', (text) => text.replace(/^const PUBLIC_KEY = '[^']*';/m, `const PUBLIC_KEY = '${transport.publicText}';`));
  fs.mkdirSync(path.join(source, 'src/update/verify'), { recursive: true });
  fs.writeFileSync(path.join(source, 'src/update/verify/production-public-key.hex'), publicHex);
  fs.writeFileSync(path.join(source, 'CHANGELOG.md'), `# 更新紀錄\n\n## 0.1.2（未發布）\n\n- 下一版\n\n## ${VERSION}（2027-01-31）\n\n${NOTES}\n\n## 0.1.0（2026-12-27）\n\n- 舊版\n`);
  git(source, 'init', '--quiet', '--initial-branch=main');
  git(source, 'add', '.');
  git(source, 'commit', '--quiet', '-m', 'release');
  git(source, 'tag', '-a', TAG, '-m', TAG);
  git(source, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
  const commit = git(source, 'rev-parse', 'HEAD');

  /** 另一份獨立的儲存庫。`change` 更改內容後重新提交並重設 tag。 */
  function variant(change) {
    const folder = fresh('variant');
    const result = execute('git', ['clone', '--quiet', '--no-local', source, folder], clean);
    assert.equal(result.status, 0, result.log);
    if (change) {
      change(folder);
      git(folder, 'commit', '--quiet', '-am', 'change');
      git(folder, 'tag', '-f', '-a', TAG, '-m', TAG);
      git(folder, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
    }
    return folder;
  }
  const runner = (folder, tag = TAG) => ({
    ...clean,
    GITHUB_ACTIONS: 'true',
    RUNNER_ENVIRONMENT: 'github-hosted',
    GITHUB_SERVER_URL: 'https://github.com',
    GITHUB_REPOSITORY: 'Racious/FolderHelm',
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF_TYPE: 'tag',
    GITHUB_REF: `refs/tags/${tag}`,
    GITHUB_REF_NAME: tag,
    GITHUB_WORKFLOW_REF: `Racious/FolderHelm/.github/workflows/release.yml@refs/tags/${tag}`,
    GITHUB_SHA: git(folder, 'rev-parse', 'HEAD'),
    GITHUB_RUN_ID: '9001',
    GITHUB_RUN_ATTEMPT: '2',
  });
  const release = (folder, args, env = runner(folder), flags = []) => execute(process.execPath, [...flags, path.join(folder, 'packaging/windows/release.mjs'), ...args], env);
  function refuses(result, pattern) {
    assert.equal(result.status, 1, `應該拒絕：${pattern}\n${result.log}`);
    assert.match(result.log, pattern);
    assert.match(result.log, /^失敗：/m);
  }

  const goodRun = (changes = {}) => ({
    id: 7, run_number: 7, head_sha: commit, head_branch: 'main', event: 'push', path: '.github/workflows/verify.yml',
    status: 'completed', conclusion: 'success', head_repository: { full_name: 'Racious/FolderHelm' }, ...changes,
  });
  /** 以替身執行一個需要連線的指令，回傳結果與事後的狀態。 */
  function online(args, changes = {}, { folder = source, token = TOKEN } = {}) {
    const file = fresh('github');
    fs.writeFileSync(file, JSON.stringify({ next: 100, tag: commit, releases: [], runs: [goodRun()], faults: {}, log: [], ...changes }));
    const env = { ...runner(folder), FH_FAKE_GITHUB: file };
    if (token) env.GITHUB_TOKEN = token;
    const result = release(folder, args, env, ['--import', pathToFileURL(import.meta.filename).href]);
    const state = JSON.parse(fs.readFileSync(file, 'utf8'));
    assert.ok(!result.log.includes(TOKEN) && !result.log.includes('temporary-credential'), '輸出含有權杖或臨時憑證');
    for (const call of state.log) {
      assert.ok(['GET', 'POST'].includes(call.method), `不應該使用 ${call.method}`);
      assert.equal(call.redirect, 'manual');
      assert.equal(call.token, ['api.github.com', 'uploads.github.com'].includes(call.host), `${call.host} 的權杖`);
    }
    return { ...result, state, posts: state.log.filter((call) => call.method === 'POST').length };
  }

  // 真正的 MSI 與真正的簽署入口。
  const package_ = path.join(work, 'package');
  fs.mkdirSync(package_);
  fs.writeFileSync(path.join(package_, 'folderhelm.exe'), `FolderHelm release test${'x'.repeat(100000)}`);
  const powershell = path.join(process.env.SystemRoot, 'System32/WindowsPowerShell/v1.0/powershell.exe');
  const packed = execute(powershell, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command',
    "$ErrorActionPreference = 'Stop'; Import-Module $env:FH_MODULE; $null = New-FolderHelmPackage -Payload $env:FH_PAYLOAD -Version $env:FH_VERSION -Destination $env:FH_OUT"],
  { ...clean, FH_MODULE: path.join(source, 'packaging/windows/FolderHelm.Msi.psm1'), FH_PAYLOAD: path.join(package_, 'folderhelm.exe'), FH_VERSION: VERSION, FH_OUT: path.join(package_, ASSET) });
  assert.equal(packed.status, 0, packed.log);
  const bytes = fs.readFileSync(path.join(package_, ASSET));
  const signed = path.join(work, 'signed');
  const signing = execute(process.execPath, [path.join(source, 'packaging/windows/sign-update.mjs'), '--tag', TAG, '--package', path.join(package_, ASSET),
    '--payload', path.join(package_, 'folderhelm.exe'), '--size', String(bytes.length), '--sha256', sha256(bytes), '--out', signed],
  { ...clean, FOLDERHELM_UPDATE_ED25519_PKCS8_B64: secret });
  assert.equal(signing.status, 0, signing.log);
  const signature = fs.readFileSync(path.join(signed, SIGNATURE)).toString('hex');
  const draftArguments = (changes = {}) => {
    const values = { package: path.join(package_, ASSET), signature, size: bytes.length, sha256: sha256(bytes), out: fresh('out'), ...changes };
    return ['draft', ...Object.entries(values).flatMap(([name, value]) => [`--${name}`, String(value)])];
  };

  test('正常的 tag：檢查、交出簽章、建立三個檔案的繁中草稿並下載核對', () => {
    assert.equal(git(source, 'status', '--porcelain'), '');
    const checked = release(source, ['check']);
    assert.equal(checked.status, 0, checked.log);
    assert.deepEqual(JSON.parse(checked.stdout), { tag: TAG, version: VERSION, commit });
    const proven = online(['evidence']);
    assert.equal(proven.status, 0, proven.log);
    assert.equal(proven.posts, 0);

    const output = fresh('output');
    const handed = release(source, ['signature', '--folder', signed], { ...runner(source), GITHUB_OUTPUT: output });
    assert.equal(handed.status, 0, handed.log);
    assert.equal(fs.readFileSync(output, 'utf8'), `signature=${signature}\n`);

    const out = fresh('out');
    const result = online(draftArguments({ out }));
    assert.equal(result.status, 0, result.log);
    assert.equal(result.state.releases.length, 1);
    const [created] = result.state.releases;
    assert.equal(created.draft, true);
    assert.equal(created.prerelease, false);
    assert.deepEqual([created.tag_name, created.target_commitish, created.name, created.body], [TAG, commit, `FolderHelm ${TAG}`, NOTES]);
    assert.deepEqual(created.assets.map((asset) => asset.name).sort(), NAMES);
    assert.equal(result.posts, 4);
    for (const name of NAMES) assert.ok(fs.readFileSync(path.join(out, 'download', name)).equals(fs.readFileSync(path.join(signed, name))), name);

    // 再執行一次不會覆寫，也不會新增。
    const again = online(draftArguments(), { releases: result.state.releases });
    refuses(again, /已有發行或草稿/);
    assert.equal(again.posts, 0);
    assert.deepEqual(again.state.releases, result.state.releases);
  });

  test('不是正式版本的 tag 一律拒絕', () => {
    for (const tag of ['0.1.1', 'v0.1', 'v0.1.1.0', 'v01.1.1', 'v0.01.1', 'v0.1.01', 'v0.1.1-rc.1', 'v0.1.1+1', 'V0.1.1', 'v256.0.0', 'v0.256.0', 'v0.1.65536', 'main', '', 'v0.1.1\n', 'v0.1.1;exit', '$(whoami)']) {
      refuses(release(source, ['check'], runner(source, tag)), /tag 必須是/);
    }
    refuses(release(source, ['check'], runner(source, 'v0.1.2')), /取出的內容沒有 v0\.1\.2/);
    refuses(release(source, ['precheck', '--tag', 'v0.1.2']), /版本是 0\.1\.1，不是 0\.1\.2/);
  });

  test('只接受正式儲存庫推送的 tag', () => {
    for (const change of [
      { GITHUB_REPOSITORY: 'other/FolderHelm' }, { GITHUB_REPOSITORY: 'racious/folderhelm' }, { GITHUB_EVENT_NAME: 'workflow_dispatch' }, { GITHUB_EVENT_NAME: 'pull_request' },
      { GITHUB_REF_TYPE: 'branch' }, { GITHUB_REF: `refs/heads/${TAG}` }, { GITHUB_REF: undefined }, { GITHUB_ACTIONS: undefined }, { RUNNER_ENVIRONMENT: 'self-hosted' },
      { GITHUB_SERVER_URL: 'https://github.example' }, { GITHUB_SHA: 'main' }, { GITHUB_SHA: undefined },
      { GITHUB_WORKFLOW_REF: `Racious/FolderHelm/.github/workflows/verify.yml@refs/tags/${TAG}` }, { GITHUB_WORKFLOW_REF: 'Racious/FolderHelm/.github/workflows/release.yml@refs/heads/main' },
    ]) {
      const env = { ...runner(source), ...change };
      for (const [name, value] of Object.entries(change)) if (value === undefined) delete env[name];
      refuses(release(source, ['check'], env), /只能由正式儲存庫推送的 tag 執行/);
    }
  });

  test('tag、取出的內容與 main 必須是同一個乾淨的 commit', () => {
    const next = (folder, message = 'next') => git(folder, 'commit', '--quiet', '--allow-empty', '-m', message);
    const check = (change, pattern, env = {}) => {
      const folder = variant();
      git(folder, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
      change(folder);
      refuses(release(folder, ['check'], { ...runner(folder), ...env }), pattern);
    };
    check((folder) => { next(folder); }, /與觸發這次執行的 commit 不同/);
    check((folder) => { next(folder); }, /取出的內容不是/, { GITHUB_SHA: commit });
    check((folder) => { next(folder); git(folder, 'tag', '-f', TAG); }, /不在 main 上/);
    check((folder) => { fs.appendFileSync(path.join(folder, 'CHANGELOG.md'), '\n'); }, /有變更/);
    check((folder) => { fs.writeFileSync(path.join(folder, 'FolderHelm-test.msi'), ''); }, /有變更/);
    check((folder) => { git(folder, 'update-ref', '-d', 'refs/remotes/origin/main'); }, /不在 main 上/);
    // 合併進 main 的分支，中間的 commit 沒有單獨驗證過。
    check((folder) => {
      git(folder, 'checkout', '--quiet', '-b', 'side');
      next(folder, 'side');
      git(folder, 'tag', '-f', TAG);
      git(folder, 'checkout', '--quiet', 'main');
      next(folder);
      git(folder, 'merge', '--quiet', '--no-ff', '-m', 'merge', 'side');
      git(folder, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
      git(folder, 'checkout', '--quiet', '--detach', TAG);
    }, /不在 main 上/);

    // main 之後又有新的 commit、不附註的 tag，以及 GITHUB_SHA 是附註 tag 本身，都是正常情況。
    const folder = variant();
    next(folder);
    git(folder, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
    git(folder, 'checkout', '--quiet', '--detach', TAG);
    assert.equal(release(folder, ['check']).status, 0);
    assert.equal(release(folder, ['check'], { ...runner(folder), GITHUB_SHA: git(folder, 'rev-parse', TAG) }).status, 0);
    git(folder, 'tag', '-f', TAG, `${TAG}^{commit}`);
    assert.equal(release(folder, ['check']).status, 0);
  });

  test('版本、開關、更新說明與每一項核准都必須齊備，缺少時全部列出', () => {
    const entry = `version: '${VERSION}', evidence: '測試'`;
    const approvals = fs.readFileSync(path.join(source, 'packaging/windows/release.mjs'), 'utf8').split(entry).length - 1;
    assert.equal(approvals, 4);
    const nth = (text, index, replacement) => { const parts = text.split(entry); return parts.slice(0, index + 1).join(entry) + replacement + parts.slice(index + 1).join(entry); };
    const tool = 'packaging/windows/release.mjs';
    const notes = (body) => (text) => text.replace(NOTES, () => body);
    const cases = [
      ['Cargo.toml', setVersion('0.1.2'), /Cargo\.toml 的版本是 0\.1\.2/], ['Cargo.lock', setVersion('0.1.0'), /Cargo\.lock 的版本是 0\.1\.0/], ['Cargo.toml', (text) => text.replace('name = "folderhelm"', 'name = "other"'), /Cargo\.toml 找不到唯一的版本/],
      ['src/update/download.rs', (text) => text.replace('ENABLED: bool = true', 'ENABLED: bool = false'), /更新的正式開關沒有開啟/], ['src/update/cleanup/startup.rs', (text) => text.replace('ENABLED: bool = true', 'ENABLED: bool = false'), /清理的正式開關沒有開啟/],
      ['src/update/download.rs', (text) => text.replace('const ENABLED: bool = true;', '// const ENABLED: bool = true;'), /更新的正式開關沒有開啟/], ['src/update/download.rs', (text) => `${text}\nconst ENABLED: bool = true;\n`, /找不到唯一的開關/],
      ['CHANGELOG.md', (text) => text.replace('0.1.1（2027-01-31）', '0.1.1（未發布）'), /沒有標示發行日期/], ['CHANGELOG.md', (text) => text.replace('2027-01-31', '2027-02-30'), /沒有標示發行日期/], ['CHANGELOG.md', (text) => text.replace('## 0.1.1（', '## 0.1.3（'), /恰好有一段 0\.1\.1/],
      ['CHANGELOG.md', (text) => `${text}\n## 0.1.1（2027-01-31）\n\n- 重複\n`, /恰好有一段 0\.1\.1/], ['CHANGELOG.md', notes(''), /沒有內容/], ['CHANGELOG.md', notes(' \n\t\n'), /沒有內容/], ['CHANGELOG.md', notes('新'.repeat(20001)), /超過 20000 字/],
      ['CHANGELOG.md', notes('- 說明\u202E反轉'), /不會顯示的字元/], ['CHANGELOG.md', notes('- 說明\u0007'), /不會顯示的字元/], ['CHANGELOG.md', notes('- \uFEFF說明'), /不會顯示的字元/],
      ...['', 'AAAA', `${transport.publicText}\\n`, transportPair('rsa', { modulusLength: 2048 }).publicText, transportPair('ed25519', {}).publicText, transport.privateText]
        .map((text) => ['packaging/windows/release-transport.mjs', (code) => code.replace(transport.publicText, () => text), text ? /傳輸公鑰不正確/ : /傳輸公鑰尚未設定/]),
      ...Array.from({ length: approvals }, (_, index) => [tool, (text) => nth(text, index, "version: '', evidence: ''"), /尚未核准：/]),
      [tool, (text) => nth(text, 0, "version: '0.1.0', evidence: '上一版'"), /尚未核准：授權/], [tool, (text) => nth(text, 0, `version: '${VERSION}', evidence: ' '`), /尚未核准：授權/],
    ];
    // 這些只看檔案內容，用不含 git 的副本逐一檢查；最後再確認 `check` 使用同一套規則。
    const copy = fresh('copy');
    for (const file of git(source, 'ls-files').split('\n')) {
      fs.mkdirSync(path.dirname(path.join(copy, file)), { recursive: true });
      fs.copyFileSync(path.join(source, file), path.join(copy, file));
    }
    assert.equal(release(copy, ['precheck', '--tag', TAG], clean).status, 0);
    for (const [file, change, pattern] of cases) {
      const original = fs.readFileSync(path.join(copy, file));
      edit(copy, file, change);
      const result = release(copy, ['precheck', '--tag', TAG], clean);
      fs.writeFileSync(path.join(copy, file), original);
      refuses(result, pattern);
      assert.equal(result.log.match(/^- /gm).length, 1, result.log);
    }
    const folder = variant((target) => {
      edit(target, 'Cargo.toml', setVersion('0.1.0'));
      edit(target, tool, (text) => text.replaceAll(entry, "version: '', evidence: ''"));
    });
    assert.equal(release(folder, ['check']).log.match(/^- /gm).length, 1 + approvals);
    // 不合格時，連線的指令在送出任何要求之前就停止。
    for (const args of [['evidence'], draftArguments()]) {
      const result = online(args, {}, { folder });
      refuses(result, /還不能發行/);
      assert.equal(result.state.log.length, 0);
    }
  });

  test('目前的原始碼都能辨識，只會因內容尚未齊備而拒絕', () => {
    const version = /^name = "folderhelm"\r?\nversion = "([^"]+)"/m.exec(fs.readFileSync(path.join(REPOSITORY, 'Cargo.toml'), 'utf8'))[1];
    const result = execute(process.execPath, [path.join(TOOLS, 'release.mjs'), 'precheck', '--tag', `v${version}`], clean);
    assert.doesNotMatch(result.log, /找不到唯一/);
  });

  test('更新說明與程式實際顯示的相同', () => {
    // 取出正式的函式單獨編譯，不另外重寫一份規則。
    const code = fs.readFileSync(path.join(REPOSITORY, 'src/update.rs'), 'utf8').replaceAll('\r\n', '\n');
    const limit = /^const MAX_NOTES_CHARS: usize = [\d_]+;$/m.exec(code)[0];
    const body = /^fn clean_notes\(.*?^}$/ms.exec(code)[0];
    const program = fresh('notes');
    fs.writeFileSync(`${program}.rs`, `use std::io::{Read, Write};\n${limit}\n${body}\nfn main() { let mut text = String::new(); std::io::stdin().read_to_string(&mut text).unwrap(); std::io::stdout().write_all(clean_notes(&text).as_bytes()).unwrap(); }\n`);
    const built = execute('rustc', ['--edition', '2024', '-o', `${program}.exe`, `${program}.rs`], clean);
    assert.equal(built.status, 0, built.log);
    const longest = '新'.repeat(20000);
    for (const notes of [NOTES, longest, '- 含\t定位、😀 與 “引號”']) {
      const folder = notes === NOTES ? source : variant((copy) => edit(copy, 'CHANGELOG.md', (text) => text.replace(NOTES, () => notes)));
      const head = git(folder, 'rev-parse', 'HEAD');
      const { status, state, log } = online(draftArguments(), { tag: head }, { folder });
      assert.equal(status, 0, log);
      assert.equal(state.releases[0].body, notes);
      for (const text of [notes, notes.replaceAll('\n', '\r\n')]) {
        const shown = execute(`${program}.exe`, [], clean, { input: text });
        assert.equal(shown.stdout, notes);
      }
    }
  });

  test('自動驗證沒有通過、對象不同或版本已公開時拒絕', () => {
    const published = { id: 1, tag_name: TAG, name: 'x', draft: false, assets: [] };
    for (const [changes, pattern] of [
      [{ runs: [] }, /沒有自動驗證的紀錄/], [{ runs: [goodRun({ head_sha: 'b'.repeat(40) })] }, /沒有自動驗證的紀錄/], [{ runs: [goodRun({ head_branch: 'side' })] }, /沒有自動驗證的紀錄/],
      [{ runs: [goodRun({ event: 'pull_request' })] }, /沒有自動驗證的紀錄/], [{ runs: [goodRun({ path: '.github/workflows/other.yml' })] }, /沒有自動驗證的紀錄/],
      [{ runs: [goodRun({ head_repository: { full_name: 'other/FolderHelm' } })] }, /沒有自動驗證的紀錄/], [{ runs: [goodRun({ conclusion: 'failure' })] }, /沒有通過/], [{ runs: [goodRun({ conclusion: 'cancelled' })] }, /沒有通過/],
      [{ runs: [goodRun({ status: 'in_progress', conclusion: null })] }, /沒有通過/], [{ runs: [goodRun(), goodRun({ run_number: 8, conclusion: 'failure' })] }, /沒有通過/], [{ runs: null }, /無法解讀/],
      [{ releases: [published] }, /已經公開/], [{ faults: { lookup: 500 } }, /無法確認/], [{ faults: { lookup: 302 } }, /無法確認/],
    ]) refuses(online(['evidence'], changes), pattern);
    refuses(online(['evidence'], {}, { token: '' }), /沒有設定 GITHUB_TOKEN/);
    refuses(online(['evidence'], {}, { token: 'wrong' }), /回應 401/);
  });

  test('建立草稿之前的任何不符，都不寫入 GitHub', () => {
    const other = Buffer.from(bytes);
    other[other.length - 1] ^= 1;
    const replaced = fresh('replaced');
    fs.mkdirSync(replaced);
    fs.writeFileSync(path.join(replaced, ASSET), other);
    fs.copyFileSync(path.join(package_, ASSET), path.join(replaced, 'FolderHelm-0.1.0-x64.msi'));
    const used = fresh('used');
    fs.mkdirSync(used);
    const old = Array.from({ length: 150 }, (_, id) => ({ id, tag_name: `v0.0.${id}`, name: `${id}`, draft: false, assets: [] }));
    const flipped = `${signature.slice(0, -1)}${signature.endsWith('0') ? '1' : '0'}`;
    for (const [args, changes, pattern] of [
      [{ package: path.join(replaced, ASSET) }, {}, /套件與建置時不同/], [{ package: path.join(replaced, ASSET), sha256: sha256(other) }, {}, /更新清單的簽章不符/], [{ package: path.join(replaced, 'FolderHelm-0.1.0-x64.msi') }, {}, /檔名必須是/],
      [{ package: path.join(replaced, 'missing.msi') }, {}, /無法開啟/], [{ size: bytes.length + 1 }, {}, /套件與建置時不同/], [{ sha256: 'a'.repeat(64) }, {}, /套件與建置時不同/], [{ signature: flipped }, {}, /更新清單的簽章不符/],
      [{ signature: signature.slice(2) }, {}, /簽章的格式不正確/], [{ out: used }, {}, /輸出資料夾已存在/],
      [{}, { releases: [{ id: 1, tag_name: TAG, name: 'x', draft: true, assets: [] }] }, /已有發行或草稿/], [{}, { releases: [{ id: 1, tag_name: TAG, name: 'x', draft: false, assets: [] }] }, /已有發行或草稿/],
      [{}, { releases: [{ id: 1, tag_name: 'untagged', name: `FolderHelm ${TAG}`, draft: true, assets: [] }] }, /已有發行或草稿/], [{}, { releases: [...old, { id: 999, tag_name: TAG, name: 'x', draft: true, assets: [] }] }, /已有發行或草稿/],
      [{}, { tag: null }, /回應 404/], [{}, { tag: 'c'.repeat(40) }, /已改指其他 commit/], [{}, { faults: { moveTag: 1 } }, /已改指其他 commit/],
    ]) {
      const result = online(draftArguments(args), changes);
      refuses(result, pattern);
      assert.equal(result.posts, 0, result.log);
    }
    refuses(online(draftArguments(), {}, { token: '' }), /沒有設定 GITHUB_TOKEN/);
    refuses(online([...draftArguments(), '--publish', 'true']), /需要且只接受/);
    refuses(release(source, ['publish']), /指令必須是/);
  });

  test('上傳或回讀出錯時工作失敗，草稿保留而且沒有公開', () => {
    for (const [faults, pattern, uploads] of [
      ...[ASSET, MANIFEST, SIGNATURE].flatMap((name, index) => [
        [{ upload: name }, /回應 502/, index + 1], [{ disconnect: name }, /沒有完成/, index + 1], [{ drop: name }, /必須恰好有三個檔案/, 3], [{ replace: name }, /下載的內容與上傳的不同/, 3],
        [{ corrupt: name }, /下載的內容與上傳的不同/, 3], [{ truncate: name }, /下載的長度不符/, 3], [{ pending: name }, /沒有完整上傳/, 3],
      ]),
      [{ extra: 'FolderHelm-test.msi' }, /必須恰好有三個檔案/, 3], [{ extra: ASSET }, /必須恰好有三個檔案/, 3], [{ redirect: 'https://example.invalid' }, /被轉往其他位置/, 3],
      [{ redirect: 'http://release-assets.githubusercontent.com' }, /被轉往其他位置/, 3], [{ redirect: 'https://user@release-assets.githubusercontent.com' }, /被轉往其他位置/, 3],
      [{ vanish: true }, /沒有完成/, 3], [{ edit: true }, /更新說明不符/, 3], [{ retag: true }, /標題或 tag 不符/, 3], [{ rival: true }, /有其他發行或草稿/, 3], [{ moveTag: 2 }, /已改指其他 commit/, 3],
    ]) {
      const result = online(draftArguments(), { faults });
      refuses(result, pattern);
      assert.match(result.log, /草稿 100 已保留，這個流程沒有公開它/);
      assert.equal(result.posts, uploads + 1, JSON.stringify(faults));
      assert.ok(result.state.releases.length > 0 && result.state.releases.every((item) => item.draft === true), '草稿被公開或移除');
      assert.ok(!result.state.log.some((call) => call.host === 'example.invalid'), '連到其他主機');
    }
    // 別人在期間公開時必須立即指出。
    refuses(online(draftArguments(), { faults: { publish: true } }), /發行不是草稿，請立即到發行頁確認/);
    const failed = online(draftArguments(), { faults: { create: 500 } });
    refuses(failed, /可能已留下草稿/);
    assert.equal(failed.posts, 1);
  });

  test('交出簽章之前會重新核對，錯誤時沒有輸出', () => {
    const folder = fresh('broken');
    fs.mkdirSync(folder);
    for (const name of NAMES) fs.copyFileSync(path.join(signed, name), path.join(folder, name));
    fs.appendFileSync(path.join(folder, MANIFEST), ' ');
    const output = fresh('output');
    refuses(release(source, ['signature', '--folder', folder], { ...runner(source), GITHUB_OUTPUT: output }), /簽章不符/);
    fs.rmSync(path.join(folder, SIGNATURE));
    refuses(release(source, ['signature', '--folder', folder], { ...runner(source), GITHUB_OUTPUT: output }), /恰好是這一版的三個檔案/);
    assert.ok(!fs.existsSync(output));
  });

  const read = (name) => fs.readFileSync(path.join(REPOSITORY, '.github/workflows', name), 'utf8').replaceAll('\r\n', '\n').replace(/^\s*#.*\n/gm, '');

  const payload = fs.readFileSync(path.join(package_, 'folderhelm.exe'));
  const numbers = { size: bytes.length, sha256: sha256(bytes), 'payload-size': payload.length, 'payload-sha256': sha256(payload) };
  const flags = (values) => Object.entries(values).flatMap(([name, value]) => [`--${name}`, String(value)]);
  /** 以正式入口加密，回傳密文。 */
  function sealed({ folder = source, env = {}, from = package_, values = numbers } = {}) {
    const out = fresh('sealed');
    const result = release(folder, ['encrypt', ...flags({ package: path.join(from, ASSET), payload: path.join(from, 'folderhelm.exe'), ...values, out })], { ...runner(folder), ...env });
    assert.equal(result.status, 0, result.log);
    assert.deepEqual(fs.readdirSync(out), ['package.enc']);
    return fs.readFileSync(path.join(out, 'package.enc'));
  }
  /** 收到的 artifact。 */
  function received(files) {
    const folder = fresh('received');
    fs.mkdirSync(folder);
    for (const [name, content] of Object.entries(files)) fs.writeFileSync(path.join(folder, name), content);
    return folder;
  }
  function decrypt(folder, { env = {}, values = {}, key = transport.privateText } = {}) {
    const out = fresh('opened');
    const all = { ...runner(source), ...env };
    if (key !== null) all[KEY_VARIABLE] = key;
    const result = release(source, ['decrypt', ...flags({ folder, ...numbers, out, ...values })], all);
    if (key) assert.ok(!result.log.includes(key), '輸出含有傳輸私鑰');
    return { ...result, out };
  }
  /** 密文裡找不到原本內容的任何片段。 */
  function assertHidden(content) {
    for (const plain of [bytes, payload]) {
      for (let at = 0; at + 32 <= plain.length; at += Math.ceil(plain.length / 50)) assert.ok(!content.includes(plain.subarray(at, at + 32)), '密文含有原本的內容');
    }
  }
  /** 拒絕時沒有輸出，也沒有留下未完成的資料夾。 */
  function refusesToOpen(result, pattern) {
    refuses(result, pattern);
    const name = path.basename(result.out);
    assert.deepEqual(fs.readdirSync(work).filter((entry) => entry === name || entry.startsWith(`${name}.`)), []);
  }

  test('加密後只有一個檔案，解密後逐位元組相同，而且每次都不同', () => {
    const first = sealed();
    assert.equal(first.length, bytes.length + payload.length + OVERHEAD);
    assertHidden(first);
    const second = sealed();
    // 包住的金鑰、nonce 與內容都要重新產生。
    for (const [start, end] of [[8, 392], [392, 404], [404, first.length]]) assert.ok(!first.subarray(start, end).equals(second.subarray(start, end)));
    for (const content of [first, second]) {
      const result = decrypt(received({ 'package.enc': content }));
      assert.equal(result.status, 0, result.log);
      assert.deepEqual(fs.readdirSync(result.out).sort(), [ASSET, 'folderhelm.exe'].sort());
      assert.ok(fs.readFileSync(path.join(result.out, ASSET)).equals(bytes));
      assert.ok(fs.readFileSync(path.join(result.out, 'folderhelm.exe')).equals(payload));
    }
  });

  test('加密前的任何不符都不產生輸出', () => {
    const out = fresh('refused');
    const renamed = received({ 'FolderHelm-test.msi': bytes });
    const base = { package: path.join(package_, ASSET), payload: path.join(package_, 'folderhelm.exe'), ...numbers, out };
    for (const [change, pattern, env] of [
      [{ sha256: 'a'.repeat(64) }, /與建置時不同/], [{ 'payload-sha256': 'a'.repeat(64) }, /與建置時不同/], [{ size: bytes.length + 1 }, /與建置時不同/], [{ 'payload-size': payload.length - 1 }, /與建置時不同/],
      [{ payload: path.join(package_, ASSET) }, /與建置時不同/], [{ payload: path.join(package_, 'missing.exe') }, /無法開啟/], [{ package: path.join(renamed, 'FolderHelm-test.msi') }, /檔名必須是/],
      [{ size: '01' }, /--size 不正確/], [{ 'payload-size': 512 * 1024 * 1024 + 1 }, /--payload-size 不正確/], [{ sha256: 'A'.repeat(64) }, /--sha256 不正確/], [{ out: package_ }, /輸出資料夾已存在/],
      [{ out: path.join(out, 'nested') }, /上一層不存在/], [{}, /沒有這次執行的編號/, { GITHUB_RUN_ID: '' }], [{}, /沒有這次執行的編號/, { GITHUB_RUN_ATTEMPT: '0' }], [{}, /只能由正式儲存庫/, { GITHUB_REPOSITORY: 'other/FolderHelm' }],
    ]) {
      refuses(release(source, ['encrypt', ...flags({ ...base, ...change })], { ...runner(source), ...env }), pattern);
      assert.ok(!fs.existsSync(out));
    }
  });

  test('缺鑰、錯鑰、損毀、調包、重放與多餘的檔案都無法解密，也沒有輸出', () => {
    const good = sealed();
    const only = (content) => received({ 'package.enc': content });
    const folder = only(good);
    for (const [key, pattern] of [
      [null, /沒有設定 FOLDERHELM_TRANSPORT/], ['', /沒有設定 FOLDERHELM_TRANSPORT/], [otherTransport.privateText, /不成對/],
      // 更新簽署的私鑰、公鑰、過短的金鑰，以及前後多出內容的金鑰，都不能代替。
      ...[secret, transport.publicText, transportPair('rsa', { modulusLength: 2048 }).privateText, `${transport.privateText}\n`, `${transport.privateText.slice(0, -8)}`, 'not a key'].map((text) => [text, /必須是標準 Base64 編碼的 RSA-3072/]),
    ]) refusesToOpen(decrypt(folder, { key }), pattern);

    const at = (index) => { const copy = Buffer.from(good); copy[index < 0 ? copy.length + index : index] ^= 1; return copy; };
    // 標記、包住的金鑰、nonce、MSI、執行檔與驗證碼。
    for (const index of [0, 8, 391, 392, 403, 404, 404 + bytes.length, -17, -16, -1]) refusesToOpen(decrypt(only(at(index))), /無法解密/);
    for (const content of [Buffer.alloc(0), good.subarray(0, 8), good.subarray(0, -1), good.subarray(1), Buffer.concat([good, Buffer.from([0])]), bytes]) refusesToOpen(decrypt(only(content)), /長度/);

    // 其他執行、其他次數、其他 commit 的密文，即使內容相同也不接受。
    for (const env of [{ GITHUB_RUN_ID: '9002' }, { GITHUB_RUN_ATTEMPT: '1' }]) {
      refusesToOpen(decrypt(only(sealed({ env }))), /無法解密/);
      refusesToOpen(decrypt(folder, { env }), /無法解密/);
    }
    const moved = variant((copy) => fs.appendFileSync(path.join(copy, 'README.md'), 'x') ?? git(copy, 'add', '.'));
    refusesToOpen(decrypt(only(sealed({ folder: moved }))), /無法解密/);
    // 知道公鑰的人自行加密的另一份套件：長度相同也不接受。
    const fake = received({ [ASSET]: at(500).subarray(0, bytes.length), 'folderhelm.exe': payload });
    const forged = sealed({ from: fake, values: { ...numbers, sha256: sha256(fs.readFileSync(path.join(fake, ASSET))) } });
    refusesToOpen(decrypt(only(forged)), /無法解密/);
    // 後面的工作拿到的數值被更動。
    for (const values of [{ sha256: 'a'.repeat(64) }, { 'payload-sha256': 'a'.repeat(64) }]) refusesToOpen(decrypt(folder, { values }), /無法解密/);
    refusesToOpen(decrypt(folder, { values: { size: bytes.length + 1, 'payload-size': payload.length - 1 } }), /無法解密/);
    refusesToOpen(decrypt(folder, { values: { size: bytes.length + 1 } }), /長度不符/);

    const nested = received({});
    fs.mkdirSync(path.join(nested, 'package.enc'));
    const linked = received({});
    fs.symlinkSync(folder, path.join(linked, 'package.enc'), 'junction');
    for (const place of [received({}), received({ 'package.enc': good, [ASSET]: bytes }), received({ 'package.enc': good, 'folderhelm.exe': payload }), received({ 'package.enc': good, 'z.exe': payload }), received({ 'other.enc': good }), received({ [ASSET]: bytes, 'folderhelm.exe': payload }), nested, linked, path.join(work, 'missing')]) {
      refusesToOpen(decrypt(place), /必須恰好是 package\.enc/);
    }
    refuses(decrypt(folder, { values: { out: package_ } }), /輸出資料夾已存在/);
  });

  const jobsOf = (text) => Object.fromEntries(text.split(/^jobs:\n/m)[1].split(/^(?= {2}\w+:$)/m).map((job) => [/^ {2}(\w+):/.exec(job)[1], job]));
  const steps = (job) => job.split(/^ {4}steps:\n/m)[1].split(/^(?= {6}- )/m);

  /**
   * 依工作流程檔執行加密之後的每一步。每個工作有自己的暫存資料夾，彼此只透過上傳的檔案與輸出傳遞。
   * 環境變數完全依檔案的 env 給予。`change` 可以更動一個工作收到的內容或密鑰。建置本身由 test-release.ps1 測試。
   */
  function runWorkflow(change = {}) {
    const github = fresh('github');
    fs.writeFileSync(github, JSON.stringify({ next: 100, tag: commit, releases: [], runs: [], faults: {}, log: [] }));
    const jobs = jobsOf(read('release.yml'));
    const context = {
      'github.run_id': '9001', 'github.run_attempt': '2', 'github.token': TOKEN,
      'steps.package.outputs.asset': ASSET, 'steps.package.outputs.size': bytes.length, 'steps.package.outputs.sha256': sha256(bytes),
      'steps.package.outputs.payload_size': payload.length, 'steps.package.outputs.payload_sha256': sha256(payload),
    };
    const run = { executed: [], uploads: new Map(), log: '', failed: undefined };
    for (const name of ['build', 'sign', 'draft']) {
      const temp = fresh(`runner-${name}`);
      fs.mkdirSync(temp);
      const output = path.join(temp, 'output');
      fs.writeFileSync(output, '');
      const secrets = { FOLDERHELM_UPDATE_ED25519_PKCS8_B64: secret, [KEY_VARIABLE]: transport.privateText, ...change[name]?.secrets };
      const local = { ...context, 'runner.temp': temp, ...Object.fromEntries(Object.entries(secrets).map(([key, value]) => [`secrets.${key}`, value])) };
      const evaluate = (text) => text.replace(/\$\{\{ (.*?) \}\}/g, (_, expression) => {
        assert.ok(Object.hasOwn(local, expression), `${name} 不應該使用 ${expression}`);
        return local[expression];
      });
      const envOf = (text, indent) => {
        const block = new RegExp(`^ {${indent}}env:\\n((?: {${indent + 2}}.*\\n)+)`, 'm').exec(text)?.[1] ?? '';
        return Object.fromEntries(block.trim().split(/\n\s*/).filter(Boolean).map((line) => [line.split(': ')[0], evaluate(line.slice(line.indexOf(': ') + 2))]));
      };
      const jobEnv = envOf(jobs[name].split(/^ {4}steps:\n/m)[0], 4);
      let list = steps(jobs[name]);
      if (name === 'build') {
        // 從正式建置完成的地方開始。
        fs.mkdirSync(path.join(temp, 'package'));
        // 不用 cpSync：Node 22 在含中文的路徑會異常結束。
        for (const file of [ASSET, 'folderhelm.exe']) fs.copyFileSync(path.join(package_, file), path.join(temp, 'package', file));
        const built = list.findIndex((step) => step.includes('-BuildTo'));
        assert.ok(built > 0);
        list = list.slice(built + 1);
      }
      for (const step of list) {
        const action = /uses: actions\/([\w-]+)@/.exec(step)?.[1];
        if (action?.endsWith('-artifact')) {
          const artifact = evaluate(/^ {10}name: (.*)$/m.exec(step)[1]);
          const place = path.normalize(evaluate(/^ {10}path: (.*)$/m.exec(step)[1]));
          if (action === 'upload-artifact') {
            const files = fs.statSync(place).isDirectory() ? fs.readdirSync(place).map((file) => path.join(place, file)) : [place];
            run.uploads.set(artifact, Object.fromEntries(files.map((file) => [path.basename(file), fs.readFileSync(file)])));
          } else {
            const files = run.uploads.get(artifact);
            assert.ok(files, `沒有 ${artifact}`);
            fs.mkdirSync(place);
            for (const [file, content] of Object.entries(change[name]?.receive?.(files) ?? files)) fs.writeFileSync(path.join(place, file), content);
          }
        }
        const command = /^ +run: (.*)$/m.exec(step)?.[1];
        if (!command) continue;
        const env = { ...runner(source), RUNNER_TEMP: temp, GITHUB_OUTPUT: output, ...jobEnv, ...envOf(step, 8) };
        if (command.includes('release.mjs draft')) Object.assign(env, { FH_FAKE_GITHUB: github, NODE_OPTIONS: `--import=${pathToFileURL(import.meta.filename).href}` });
        const result = execute(powershell, ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', `$ErrorActionPreference = 'stop'; ${command}; if ($LASTEXITCODE) { exit $LASTEXITCODE }`], env, { cwd: source });
        run.log += result.log;
        const label = `${name}:${/([\w-]+\.(?:mjs|ps1)(?: [a-z]+)?)/.exec(command)[1]}`;
        if (result.status !== 0) { run.failed = label; break; }
        run.executed.push(label);
      }
      if (run.failed) break;
      for (const line of fs.readFileSync(output, 'utf8').split('\n').filter(Boolean)) local[`steps.signature.outputs.${line.split('=')[0]}`] = line.split('=')[1];
      // 下一個工作只拿得到宣告的輸出。
      for (const key of Object.keys(context)) if (key.startsWith('steps.')) delete context[key];
      const declared = /^ {4}outputs:\n((?: {6}.*\n)+)/m.exec(jobs[name])?.[1] ?? '';
      for (const [, key, value] of declared.matchAll(/^ {6}(\w+): (.*)$/gm)) context[`needs.${name}.outputs.${key}`] = evaluate(value);
    }
    for (const text of [secret, transport.privateText, otherTransport.privateText, TOKEN]) assert.ok(!run.log.includes(text), '輸出含有密鑰');
    // 不論成功或失敗，上傳的都只有密文。
    assert.equal(run.uploads.size, 1);
    for (const files of run.uploads.values()) {
      assert.deepEqual(Object.keys(files), ['package.enc']);
      assertHidden(files['package.enc']);
    }
    const { releases, log } = JSON.parse(fs.readFileSync(github, 'utf8'));
    return { ...run, releases, posts: log.filter((call) => call.method === 'POST').length };
  }
  const SIGNED = ['build:release.mjs encrypt', 'sign:release.mjs check', 'sign:release.mjs decrypt', 'sign:release.ps1', 'sign:sign-update.mjs', 'sign:verify-update.mjs', 'sign:release.mjs signature'];

  test('依工作流程由加密執行到草稿：只上傳密文，草稿恰好是原本的三個檔案', () => {
    const run = runWorkflow();
    assert.equal(run.failed, undefined, run.log);
    assert.deepEqual(run.executed, [...SIGNED, 'draft:release.mjs decrypt', 'draft:release.mjs draft', 'draft:release.ps1']);
    assert.equal(run.releases.length, 1);
    assert.equal(run.releases[0].draft, true);
    assert.deepEqual(run.releases[0].assets.map((asset) => asset.name).sort(), NAMES);
    for (const asset of run.releases[0].assets) assert.ok(Buffer.from(asset.content, 'base64').equals(fs.readFileSync(path.join(signed, asset.name))), asset.name);
  });

  test('依工作流程執行時，解密失敗就不會簽署，也不會寫入 GitHub', () => {
    const damage = (files) => { const content = Buffer.from(files['package.enc']); content[content.length >> 1] ^= 1; return { 'package.enc': content }; };
    const replay = sealed({ env: { GITHUB_RUN_ATTEMPT: '1' } });
    const cases = [
      [{ secrets: { [KEY_VARIABLE]: '' } }, /沒有設定 FOLDERHELM_TRANSPORT/], [{ secrets: { [KEY_VARIABLE]: otherTransport.privateText } }, /不成對/], [{ receive: damage }, /無法解密/],
      [{ receive: () => ({ 'package.enc': replay }) }, /無法解密/], [{ receive: (files) => ({ ...files, [ASSET]: bytes }) }, /必須恰好是/],
    ];
    for (const [change, pattern] of cases) {
      const run = runWorkflow({ sign: change });
      assert.equal(run.failed, 'sign:release.mjs decrypt', run.log);
      assert.match(run.log, pattern);
      assert.deepEqual(run.executed, SIGNED.slice(0, 2));
      assert.equal(run.posts, 0);
    }
    // sign 正常、只有 draft 收到的不對。
    for (const [change, pattern] of cases.slice(1, 3)) {
      const run = runWorkflow({ draft: change });
      assert.equal(run.failed, 'draft:release.mjs decrypt', run.log);
      assert.match(run.log, pattern);
      assert.deepEqual(run.executed, SIGNED);
      assert.equal(run.posts, 0);
    }
  });

  test('工作流程的觸發、權限、密鑰與順序', () => {
    const text = read('release.yml');
    assert.match(text, /^on:\n {2}push:\n {4}tags: \['v\[0-9\]\+\.\[0-9\]\+\.\[0-9\]\+'\]\n\npermissions: \{\}\n/m);
    assert.match(text, /^concurrency:\n {2}group: release-\$\{\{ github\.ref \}\}\n {2}cancel-in-progress: false\n/m);
    const jobs = jobsOf(text);
    assert.deepEqual(Object.keys(jobs), ['check', 'build', 'sign', 'draft']);
    const permissions = (job) => /^ {4}permissions:\n((?: {6}.*\n)+)/m.exec(job)[1].trim().split(/\n\s*/);
    assert.deepEqual(permissions(jobs.check), ['contents: read', 'actions: read']);
    assert.deepEqual(permissions(jobs.build), ['contents: read']);
    assert.deepEqual(permissions(jobs.sign), ['contents: read']);
    assert.deepEqual(permissions(jobs.draft), ['contents: write']);
    // 前一個工作失敗就不會執行下一個，也沒有任何略過失敗的設定。
    assert.match(jobs.build, /^ {4}needs: check$/m);
    assert.match(jobs.sign, /^ {4}needs: build$/m);
    assert.match(jobs.draft, /^ {4}needs: \[build, sign\]$/m);
    assert.doesNotMatch(text, /continue-on-error|always\(\)|failure\(\)|cancelled\(\)|(?<!package-manager-)cache:|workflow_dispatch|pull_request/);
    assert.equal(text.match(/^\s+if: /gm).length, 1);
    assert.match(jobs.check, /if: github\.repository == 'Racious\/FolderHelm' && github\.event_name == 'push' && github\.ref_type == 'tag'\n/);

    for (const [name, job] of Object.entries(jobs)) {
      assert.match(job, /^ {4}runs-on: windows-2022$/m);
      assert.match(job, /^ {4}timeout-minutes: \d+$/m);
      // 取出內容後，先重新核對才做任何事。
      const list = steps(job);
      const position = (pattern) => list.findIndex((step) => pattern.test(step));
      const gate = name === 'draft' ? position(/release\.mjs decrypt/) : position(/release\.mjs check\n/);
      assert.ok(gate >= 0);
      for (const step of list.slice(0, gate)) assert.match(step, /^ {6}- uses: actions\/(checkout|setup-node|download-artifact)@/);
      assert.match(list[0], /persist-credentials: false\n[^]*fetch-depth: 0/);
    }
    for (const [, action] of text.matchAll(/uses: (.*)/g)) assert.match(action, /^actions\/(checkout|setup-node|upload-artifact|download-artifact)@[0-9a-f]{40}$/);
    // 指令裡沒有代入任何運算式。
    for (const [, command] of text.matchAll(/^\s+run: (.*)$/gm)) assert.doesNotMatch(command, /\$\{\{|^[|>]/);

    // 簽署私鑰只在簽署的步驟，傳輸私鑰只在兩個解密的步驟；每個步驟最多一種，而且都不是 Action。寫入權杖只在建立草稿的步驟。
    const holders = Object.entries(jobs).flatMap(([name, job]) => steps(job).filter((step) => step.includes('secrets.')).map((step) => {
      assert.doesNotMatch(step, /uses:|github\.token/);
      assert.equal(step.match(/secrets\./g).length, 1);
      return `${name} ${/secrets\.(\w+)/.exec(step)[1]} ${/run: node packaging\/windows\/(\S+(?: [a-z]+)?) /.exec(step)[1]}`;
    }));
    assert.deepEqual(holders, ['sign FOLDERHELM_TRANSPORT_RSA_PKCS8_B64 release.mjs decrypt', 'sign FOLDERHELM_UPDATE_ED25519_PKCS8_B64 sign-update.mjs', 'draft FOLDERHELM_TRANSPORT_RSA_PKCS8_B64 release.mjs decrypt']);
    assert.equal(text.match(/secrets\b/g).length, holders.length);
    assert.equal(text.match(/environment:/g).length, 2);
    assert.match(jobs.sign, /^ {4}environment: folderhelm-release$/m);
    assert.match(jobs.draft, /^ {4}environment: folderhelm-draft$/m);
    assert.equal(text.match(/github\.token/g).length, 2);
    assert.match(steps(jobs.check).find((step) => step.includes('github.token')), /release\.mjs evidence/);
    assert.match(steps(jobs.draft).find((step) => step.includes('github.token')), /release\.mjs draft/);
    // 只有建置的工作執行 cargo；套件只在同一次執行內傳遞。
    for (const name of ['check', 'sign', 'draft']) assert.doesNotMatch(jobs[name], /cargo |rustup|BuildTo/);
    const artifacts = [...text.matchAll(/name: (internal-.*)/g)].map((match) => match[1]);
    assert.deepEqual(artifacts, Array(3).fill('internal-package-${{ github.run_id }}-${{ github.run_attempt }}'));
    assert.doesNotMatch(text, /run-id:|github-token:|repository:/);
    // 唯一的上傳是加密後的那一個檔案，不是資料夾，也沒有萬用字元。
    const uploads = [...text.matchAll(/uses: actions\/upload-artifact@.*\n {8}with:\n((?: {10}.*\n)+)/g)].map((match) => /^ {10}path: (.*)$/m.exec(match[1])[1]);
    assert.deepEqual(uploads, ['${{ runner.temp }}/transport/package.enc']);
    assert.equal(text.match(/upload-artifact@/g).length, 1);
    assert.doesNotMatch(text, /GITHUB_STEP_SUMMARY|GITHUB_ENV/);

    const verify = read('verify.yml');
    assert.doesNotMatch(verify, /secrets\.|environment:|write/);
    for (const command of ['node packaging/windows/test-release.mjs', '.\\packaging\\windows\\test-release.ps1']) assert.ok(verify.includes(`run: ${command}\n`), command);
  });
}
