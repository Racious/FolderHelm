//! 辨識目前執行的是不是以 MSI 安裝給這位使用者的 FolderHelm。只讀取，不修復也不變更安裝。
//!
//! 通過只代表執行檔來自已登記的安裝位置，**不代表任何更新套件可信**；套件仍須經過
//! [`verify`](super::verify) 檢查。

mod system;

pub(super) use system::WindowsInstaller;

use std::{
    fmt, io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use super::Version;
use crate::{enumerate::ListError, paths};

/// 以下兩個代碼與 `packaging/windows/tables` 相同，發行後不可更改。
pub const UPGRADE_CODE: &str = "{3C13EFFA-8184-4503-BB56-F4DB6BA31CFA}";
pub const MAIN_COMPONENT: &str = "{26168EA0-AEC5-4C03-9E6B-397DC526D647}";
/// 主程式相對於 `LocalAppData` 的安裝位置。
pub const INSTALLED_PATH: &str = r"Programs\FolderHelm\folderhelm.exe";

/// Windows Installer 對目前使用者的登記。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    /// 已完整安裝；只公告而未安裝者為 `false`。
    pub installed: bool,
    pub version: String,
}

/// Windows Installer 的唯讀查詢。會等待系統服務，不可在 UI 執行緒呼叫。
pub trait InstallerRecords {
    /// 使用指定升級代碼的產品代碼，不含其他產品。
    fn related_products(&self, upgrade_code: &str) -> io::Result<Vec<String>>;
    /// 只查詢安裝給目前使用者的產品；屬於其他使用者或整台電腦時為 `None`。
    fn product(&self, product_code: &str) -> io::Result<Option<Product>>;
    /// 元件裝在本機時的檔案路徑；未安裝、損壞或留在來源媒體時為 `None`。
    fn component(&self, product_code: &str, component: &str) -> io::Result<Option<PathBuf>>;
}

/// 不能當成安裝版的原因。遇到任何一種都只能使用免安裝流程。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotInstalled {
    NotRegistered,
    /// 同時登記多個版本，例如升級中斷。
    Ambiguous,
    /// 登記的產品代碼不屬於執行中的版本。
    WrongProduct,
    /// 登記屬於其他使用者或整台電腦。
    NotForThisUser,
    /// 只公告，沒有真正安裝。
    Incomplete,
    VersionMismatch,
    /// 主程式元件不在本機。
    ComponentMissing,
    /// 路徑不在本機磁碟，或中途經過連結、掛接點等重解析點。
    UnsafePath,
    /// 執行中的檔案不是已登記的主程式。
    DifferentFile,
    /// 查詢失敗，狀態不明。
    Unknown(String),
}

impl fmt::Display for NotInstalled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotRegistered => "沒有安裝紀錄",
            Self::Ambiguous => "有多筆安裝紀錄",
            Self::WrongProduct => "安裝紀錄不屬於執行中的版本",
            Self::NotForThisUser => "不是安裝給目前的使用者",
            Self::Incomplete => "安裝不完整",
            Self::VersionMismatch => "安裝紀錄的版本與執行中的版本不同",
            Self::ComponentMissing => "安裝紀錄中沒有主程式",
            Self::UnsafePath => "路徑不在本機或經過連結",
            Self::DifferentFile => "執行中的檔案不是安裝的主程式",
            Self::Unknown(reason) => return write!(f, "無法確認安裝狀態：{reason}"),
        })
    }
}

impl std::error::Error for NotInstalled {}

fn unknown(error: impl fmt::Display) -> NotInstalled {
    NotInstalled::Unknown(error.to_string())
}

/// 已確認的安裝版。欄位不公開，只能由本模組的檢查產生。
///
/// ```compile_fail,E0451
/// use folderhelm::update::{Version, installed::Installation};
/// let forged = Installation { product_code: String::new(), version: Version::new(9, 0, 0) };
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installation {
    product_code: String,
    version: Version,
}

impl Installation {
    pub fn product_code(&self) -> &str {
        &self.product_code
    }

    pub fn version(&self) -> Version {
        self.version
    }
}

/// 已登記且檔案仍在原位的安裝，不論目前執行的是哪個程式。
pub(super) struct Registered {
    pub installation: Installation,
    file: system::FileIdentity,
}

impl Registered {
    /// `path` 就是已登記的主程式，而不是內容相同的副本或硬連結。
    pub fn is(&self, path: &Path) -> Result<bool, NotInstalled> {
        Ok(open_local(path)? == self.file)
    }
}

/// 辨識目前的程式。會讀取磁碟並等待系統服務，不可在 UI 執行緒呼叫。
pub fn identify() -> Result<Installation, NotInstalled> {
    let local_app_data = system::local_app_data().map_err(unknown)?;
    let running = std::env::current_exe().map_err(unknown)?;
    identify_with(
        &WindowsInstaller,
        &local_app_data,
        &running,
        Version::current(),
    )
}

/// [`identify`] 的判斷流程，資料來源由外部提供。只供測試，正式流程一律使用 `identify`。
pub fn identify_with(
    records: &dyn InstallerRecords,
    local_app_data: &Path,
    running: &Path,
    running_version: Version,
) -> Result<Installation, NotInstalled> {
    let registered = inspect_with(records, local_app_data, running_version)?;
    if !registered.is(running)? {
        return Err(NotInstalled::DifferentFile);
    }
    Ok(registered.installation)
}

/// 核對目前使用者安裝的正好是 `version`，而且主程式在固定位置。
pub(super) fn inspect_with(
    records: &dyn InstallerRecords,
    local_app_data: &Path,
    version: Version,
) -> Result<Registered, NotInstalled> {
    let mut products = records.related_products(UPGRADE_CODE).map_err(unknown)?;
    let registered_code = products.pop().ok_or(NotInstalled::NotRegistered)?;
    if !products.is_empty() {
        return Err(NotInstalled::Ambiguous);
    }
    // 升級代碼只表示同一產品系列；產品代碼必須正好屬於執行中的這一版。
    let product_code = product_code(version);
    if !registered_code.eq_ignore_ascii_case(&product_code) {
        return Err(NotInstalled::WrongProduct);
    }
    let product = records
        .product(&product_code)
        .map_err(unknown)?
        .ok_or(NotInstalled::NotForThisUser)?;
    if !product.installed {
        return Err(NotInstalled::Incomplete);
    }
    if Version::parse(&product.version) != Some(version) {
        return Err(NotInstalled::VersionMismatch);
    }
    let registered = records
        .component(&product_code, MAIN_COMPONENT)
        .map_err(unknown)?
        .ok_or(NotInstalled::ComponentMissing)?;

    // 路徑必須是同一個檔案，而且名稱也相同；只比檔案會放過指向它的硬連結。
    let file = open_local(&local_app_data.join(INSTALLED_PATH))?;
    if open_local(&registered)? != file {
        return Err(NotInstalled::DifferentFile);
    }
    Ok(Registered {
        installation: Installation {
            product_code,
            version,
        },
        file,
    })
}

/// 這一版安裝套件的產品代碼。算法必須與 `packaging/windows/FolderHelm.Msi.psm1` 的
/// `Get-ProductCode` 相同，發行後不可更改。
pub(super) fn product_code(version: Version) -> String {
    let digest = Sha256::digest(format!("FolderHelm/x64/ProductCode/{version}"));
    let mut hex: Vec<String> = digest.iter().map(|byte| format!("{byte:02X}")).collect();
    // 依 RFC 9562 標示為自訂內容（第 8 版）的 UUID。
    hex[6] = format!("{:02X}", digest[6] & 0x0F | 0x80);
    hex[8] = format!("{:02X}", digest[8] & 0x3F | 0x80);
    let part = |range: std::ops::Range<usize>| hex[range].concat();
    format!(
        "{{{}-{}-{}-{}-{}}}",
        part(0..4),
        part(4..6),
        part(6..8),
        part(8..10),
        part(10..16)
    )
}

/// 先確認整條路徑沒有重解析點，再取得檔案身分。
fn open_local(path: &Path) -> Result<system::FileIdentity, NotInstalled> {
    let checked = paths::check_local_with(
        path,
        |_| paths::is_local(path),
        |step| system::is_reparse_point(step),
    );
    match checked {
        Ok(()) => system::FileIdentity::read(path).map_err(unknown),
        Err(ListError::NotLocal | ListError::Redirected) => Err(NotInstalled::UnsafePath),
        Err(error) => Err(unknown(error)),
    }
}
