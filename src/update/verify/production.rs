//! 正式的更新公鑰，隨程式編譯。執行時不讀取任何外部來源。
//!
//! 公鑰只有 `production-public-key.hex` 這一份，發行端的簽署工具也用它核對私鑰。
//! Velopack 使用本公鑰。舊 MSI 更新開關只影響原本的 MSI 流程。

/// Ed25519 公鑰。檔案必須恰好是 64 個小寫十六進位字元，否則無法編譯。
pub(in crate::update) const PUBLIC_KEY: [u8; 32] =
    decode(include_bytes!("production-public-key.hex"));

const fn decode(text: &[u8]) -> [u8; 32] {
    assert!(text.len() == 64, "公鑰必須是 64 個字元，不可換行");
    let mut key = [0; 32];
    let mut index = 0;
    while index < key.len() {
        key[index] = digit(text[2 * index]) << 4 | digit(text[2 * index + 1]);
        index += 1;
    }
    key
}

const fn digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        _ => panic!("公鑰必須是小寫十六進位字元"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::{
        Version,
        verify::{ManifestError, Selection, verify_manifest},
    };

    /// 另外寫一次總監核定的值，任何一邊被改動都會失敗。
    const APPROVED: [u8; 32] = [
        0x1e, 0x72, 0x01, 0x82, 0x06, 0x36, 0x9d, 0xfe, 0x24, 0x86, 0x4f, 0x1d, 0x1d, 0x32, 0xe7,
        0x53, 0x29, 0x2d, 0xc5, 0x10, 0xc1, 0x48, 0x4a, 0x5e, 0x92, 0x88, 0x0d, 0x72, 0x83, 0x39,
        0xef, 0xa8,
    ];

    #[test]
    fn the_embedded_key_is_the_approved_one() {
        assert_eq!(PUBLIC_KEY, APPROVED);
    }

    /// 公鑰可以載入，但不接受測試金鑰的簽章。
    #[test]
    fn the_embedded_key_rejects_signatures_of_other_keys() {
        let manifest =
            include_bytes!("../../../tests/fixtures/update/verify/FolderHelm-update.json");
        let text = include_str!("../../../tests/fixtures/update/verify/signature.hex");
        let signature: Vec<u8> = (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect();
        let selection = Selection {
            current: Version::new(0, 1, 0),
            chosen: Version::new(0, 1, 1),
        };
        let verify =
            |signature: &[u8]| verify_manifest(Some(&PUBLIC_KEY), manifest, signature, selection);
        assert_eq!(
            verify(&signature).unwrap_err(),
            ManifestError::SignatureMismatch
        );
        assert_eq!(verify(&[]).unwrap_err(), ManifestError::SignatureLength);
    }

    #[test]
    fn malformed_keys_do_not_decode() {
        let valid = "0123456789abcdef".repeat(4);
        assert_eq!(decode(valid.as_bytes())[..2], [0x01, 0x23]);
        for text in [
            valid.to_uppercase(),
            valid[1..].into(),
            format!("{valid}\n"),
            valid.replace('0', "g"),
            String::new(),
        ] {
            let result = std::panic::catch_unwind(|| decode(text.as_bytes()));
            assert!(result.is_err(), "{text:?}");
        }
    }
}
