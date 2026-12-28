//! Velopack 與 FolderHelm 之間的轉接。版本比較、讀取發行清單與雜湊核對由 SDK 負責；
//! 這裡只處理啟動條件、資料把關，以及轉成既有的更新型別。
//!
//! 只查詢，不下載也不套用。

pub mod trust;

use folderhelm::update::{
    CheckError, Outcome, Response, Version, evaluate,
    preferences::{PreferenceStore, should_prompt},
    state::Origin,
};
use serde_json::json;
use velopack::{Error, UpdateCheck, UpdateManager, VelopackApp, VelopackAsset};

/// 原型專用的識別碼，不可用在正式版。
pub const APP_ID: &str = "FolderHelm.VelopackV1";
/// 打包流程在執行檔中尋找這段文字，確認包進去的是哪一版。
const BUILD: &str = concat!(
    "FolderHelm.VelopackV1 build ",
    env!("CARGO_PKG_VERSION"),
    ";"
);

/// 執行 Velopack 的啟動流程，必須早於其他工作。由 Velopack 以掛勾參數啟動時，會直接結束程式。
///
/// 回傳 `false` 表示略過：SDK 以 `std::env::args` 讀取參數，遇到非 Unicode 的檔案路徑會 panic。
/// 掛勾參數一定是 Unicode，因此略過不會漏掉。
pub fn startup() -> bool {
    std::hint::black_box(BUILD);
    if std::env::args_os().any(|argument| argument.to_str().is_none()) {
        return false;
    }
    VelopackApp::build()
        // 預設會在啟動時套用已下載的更新；原型不套用。
        .set_auto_apply_on_startup(false)
        .run();
    true
}

/// 以 SDK 檢查更新，轉成既有畫面使用的結果。會讀寫磁碟，只能在背景執行緒呼叫。
pub fn check(manager: &UpdateManager) -> Result<Outcome, CheckError> {
    let current =
        Version::parse(&manager.get_current_version_as_string()).ok_or(CheckError::Malformed)?;
    match manager.check_for_updates().map_err(describe)? {
        UpdateCheck::RemoteIsEmpty => Ok(Outcome::NoRelease),
        // SDK 沒有告知最新版是哪一版，畫面需要，因此再讀一次清單。
        UpdateCheck::NoUpdateAvailable => {
            let feed = manager.get_release_feed().map_err(describe)?;
            let full = |asset: &&VelopackAsset| asset.Type.eq_ignore_ascii_case("Full");
            let versions = feed.Assets.iter().filter(full);
            let latest = versions.filter_map(|asset| Version::parse(&asset.Version));
            let latest = latest.max().ok_or(CheckError::Malformed)?;
            Ok(Outcome::UpToDate { latest })
        }
        UpdateCheck::UpdateAvailable(update) => {
            let asset = &update.TargetFullRelease;
            if !is_acceptable(asset, &manager.get_app_id()) {
                return Err(CheckError::Malformed);
            }
            // 借用既有的解讀，版本格式與更新說明的清理規則才會一致。
            let body = json!({
                "tag_name": format!("v{}", asset.Version),
                "body": asset.NotesMarkdown,
                "draft": false,
                "prerelease": false,
            });
            let body = body.to_string().into_bytes();
            evaluate(Ok(Response { status: 200, body }), current)
        }
    }
}

/// SDK 不檢查這些欄位：識別碼不同照樣採用，檔名直接接在資料夾後面，缺少 SHA-256 時改用 SHA-1。
///
/// 只確認資料完整，不能證明是誰發行的。
fn is_acceptable(asset: &VelopackAsset, app_id: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
    asset.PackageId == app_id
        && asset.FileName.ends_with("-full.nupkg")
        && asset.FileName.bytes().all(plain)
        && asset.SHA256.len() == 64
        && asset.SHA256.bytes().all(|byte| byte.is_ascii_hexdigit())
        && asset.Size > 0
}

fn describe(error: Error) -> CheckError {
    match error {
        Error::Io(_) | Error::Network(_) => CheckError::Offline,
        _ => CheckError::Malformed,
    }
}

/// 是否主動顯示新版。略過只影響自動檢查，手動檢查一律顯示。
pub fn prompts(origin: Origin, outcome: &Outcome, store: &dyn PreferenceStore) -> bool {
    match outcome {
        Outcome::Available(release) => {
            origin == Origin::Manual || should_prompt(store, release.version)
        }
        _ => false,
    }
}
