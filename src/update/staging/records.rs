//! 跨啟動保留的建檔紀錄，存在 `LocalAppData\FolderHelm\update-records`，一個檔案一筆。
//!
//! 內容以目前使用者的 DPAPI 保護，並與紀錄的檔名綁定，因此能發現損壞、截斷、搬用，以及其他
//! 帳戶的改寫。**同一個帳戶執行的程式也能產生有效的紀錄**，所以紀錄本身不能作為刪除的依據，
//! 使用前必須另行驗證來源，見 `cleanup::startup`。
//!
//! 寫不進去時只會讓檔案留下，不影響更新。
//!
//! 名額用完時才回收沒有作用的紀錄，見 [`make_room`]。這裡只刪除紀錄，絕不刪除紀錄所指的檔案。

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    FileIdentity, Folder, StagingError,
    system::{self, Details, FolderLock},
};
use crate::update::Version;

/// 最多保留的筆數與每筆的大小。
pub const MAX_RECORDS: usize = 64;
pub const MAX_SIZE: usize = 64 * 1024;
/// 尋找紀錄時最多查看的項目。未知的檔案再多，也只花費有限的時間。
const MAX_SCAN: usize = 1024;
/// 等待其他程式讀寫紀錄的上限。每次讀寫都很短；逾時就放棄，不影響更新。
const LOCK_WAIT: Duration = Duration::from_millis(500);
const SUFFIX: &str = ".record";
const PURPOSE: &str = "FolderHelm/update-record/1/";

/// 建立檔案時記下的內容。讀回後仍未經驗證。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub name: String,
    pub identity: FileIdentity,
    pub created: u64,
    pub size: u64,
    pub sha256: [u8; 32],
    pub origin: Origin,
}

/// 檔案的來源，以及日後重新驗證所需的內容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Origin {
    /// 原始的清單與簽章，以及使用者選擇更新時的兩個版本。
    Package {
        current: String,
        chosen: String,
        manifest: String,
        signature: Vec<u8>,
    },
    /// 交接程式的副本；`version` 是當時安裝的版本。
    Updater { version: String },
}

impl Origin {
    /// 建立檔案時安裝的版本。
    fn installed(&self) -> Option<Version> {
        let (Self::Package { current, .. } | Self::Updater { version: current }) = self;
        Version::parse(current)
    }
}

/// 寫入一筆紀錄。沒有寫完整就不會留下。
pub fn save(root: &Path, record: &Record) -> Result<(), StagingError> {
    let folder = Folder::open_records(root)?;
    let name = format!("{}{SUFFIX}", record.name);
    let plain = serde_json::to_vec(record).map_err(io::Error::from)?;
    let sealed = system::protect(&plain, &purpose(&name))?;
    let quota = || Err(io::Error::from(io::ErrorKind::QuotaExceeded).into());
    if sealed.len() > MAX_SIZE {
        return quota();
    }
    // 從計數到寫完都持有，同時寫入才不會一起超過上限。
    let _lock = lock(&folder)?;
    if is_full(&folder)? {
        make_room(root, &folder, record.origin.installed())?;
        if is_full(&folder)? {
            return quota();
        }
    }
    let mut draft = folder
        .create(|| Ok(name.clone()))
        .map_err(|failure| failure.reason)?;
    if let Err(error) = draft.write_all(&sealed) {
        return Err(draft.discard(StagingError::Io(error)).reason);
    }
    // 從磁碟重讀並核對後才算寫入成功。
    draft
        .seal(&Sha256::digest(&sealed).into())
        .map(drop)
        .map_err(|failure| failure.reason)
}

/// 所有項目都占名額，包括不認得的。
fn is_full(folder: &Folder) -> io::Result<bool> {
    Ok(fs::read_dir(folder.path())?.take(MAX_RECORDS).count() == MAX_RECORDS)
}

/// 回收沒有作用的紀錄，直到空出一個名額：先是檔案已不存在的，再來是比 `installed` 舊的副本，
/// 從最舊的開始。
///
/// 舊副本的紀錄是清理它的必要證據，所以平時留著，需要名額才回收；讓出之後，那個副本就一直
/// 保留。
/// 套件、同版或較新的副本、損壞與不認得的內容都不回收。
fn make_room(root: &Path, folder: &Folder, installed: Option<Version>) -> Result<(), StagingError> {
    let updates = Folder::open_existing(root)?;
    let mut useless = Vec::new();
    for (file, record) in read_all(folder)? {
        let order = match &record.origin {
            _ if is_gone(updates.as_ref(), &record.name) => None,
            Origin::Updater { version } => match Version::parse(version) {
                Some(version) if Some(version) < installed => Some((version, record.created)),
                _ => continue,
            },
            Origin::Package { .. } => continue,
        };
        useless.push((order, file));
    }
    useless.sort_by_key(|(order, _)| *order);
    for (_, file) in useless {
        if !is_full(folder)? {
            break;
        }
        // 刪不掉就試下一筆；有沒有空出名額，由重新計數決定。
        let _ = system::dispose(&file);
    }
    Ok(())
}

/// 讀取所有完好的紀錄。讀不到或損壞的略過，也不刪除。沒有資料夾時不會建立。
pub fn load(root: &Path) -> Result<Vec<Record>, StagingError> {
    let Some(folder) = Folder::open_existing_records(root)? else {
        return Ok(Vec::new());
    };
    let _lock = lock(&folder)?;
    let records = read_all(&folder)?.into_iter();
    Ok(records.map(|(_, record)| record).collect())
}

/// 回收檔案已不存在的紀錄。無法確認時全部保留，也不會建立資料夾。
pub fn recycle(root: &Path) -> Result<(), StagingError> {
    let Some(folder) = Folder::open_existing_records(root)? else {
        return Ok(());
    };
    let _lock = lock(&folder)?;
    let updates = Folder::open_existing(root)?;
    for (file, record) in read_all(&folder)? {
        if is_gone(updates.as_ref(), &record.name) {
            // 刪不掉就留到下次。
            let _ = system::dispose(&file);
        }
    }
    Ok(())
}

/// 檔案已不存在，回收它的紀錄。內容不符或正在使用時保留。
pub fn forget(root: &Path, name: &str, identity: FileIdentity) -> Result<(), StagingError> {
    let Some(folder) = Folder::open_existing_records(root)? else {
        return Ok(());
    };
    let _lock = lock(&folder)?;
    if let Some((file, record)) = open(&folder, &format!("{name}{SUFFIX}"))?
        && record.identity == identity
    {
        system::dispose(&file)?;
    }
    Ok(())
}

/// 讀寫紀錄的程式互相等待。讀取需要獨占開啟，不互斥就會彼此妨礙。
fn lock(folder: &Folder) -> Result<FolderLock, StagingError> {
    let lock = FolderLock::acquire(&folder._guards[1], LOCK_WAIT)?;
    lock.ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut).into())
}

/// 供測試占住紀錄的鎖。
#[cfg(test)]
pub fn hold(root: &Path) -> impl Sized + use<> {
    let folder = Folder::open_records(root).unwrap();
    (lock(&folder).unwrap(), folder)
}

/// 專用資料夾已不存在（`None`），或仍鎖著它而其中沒有這個名稱。
fn is_gone(updates: Option<&Folder>, name: &str) -> bool {
    updates.is_none_or(|updates| {
        fs::symlink_metadata(updates.path().join(name))
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    })
}

/// 開啟所有完好的紀錄。先略過不認得的項目才計數，它們不會擠掉有效的紀錄。
fn read_all(folder: &Folder) -> io::Result<Vec<(File, Record)>> {
    let entries = fs::read_dir(folder.path())?.take(MAX_SCAN);
    let read = |entry: io::Result<fs::DirEntry>| {
        let name = entry.ok()?.file_name().into_string().ok()?;
        name.ends_with(SUFFIX).then(|| open(folder, &name).ok())??
    };
    Ok(entries.filter_map(read).take(MAX_RECORDS).collect())
}

/// 獨占開啟一筆紀錄並解讀。不是完好的紀錄時為 `None`。
fn open(folder: &Folder, name: &str) -> io::Result<Option<(File, Record)>> {
    let mut file = match system::open_for_removal(&folder.path().join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        opened => opened?,
    };
    let details = Details::read(&file)?;
    let plain = details.is_plain_file() && details.links == 1;
    if !plain || details.size > MAX_SIZE as u64 || !folder.holds(&file, name.as_ref())? {
        return Ok(None);
    }
    let mut sealed = Vec::with_capacity(details.size as usize);
    file.read_to_end(&mut sealed)?;
    let record = system::unprotect(&sealed, &purpose(name))
        .ok()
        .and_then(|plain| serde_json::from_slice::<Record>(&plain).ok())
        .filter(|record| name.strip_suffix(SUFFIX) == Some(&record.name));
    Ok(record.map(|record| (file, record)))
}

fn purpose(name: &str) -> Vec<u8> {
    format!("{PURPOSE}{name}").into_bytes()
}
