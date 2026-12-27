// 為通過檢查的 MSI 產生並簽署更新清單。不連線，也不發布。
//
// node packaging/windows/sign-update.mjs --tag v0.1.1 --package <MSI> --payload <打包時的執行檔>
//   --size <MSI 位元組數> --sha256 <MSI 的 SHA-256> --out <尚不存在的資料夾>
//
// 私鑰只從環境變數 FOLDERHELM_UPDATE_ED25519_PKCS8_B64 取得：Ed25519 的 PKCS#8 DER，以標準 Base64
// 編碼，沒有換行。它必須與內建的正式公鑰成對。這裡刻意沒有更換公鑰或略過檢查的選項。
//
// 這是更新清單的簽章，不是 Windows 的程式碼簽章；MSI 本身不會被更動。

import { spawnSync } from 'node:child_process';
import { createPrivateKey, createPublicKey, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {
  MANIFEST, MAX_PACKAGE_SIZE, Refused, SIGNATURE,
  manifestFor, packageName, productionKey, readArguments, readFile, run, sha256, verifyUpdate, versionOf,
} from './verify-update.mjs';

const KEY_VARIABLE = 'FOLDERHELM_UPDATE_ED25519_PKCS8_B64';

/** 取出私鑰並立即從環境移除，之後啟動的程式都拿不到。任何錯誤都不描述內容。 */
function takeKey() {
  const text = process.env[KEY_VARIABLE];
  delete process.env[KEY_VARIABLE];
  if (!text) throw new Refused(`沒有設定 ${KEY_VARIABLE}`);
  const der = Buffer.from(text, 'base64');
  let key;
  try {
    // Node 會略過不屬於 Base64 的字元與 DER 之後的資料，因此另外核對。
    const exact = der.toString('base64') === text && der[0] === 0x30 && der[1] === der.length - 2;
    if (exact) key = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
  } catch {
    // 不沿用原本的錯誤，避免帶出內容。
  } finally {
    der.fill(0);
  }
  if (key?.asymmetricKeyType !== 'ed25519') {
    throw new Refused(`${KEY_VARIABLE} 必須是標準 Base64 編碼的 Ed25519 PKCS#8 DER`);
  }
  const { x } = createPublicKey(key).export({ format: 'jwk' });
  if (!Buffer.from(x, 'base64url').equals(productionKey())) throw new Refused('私鑰與內建的正式公鑰不成對');
  return key;
}

/** 鎖住 MSI 與執行檔並檢查，回報檢查時讀到的 MSI。 */
function inspect(file, version, payload) {
  // 參數經環境變數傳遞，路徑含空白、引號或中文都不會被重新解讀。
  const command = [
    "$ErrorActionPreference = 'Stop'",
    '[Console]::OutputEncoding = [Text.Encoding]::UTF8',
    '& $env:FH_SCRIPT -Path $env:FH_PACKAGE -Version $env:FH_VERSION -Payload $env:FH_PAYLOAD | ConvertTo-Json -Compress',
  ].join('; ');
  const env = {
    ...process.env,
    FH_SCRIPT: path.join(import.meta.dirname, 'assistant-fingerprint.ps1'),
    FH_PACKAGE: file,
    FH_VERSION: version,
    FH_PAYLOAD: payload,
  };
  // 由 PowerShell 7 啟動時會帶有它的模組路徑，Windows PowerShell 用了會找不到內建指令。
  for (const name of Object.keys(env)) if (name.toUpperCase() === 'PSMODULEPATH') delete env[name];
  const powershell = path.join(process.env.SystemRoot, 'System32/WindowsPowerShell/v1.0/powershell.exe');
  const result = spawnSync(
    powershell,
    ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', command],
    { env, encoding: 'utf8', windowsHide: true, timeout: 10 * 60 * 1000 },
  );
  if (result.status !== 0) throw new Refused(`MSI 檢查未通過\n${(result.stderr ?? '').trim()}`);
  try {
    return JSON.parse(result.stdout);
  } catch {
    throw new Refused('MSI 檢查沒有回報唯一的結果');
  }
}

function main() {
  const args = readArguments(['tag', 'package', 'payload', 'size', 'sha256', 'out']);
  const key = takeKey();
  const version = versionOf(args.tag);
  const asset = packageName(version);
  if (path.basename(args.package) !== asset) throw new Refused(`套件的檔名必須是 ${asset}`);
  const out = path.resolve(args.out);
  if (fs.existsSync(out)) throw new Refused('輸出資料夾已存在');
  if (!fs.existsSync(path.dirname(out))) throw new Refused('輸出資料夾的上一層不存在');

  const bytes = readFile(args.package, 1, MAX_PACKAGE_SIZE);
  const digest = sha256(bytes);
  if (args.size !== String(bytes.length)) throw new Refused('套件的長度與預期不同');
  if (args.sha256 !== digest) throw new Refused('套件的 SHA-256 與預期不同');

  // 在旁邊的新資料夾完成並核對後才改名，輸出位置不會出現未完成的內容。
  const staging = fs.mkdtempSync(`${out}.`);
  let published = false;
  try {
    const write = (name, content) => fs.writeFileSync(path.join(staging, name), content, { flag: 'wx' });
    write(asset, bytes);
    const checked = inspect(path.join(staging, asset), version, path.resolve(args.payload));
    if (checked.Version !== version || checked.PackageSize !== bytes.length || checked.PackageSHA256 !== digest) {
      throw new Refused('通過檢查的不是同一個套件');
    }
    const manifest = manifestFor(version, bytes);
    write(MANIFEST, manifest);
    write(SIGNATURE, sign(null, manifest, key));
    verifyUpdate(staging, args.tag);
    fs.renameSync(staging, out);
    published = true;
    return { ...verifyUpdate(out, args.tag), folder: out };
  } catch (error) {
    fs.rmSync(published ? out : staging, { recursive: true, force: true, maxRetries: 5 });
    throw error;
  }
}

run(main);
