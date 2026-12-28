//! 單層、分批、可取消的資料夾列舉。

use std::{
    fmt, fs, io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{entry::Entry, paths};

/// 首批從小量開始，讓畫面盡快有內容；之後加大以減少更新次數。
const FIRST_BATCH: usize = 256;
pub(crate) const NEXT_BATCH: usize = 4096;
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(50);
/// 系統持續回報錯誤而不前進時，避免無限迴圈。
pub(crate) const MAX_CONSECUTIVE_ERRORS: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// 讀取失敗而略過的筆數。
    pub skipped: usize,
    /// 連續失敗過多而提前停止，清單可能不完整。
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListError {
    NotFound,
    NotAFolder,
    AccessDenied,
    NotLocal,
    Redirected,
    Other(String),
}

impl fmt::Display for ListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("找不到這個資料夾"),
            Self::NotAFolder => f.write_str("這是檔案，不是資料夾"),
            Self::AccessDenied => f.write_str("沒有讀取這個資料夾的權限"),
            Self::NotLocal => f.write_str("這一版只能瀏覽本機磁碟，不支援網路位置"),
            Self::Redirected => {
                f.write_str("路徑經過連結或掛接點，無法確認是否留在本機，這一版不開啟")
            }
            Self::Other(message) => write!(f, "無法讀取這個資料夾：{message}"),
        }
    }
}

impl From<io::Error> for ListError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            io::ErrorKind::NotADirectory => Self::NotAFolder,
            io::ErrorKind::PermissionDenied => Self::AccessDenied,
            _ => Self::Other(error.to_string()),
        }
    }
}

/// 列舉單一資料夾的直屬項目。`sink` 回傳 `false` 表示接收端已離開。
/// 被取消時回傳 `Ok(None)`。
pub fn enumerate_folder(
    path: &Path,
    cancel: &CancelToken,
    sink: impl FnMut(Vec<Entry>) -> bool,
) -> Result<Option<Summary>, ListError> {
    Ok(send_batches(open_folder(path)?, cancel, sink))
}

/// 確認位於本機且沒有經過連結後，開啟資料夾。單層列舉與搜尋都由此讀取，名稱的解讀才會一致。
pub(crate) fn open_folder(
    path: &Path,
) -> Result<impl Iterator<Item = io::Result<Entry>> + use<>, ListError> {
    let path = paths::exact(path)?;
    paths::check_local(&path)?;
    if !fs::symlink_metadata(&path)?.is_dir() {
        return Err(ListError::NotAFolder);
    }
    let items = fs::read_dir(&path)?;
    Ok(items.map(|item| item.and_then(|item| Entry::from_dir_entry(&item))))
}

/// 把任何項目來源切成批次送出。單筆失敗只計數，不中斷。
pub fn send_batches(
    items: impl Iterator<Item = io::Result<Entry>>,
    cancel: &CancelToken,
    mut sink: impl FnMut(Vec<Entry>) -> bool,
) -> Option<Summary> {
    let mut summary = Summary::default();
    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut limit = FIRST_BATCH;
    let mut last_flush = Instant::now();
    let mut consecutive_errors = 0;

    for item in items {
        if cancel.is_cancelled() {
            return None;
        }
        match item {
            Ok(entry) => {
                consecutive_errors = 0;
                batch.push(entry);
            }
            Err(_) => {
                summary.skipped += 1;
                consecutive_errors += 1;
                if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                    summary.truncated = true;
                    break;
                }
            }
        }
        if batch.len() >= limit || (!batch.is_empty() && last_flush.elapsed() >= FLUSH_INTERVAL) {
            limit = NEXT_BATCH;
            if !sink(std::mem::replace(&mut batch, Vec::with_capacity(limit))) {
                return None;
            }
            last_flush = Instant::now();
        }
    }
    if cancel.is_cancelled() || (!batch.is_empty() && !sink(batch)) {
        return None;
    }
    Some(summary)
}
