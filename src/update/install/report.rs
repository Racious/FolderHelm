//! 安裝結果的紀錄。由交接程序寫入，供之後啟動的程式顯示；內容不授予任何執行權。

use std::{
    fmt,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

use crate::update::staging::{Folder, StagingError, random_name};

pub const FILE_NAME: &str = "install-result.json";
const MAX_SIZE: u64 = 64 * 1024;
/// 等待其他程式讀寫結果的上限；每次只占用一瞬間。
const WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// 安裝程式回報成功，而且登記、版本與檔案都已核對。只有這一項代表更新完成。
    Installed,
    /// 安裝程式要求重新開機才能完成。程式不會自行重開機。
    RestartRequired,
    /// 安裝程式回報已開始重新開機。
    RestartStarted,
    Cancelled,
    /// 其他安裝正在進行。
    Busy,
    Failed {
        code: u32,
    },
    /// 安裝程式回報成功，但核對不到新版。
    Unconfirmed,
    /// 沒有啟動安裝程式。
    NotStarted {
        reason: String,
    },
    /// 安裝途中失去追蹤，結果不明。
    Unknown,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Installed => f.write_str("更新完成。"),
            Self::RestartRequired => f.write_str("需要重新開機才能完成更新。"),
            Self::RestartStarted => f.write_str("電腦正在重新開機以完成更新。"),
            Self::Cancelled => f.write_str("更新已取消。"),
            Self::Busy => f.write_str("另一項安裝正在進行，請稍後再更新。"),
            Self::Failed { code } => write!(f, "更新失敗（Windows Installer {code}）。"),
            Self::Unconfirmed => f.write_str("安裝程式回報成功，但無法確認新版已安裝。"),
            Self::NotStarted { reason } => write!(f, "沒有開始更新：{reason}"),
            Self::Unknown => f.write_str("更新中斷，無法確認結果。"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub from: String,
    pub to: String,
    pub outcome: Outcome,
    /// 結束後重新開啟的版本；沒有可以確認完整的程式時為 `None`。
    pub reopened: Option<String>,
    /// 本次建立、但無法刪除的檔案，留待日後清理。
    pub leftover: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    /// 沒有更新紀錄。
    Idle,
    /// 更新仍在進行，不可開始另一次。
    InProgress,
    /// 更新已結束。每次結果只會取得一次。
    Finished(Report),
}

#[derive(Serialize, Deserialize)]
struct Record {
    /// 啟動安裝程式前先寫入 `false`；若之後沒有改成 `true`，代表結果不明。
    finished: bool,
    report: Report,
}

/// 寫入結果，取代先前的內容。
pub fn save(folder: &Folder, finished: bool, report: &Report) -> Result<(), StagingError> {
    let _lock = folder.lock_record(WAIT)?;
    Ok(write(folder, finished, report)?)
}

/// 更正已寫入的結果。若已被領取就不再寫入，避免同一次更新出現兩次。
pub fn amend(folder: &Folder, report: &Report) -> Result<(), StagingError> {
    let _lock = folder.lock_record(WAIT)?;
    match load(folder)? {
        Some(_) => Ok(write(folder, true, report)?),
        None => Ok(()),
    }
}

/// 移除結果。呼叫端必須持有更新專用的鎖，確保不會是另一次更新的結果。
pub fn clear(folder: &Folder) -> Result<(), StagingError> {
    let _lock = folder.lock_record(WAIT)?;
    Ok(remove(folder)?)
}

/// 取得更新專用的鎖。另一次更新正在進行時為 `None`。
pub fn lock_update(folder: &Folder) -> Result<Option<File>, StagingError> {
    // 領取結果時會短暫持有更新專用的鎖；先等它完成，才不會誤認為更新正在進行。
    let _record = folder.lock_record(WAIT)?;
    folder.lock()
}

// 以下三個函式都必須在持有結果的鎖時呼叫。

fn write(folder: &Folder, finished: bool, report: &Report) -> io::Result<()> {
    let record = Record {
        finished,
        report: report.clone(),
    };
    let temporary = folder
        .path()
        .join(format!("{FILE_NAME}.{}.tmp", random_name()?));
    let mut file = File::create_new(&temporary)?;
    let written = file
        .write_all(&serde_json::to_vec(&record)?)
        .and_then(|()| file.sync_all());
    drop(file);
    let saved = written.and_then(|()| fs::rename(&temporary, folder.path().join(FILE_NAME)));
    if saved.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    saved
}

fn remove(folder: &Folder) -> io::Result<()> {
    match fs::remove_file(folder.path().join(FILE_NAME)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn load(folder: &Folder) -> io::Result<Option<Record>> {
    let opened = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(folder.path().join(FILE_NAME));
    let file = match opened {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_SIZE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SIZE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// 取得並移除上一次的結果。沒有更新過時不建立任何資料夾。
pub fn take(root: &Path) -> Result<Status, StagingError> {
    if !root.join(r"FolderHelm\updates").try_exists()? {
        return Ok(Status::Idle);
    }
    let folder = Folder::open(root)?;
    // 從讀取到移除都不讓其他讀者或寫入者介入，每個結果才只會被領取一次。
    let _record = folder.lock_record(WAIT)?;
    let loaded = load(&folder);
    // 已結束的結果不必等交接程序完全離開。
    if let Ok(Some(record)) = &loaded
        && record.finished
    {
        remove(&folder)?;
        return Ok(Status::Finished(record.report.clone()));
    }
    let Some(_lock) = folder.lock()? else {
        return Ok(Status::InProgress);
    };
    match loaded {
        Ok(None) => Ok(Status::Idle),
        // 沒有寫完就放開了鎖，代表交接程序中斷。
        Ok(Some(record)) => {
            remove(&folder)?;
            Ok(Status::Finished(Report {
                outcome: Outcome::Unknown,
                ..record.report
            }))
        }
        Err(error) => {
            // 損壞的紀錄沒有用處，移除後才不會每次都失敗；只是暫時無法讀取則保留。
            if error.raw_os_error().is_none() {
                remove(&folder)?;
            }
            Err(error.into())
        }
    }
}
