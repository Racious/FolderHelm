// 隔離驗收專用：以當場產生的臨時金鑰簽署測試包。由 handoff-build.ps1 啟動，不連線。
//
// node handoff-sign.mjs --tools <副本的 packaging/windows> --sets <測試包資料夾>
//
// 私鑰只存在這個程序的記憶體：沒有匯出、寫檔或輸出，程序結束就消失。公鑰必須先編譯進測試程式，
// 因此先輸出公鑰，等標準輸入的「sign」一行才簽署。清單格式與核對沿用副本內已審的
// verify-update.mjs；它讀取的是副本的公鑰，與正式公鑰無關。

import { generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const TAG = 'v0.1.1';
/** 清單與簽章都正確。套件本身的問題要由程式發現。 */
const VALID = ['good', 'fail', 'slow', 'restart', 'mismatched'];

const { values } = parseArgs({ options: { tools: { type: 'string' }, sets: { type: 'string' } } });
const {
  MANIFEST, MAX_PACKAGE_SIZE, SIGNATURE, manifestFor, packageName, readFile, sha256, verifyUpdate, versionOf,
} = await import(pathToFileURL(path.join(values.tools, 'verify-update.mjs')));

const trusted = generateKeyPairSync('ed25519');
const stranger = generateKeyPairSync('ed25519');
const { x } = trusted.publicKey.export({ format: 'jwk' });
console.log(Buffer.from(x, 'base64url').toString('hex'));

const lines = readline.createInterface({ input: process.stdin });
const { value } = await lines[Symbol.asyncIterator]().next();
lines.close();
if (value !== 'sign') {
  // 建置中途失敗時會走到這裡。
  console.error('沒有收到簽署的要求，未簽署');
  process.exit(1);
}

/** 核對的結果：通過為空字串，否則為拒絕的原因。 */
function refusal(folder) {
  try {
    verifyUpdate(folder, TAG);
    return '';
  } catch (error) {
    return error.message;
  }
}

function expect(ok, message) {
  if (!ok) throw new Error(message);
}

const result = {};
for (const set of [...VALID, 'bad-signature', 'tampered']) {
  const folder = path.join(values.sets, set);
  const file = path.join(folder, packageName(versionOf(TAG)));
  const bytes = readFile(file, 1, MAX_PACKAGE_SIZE);
  const manifest = manifestFor(versionOf(TAG), bytes);
  const write = (name, content) => fs.writeFileSync(path.join(folder, name), content, { flag: 'wx' });
  write(MANIFEST, manifest);
  write(SIGNATURE, sign(null, manifest, (set === 'bad-signature' ? stranger : trusted).privateKey));
  if (set === 'tampered') {
    expect(refusal(folder) === '', '簽署後的核對失敗');
    // 長度不變，只改最後一個位元組。
    const handle = fs.openSync(file, 'r+');
    fs.writeSync(handle, Buffer.from([bytes.at(-1) ^ 1]), 0, 1, bytes.length - 1);
    fs.closeSync(handle);
    expect(refusal(folder) === '更新清單與這個版本的套件不符', '內容被改的測試包沒有被拒絕');
  } else if (set === 'bad-signature') {
    expect(refusal(folder) === '更新清單的簽章不符', '簽章錯誤的測試包沒有被拒絕');
  } else {
    expect(refusal(folder) === '', `${set} 的核對失敗`);
  }
  const files = {};
  for (const name of fs.readdirSync(folder).sort()) files[name] = sha256(fs.readFileSync(path.join(folder, name)));
  result[set] = { Size: bytes.length, Files: files };
}
console.log(JSON.stringify(result));
