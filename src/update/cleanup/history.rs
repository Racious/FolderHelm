//! 歷次正式發行的主程式指紋，只用來證明更新成功後留下的舊版交接程式。
//!
//! 交接程式是當時安裝版主程式的完整副本，因此與那一版 MSI 內的執行檔相同。這份資料只隨程式
//! 編譯，執行時不讀取任何外部來源，**也不能用來授權安裝**。
//!
//! 新增一版的步驟見 README「舊版指紋」。只能填入已發布 MSI 內的執行檔，不可填入本機建置、
//! 測試或推測的值。

#[cfg(test)]
mod tests;

use crate::update::Version;

/// 目前還沒有發布過安裝版。
pub(super) const RELEASES: &[Release] = &[];

/// 一個 Windows x64 安裝版的主程式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Release {
    version: Version,
    size: u64,
    sha256: [u8; 32],
}

impl Release {
    /// `sha256` 為 64 個小寫十六進位字元；格式錯誤時無法編譯。
    #[allow(dead_code, reason = "還沒有發布過安裝版")]
    pub(super) const fn new(version: Version, size: u64, sha256: &str) -> Self {
        let text = sha256.as_bytes();
        assert!(text.len() == 64, "SHA-256 必須是 64 個字元");
        let mut bytes = [0; 32];
        let mut index = 0;
        while index < bytes.len() {
            bytes[index] = digit(text[2 * index]) << 4 | digit(text[2 * index + 1]);
            index += 1;
        }
        Self {
            version,
            size,
            sha256: bytes,
        }
    }
}

const fn digit(character: u8) -> u8 {
    match character {
        b'0'..=b'9' => character - b'0',
        b'a'..=b'f' => character - b'a' + 10,
        _ => panic!("SHA-256 只能使用小寫十六進位字元"),
    }
}

/// 是否與唯一的一筆歷史完全相符。版本或雜湊另有其他項目時互相矛盾，一律不採信。
pub(super) fn is_released(
    history: &[Release],
    version: Version,
    size: u64,
    sha256: &[u8; 32],
) -> bool {
    let mut related = history
        .iter()
        .filter(|release| release.version == version || release.sha256 == *sha256);
    let expected = Release {
        version,
        size,
        sha256: *sha256,
    };
    related.next() == Some(&expected) && related.next().is_none()
}
