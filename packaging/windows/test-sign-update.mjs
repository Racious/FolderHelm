// 測試更新清單的簽署與核對。
//
// node packaging/windows/test-sign-update.mjs
//
// 簽署工具沒有給測試用的入口。這裡把工具複製到 target/tmp 下自建的資料夾，只把那裡的公鑰換成
// 臨時產生的測試金鑰，因此執行的就是正式入口。測試私鑰只存在記憶體與子程序的環境變數，
// 不使用正式私鑰，也不安裝任何套件。
//
// 加上 `--sample <空資料夾>` 時只產生一組簽署好的樣本，供 tests/update_signing.rs 核對。

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createPrivateKey, generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { MANIFEST, SIGNATURE, manifestFor, packageName, sha256, versionOf } from './verify-update.mjs';

const TOOLS = import.meta.dirname;
const REPOSITORY = path.join(TOOLS, '../..');
const KEY_VARIABLE = 'FOLDERHELM_UPDATE_ED25519_PKCS8_B64';
const VERSION = '0.1.1';
const ASSET = packageName(VERSION);

const newKey = (type = 'ed25519') => generateKeyPairSync(type).privateKey;
const encode = (key) => key.export({ format: 'der', type: 'pkcs8' }).toString('base64');
const publicBytes = (key) => Buffer.from(key.export({ format: 'jwk' }).x, 'base64url');

/** 逐檔複製資料夾。Node 22 的 `fs.cpSync` 遇到中文路徑會使程序中止，因此不用。 */
function copyFolder(from, to) {
  fs.mkdirSync(to, { recursive: true });
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    const [source, target] = [path.join(from, entry.name), path.join(to, entry.name)];
    if (entry.isDirectory()) copyFolder(source, target);
    else fs.copyFileSync(source, target);
  }
}

/** 一份獨立的工具，只信任指定的測試金鑰。 */
function copyTools(folder, key) {
  const tools = path.join(folder, 'packaging/windows');
  copyFolder(TOOLS, tools);
  const trusted = path.join(folder, 'src/update/verify');
  fs.mkdirSync(trusted, { recursive: true });
  fs.writeFileSync(path.join(trusted, 'production-public-key.hex'), publicBytes(key).toString('hex'));
  return tools;
}

function powershell(command, variables) {
  const env = { ...process.env, ...variables };
  for (const name of Object.keys(env)) if (name.toUpperCase() === 'PSMODULEPATH') delete env[name];
  const result = spawnSync(
    path.join(process.env.SystemRoot, 'System32/WindowsPowerShell/v1.0/powershell.exe'),
    ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', `$ErrorActionPreference = 'Stop'; ${command}`],
    { env, encoding: 'utf8', windowsHide: true },
  );
  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}

/** 建立無害的執行檔替身與真正的 MSI。 */
function createPackage(folder) {
  fs.mkdirSync(folder, { recursive: true });
  const payload = path.join(folder, '主程式.bin');
  fs.writeFileSync(payload, `FolderHelm signing test${'x'.repeat(100000)}`);
  const file = path.join(folder, ASSET);
  powershell(
    'Import-Module $env:FH_MODULE; $null = New-FolderHelmPackage -Payload $env:FH_PAYLOAD -Version $env:FH_VERSION -Destination $env:FH_OUT',
    { FH_MODULE: path.join(TOOLS, 'FolderHelm.Msi.psm1'), FH_PAYLOAD: payload, FH_VERSION: VERSION, FH_OUT: file },
  );
  return { payload, file, bytes: fs.readFileSync(file) };
}

function runTool(tools, name, args, secret) {
  const env = { ...process.env };
  delete env[KEY_VARIABLE];
  if (secret !== undefined) env[KEY_VARIABLE] = secret;
  const list = Object.entries(args).flatMap(([key, value]) => [`--${key}`, String(value)]);
  const result = spawnSync(process.execPath, [path.join(tools, name), ...list], { env, encoding: 'utf8', windowsHide: true });
  return { status: result.status, stdout: result.stdout, log: result.stdout + result.stderr };
}

const signArguments = (sample, out) => ({
  tag: `v${VERSION}`,
  package: sample.file,
  payload: sample.payload,
  size: sample.bytes.length,
  sha256: sha256(sample.bytes),
  out,
});

if (process.argv[2] === '--sample') {
  const folder = path.resolve(process.argv[3]);
  assert.deepEqual(fs.readdirSync(folder), [], '樣本資料夾必須是空的');
  const key = newKey();
  const tools = copyTools(path.join(folder, 'tools'), key);
  const sample = createPackage(path.join(folder, 'input'));
  const result = runTool(tools, 'sign-update.mjs', signArguments(sample, path.join(folder, 'release')), encode(key));
  assert.equal(result.status, 0, result.log);
  fs.writeFileSync(path.join(folder, 'public-key'), publicBytes(key));
} else {
  registerTests();
}

function registerTests() {
  const parent = path.join(REPOSITORY, 'target/tmp');
  fs.mkdirSync(parent, { recursive: true });
  const root = fs.mkdtempSync(path.join(parent, 'sign-'));
  // 準備階段失敗時也要清除，因此不用 `after`。
  process.on('exit', () => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }));

  const work = path.join(root, '含 空白 與中文');
  // 編碼須含有 + 或 /，否則 base64url 的寫法與標準 Base64 相同，不能當成錯誤格式的樣本。
  let key;
  do key = newKey(); while (!/[+/]/.test(encode(key)));
  const secret = encode(key);
  const tools = copyTools(work, key);
  const sample = createPackage(path.join(work, 'input'));
  let count = 0;
  const newOut = () => path.join(work, `out-${++count}`);

  /** 任何輸出與檔案都不可含有私鑰，不論是哪一種寫法。 */
  function assertSecretAbsent(log, current = secret) {
    const seed = Buffer.from(current, 'base64').subarray(-32);
    const forms = [current, seed.toString('base64'), seed.toString('hex'), seed.toString('base64url')];
    for (const form of forms) assert.ok(!log.toLowerCase().includes(form.toLowerCase()), '輸出含有私鑰');
    for (const entry of fs.readdirSync(root, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile()) continue;
      const content = fs.readFileSync(path.join(entry.parentPath, entry.name));
      for (const form of [...forms, seed]) assert.ok(!content.includes(form), `${entry.name} 含有私鑰`);
    }
  }

  /** 必須失敗、說明原因，而且輸出位置旁邊什麼都沒有留下。 */
  function assertRefused(pattern, changes = {}, options = {}) {
    const out = newOut();
    const args = { ...signArguments(sample, out), ...changes };
    const text = 'secret' in options ? options.secret : secret;
    const result = runTool(options.tools ?? tools, 'sign-update.mjs', args, text);
    assert.equal(result.status, 1, result.log);
    assert.match(result.log, pattern);
    assert.equal(result.stdout, '');
    const left = fs.readdirSync(work).filter((name) => name.startsWith(path.basename(out)));
    assert.deepEqual(left, [], '留下了檔案');
    assertSecretAbsent(result.log);
    if (text) assertSecretAbsent(result.log, text);
  }

  const signed = newOut();
  const release = runTool(tools, 'sign-update.mjs', signArguments(sample, signed), secret);
  const copyRelease = () => {
    const folder = newOut();
    copyFolder(signed, folder);
    return folder;
  };
  const check = (folder, tag = `v${VERSION}`, from = tools) => runTool(from, 'verify-update.mjs', { tag, folder });

  test('固定樣本：清單與簽章和 Rust 測試使用的樣本逐位元組相同', () => {
    const fixtures = path.join(REPOSITORY, 'tests/fixtures/update/verify');
    const manifest = manifestFor(VERSION, Buffer.from('abc'));
    assert.deepEqual(manifest, fs.readFileSync(path.join(fixtures, MANIFEST)));
    assert.ok(manifest.includes('"size":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"'));
    // RFC 8032 第 7.1 節測試向量 1 的公開種子。
    const seed = '9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60';
    const der = Buffer.from(`302e020100300506032b657004220420${seed}`, 'hex');
    const signature = sign(null, manifest, createPrivateKey({ key: der, format: 'der', type: 'pkcs8' }));
    assert.equal(signature.toString('hex'), fs.readFileSync(path.join(fixtures, 'signature.hex'), 'utf8'));
  });

  test('正式公鑰是核定的值', () => {
    const file = path.join(REPOSITORY, 'src/update/verify/production-public-key.hex');
    assert.equal(fs.readFileSync(file, 'utf8'), '1e72018206369dfe24864f1d1d32e753292dc510c1484a5e92880d728339efa8');
  });

  test('版本只接受 v 加上三段數字', () => {
    assert.equal(versionOf('v255.255.65535'), '255.255.65535');
    for (const tag of ['0.1.1', 'v0.1', 'v0.1.1.0', 'v01.1.1', 'v256.0.0', 'v0.256.0', 'v0.0.65536', 'v0.1.1-rc1', 'v0.1.1\n', 'V0.1.1', '']) {
      assert.throws(() => versionOf(tag), /tag 必須是/, tag);
    }
  });

  test('簽署通過檢查的 MSI，恰好產生三個檔案', () => {
    assert.equal(release.status, 0, release.log);
    assert.deepEqual(fs.readdirSync(signed).sort(), [ASSET, MANIFEST, SIGNATURE].sort());
    assert.deepEqual(fs.readFileSync(path.join(signed, ASSET)), sample.bytes);
    assert.deepEqual(fs.readFileSync(path.join(signed, MANIFEST)), manifestFor(VERSION, sample.bytes));
    assert.equal(fs.statSync(path.join(signed, SIGNATURE)).size, 64);
    assert.deepEqual(fs.readFileSync(sample.file), sample.bytes, '原本的套件不變');
    // 由 Windows 內建工具獨立計算。
    const digest = powershell('(Get-FileHash -LiteralPath $env:FH_FILE -Algorithm SHA256).Hash', { FH_FILE: path.join(signed, ASSET) });
    assert.equal(JSON.parse(release.stdout).sha256, digest.toLowerCase());
    assertSecretAbsent(release.log);
    assert.equal(check(signed).status, 0);
  });

  test('正式的工具拒絕測試金鑰與它簽署的檔案', () => {
    assertRefused(/不成對/, {}, { tools: TOOLS });
    const result = check(signed, `v${VERSION}`, TOOLS);
    assert.equal(result.status, 1);
    assert.match(result.log, /簽章不符/);
  });

  test('拒絕缺少、格式錯誤、演算法錯誤與不成對的私鑰', () => {
    assertRefused(/沒有設定/, {}, { secret: undefined });
    assertRefused(/沒有設定/, {}, { secret: '' });
    const der = Buffer.from(secret, 'base64');
    for (const text of [
      `${secret}\n`,
      ` ${secret}`,
      der.toString('base64url'),
      der.toString('hex'),
      key.export({ format: 'pem', type: 'pkcs8' }),
      der.subarray(0, -1).toString('base64'),
      Buffer.concat([der, Buffer.from([0])]).toString('base64'),
      der.subarray(-32).toString('base64'),
      encode(newKey('x25519')),
      encode(newKey('ed448')),
    ]) {
      assertRefused(/必須是標準 Base64 編碼的 Ed25519/, {}, { secret: text });
    }
    assertRefused(/不成對/, {}, { secret: encode(newKey()) });
  });

  test('拒絕錯誤的版本、檔名、長度、雜湊與參數', () => {
    assertRefused(/檔名必須是 FolderHelm-0\.1\.2-x64\.msi/, { tag: 'v0.1.2' });
    assertRefused(/tag 必須是/, { tag: '0.1.1' });
    assertRefused(/長度與預期不同/, { size: sample.bytes.length + 1 });
    assertRefused(/SHA-256 與預期不同/, { sha256: '0'.repeat(64) });
    assertRefused(/需要且只接受/, { 'public-key': 'x' });
    assertRefused(/需要且只接受/, { size: '' });
    assertRefused(/上一層不存在/, { out: path.join(work, '沒有這個資料夾/out') });
    const renamed = path.join(work, 'input/其他.msi');
    fs.copyFileSync(sample.file, renamed);
    assertRefused(/檔名必須是/, { package: renamed });
    // 內容其實是 0.1.1，只把檔名改成新版。
    const newer = path.join(work, 'input', packageName('0.1.2'));
    fs.copyFileSync(sample.file, newer);
    assertRefused(/MSI 檢查未通過/, { tag: 'v0.1.2', package: newer });
  });

  test('拒絕空檔、超過上限、不是 MSI 與執行檔不符的套件', () => {
    const other = path.join(work, 'other');
    fs.mkdirSync(other);
    const file = path.join(other, ASSET);
    fs.writeFileSync(file, '');
    assertRefused(/長度不正確：0/, { package: file, size: 0, sha256: sha256('') });
    // 只設定長度，不寫入內容。
    fs.truncateSync(file, 512 * 1024 * 1024 + 1);
    assertRefused(/長度不正確：536870913/, { package: file });
    fs.writeFileSync(file, 'abc');
    assertRefused(/MSI 檢查未通過/, { package: file, size: 3, sha256: sha256('abc') });
    const rebuilt = path.join(other, '重建品.bin');
    fs.writeFileSync(rebuilt, `FolderHelm signing tesT${'x'.repeat(100000)}`);
    assertRefused(/MSI 檢查未通過/, { payload: rebuilt });
  });

  test('不覆寫已存在的輸出', () => {
    const folder = copyRelease();
    const listing = () => fs.readdirSync(folder).map((name) => sha256(fs.readFileSync(path.join(folder, name))));
    const before = listing();
    const result = runTool(tools, 'sign-update.mjs', signArguments(sample, folder), secret);
    assert.equal(result.status, 1);
    assert.match(result.log, /輸出資料夾已存在/);
    assert.deepEqual(listing(), before);
  });

  test('檢查程式拿不到私鑰；檢查期間或之後換掉套件都會失敗', () => {
    const other = copyTools(path.join(root, 'replaced'), key);
    const script = path.join(other, 'assistant-fingerprint.ps1');
    const replace = (body) => fs.writeFileSync(script, `\ufeffparam($Path, $Version, $Payload)\n${body}`);
    const report = `[pscustomobject]@{ Version = $Version; PackageSize = ${sample.bytes.length}; PackageSHA256 = '${sha256(sample.bytes)}' }`;

    // 所有 Ed25519 PKCS#8 的 Base64 都以這段文字開頭。
    const prefix = 'MC4CAQAwBQYDK2Vw';
    assert.ok(secret.startsWith(prefix));
    replace(`if (Get-ChildItem env: | Where-Object { $_.Name -like '*PKCS8*' -or $_.Value -clike '*${prefix}*' }) { throw '拿得到私鑰' }\n${report}`);
    const out = newOut();
    const result = runTool(other, 'sign-update.mjs', signArguments(sample, out), secret);
    assert.equal(result.status, 0, result.log);

    replace(`${report.replace(sha256(sample.bytes), sha256('abc'))}`);
    assertRefused(/不是同一個套件/, {}, { tools: other });
    replace(`[IO.File]::WriteAllText($Path, 'abc')\n${report}`);
    assertRefused(/與這個版本的套件不符/, {}, { tools: other });
    replace(`[IO.File]::WriteAllText("$Path.extra", 'abc')\n${report}`);
    assertRefused(/恰好是這一版的三個檔案/, {}, { tools: other });
    replace(`${report}\n${report}`);
    assertRefused(/不是同一個套件/, {}, { tools: other });
  });

  test('核對時拒絕任何更動', () => {
    const refused = (pattern, change, tag) => {
      const folder = copyRelease();
      change?.((name) => path.join(folder, name));
      const result = check(folder, tag);
      assert.equal(result.status, 1, result.log);
      assert.match(result.log, pattern);
      assert.equal(result.stdout, '');
    };
    const flip = (file) => {
      const bytes = fs.readFileSync(file);
      bytes[bytes.length >> 1] ^= 1;
      fs.writeFileSync(file, bytes);
    };
    refused(/簽章不符/, (at) => flip(at(MANIFEST)));
    refused(/簽章不符/, (at) => fs.appendFileSync(at(MANIFEST), '\n'));
    refused(/簽章不符/, (at) => flip(at(SIGNATURE)));
    refused(/長度不正確：63/, (at) => fs.truncateSync(at(SIGNATURE), 63));
    refused(/長度不正確：65/, (at) => fs.appendFileSync(at(SIGNATURE), 'x'));
    refused(/長度不正確：0/, (at) => fs.truncateSync(at(MANIFEST), 0));
    refused(/長度不正確：16385/, (at) => fs.writeFileSync(at(MANIFEST), 'x'.repeat(16385)));
    refused(/長度不正確：0/, (at) => fs.truncateSync(at(ASSET), 0));
    refused(/套件不符/, (at) => flip(at(ASSET)));
    refused(/套件不符/, (at) => fs.appendFileSync(at(ASSET), 'x'));
    refused(/三個檔案/, (at) => fs.rmSync(at(SIGNATURE)));
    refused(/三個檔案/, (at) => fs.writeFileSync(at('其他.txt'), ''));
    refused(/三個檔案/, undefined, 'v0.1.2');
    refused(/套件不符/, (at) => fs.renameSync(at(ASSET), at(packageName('0.1.2'))), 'v0.1.2');
  });
}
