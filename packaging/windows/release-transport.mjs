// 發行工作之間傳遞套件時的加密。只處理記憶體中的內容，不連線，也不讀寫檔案。由 release.mjs 使用。
//
// 公開儲存庫的 artifact 任何登入的人都可能下載，因此只能傳遞密文。做法是標準的混合加密，全部使用 Node 內建的
// 密碼庫：每次以新的隨機 AES-256-GCM 金鑰加密內容，再以 RSA-3072 OAEP（SHA-256）包住這把金鑰。
//
//   標記 8 位元組 | 包住的金鑰 384 | nonce 12 | 密文（MSI 接著執行檔）| 驗證碼 16
//
// 內容裡沒有檔名，也沒有路徑。加密的依據（儲存庫、tag、commit、執行編號與次數、兩個檔案的長度與 SHA-256）
// 不寫在檔案內：解密的一方由自己的環境重新取得，任何一項不同就無法解密。
//
// 知道公鑰的人都能加密，因此能解密不代表來源可信。來源由建置的工作另外交出的 SHA-256 確認。

import {
  constants, createCipheriv, createDecipheriv, createPrivateKey, createPublicKey, privateDecrypt, publicEncrypt, randomBytes,
} from 'node:crypto';
import { Refused, sha256 } from './verify-update.mjs';

/**
 * 傳輸公鑰：RSA-3072 的 SPKI DER，以標準 Base64 編碼。只用來加密，可以公開。空白表示尚未設定，不能發行。
 * 與更新清單的簽署金鑰無關，不可共用。設定與輪替見 README「傳輸金鑰」。
 */
const PUBLIC_KEY = 'MIIBojANBgkqhkiG9w0BAQEFAAOCAY8AMIIBigKCAYEAsC4MlLY7xao4Udb9MCCTMGj/nkbxHSS4dpO2NQgGFvnDcERhBrFfyUGtzFGXilehFYaTWyz9o/GDJg+UhkYJS+RwAI+QZjllrXeu7PFk+QNZdFnUUiWNkZELr+nnJizX/ItkSjot5HN1bEIoh7eOi65njC6X9ZOATZlulHOu6Tt9kcPgeN/veMYmoDf/Fh9WqnpDtod3zVR2GFjxcYAr1bS/1o9wlxHKjujJmns9IJutWT6co5nfEBVQg/RhdZsZahBMKm0U589HJeKB6ecl0dQfBVBsIXcI1edI3a+YYUI/us6TW7yCFNpauN4OA3EsmF1zGca51O7ZxhT/1GrDtcrTnbftOmI9NoisYOSewgC1vBJNtMz3G/coRhZNiq7hPwqbPNR8qOCRoClt64JS6Gem354DEiebyU7YLps9FMXqzS7bKQkmIIYQeqc+Jvs0fearVXUHXOwDwWg9ZMh2GDSurA6NT07RQ0ZGUzHbIrZ4wrbj9guvSCYdG1fcTSNzAgMBAAE=';

export const KEY_VARIABLE = 'FOLDERHELM_TRANSPORT_RSA_PKCS8_B64';
const MAGIC = Buffer.from('FHPKG01\n', 'latin1');
const KEY_BITS = 3072;
const WRAPPED_SIZE = KEY_BITS / 8;
const NONCE_SIZE = 12;
const TAG_SIZE = 16;
const HEADER_SIZE = MAGIC.length + WRAPPED_SIZE + NONCE_SIZE;
/** 密文比原本多出的長度。 */
export const OVERHEAD = HEADER_SIZE + TAG_SIZE;

const isTransportKey = (key) => key?.asymmetricKeyType === 'rsa'
  && key.asymmetricKeyDetails.modulusLength === KEY_BITS && key.asymmetricKeyDetails.publicExponent === 65537n;

/** 內建的傳輸公鑰。 */
export function transportKey() {
  if (!PUBLIC_KEY) throw new Refused('傳輸公鑰尚未設定（packaging/windows/release-transport.mjs）');
  const der = Buffer.from(PUBLIC_KEY, 'base64');
  let key;
  try {
    key = createPublicKey({ key: der, format: 'der', type: 'spki' });
  } catch {
    // 與格式不符一起處理。
  }
  // Node 會略過不屬於 Base64 的字元與 DER 之後的資料，因此另外核對。
  const isExact = isTransportKey(key) && der.toString('base64') === PUBLIC_KEY && key.export({ format: 'der', type: 'spki' }).equals(der);
  if (!isExact) throw new Refused('傳輸公鑰不正確（packaging/windows/release-transport.mjs）');
  return key;
}

/** 取出傳輸私鑰並立即從環境移除，之後啟動的程式都拿不到。任何錯誤都不描述內容。 */
export function takeTransportKey() {
  const text = process.env[KEY_VARIABLE];
  delete process.env[KEY_VARIABLE];
  if (!text) throw new Refused(`沒有設定 ${KEY_VARIABLE}`);
  const der = Buffer.from(text, 'base64');
  let key;
  let copy;
  try {
    const parsed = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
    if (isTransportKey(parsed)) copy = parsed.export({ format: 'der', type: 'pkcs8' });
    if (copy?.equals(der) && der.toString('base64') === text) key = parsed;
  } catch {
    // 不沿用原本的錯誤，避免帶出內容。
  } finally {
    der.fill(0);
    copy?.fill(0);
  }
  if (!key) throw new Refused(`${KEY_VARIABLE} 必須是標準 Base64 編碼的 RSA-${KEY_BITS} PKCS#8 DER`);
  if (!createPublicKey(key).equals(transportKey())) throw new Refused('傳輸私鑰與內建的傳輸公鑰不成對');
  return key;
}

/** 加密的依據。固定順序，兩端必須得到完全相同的位元組。 */
const contextOf = (binding) => Buffer.from(JSON.stringify([
  'FolderHelm release package', binding.repository, binding.tag, binding.commit, binding.run, binding.attempt,
  binding.size, binding.sha256, binding.payloadSize, binding.payloadSha256,
]), 'utf8');

const oaep = (key, context) => ({ key, padding: constants.RSA_PKCS1_OAEP_PADDING, oaepHash: 'sha256', oaepLabel: context });

/** 兩個檔案必須就是依據所記的那一份。 */
function assertContents(binding, msi, payload) {
  const isSame = String(msi.length) === binding.size && sha256(msi) === binding.sha256
    && String(payload.length) === binding.payloadSize && sha256(payload) === binding.payloadSha256;
  if (!isSame) throw new Refused('套件或執行檔與建置時不同');
}

export function seal(binding, msi, payload) {
  const publicKey = transportKey();
  assertContents(binding, msi, payload);
  const context = contextOf(binding);
  const key = randomBytes(32);
  try {
    const nonce = randomBytes(NONCE_SIZE);
    const header = Buffer.concat([MAGIC, publicEncrypt(oaep(publicKey, context), key), nonce]);
    const cipher = createCipheriv('aes-256-gcm', key, nonce, { authTagLength: TAG_SIZE });
    cipher.setAAD(Buffer.concat([header, context]));
    const body = [cipher.update(msi), cipher.update(payload), cipher.final()];
    return Buffer.concat([header, ...body, cipher.getAuthTag()]);
  } finally {
    key.fill(0);
  }
}

/** 驗證全部內容後才交出兩個檔案；任何不符都不交出部分內容。 */
export function open(privateKey, binding, sealed) {
  const size = Number(binding.size);
  if (sealed.length !== size + Number(binding.payloadSize) + OVERHEAD) throw new Refused('加密套件的長度不符');
  const context = contextOf(binding);
  const header = sealed.subarray(0, HEADER_SIZE);
  let key;
  let plain;
  try {
    if (header.subarray(0, MAGIC.length).equals(MAGIC)) {
      key = privateDecrypt(oaep(privateKey, context), header.subarray(MAGIC.length, MAGIC.length + WRAPPED_SIZE));
      const decipher = createDecipheriv('aes-256-gcm', key, header.subarray(-NONCE_SIZE), { authTagLength: TAG_SIZE });
      decipher.setAAD(Buffer.concat([header, context]));
      decipher.setAuthTag(sealed.subarray(-TAG_SIZE));
      const body = decipher.update(sealed.subarray(HEADER_SIZE, -TAG_SIZE));
      decipher.final();
      plain = body;
    }
  } catch {
    // 不區分原因，也不沿用原本的錯誤。
  } finally {
    key?.fill(0);
  }
  if (!plain) throw new Refused('加密套件無法解密：金鑰、來源或內容不符');
  const msi = plain.subarray(0, size);
  const payload = plain.subarray(size);
  assertContents(binding, msi, payload);
  return { msi, payload };
}
