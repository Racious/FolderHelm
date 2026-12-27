use std::fmt;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;

use crate::update::Version;

pub const MAX_MANIFEST_SIZE: usize = 16 * 1024;
pub const MAX_PACKAGE_SIZE: u64 = 512 * 1024 * 1024;

const SCHEMA: u64 = 1;
const PRODUCT: &str = "FolderHelm";
const TARGET: &str = "windows-x86_64";
/// Windows Installer 對產品版本各段的上限。
const MAX_MSI_VERSION: (u64, u64, u64) = (255, 255, 65_535);

/// 使用者同意更新時，畫面上的兩個版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub current: Version,
    pub chosen: Version,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// 沒有信任來源。更新尚未開放時，已內建的公鑰也不會提供給驗證。
    MissingKey,
    /// 公鑰長度不對、不是有效的點，或屬於弱金鑰。
    UnusableKey,
    TooLarge,
    /// 簽章長度不是 64 位元組。
    SignatureLength,
    /// 簽章與內容或公鑰不符。
    SignatureMismatch,
    /// 簽章正確，但內容不是規定的格式。
    Malformed,
    /// 簽章與格式正確，但這個欄位的值不能接受。
    Field(&'static str),
    /// 不是使用者選擇的版本。
    NotChosen,
    /// 沒有比目前版本新。
    NotNewer,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingKey => f.write_str("更新尚未開放（視同沒有內建更新公鑰），無法驗證更新。"),
            Self::UnusableKey => f.write_str("內建的更新公鑰無效，無法驗證更新。"),
            Self::TooLarge => f.write_str("更新清單過大。"),
            Self::SignatureLength => f.write_str("更新清單的簽章長度不正確。"),
            Self::SignatureMismatch => f.write_str("更新清單的簽章不符，內容可能遭到更動。"),
            Self::Malformed => f.write_str("更新清單的格式不正確。"),
            Self::Field(name) => write!(f, "更新清單的 {name} 欄位不正確。"),
            Self::NotChosen => f.write_str("更新清單的版本不是你選擇的版本。"),
            Self::NotNewer => f.write_str("更新清單的版本沒有比目前版本新。"),
        }
    }
}

impl std::error::Error for ManifestError {}

/// 簽章與所有欄位都通過檢查的清單。只能由 [`verify_manifest`] 產生，內容不可更改。
///
/// ```compile_fail,E0451
/// use folderhelm::update::{Version, verify::VerifiedManifest};
/// let forged = VerifiedManifest { version: Version::new(9, 0, 0), size: 1, sha256: [0; 32] };
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedManifest {
    version: Version,
    size: u64,
    sha256: [u8; 32],
}

impl VerifiedManifest {
    pub fn version(&self) -> Version {
        self.version
    }

    /// 套件的固定檔名，不含路徑。
    pub fn asset(&self) -> String {
        asset_name(self.version)
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }
}

/// 先驗證簽章，通過後才解讀清單並逐欄檢查。
///
/// `trusted_key` 必須是編譯在程式內的公鑰，不得取自下載資料、使用者設定、環境變數或命令列。
/// `manifest` 與 `signature` 是下載到的原始位元組，不可先轉換編碼或換行。
pub fn verify_manifest(
    trusted_key: Option<&[u8]>,
    manifest: &[u8],
    signature: &[u8],
    selection: Selection,
) -> Result<VerifiedManifest, ManifestError> {
    let key = trusted_key.ok_or(ManifestError::MissingKey)?;
    let key = key
        .try_into()
        .ok()
        .and_then(|bytes| VerifyingKey::from_bytes(bytes).ok())
        .filter(|key| !key.is_weak())
        .ok_or(ManifestError::UnusableKey)?;
    if manifest.len() > MAX_MANIFEST_SIZE {
        return Err(ManifestError::TooLarge);
    }
    let signature = Signature::from_slice(signature).map_err(|_| ManifestError::SignatureLength)?;
    key.verify_strict(manifest, &signature)
        .map_err(|_| ManifestError::SignatureMismatch)?;
    parse(manifest)?.check(selection)
}

/// 重複的欄位由反序列化本身拒絕。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    schema: u64,
    product: String,
    target: String,
    version: String,
    asset: String,
    size: u64,
    sha256: String,
}

fn parse(manifest: &[u8]) -> Result<Fields, ManifestError> {
    // 結構也能由 JSON 陣列依序填入，須先確認最外層是物件。
    let first = manifest.iter().find(|byte| !byte.is_ascii_whitespace());
    if first != Some(&b'{') {
        return Err(ManifestError::Malformed);
    }
    serde_json::from_slice(manifest).map_err(|_| ManifestError::Malformed)
}

impl Fields {
    fn check(self, selection: Selection) -> Result<VerifiedManifest, ManifestError> {
        let require = |valid: bool, name| valid.then_some(()).ok_or(ManifestError::Field(name));
        require(self.schema == SCHEMA, "schema")?;
        require(self.product == PRODUCT, "product")?;
        require(self.target == TARGET, "target")?;
        let version = Version::parse(&self.version)
            .filter(fits_msi)
            .ok_or(ManifestError::Field("version"))?;
        require(self.asset == asset_name(version), "asset")?;
        require((1..=MAX_PACKAGE_SIZE).contains(&self.size), "size")?;
        let sha256 = parse_digest(&self.sha256).ok_or(ManifestError::Field("sha256"))?;
        if version != selection.chosen {
            return Err(ManifestError::NotChosen);
        }
        if version <= selection.current {
            return Err(ManifestError::NotNewer);
        }
        Ok(VerifiedManifest {
            version,
            size: self.size,
            sha256,
        })
    }
}

fn asset_name(version: Version) -> String {
    format!("FolderHelm-{version}-x64.msi")
}

fn fits_msi(version: &Version) -> bool {
    let (major, minor, patch) = MAX_MSI_VERSION;
    version.major <= major && version.minor <= minor && version.patch <= patch
}

/// 只接受 64 個小寫十六進位字元。
fn parse_digest(text: &str) -> Option<[u8; 32]> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let text: &[u8; 64] = text.as_bytes().try_into().ok()?;
    let mut digest = [0; 32];
    for (value, pair) in digest.iter_mut().zip(text.chunks_exact(2)) {
        *value = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(digest)
}
