// 以內建的正式公鑰核對一組更新發行檔。只讀取，不連線。協定見 README「更新驗證協定」。
//
// node packaging/windows/verify-update.mjs --tag v0.1.1 --folder <資料夾>
//
// 公鑰固定為 src/update/verify/production-public-key.hex，與編譯進程式的是同一份，不能用參數更換。

import { createHash, createPublicKey, verify } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';

export const MANIFEST = 'FolderHelm-update.json';
export const SIGNATURE = 'FolderHelm-update.json.sig';
export const MAX_PACKAGE_SIZE = 512 * 1024 * 1024;
const MAX_MANIFEST_SIZE = 16 * 1024;
const SIGNATURE_SIZE = 64;
const KEY_FILE = path.join(import.meta.dirname, '../../src/update/verify/production-public-key.hex');

/** 訊息可以直接顯示的失敗，不含任何機密。 */
export class Refused extends Error {}

/** 由 `v1.2.3` 取得版本。上限與 Windows Installer 相同。 */
export function versionOf(tag) {
  const parts = /^v(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})\.(0|[1-9]\d{0,4})$/.exec(tag)?.slice(1).map(Number);
  if (!parts || parts[0] > 255 || parts[1] > 255 || parts[2] > 65535) {
    throw new Refused('tag 必須是 v 加上三段版本，例如 v0.1.1，上限 v255.255.65535');
  }
  return parts.join('.');
}

export const packageName = (version) => `FolderHelm-${version}-x64.msi`;

export const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/** 更新清單的完整位元組。同一個套件只有這一種寫法。 */
export function manifestFor(version, bytes) {
  return Buffer.from(JSON.stringify({
    schema: 1,
    product: 'FolderHelm',
    target: 'windows-x86_64',
    version,
    asset: packageName(version),
    size: bytes.length,
    sha256: sha256(bytes),
  }), 'utf8');
}

/** 讀取整個檔案。先檢查長度才配置記憶體；讀取期間長度改變就拒絕。 */
export function readFile(file, min, max) {
  const name = path.basename(file);
  let handle;
  try {
    handle = fs.openSync(file, 'r');
  } catch {
    throw new Refused(`無法開啟 ${name}`);
  }
  try {
    const status = fs.fstatSync(handle);
    if (!status.isFile() || status.size < min || status.size > max) {
      throw new Refused(`${name} 的長度不正確：${status.size}`);
    }
    const bytes = Buffer.alloc(status.size + 1);
    let length = 0;
    for (let count; length < bytes.length; length += count) {
      count = fs.readSync(handle, bytes, length, bytes.length - length, length);
      if (count === 0) break;
    }
    if (length !== status.size) throw new Refused(`${name} 在讀取期間改變了`);
    return bytes.subarray(0, length);
  } finally {
    fs.closeSync(handle);
  }
}

/** 內建的正式公鑰，原始 32 位元組。 */
export function productionKey() {
  const text = readFile(KEY_FILE, 64, 64).toString('latin1');
  if (!/^[0-9a-f]{64}$/.test(text)) throw new Refused('內建公鑰的格式不正確');
  return Buffer.from(text, 'hex');
}

/** 核對資料夾內恰好是一組完整的發行檔；不符就丟出 `Refused`。 */
export function verifyUpdate(folder, tag) {
  const version = versionOf(tag);
  const asset = packageName(version);
  const names = fs.readdirSync(folder).sort();
  if (names.join('|') !== [asset, MANIFEST, SIGNATURE].sort().join('|')) {
    throw new Refused(`資料夾內必須恰好是這一版的三個檔案，實際為：${names.join('、') || '沒有檔案'}`);
  }
  const manifest = readFile(path.join(folder, MANIFEST), 1, MAX_MANIFEST_SIZE);
  const signature = readFile(path.join(folder, SIGNATURE), SIGNATURE_SIZE, SIGNATURE_SIZE);
  const key = createPublicKey({
    key: { kty: 'OKP', crv: 'Ed25519', x: productionKey().toString('base64url') },
    format: 'jwk',
  });
  if (!verify(null, manifest, key, signature)) throw new Refused('更新清單的簽章不符');
  const bytes = readFile(path.join(folder, asset), 1, MAX_PACKAGE_SIZE);
  // 直接比對完整內容，欄位的多、缺、重複與寫法差異都會被拒絕。
  if (!manifest.equals(manifestFor(version, bytes))) throw new Refused('更新清單與這個版本的套件不符');
  return { version, asset, size: bytes.length, sha256: sha256(bytes) };
}

/** 解讀必填的文字參數。錯誤訊息不重複輸入的內容。 */
export function readArguments(names) {
  const usage = new Refused(`需要且只接受這些參數：${names.map((name) => `--${name} <值>`).join(' ')}`);
  let values;
  try {
    ({ values } = parseArgs({
      options: Object.fromEntries(names.map((name) => [name, { type: 'string' }])),
      allowPositionals: false,
    }));
  } catch {
    throw usage;
  }
  if (names.some((name) => !values[name])) throw usage;
  return values;
}

/** 執行命令列入口。失敗時只印訊息並以 1 結束。 */
export function run(main) {
  try {
    console.log(JSON.stringify(main(), null, 2));
  } catch (error) {
    console.error(`失敗：${error instanceof Refused ? error.message : `${error.code ?? error.name}`}`);
    process.exitCode = 1;
  }
}

if (path.basename(process.argv[1] ?? '').toLowerCase() === 'verify-update.mjs') {
  run(() => {
    const { tag, folder } = readArguments(['tag', 'folder']);
    return verifyUpdate(folder, tag);
  });
}
