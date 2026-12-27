//! 清理更新留下的檔案。啟動後由 [`startup`] 在背景執行，**正式版預設關閉**。
//!
//! 只刪除持有建立時證據（[`Evidence`]）、而且目前的檔案與證據完全相符的項目；名稱、時間、
//! 路徑或紀錄檔都不能單獨作為刪除的理由，任何不確定都保留。
//!
//! 每個檔案都以同一個獨占的控制代碼核對並刪除，不會先檢查、再依路徑刪除另一個檔案。

mod history;
pub(super) mod startup;
#[cfg(test)]
mod tests;

use std::{
    ffi::{OsStr, OsString},
    fmt, fs,
    io::{self, Read, Seek},
    path::Path,
    time::{Duration, SystemTime},
};

pub use super::staging::{Evidence, StagingError};
pub use startup::start;
pub(super) use startup::{allow, yield_to_update};

use sha2::{Digest, Sha256};

use super::{
    Version,
    staging::{self, Details, Folder, LowPriority, Source, is_in_use},
};

/// 最後活動必須超過這麼久才會刪除；剛好等於時保留。
const MIN_IDLE: Duration = Duration::from_secs(24 * 60 * 60);

/// 核對內容時每次讀取的大小。每讀一塊就確認是否該讓開。
const CHUNK: usize = 1024 * 1024;

/// 一次清理的結果。
#[derive(Debug)]
pub enum Cleanup {
    /// 從未更新過，沒有專用資料夾。不會因此建立。
    NoFolder,
    /// 更新、領取結果或另一次清理正在進行。沒有處理任何檔案。
    Busy,
    Finished(Summary),
}

/// 專用資料夾直屬項目的處理結果，每個項目只會出現在其中一類。
#[derive(Debug, Default)]
pub struct Summary {
    pub deleted: Vec<OsString>,
    /// 已刪除檔案的邏輯長度總和。壓縮、稀疏檔或叢集大小都會使磁碟實際增加的空間不同。
    pub deleted_bytes: u64,
    pub kept: Vec<(OsString, Kept)>,
    /// 發生錯誤而沒有刪除的項目。
    pub failed: Vec<(OsString, String)>,
}

/// 保留的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// 沒有建立時的證據，包括鎖、更新結果與任何不認得的項目。
    NoEvidence,
    /// 資料夾、連結或其他重解析點，或不在原位。
    NotPlainFile,
    /// 還有其他名稱指向同一個檔案。
    HardLinked,
    /// 同名，但不是當初建立的檔案。
    Replaced,
    /// 是當初的檔案，但長度或內容已不同。
    Changed,
    /// 最後活動沒有超過 24 小時。
    Recent,
    /// 時間無法辨識，或在未來。
    UnclearTime,
    /// 其他程式正在使用。
    InUse,
    /// 核對期間開始了下載或更新，或有人正在領取結果。
    Busy,
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoEvidence => "無法證明是更新程式建立的",
            Self::NotPlainFile => "不是一般檔案",
            Self::HardLinked => "還有其他名稱指向同一個檔案",
            Self::Replaced => "已換成其他檔案",
            Self::Changed => "內容已變更",
            Self::Recent => "最近 24 小時內使用過",
            Self::UnclearTime => "無法確認最後使用時間",
            Self::InUse => "其他程式正在使用",
            Self::Busy => "更新正在進行",
        })
    }
}

/// 沒有刪除的情況。
enum Stop {
    /// 列出之後已經消失。
    Gone,
    Kept(Kept),
    Failed(String),
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// 依已驗證的 `evidence` 清理 `root` 之下的更新暫存位置。會讀寫磁碟，不可在 UI 執行緒呼叫。
///
/// `paused` 成立後盡快停止，尚未刪除的檔案一律保留。
fn clean_in(
    root: &Path,
    evidence: &[Evidence],
    now: &dyn Fn() -> SystemTime,
    paused: &dyn Fn() -> bool,
) -> Result<Cleanup, StagingError> {
    let Some(folder) = Folder::open_existing(root)? else {
        return Ok(Cleanup::NoFolder);
    };
    // 只確認目前沒有更新，隨即放開；刪除時會再取得一次。沒有證據就不會刪除，不必碰鎖。
    if !evidence.is_empty() && folder.try_lock_both()?.is_none() {
        return Ok(Cleanup::Busy);
    }
    // 先完整列出直屬項目才開始處理；無法列出時什麼都不刪。
    let names = fs::read_dir(folder.path())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut summary = Summary::default();
    for name in names {
        match remove(&folder, &name, evidence, now, paused) {
            Ok(bytes) => {
                summary.deleted_bytes += bytes;
                summary.deleted.push(name);
            }
            Err(Stop::Gone) => {}
            Err(Stop::Kept(reason)) => summary.kept.push((name, reason)),
            Err(Stop::Failed(error)) => summary.failed.push((name, error)),
        }
    }
    Ok(Cleanup::Finished(summary))
}

/// 核對並刪除一個檔案，回傳它的長度。
fn remove(
    folder: &Folder,
    name: &OsStr,
    evidence: &[Evidence],
    now: &dyn Fn() -> SystemTime,
    paused: &dyn Fn() -> bool,
) -> Result<u64, Stop> {
    let mut known = evidence
        .iter()
        .filter(|known| known.name == name && is_own_name(known.source, name))
        .peekable();
    // 沒有證據的項目連開啟都不開啟。
    if known.peek().is_none() {
        return Err(Stop::Kept(Kept::NoEvidence));
    }
    if paused() {
        return Err(Stop::Kept(Kept::Busy));
    }
    let path = folder.path().join(name);
    let mut file = match staging::open_for_removal(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Stop::Gone),
        Err(error) if is_in_use(&error) => return Err(Stop::Kept(Kept::InUse)),
        opened => opened?,
    };
    // 從這裡到刪除都握著同一個獨占的控制代碼：內容不能改寫，也不能改名或換掉。
    let details = check_place(folder, &file, name)?;
    let known = known
        .find(|known| known.identity == details.identity && known.created == details.created)
        .ok_or(Stop::Kept(Kept::Replaced))?;
    if details.size != known.size {
        return Err(Stop::Kept(Kept::Changed));
    }
    // 讀取內容可能更新存取時間，因此先看時間。
    check_idle(staging::last_activity(&file)?, now())?;
    match hash_unless(&mut file, paused)? {
        None => return Err(Stop::Kept(Kept::Busy)),
        Some(actual) if actual != known.sha256 => return Err(Stop::Kept(Kept::Changed)),
        Some(_) => {}
    }

    // 核對大檔案需要時間，所以現在才取得鎖，只在刪除的一瞬間持有。
    let locks = folder
        .try_lock_both()
        .map_err(|error| Stop::Failed(error.to_string()))?;
    let Some(_locks) = locks else {
        return Err(Stop::Kept(Kept::Busy));
    };
    // 獨占開啟擋不住別人替檔案新增名稱，最後再確認一次。
    check_place(folder, &file, name)?;
    staging::dispose(&file)?;
    drop(file);
    // 別人仍開著屬性時，檔案要等對方關閉才會消失；沒有確實消失就不算刪除。
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(details.size),
        _ => Err(Stop::Failed("已要求刪除，但檔案尚未消失".into())),
    }
}

/// 從頭計算整個檔案的 SHA-256，讓其他工作優先。中途須讓開時為 `None`。
fn hash_unless(file: &mut fs::File, paused: &dyn Fn() -> bool) -> io::Result<Option<[u8; 32]>> {
    let _low = LowPriority::begin();
    file.rewind()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    loop {
        if paused() {
            return Ok(None);
        }
        match file.read(&mut buffer)? {
            0 => return Ok(Some(hasher.finalize().into())),
            count => hasher.update(&buffer[..count]),
        }
    }
}

/// 只有一個名稱的一般檔案，而且就在專用資料夾的直屬位置。
fn check_place(folder: &Folder, file: &fs::File, name: &OsStr) -> Result<Details, Stop> {
    let details = Details::read(file)?;
    if !details.is_plain_file() || !folder.holds(file, name)? {
        return Err(Stop::Kept(Kept::NotPlainFile));
    }
    if details.links != 1 {
        return Err(Stop::Kept(Kept::HardLinked));
    }
    Ok(details)
}

fn check_idle(last_activity: Option<SystemTime>, now: SystemTime) -> Result<(), Stop> {
    let idle = last_activity.and_then(|last| now.duration_since(last).ok());
    match idle {
        None => Err(Stop::Kept(Kept::UnclearTime)),
        Some(idle) if idle <= MIN_IDLE => Err(Stop::Kept(Kept::Recent)),
        Some(_) => Ok(()),
    }
}

/// 名稱符合該來源的規則，見 `download.rs` 與 `install.rs` 的建檔處。這只是多一道限制，
/// 不能證明來源；鎖、更新結果與偏好的名稱都不可能通過。
fn is_own_name(source: Source, name: &OsStr) -> bool {
    match source {
        Source::Updater => own_name(name, ".exe") == Some("updater"),
        Source::Package => package_version(name).is_some(),
    }
}

/// 套件檔名中的版本；不符合規則時為 `None`。
fn package_version(name: &OsStr) -> Option<Version> {
    Version::parse(own_name(name, ".msi")?.strip_suffix("-x64")?)
}

/// `FolderHelm-<種類>-<32 個小寫十六進位字元><suffix>` 之中的種類。
fn own_name<'a>(name: &'a OsStr, suffix: &str) -> Option<&'a str> {
    let stem = name.to_str()?.strip_prefix("FolderHelm-")?;
    let (kind, random) = stem.strip_suffix(suffix)?.rsplit_once('-')?;
    let is_random = random.len() == 32
        && random
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    is_random.then_some(kind)
}
