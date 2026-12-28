//! 更新檢查：版本比較、官方發行資料的解讀，以及可替換的來源。不依賴 GPUI。
//! 下載與安裝在 `download` 與 `install`，由 `integration` 串接給畫面使用。

pub mod cleanup;
pub mod download;
mod http;
pub mod install;
pub mod installed;
pub mod integration;
pub mod pack;
pub mod preferences;
mod staging;
pub mod state;
pub mod verify;

use std::{fmt, time::Duration};

use serde_json::Value;

pub use http::GitHubReleases;

/// 唯一會開啟的網頁。固定在程式內，不採用發行資料提供的網址。
pub const RELEASE_PAGE: &str = "https://github.com/Racious/FolderHelm/releases/latest";
/// API 仍限 12 秒。有新版本時，兩個附件連同轉址共用另一個期限。
const API_TIMEOUT: Duration = Duration::from_secs(12);
const FEED_TIMEOUT: Duration = Duration::from_secs(30);
pub const CHECK_TIMEOUT: Duration = API_TIMEOUT.saturating_add(FEED_TIMEOUT);
/// 顯示的更新說明上限，避免超長內容拖慢畫面。
const MAX_NOTES_CHARS: usize = 20_000;

/// `主.次.修` 三段數字版本。欄位順序即比較順序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// 只接受三段十進位數字；前導零、正負號、後綴與溢位都視為無效。
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let canonical = part == "0" || !part.starts_with('0');
            let digits = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            (canonical && digits).then(|| part.parse().ok()).flatten()
        });
        let version = Self::new(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    pub fn parse_tag(tag: &str) -> Option<Self> {
        Self::parse(tag.strip_prefix('v')?)
    }

    /// 編譯時由 Cargo 套件版本決定。
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("套件版本必須是三段數字")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// 純文字，已移除控制字元；可能是空字串。
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Available(Release),
    UpToDate { latest: Version },
    NoRelease,
}

/// 檢查失敗的原因，全部都可以重試。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckError {
    Offline,
    Timeout,
    InsecureConnection,
    RateLimited,
    Redirected,
    Status(u16),
    TooLarge,
    Malformed,
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline => f.write_str("無法連線到 GitHub，請確認網路後重試。"),
            Self::Timeout => f.write_str("GitHub 太久沒有回應，請稍後重試。"),
            Self::InsecureConnection => {
                f.write_str("無法驗證 GitHub 的安全連線，請確認系統時間與網路後重試。")
            }
            Self::RateLimited => f.write_str("GitHub 暫時限制查詢，請稍後重試。"),
            Self::Redirected => f.write_str("GitHub 把查詢轉往其他位置，已停止。請稍後重試。"),
            Self::Status(code) => write!(f, "GitHub 暫時無法提供資料（HTTP {code}），請稍後重試。"),
            Self::TooLarge => f.write_str("收到的發行資料過大，已停止讀取。請稍後重試。"),
            Self::Malformed => f.write_str("收到的發行資料無法辨識，請稍後重試。"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// 發行資料的來源。會阻塞，只能在背景執行緒呼叫。
pub trait ReleaseSource: Send + Sync {
    fn latest(&self) -> Result<Response, CheckError>;
}

pub fn evaluate(
    response: Result<Response, CheckError>,
    current: Version,
) -> Result<Outcome, CheckError> {
    let response = response?;
    match response.status {
        200 => {}
        404 => return Ok(Outcome::NoRelease),
        403 | 429 => return Err(CheckError::RateLimited),
        300..400 => return Err(CheckError::Redirected),
        code => return Err(CheckError::Status(code)),
    }
    let data: Value = serde_json::from_slice(&response.body).map_err(|_| CheckError::Malformed)?;
    let flag = |name: &str| data[name].as_bool().ok_or(CheckError::Malformed);
    if flag("draft")? || flag("prerelease")? {
        return Ok(Outcome::NoRelease);
    }
    let version = data["tag_name"]
        .as_str()
        .and_then(Version::parse_tag)
        .ok_or(CheckError::Malformed)?;
    if version <= current {
        return Ok(Outcome::UpToDate { latest: version });
    }
    let notes = clean_notes(data["body"].as_str().unwrap_or_default());
    Ok(Outcome::Available(Release { version, notes }))
}

/// 統一換行，移除控制字元與會改變文字顯示方向的字元，並限制長度。
fn clean_notes(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut kept = text.trim().chars().filter(|&ch| {
        let reorders = matches!(ch, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        ch == '\n' || ch == '\t' || !(ch.is_control() || reorders)
    });
    let mut notes: String = kept.by_ref().take(MAX_NOTES_CHARS).collect();
    if kept.next().is_some() {
        notes.push_str("\n\n（內容過長，其餘請至官方發行頁查看。）");
    }
    notes
}
