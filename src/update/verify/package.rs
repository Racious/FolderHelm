use std::{
    fmt, io,
    io::{Read, Seek, SeekFrom},
};

use sha2::{Digest, Sha256};

use super::VerifiedManifest;

const BUFFER_SIZE: usize = 64 * 1024;

#[derive(Debug)]
pub enum PackageError {
    Read(io::Error),
    /// 資料提早結束。
    Truncated {
        actual: u64,
    },
    /// 資料比清單記載的更長。
    TooLong,
    /// 長度相符，但內容不是清單記載的套件。
    DigestMismatch,
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => write!(f, "讀取更新套件失敗：{error}"),
            Self::Truncated { actual } => {
                write!(f, "更新套件不完整，只讀到 {actual} 位元組。")
            }
            Self::TooLong => f.write_str("更新套件的大小超過清單記載。"),
            Self::DigestMismatch => f.write_str("更新套件的內容與清單不符。"),
        }
    }
}

impl std::error::Error for PackageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) => Some(error),
            _ => None,
        }
    }
}

/// 內容已核對的套件，並持有當初讀取的來源。只能由本模組的檢查產生。
///
/// 只證明**這次讀到的位元組**正確，不代表同一路徑日後的內容。來源是檔案時，
/// 開啟時就必須禁止他人寫入與刪除（分享模式只給讀取），並在使用完畢前持續持有，
/// 不可驗證後再依路徑重新開啟。
#[derive(Debug)]
pub struct VerifiedPackage<R> {
    manifest: VerifiedManifest,
    source: R,
}

impl<R> VerifiedPackage<R> {
    pub fn manifest(&self) -> &VerifiedManifest {
        &self.manifest
    }

    /// 取回原本的來源，讀取位置在結尾。
    pub fn into_inner(self) -> R {
        self.source
    }
}

impl<R: Read + Seek> VerifiedPackage<R> {
    /// 核對**整個**檔案：先確認總長度，再從位置零讀到結尾，與來源目前的位置無關。
    ///
    /// 要交給安裝程式的檔案只能使用這個入口。[`verify_package`] 只看目前位置之後的內容，
    /// 開頭多出的資料不會被發現。
    pub fn from_start(manifest: &VerifiedManifest, mut source: R) -> Result<Self, PackageError> {
        let length = source.seek(SeekFrom::End(0)).map_err(PackageError::Read)?;
        if length < manifest.size() {
            return Err(PackageError::Truncated { actual: length });
        }
        if length > manifest.size() {
            return Err(PackageError::TooLong);
        }
        source
            .seek(SeekFrom::Start(0))
            .map_err(PackageError::Read)?;
        verify_package(manifest, source)
    }
}

/// 從目前位置讀到結尾，核對長度與 SHA-256。
///
/// 只保證這一段串流；來源已經讀過或移動過時，前面的內容不在核對範圍。
/// 整個檔案請用 [`VerifiedPackage::from_start`]。
///
/// 使用固定大小的緩衝區；最多比清單記載的長度多讀一個位元組，用來確認已到結尾。
/// 失敗時會放掉來源；要保留請傳入 `&mut` 參考。
pub fn verify_package<R: Read>(
    manifest: &VerifiedManifest,
    mut source: R,
) -> Result<VerifiedPackage<R>, PackageError> {
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut hasher = Sha256::new();
    let mut remaining = manifest.size();
    loop {
        // 剩餘為零時仍讀一個位元組，確認後面沒有多餘資料。
        let wanted = buffer.len().min(remaining as usize + 1);
        let count = match source.read(&mut buffer[..wanted]) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(PackageError::Read(error)),
        };
        if count == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(count as u64)
            .ok_or(PackageError::TooLong)?;
        hasher.update(&buffer[..count]);
    }
    if remaining > 0 {
        let actual = manifest.size() - remaining;
        return Err(PackageError::Truncated { actual });
    }
    if hasher.finalize().as_slice() != manifest.sha256() {
        return Err(PackageError::DigestMismatch);
    }
    Ok(VerifiedPackage {
        manifest: manifest.clone(),
        source,
    })
}
