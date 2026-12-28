// 發行的檢查與草稿。只建立草稿，沒有公開、刪除、覆寫或建立 tag 的功能。流程見 README「發行」。
//
// 在本機查還缺什麼（不連線，不更動任何東西）：
//   node packaging/windows/release.mjs precheck --tag v0.1.1
//
// 其餘由 .github/workflows/release.yml 依序執行：
//   check                  這次執行是否為正式儲存庫的 tag，內容是否可以發行。不連線
//   evidence               這個 commit 的自動驗證是否通過，版本是否還沒有公開。唯讀
//   encrypt --package --payload --size --sha256 --payload-size --payload-sha256 --out
//                          把 MSI 與執行檔加密成一個檔案，只有它可以交給 artifact
//   decrypt --folder --size --sha256 --payload-size --payload-sha256 --out
//                          驗證並解密，還原成原本的兩個檔案
//   signature --folder     核對簽署好的三個檔案，交出簽章
//   draft --package --signature --size --sha256 --out
//                          建立草稿、上傳，再全部下載回來核對
//
// evidence 與 draft 只從環境變數 GITHUB_TOKEN 取得權杖，decrypt 只從 FOLDERHELM_TRANSPORT_RSA_PKCS8_B64 取得私鑰。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { OVERHEAD, open, seal, takeTransportKey, transportKey } from './release-transport.mjs';
import {
  MANIFEST, MAX_PACKAGE_SIZE, Refused, SIGNATURE,
  manifestFor, packageName, readArguments, readFile, sha256, verifyUpdate, versionOf,
} from './verify-update.mjs';

const REPOSITORY = 'Racious/FolderHelm';
const API = `https://api.github.com/repos/${REPOSITORY}`;
const UPLOADS = `https://uploads.github.com/repos/${REPOSITORY}`;
/** GitHub 存放附件的主機，與 src/update/download.rs 相同。 */
const ASSET_HOST = 'release-assets.githubusercontent.com';
/** 工作之間唯一傳遞的檔案。 */
const TRANSPORT_FILE = 'package.enc';
/** 執行檔在套件資料夾中的名稱，與 release.ps1 相同。 */
const PAYLOAD_NAME = 'folderhelm.exe';
const ROOT = path.join(import.meta.dirname, '../..');
/** 與 src/update.rs 的 `MAX_NOTES_CHARS` 相同。 */
const MAX_NOTES_CHARS = 20_000;

/**
 * 流程無法自行確認、必須由人裁決的項目。完成並審核後，填入核准的版本與依據（報告或執行紀錄的位置）。
 * 每一版都要重新確認：版本與要發行的不同，或沒有依據，就不會簽署。
 */
export const APPROVALS = [
  { name: '授權與第三方聲明', version: '', evidence: '' },
  { name: '隔離實裝與更新交接（installer-acceptance）', version: '', evidence: '' },
  { name: '互動桌面驗收', version: '', evidence: '' },
  { name: '跨日清理驗收', version: '', evidence: '' },
];

/** 必須在正式版開啟的開關。 */
const SWITCHES = [
  ['更新', 'src/update/download.rs'],
  ['清理', 'src/update/cleanup/startup.rs'],
];

const ensure = (condition, message) => {
  if (!condition) throw new Refused(message);
};

/** 取出一個版本的更新說明。用戶端以純文字顯示，因此內容必須不經清理就能原樣顯示。 */
export function notesOf(changelog, version) {
  const lines = changelog.replaceAll('\r\n', '\n').split('\n');
  const starts = lines.flatMap((line, index) => (/^## /.test(line) && line.slice(3).split('（')[0].trim() === version ? [index] : []));
  ensure(starts.length === 1, `CHANGELOG.md 必須恰好有一段 ${version} 的說明`);
  const [start] = starts;
  const date = /^## [^（]+（(\d{4}-\d{2}-\d{2})）$/.exec(lines[start])?.[1];
  const isDate = date && !Number.isNaN(Date.parse(date)) && new Date(date).toISOString().startsWith(date);
  ensure(isDate, `CHANGELOG.md 的 ${version} 還沒有標示發行日期`);
  const next = lines.findIndex((line, index) => index > start && /^##? /.test(line));
  const notes = lines.slice(start + 1, next < 0 ? undefined : next).join('\n').trim();
  ensure(notes, `CHANGELOG.md 的 ${version} 沒有內容`);
  ensure([...notes].length <= MAX_NOTES_CHARS, `CHANGELOG.md 的 ${version} 超過 ${MAX_NOTES_CHARS} 字`);
  // 控制字元、改變文字方向的字元，以及看不見的 BOM。
  ensure(!/[^\P{Cc}\n\t]|[\u200E\u200F\u202A-\u202E\u2066-\u2069\uFEFF]/u.test(notes), `CHANGELOG.md 的 ${version} 含有不會顯示的字元`);
  return notes;
}

/** 原始碼本身還不能發行的全部原因。 */
export function blockersOf(tag) {
  const version = versionOf(tag);
  const read = (file) => fs.readFileSync(path.join(ROOT, file), 'utf8').replaceAll('\r\n', '\n');
  const blockers = [];
  for (const [file, pattern] of [
    ['Cargo.toml', /^\[package\]\nname = "folderhelm"\nversion = "([^"]*)"$/gm],
    ['Cargo.lock', /^\[\[package\]\]\nname = "folderhelm"\nversion = "([^"]*)"$/gm],
  ]) {
    const found = [...read(file).matchAll(pattern)].map((match) => match[1]);
    if (found.length !== 1) blockers.push(`${file} 找不到唯一的版本`);
    else if (found[0] !== version) blockers.push(`${file} 的版本是 ${found[0]}，不是 ${version}`);
  }
  for (const [name, file] of SWITCHES) {
    const found = read(file).match(/^.*\bconst ENABLED\b.*$/gm) ?? [];
    if (found.length !== 1) blockers.push(`${file} 找不到唯一的開關`);
    else if (found[0] !== 'const ENABLED: bool = true;') blockers.push(`${name}的正式開關沒有開啟（${file}）`);
  }
  for (const inspect of [() => notesOf(read('CHANGELOG.md'), version), transportKey]) {
    try {
      inspect();
    } catch (error) {
      if (!(error instanceof Refused)) throw error;
      blockers.push(error.message);
    }
  }
  for (const approval of APPROVALS) {
    if (approval.version !== version || !approval.evidence.trim()) blockers.push(`尚未核准：${approval.name}`);
  }
  return blockers;
}

function precheck(tag) {
  const blockers = blockersOf(tag);
  ensure(!blockers.length, `${tag} 還不能發行：\n${blockers.map((text) => `- ${text}`).join('\n')}`);
  return { tag, version: versionOf(tag) };
}

/** 執行 git，回傳輸出；失敗時回傳 `undefined`。 */
function git(...args) {
  const result = spawnSync('git', ['-C', ROOT, ...args], { encoding: 'utf8', windowsHide: true, maxBuffer: 64 * 1024 * 1024 });
  return result.status === 0 ? result.stdout.trim() : undefined;
}

/** 確認這次執行就是正式儲存庫的 tag，而且取出的是 main 上的那個 commit。 */
function check() {
  const env = process.env;
  const tag = env.GITHUB_REF_NAME ?? '';
  versionOf(tag);
  const ref = `refs/tags/${tag}`;
  for (const [name, expected] of Object.entries({
    GITHUB_ACTIONS: 'true',
    RUNNER_ENVIRONMENT: 'github-hosted',
    GITHUB_SERVER_URL: 'https://github.com',
    GITHUB_REPOSITORY: REPOSITORY,
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF_TYPE: 'tag',
    GITHUB_REF: ref,
    GITHUB_WORKFLOW_REF: `${REPOSITORY}/.github/workflows/release.yml@${ref}`,
  })) ensure(env[name] === expected, `只能由正式儲存庫推送的 tag 執行（${name} 不符）`);
  ensure(/^[0-9a-f]{40}$/.test(env.GITHUB_SHA ?? ''), '只能由正式儲存庫推送的 tag 執行（GITHUB_SHA 不符）');

  // 附註 tag 是另一個物件，因此一律解到 commit 再比。
  const commit = git('rev-parse', '--verify', '--quiet', `${ref}^{commit}`);
  ensure(commit, `取出的內容沒有 ${tag}`);
  ensure(git('rev-parse', '--verify', '--quiet', `${env.GITHUB_SHA}^{commit}`) === commit, `${tag} 與觸發這次執行的 commit 不同`);
  ensure(git('rev-parse', 'HEAD') === commit, `取出的內容不是 ${tag}`);
  ensure(git('status', '--porcelain', '--untracked-files=all') === '', '取出的內容有變更');
  // 只接受 main 自己的歷史，不含合併進來的分支中間的 commit。
  const main = git('rev-list', '--first-parent', 'refs/remotes/origin/main')?.split('\n') ?? [];
  ensure(main.includes(commit), `${tag} 不在 main 上`);
  return { ...precheck(tag), commit };
}

/** 取出權杖並從環境移除，之後啟動的程式都拿不到。 */
function takeToken() {
  const token = process.env.GITHUB_TOKEN;
  delete process.env.GITHUB_TOKEN;
  ensure(token, '沒有設定 GITHUB_TOKEN');
  return token;
}

/** 送出一次要求。不自動轉址，也不重試；錯誤不含回應內容。 */
async function send(token, method, url, { accept = 'application/vnd.github+json', type, body, minutes = 1 } = {}) {
  const headers = { accept, 'user-agent': 'FolderHelm-release', 'x-github-api-version': '2022-11-28' };
  if (token) headers.authorization = `Bearer ${token}`;
  if (type) headers['content-type'] = type;
  try {
    const response = await fetch(url, { method, headers, body, redirect: 'manual', signal: AbortSignal.timeout(minutes * 60_000) });
    const bytes = Buffer.from(await response.arrayBuffer());
    return { status: response.status, location: response.headers.get('location'), bytes };
  } catch {
    // 不顯示原本的錯誤，轉址後的網址含有臨時憑證。
    throw new Refused(`${method} ${new URL(url).pathname} 沒有完成`);
  }
}

async function call(token, method, url, status, options) {
  const response = await send(token, method, url, options);
  ensure(response.status === status, `${method} ${new URL(url).pathname} 回應 ${response.status}，預期 ${status}`);
  try {
    return JSON.parse(response.bytes.toString('utf8'));
  } catch {
    throw new Refused(`${method} ${new URL(url).pathname} 的回應無法解讀`);
  }
}

/** 這個 commit 在 main 的自動驗證，最近一次必須成功；這個版本也還沒有公開。 */
async function evidence() {
  const { tag, version, commit } = check();
  const token = takeToken();
  const { workflow_runs: runs } = await call(token, 'GET', `${API}/actions/workflows/verify.yml/runs?head_sha=${commit}&branch=main&per_page=100`, 200);
  ensure(Array.isArray(runs), '自動驗證的紀錄無法解讀');
  const [latest] = runs
    .filter((run) => run.head_sha === commit && run.head_branch === 'main' && ['push', 'workflow_dispatch'].includes(run.event)
      && run.path === '.github/workflows/verify.yml' && run.head_repository?.full_name === REPOSITORY)
    .sort((a, b) => b.run_number - a.run_number);
  ensure(latest, `${commit} 在 main 上沒有自動驗證的紀錄`);
  ensure(latest.status === 'completed' && latest.conclusion === 'success', `${commit} 最近一次的自動驗證沒有通過`);
  const { status } = await send(token, 'GET', `${API}/releases/tags/${tag}`);
  ensure(status === 404, status === 200 ? `${tag} 已經公開` : `無法確認 ${tag} 是否已經公開（${status}）`);
  return { tag, version, commit, verified: latest.id };
}

const TRANSPORT_ARGUMENTS = ['size', 'sha256', 'payload-size', 'payload-sha256', 'out'];

/** 加密的依據：這次執行的環境，加上建置的工作直接交出的數值。 */
function bindingOf(args, { tag, commit }) {
  const { GITHUB_RUN_ID: run, GITHUB_RUN_ATTEMPT: attempt } = process.env;
  ensure([run, attempt].every((value) => /^[1-9]\d{0,19}$/.test(value ?? '')), '沒有這次執行的編號');
  for (const name of ['size', 'payload-size']) {
    ensure(/^[1-9]\d{0,9}$/.test(args[name]) && Number(args[name]) <= MAX_PACKAGE_SIZE, `--${name} 不正確`);
  }
  for (const name of ['sha256', 'payload-sha256']) ensure(/^[0-9a-f]{64}$/.test(args[name]), `--${name} 不正確`);
  return {
    repository: REPOSITORY, tag, commit, run, attempt,
    size: args.size, sha256: args.sha256, payloadSize: args['payload-size'], payloadSha256: args['payload-sha256'],
  };
}

/** 在旁邊的新資料夾寫完才改名，輸出位置不會出現未完成的內容。 */
function writeFolder(folder, contents) {
  const out = path.resolve(folder);
  ensure(!fs.existsSync(out), '輸出資料夾已存在');
  ensure(fs.existsSync(path.dirname(out)), '輸出資料夾的上一層不存在');
  const staging = fs.mkdtempSync(`${out}.`);
  try {
    for (const [name, content] of contents) fs.writeFileSync(path.join(staging, name), content, { flag: 'wx' });
    fs.renameSync(staging, out);
  } catch (error) {
    fs.rmSync(staging, { recursive: true, force: true, maxRetries: 5 });
    throw error;
  }
}

function encrypt() {
  const args = readArguments(['package', 'payload', ...TRANSPORT_ARGUMENTS]);
  const checked = check();
  const binding = bindingOf(args, checked);
  ensure(path.basename(args.package) === packageName(checked.version), `套件的檔名必須是 ${packageName(checked.version)}`);
  const sealed = seal(binding, readFile(args.package, 1, MAX_PACKAGE_SIZE), readFile(args.payload, 1, MAX_PACKAGE_SIZE));
  writeFolder(args.out, [[TRANSPORT_FILE, sealed]]);
  return { ...checked, file: TRANSPORT_FILE, size: sealed.length, sha256: sha256(sealed) };
}

function decrypt() {
  // 先取出私鑰，之後啟動的 git 才拿不到。
  const key = takeTransportKey();
  const args = readArguments(['folder', ...TRANSPORT_ARGUMENTS]);
  const checked = check();
  const binding = bindingOf(args, checked);
  const entries = fs.existsSync(args.folder) ? fs.readdirSync(args.folder, { withFileTypes: true }) : [];
  ensure(entries.length === 1 && entries[0].name === TRANSPORT_FILE && entries[0].isFile(), `收到的內容必須恰好是 ${TRANSPORT_FILE}`);
  const sealed = readFile(path.join(args.folder, TRANSPORT_FILE), 1, 2 * MAX_PACKAGE_SIZE + OVERHEAD);
  const { msi, payload } = open(key, binding, sealed);
  // 檔名由版本決定，不取自收到的內容。
  writeFolder(args.out, [[packageName(checked.version), msi], [PAYLOAD_NAME, payload]]);
  return checked;
}

/** 核對簽署好的三個檔案，把簽章交給下一個工作。清單可由套件重新算出，不必另外傳遞。 */
function signature() {
  const { folder } = readArguments(['folder']);
  const result = verifyUpdate(folder, process.env.GITHUB_REF_NAME);
  const text = readFile(path.join(folder, SIGNATURE), 64, 64).toString('hex');
  if (process.env.GITHUB_OUTPUT) fs.appendFileSync(process.env.GITHUB_OUTPUT, `signature=${text}\n`);
  return result;
}

/** 遠端的 tag 目前指向的 commit。 */
async function remoteCommit(token, tag) {
  const found = await call(token, 'GET', `${API}/git/ref/tags/${tag}`, 200);
  ensure(found.ref === `refs/tags/${tag}`, `遠端沒有 ${tag}`);
  let { object } = found;
  // 附註 tag 可以再指向另一個 tag。
  for (let depth = 0; object?.type === 'tag' && depth < 5; depth += 1) {
    ({ object } = await call(token, 'GET', `${API}/git/tags/${object.sha}`, 200));
  }
  ensure(object?.type === 'commit', `遠端的 ${tag} 沒有指向 commit`);
  return object.sha;
}

/** 使用這個 tag 或名稱的全部發行，包含草稿。 */
async function releasesOf(token, tag, name) {
  const found = [];
  for (let page = 1; page <= 50; page += 1) {
    const releases = await call(token, 'GET', `${API}/releases?per_page=100&page=${page}`, 200);
    ensure(Array.isArray(releases), '發行清單無法解讀');
    found.push(...releases.filter((release) => release.tag_name === tag || release.name === name));
    if (releases.length < 100) return found;
  }
  throw new Refused('發行清單太長，無法確認版本是否存在');
}

async function download(token, asset, size) {
  const target = `${API}/releases/assets/${asset.id}`;
  const options = { accept: 'application/octet-stream', minutes: 10 };
  let response = await send(token, 'GET', target, options);
  if (response.status === 302) {
    const url = URL.canParse(response.location ?? '') ? new URL(response.location) : undefined;
    const isTrusted = url?.protocol === 'https:' && url.host === ASSET_HOST && !url.username && !url.password;
    ensure(isTrusted, `${asset.name} 被轉往其他位置`);
    // 轉址後的網址自帶憑證，不可把權杖交給另一個主機。
    response = await send(undefined, 'GET', url.href, options);
  }
  ensure(response.status === 200, `${asset.name} 下載失敗（${response.status}）`);
  ensure(response.bytes.length === size, `${asset.name} 下載的長度不符`);
  return response.bytes;
}

async function draft() {
  const args = readArguments(['package', 'signature', 'size', 'sha256', 'out']);
  const { tag, version, commit } = check();
  const token = takeToken();
  const out = path.resolve(args.out);
  ensure(!fs.existsSync(out), '輸出資料夾已存在');

  // 長度與雜湊由建置的工作直接交出，不取自一起下載的檔案。
  const bytes = readFile(args.package, 1, MAX_PACKAGE_SIZE);
  ensure(path.basename(args.package) === packageName(version), `套件的檔名必須是 ${packageName(version)}`);
  ensure(args.size === String(bytes.length) && args.sha256 === sha256(bytes), '套件與建置時不同');
  ensure(/^[0-9a-f]{128}$/.test(args.signature), '簽章的格式不正確');
  const files = new Map([
    [packageName(version), bytes],
    [MANIFEST, manifestFor(version, bytes)],
    [SIGNATURE, Buffer.from(args.signature, 'hex')],
  ]);
  const verify = (folder, contents) => {
    fs.mkdirSync(folder, { recursive: true });
    for (const [name, content] of contents) fs.writeFileSync(path.join(folder, name), content, { flag: 'wx' });
    return verifyUpdate(folder, tag);
  };
  verify(path.join(out, 'upload'), files);

  const name = `FolderHelm ${tag}`;
  const notes = notesOf(fs.readFileSync(path.join(ROOT, 'CHANGELOG.md'), 'utf8'), version);
  ensure((await releasesOf(token, tag, name)).length === 0, `${tag} 已有發行或草稿，不會覆寫`);
  ensure(await remoteCommit(token, tag) === commit, `遠端的 ${tag} 已改指其他 commit`);

  const assertDraft = (release) => {
    ensure(release.draft === true, '發行不是草稿，請立即到發行頁確認');
    ensure(release.prerelease === false && release.tag_name === tag && release.name === name, '草稿的標題或 tag 不符');
    ensure(typeof release.body === 'string' && release.body.replaceAll('\r\n', '\n') === notes, '草稿的更新說明不符');
  };
  let id;
  try {
    const created = await call(token, 'POST', `${API}/releases`, 201, {
      type: 'application/json',
      // target_commitish 只在 tag 不存在時才有作用；上面已確認存在，這裡仍指定同一個 commit。
      body: JSON.stringify({ tag_name: tag, target_commitish: commit, name, body: notes, draft: true, prerelease: false }),
    });
    ensure(Number.isSafeInteger(created.id), '草稿沒有編號');
    id = created.id;
    assertDraft(created);
    for (const [file, content] of files) {
      const asset = await call(token, 'POST', `${UPLOADS}/releases/${id}/assets?name=${encodeURIComponent(file)}`, 201, {
        type: 'application/octet-stream', body: content, minutes: 15,
      });
      ensure(asset.name === file && asset.size === content.length && asset.state === 'uploaded', `${file} 上傳的結果不符`);
    }

    // 重新讀取，不沿用上傳時的回應。
    const saved = await call(token, 'GET', `${API}/releases/${id}`, 200);
    assertDraft(saved);
    const names = (saved.assets ?? []).map((asset) => asset.name).sort();
    ensure(names.join('|') === [...files.keys()].sort().join('|'), `草稿必須恰好有三個檔案，實際為：${names.join('、') || '沒有檔案'}`);
    const received = new Map();
    for (const asset of saved.assets) {
      const content = files.get(asset.name);
      ensure(asset.state === 'uploaded' && asset.size === content.length, `${asset.name} 沒有完整上傳`);
      received.set(asset.name, await download(token, asset, content.length));
      ensure(received.get(asset.name).equals(content), `${asset.name} 下載的內容與上傳的不同`);
    }
    const result = verify(path.join(out, 'download'), received);
    // 期間可能有人更動 tag、另建草稿或公開。
    ensure(await remoteCommit(token, tag) === commit, `遠端的 ${tag} 已改指其他 commit`);
    const all = await releasesOf(token, tag, name);
    ensure(all.length === 1 && all[0].id === id, `${tag} 有其他發行或草稿`);
    assertDraft(all[0]);
    return { ...result, commit, draft: id };
  } catch (error) {
    const state = id ? `草稿 ${id} 已保留，這個流程沒有公開它` : '可能已留下草稿，請到發行頁確認';
    throw new Refused(`${error instanceof Refused ? error.message : error.name}。${state}`);
  }
}

const COMMANDS = {
  precheck: () => precheck(readArguments(['tag']).tag),
  check, evidence, encrypt, decrypt, signature, draft,
};

if (path.basename(process.argv[1] ?? '').toLowerCase() === 'release.mjs') {
  const [command] = process.argv.splice(2, 1);
  try {
    ensure(Object.hasOwn(COMMANDS, command ?? ''), `指令必須是 ${Object.keys(COMMANDS).join('、')} 其中之一`);
    if (['check', 'evidence'].includes(command)) ensure(process.argv.length === 2, `${command} 不接受參數`);
    console.log(JSON.stringify(await COMMANDS[command](), null, 2));
  } catch (error) {
    console.error(`失敗：${error instanceof Refused ? error.message : `${error.code ?? error.name}`}`);
    process.exitCode = 1;
  }
}
