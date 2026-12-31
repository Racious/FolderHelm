//! 歷史紀錄的鍵仍須完全相等。只有重開磁碟項目時才按檔案系統選擇證據。
use super::*;
use std::{collections::BTreeMap, os::windows::fs::MetadataExt, sync::Arc};
use windows::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;

#[cfg(test)]
thread_local! {
pub(super) static SIMULATE:std::cell::RefCell<Option<PathBuf>>=const{std::cell::RefCell::new(None)};
pub(super) static UPLOADED:std::cell::Cell<Option<bool>>=const{std::cell::Cell::new(None)};
pub(super) static GENERATION:std::cell::Cell<u128>=const{std::cell::Cell::new(0)};
}

#[cfg(test)]
pub(super) fn simulated(file: &File) -> bool {
    use windows::Win32::Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW};
    SIMULATE.with_borrow(|root| {
        let Some(root) = root else { return false };
        let mut buffer = [0; 1024];
        // SAFETY: 只在測試用有效控制代碼查詢自建目錄範圍。
        let n = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(file.as_raw_handle()),
                &mut buffer,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        assert!(n > 0 && n < buffer.len());
        PathBuf::from(OsString::from_wide(&buffer[..n])).starts_with(root)
    })
}

pub(super) fn portable(file: &File) -> bool {
    #[cfg(test)]
    if simulated(file) {
        return true;
    }
    let mut name = [0u16; 64];
    // SAFETY: 在借用檔案期間查詢控制代碼所屬的磁碟，不從路徑猜測。
    if unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            None,
            None,
            None,
            Some(&mut name),
        )
    }
    .is_err()
    {
        return false;
    }
    let Some(len) = name.iter().position(|v| *v == 0) else {
        return false;
    };
    String::from_utf16(&name[..len])
        .is_ok_and(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("NTFS"))
}

pub(super) fn mismatch(file: &File) -> Error {
    if portable(file) {
        Error::Unconfirmed
    } else {
        Error::Changed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Proof {
    // 改名已生效，但目前只能用路徑更新分頁，不能再以此項目操作檔案。
    Unverified,
    File(u64, u64),
    Folder(Arc<BTreeMap<OsString, (u64, Option<(u64, u64)>)>>),
}
#[cfg(test)]
pub(super) fn created(m: &std::fs::Metadata) -> u64 {
    match UPLOADED.get() {
        Some(false) if m.is_file() => u64::MAX - 1,
        Some(true) if m.is_file() => m.last_write_time(),
        _ => m.creation_time(),
    }
}
fn details(m: &std::fs::Metadata) -> Option<(u64, u64)> {
    (!m.is_dir()).then(|| (m.len(), m.last_write_time()))
}

pub(super) fn snapshot(file: &File, path: &Path, id: Key, folder: bool) -> Result<Option<Proof>> {
    if !portable(file) {
        return Ok(None);
    }
    if id.2 == 0 {
        return Err(Error::Unconfirmed);
    }
    if !folder {
        let m = file.metadata()?;
        return Ok(Some(Proof::File(m.len(), m.last_write_time())));
    }
    let mut entries = BTreeMap::new();
    for e in std::fs::read_dir(path)? {
        let e = e?;
        let m = std::fs::symlink_metadata(e.path())?;
        #[cfg(test)]
        let time = created(&m);
        #[cfg(not(test))]
        let time = m.creation_time();
        if time == 0 {
            return Err(Error::Unconfirmed);
        }
        entries.insert(e.file_name(), (time, details(&m)));
    }
    Ok(Some(Proof::Folder(Arc::new(entries))))
}

type FileData = (u64, u64);
// 非 NTFS 的檔案只接受一次由較晚的建立時間收斂至原修改時間，不做精度換算。
fn matches_entry(old: u64, now: u64, a: Option<FileData>, b: Option<FileData>) -> bool {
    old != 0
        && now != 0
        && a == b
        && (old == now || a.is_some_and(|(_, modified)| old > modified && now == modified))
}

pub(in crate::file_ops) trait Evidence {
    fn accepts(self, other: Self, old: u64, now: u64) -> bool;
}
impl Evidence for () {
    fn accepts(self, _: Self, old: u64, now: u64) -> bool {
        matches_entry(old, now, None, None)
    }
}
impl Evidence for FileData {
    fn accepts(self, other: Self, old: u64, now: u64) -> bool {
        matches_entry(old, now, Some(self), Some(other))
    }
}
impl Evidence for Option<FileData> {
    fn accepts(self, other: Self, old: u64, now: u64) -> bool {
        matches_entry(old, now, self, other)
    }
}
impl Evidence for &Proof {
    fn accepts(self, other: Self, old: u64, now: u64) -> bool {
        match (self, other) {
            (Proof::File(s, t), Proof::File(x, y)) => {
                matches_entry(old, now, Some((*s, *t)), Some((*x, *y)))
            }
            (Proof::Folder(a), Proof::Folder(b)) => {
                matches_entry(old, now, None, None)
                    && a.len() == b.len()
                    && a.iter().all(|(name, (created, data))| {
                        b.get(name).is_some_and(|(new, details)| {
                            matches_entry(*created, *new, *data, *details)
                        })
                    })
            }
            _ => false,
        }
    }
}

// None 代表 NTFS 或未知。舊證據與新磁碟不一致時不採較寬鬆的規則。
pub(in crate::file_ops) fn compare<T: Evidence>(
    old: Key,
    now: Key,
    before: Option<T>,
    after: Option<T>,
) -> Result<()> {
    match (before, after) {
        (None, None) => {
            if old == now {
                Ok(())
            } else {
                Err(Error::Changed)
            }
        }
        (Some(a), Some(b)) if old.0 == now.0 => {
            if a.accepts(b, old.2, now.2) {
                Ok(())
            } else {
                Err(Error::Unconfirmed)
            }
        }
        _ => Err(Error::Unconfirmed),
    }
}

pub(super) fn confirm(item: &Item, create: bool) -> Result<(Checked, Item)> {
    if item.unverified() {
        return Err(Error::Unconfirmed);
    }
    let target = checked_inner(
        &item.path,
        item.folder,
        Some(item.key),
        item.proof.is_none(),
    )
    .map_err(|e| {
        if item.proof.is_some() && matches!(e, Error::Changed | Error::Link) {
            Error::Unconfirmed
        } else {
            e
        }
    })?;
    let mut latest = item.clone();
    latest.key = target.id;
    if create {
        compare(
            item.key,
            target.id,
            item.proof.as_ref().map(|_| ()),
            portable(&target.file).then_some(()),
        )?;
    } else {
        let current = snapshot(&target.file, &item.path, target.id, item.folder)?;
        compare(item.key, target.id, item.proof.as_ref(), current.as_ref())?;
        latest.proof = current;
    }
    Ok((target, latest))
}

impl Item {
    pub(crate) fn unverified(&self) -> bool {
        matches!(self.proof, Some(Proof::Unverified))
    }
}

#[cfg(test)]
pub(crate) static FAIL_REOPEN: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

// 只在 rename_handle 成功之後呼叫。後續查詢失敗不能抹去已發生的改名。
pub(super) fn renamed(item: &Item, path: PathBuf, held: &File) -> Item {
    inspect_renamed(item, &path, held).unwrap_or_else(|_| Item {
        path,
        proof: Some(Proof::Unverified),
        ..item.clone()
    })
}
fn inspect_renamed(item: &Item, path: &Path, held: &File) -> Result<Item> {
    #[cfg(test)]
    {
        let mut fail = FAIL_REOPEN.lock().unwrap();
        if let Some(i) = fail.iter().position(|p| p == path) {
            fail.swap_remove(i);
            return Err(Error::Unconfirmed);
        }
    }
    let mut latest = item.clone();
    let id = if item.proof.is_some() {
        // 原控制代碼仍持有 DELETE，重開時必須共用 DELETE，原控制代碼仍防止他人改名。
        use windows::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
        let reopened = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .open(exact(path)?)?;
        #[cfg(test)]
        if simulated(&reopened) {
            GENERATION.set(GENERATION.get() + 1)
        }
        let new_id = key(&reopened, item.folder).map_err(|_| Error::Unconfirmed)?;
        let current = snapshot(&reopened, path, new_id, item.folder)?;
        compare(item.key, new_id, item.proof.as_ref(), current.as_ref())?;
        latest.proof = current;
        new_id
    } else {
        key(held, item.folder)?
    };
    Ok(Item {
        path: path.to_owned(),
        key: id,
        ..latest
    })
}
