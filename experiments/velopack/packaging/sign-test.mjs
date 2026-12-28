// 以當場產生的測試金鑰簽署發行清單。只供原型測試，不可用於正式發行。
//
// node sign-test.mjs <公鑰輸出位置> <releases.win.json> [...]
//
// 私鑰只存在於這個程序的記憶體，不寫入檔案也不印出。簽章存成「清單檔名.sig」；公鑰另外存放，
// 不可放進發行資料夾，否則驗證端會變成向待驗證的來源取得信任。

import { generateKeyPairSync, sign } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

// 必須與 src/trust.rs 的 signed_message 相同。
const CONTEXT = Buffer.from('FolderHelm.VelopackV1\nwin\n');

const [publicKeyFile, ...feeds] = process.argv.slice(2).map((file) => path.resolve(file));
if (!feeds.length) throw new Error('用法：node sign-test.mjs <公鑰輸出位置> <清單> [...]');
if (feeds.some((feed) => path.dirname(feed) === path.dirname(publicKeyFile))) {
  throw new Error('公鑰不可與清單放在同一個資料夾');
}
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
for (const feed of feeds) {
  const message = Buffer.concat([CONTEXT, fs.readFileSync(feed)]);
  fs.writeFileSync(`${feed}.sig`, sign(null, message, privateKey), { flag: 'wx' });
}
const { x } = publicKey.export({ format: 'jwk' });
fs.writeFileSync(publicKeyFile, Buffer.from(x, 'base64url'), { flag: 'wx' });
