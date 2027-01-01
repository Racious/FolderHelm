//! 只在同磁碟以原控制代碼改名，沒有系統刪除或跨磁碟複製的後備路徑。
mod environment;
#[cfg(test)]
mod tests;
use super::*;
use std::{
    fs,
    io::{Read, Write},
    sync::Arc,
};
use windows::Win32::{
    Storage::FileSystem::{FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE},
    System::SystemInformation::GetSystemTimeAsFileTime,
};

#[derive(Debug, Clone)]
pub(crate) struct Receipt {
    pub(crate) original: Item,
    pub(crate) recycled: Item,
    info_key: Key,
}
#[cfg(test)]
impl Receipt {
    /// 供其他模組的假回收建立收據。沒有回收紀錄檔，以回收項目的識別碼代替。
    pub(crate) fn for_test(original: Item, recycled: Item) -> Self {
        Self {
            info_key: recycled.key,
            original,
            recycled,
        }
    }
}

pub(crate) trait Recycler: Send + Sync {
    fn check_volume(&self, item: &Item) -> Result<()> {
        self.check_size(item, 0)
    }
    fn check_size(&self, item: &Item, size: u64) -> Result<()>;
    fn inspect(&self, path: &Path, folder: bool) -> Result<Item>;
    fn notify(&self);
    fn recycle(&self, item: &Item) -> Result<Receipt> {
        self.recycle_checked(item, &mut |_| Ok(()))
    }
    fn recycle_checked(
        &self,
        item: &Item,
        verify_before: &mut dyn FnMut(&File) -> Result<()>,
    ) -> Result<Receipt>;
    fn restore(&self, receipt: &Receipt) -> Result<Item>;
}

pub(crate) fn system_recycler() -> Arc<dyn Recycler> {
    Arc::new(Bin(environment::Windows))
}

trait Environment: Send + Sync {
    fn authorize(&self, file: &File) -> Result<()>;
    fn notify(&self);
    fn attributes(&self, path: &Path) -> Result<u32> {
        use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
        // SAFETY: 查詢目錄項目的屬性，不開啟內容串流。
        let value = unsafe { GetFileAttributesW(&windows::core::HSTRING::from(path.as_os_str())) };
        if value == INVALID_FILE_ATTRIBUTES {
            return Err(io::Error::last_os_error().into());
        }
        Ok(value)
    }
    fn location(&self, root: &Path) -> Result<PathBuf>;
    fn limit(&self, root: &Path) -> Result<u64>;
    fn suffix(&self) -> Result<String> {
        let n = windows::core::GUID::new().map_err(win)?.to_u128();
        Ok(format!("{:06X}", n & 0xffffff))
    }
    #[cfg(test)]
    fn at(&self, _stage: &str) -> Result<()> {
        Ok(())
    }
}

struct Bin<E>(E);
const TOO_LARGE: Error = Error::Invalid("項目大小達到或超過資源回收筒容量上限");
const NO_BIN: Error = Error::Invalid("找不到此磁碟的資源回收筒");
const UNSAFE_NAME: Error = Error::Invalid("路徑含無法安全還原的名稱");

fn ordinary(path: &Path) -> Result<PathBuf> {
    let full = exact(path)?;
    let raw = full
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .ok_or(UNSAFE_NAME)?;
    if raw.encode_utf16().count() > 259 {
        return Err(Error::Invalid("路徑過長，超過 259 個 UTF-16 單位"));
    }
    let normal = PathBuf::from(raw);
    for part in normal.components().skip(2) {
        let name = part.as_os_str().to_str().ok_or(UNSAFE_NAME)?;
        validate(name).map_err(|_| UNSAFE_NAME)?;
        if name.eq_ignore_ascii_case("$RECYCLE.BIN") {
            return Err(Error::Protected);
        }
    }
    Ok(normal)
}

fn local_content(env: &impl Environment, path: &Path) -> Result<()> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    };
    if env.attributes(path)?
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            .0
        != 0
    {
        return Err(Error::Invalid("內容只在雲端，無法移到資源回收筒"));
    }
    Ok(())
}
// 手輸的根目錄下一層可能是 8.3 短名稱。查目錄項目本名，不列舉其內容。
fn check_root_entry(path: &Path, lookup: impl FnOnce(&Path) -> Result<OsString>) -> Result<()> {
    let first = path
        .ancestors()
        .find(|p| p.parent().is_some_and(|q| q.parent().is_none()))
        .ok_or(Error::Protected)?;
    if lookup(first)?.eq_ignore_ascii_case(std::ffi::OsStr::new("$RECYCLE.BIN")) {
        return Err(Error::Protected);
    }
    Ok(())
}
fn preflight(env: &impl Environment, path: &Path) -> Result<PathBuf> {
    let normal = ordinary(path)?;
    let full = exact(&normal)?;
    if !paths::is_local(&full) {
        return Err(Error::Offline);
    }
    check_root_entry(&full, entry_name)?;
    for p in full
        .ancestors()
        .filter(|p| p.parent().is_some())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        local_content(env, p)?;
        if fs::symlink_metadata(p)?.file_type().is_symlink() {
            return Err(Error::Link);
        }
    }
    Ok(normal)
}

fn size_under(env: &impl Environment, path: &Path, held: &File, limit: u64) -> Result<u64> {
    // 來源已有 DELETE 控制代碼，重用它。走訪時各層保持開啟，避免跟進被替換的連結。
    let meta = held.metadata()?;
    let mut total = meta.len();
    if total >= limit {
        return Err(TOO_LARGE);
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let child = entry?.path();
            ordinary(&child)?;
            local_content(env, &child)?;
            let meta = fs::symlink_metadata(&child)?;
            let size = if meta.is_dir() && !meta.file_type().is_symlink() {
                let dir = open(&child, FILE_LIST_DIRECTORY.0)?;
                key(&dir, true)?;
                size_under(env, &child, &dir, limit - total)?
            } else {
                meta.len()
            };
            total = total.checked_add(size).ok_or(TOO_LARGE)?;
            if total >= limit {
                return Err(TOO_LARGE);
            }
        }
    }
    Ok(total)
}

fn record(path: &Path, size: u64, time: u64) -> Vec<u8> {
    let words = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut b = Vec::new();
    for n in [2, size, time] {
        b.extend(n.to_le_bytes())
    }
    b.extend((words.len() as u32).to_le_bytes());
    for c in words {
        b.extend(c.to_le_bytes())
    }
    b
}

fn now() -> u64 {
    // SAFETY: 只讀取系統 UTC 時間。
    let t = unsafe { GetSystemTimeAsFileTime() };
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

fn info_file(path: &Path, create: bool) -> Result<File> {
    Ok(OpenOptions::new()
        .access_mode(
            DELETE.0
                | FILE_READ_ATTRIBUTES.0
                | if create {
                    FILE_GENERIC_WRITE.0
                } else {
                    FILE_GENERIC_READ.0
                },
        )
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .share_mode(FILE_SHARE_READ.0)
        .write(create)
        .create_new(create)
        .open(path)?)
}

/// 僅傳入本次獨占新建的紀錄，或已核對身分和原路徑的同組紀錄。
fn remove_info(info: &File) -> Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: 同一控制代碼仍由呼叫端持有，結構大小與資訊類型相符。
    unsafe {
        SetFileInformationByHandle(
            HANDLE(info.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
    .map_err(win)
}

fn cleanup(receipt: &Receipt, original: &Path) -> Result<()> {
    let r = &receipt.recycled.path;
    let suffix = r
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("$R"))
        .ok_or(Error::Changed)?;
    let i = info_file(&r.with_file_name(format!("$I{suffix}")), false)?;
    if key(&i, false)? != receipt.info_key {
        return Err(Error::Changed);
    }
    let expected = record(original, 0, 0);
    let mut data = Vec::new();
    (&i).take(expected.len() as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() != expected.len() || data[..8] != expected[..8] || data[24..] != expected[24..] {
        return Err(Error::Changed);
    }
    remove_info(&i)
}

fn verify(file: &File, path: &Path, expected: &Item) -> Result<Key> {
    let id = key(file, expected.folder)?;
    // 同名重用可能改變建立時間，仍須是同一磁碟、同一檔案，且路徑與控制代碼完全相符。
    if (id.0, id.1) != (expected.key.0, expected.key.1) {
        return Err(Error::Changed);
    }
    let found = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
        .open(path)?;
    if key(&found, expected.folder)? != id {
        return Err(Error::Changed);
    }
    Ok(id)
}

fn vacant(path: &Path) -> Result<()> {
    match entry_name(path) {
        Err(Error::Missing) => Ok(()),
        Ok(_) => Err(Error::Exists),
        Err(e) => Err(e),
    }
}

struct CheckedBin {
    path: PathBuf,
    limit: u64,
    _parents: Vec<File>,
    _directory: File,
}
impl<E: Environment> Bin<E> {
    fn checked_bin(&self, original: &Path, id: Key) -> Result<CheckedBin> {
        let root = original.ancestors().last().ok_or(UNSAFE_NAME)?;
        let bin = exact(&self.0.location(root)?)?;
        let _bin_lock = parents(&bin).map_err(|e| if e == Error::Missing { NO_BIN } else { e })?;
        let directory = open(
            &bin,
            (FILE_LIST_DIRECTORY | windows::Win32::Storage::FileSystem::READ_CONTROL).0,
        )?;
        let bin_key = key(&directory, true)?;
        if bin_key.0 != id.0 || bin_key == id {
            return Err(Error::Protected);
        }
        self.0.authorize(&directory)?;
        let limit = self.0.limit(root)?;
        Ok(CheckedBin {
            path: bin,
            limit,
            _parents: _bin_lock,
            _directory: directory,
        })
    }
}
impl<E: Environment> Recycler for Bin<E> {
    fn check_size(&self, item: &Item, size: u64) -> Result<()> {
        let bin = self.checked_bin(&ordinary(&item.path)?, item.key)?;
        if size >= bin.limit {
            Err(TOO_LARGE)
        } else {
            Ok(())
        }
    }
    fn inspect(&self, path: &Path, folder: bool) -> Result<Item> {
        preflight(&self.0, path)?;
        Local.inspect(path, folder)
    }
    fn notify(&self) {
        self.0.notify()
    }
    fn recycle_checked(
        &self,
        item: &Item,
        verify_before: &mut dyn FnMut(&File) -> Result<()>,
    ) -> Result<Receipt> {
        let original = preflight(&self.0, &item.path)?;
        let source = checked(&item.path, item.folder, Some(item.key))?;
        let checked_bin = self.checked_bin(&original, source.id)?;
        let bin = &checked_bin.path;
        let limit = checked_bin.limit;
        let size = size_under(&self.0, &exact(&item.path)?, &source.file, limit)?;
        #[cfg(test)]
        self.0.at("checked")?;
        let ext = original
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        if ext.encode_utf16().count() + 8 > 255 {
            return Err(Error::Invalid("副檔名太長，無法在回收筒命名"));
        }
        for _ in 0..32 {
            let suffix = format!("{}{ext}", self.0.suffix()?);
            let r = bin.join(format!("$R{suffix}"));
            let i = bin.join(format!("$I{suffix}"));
            match vacant(&r) {
                Err(Error::Exists) => continue,
                other => other?,
            }
            let mut info = match info_file(&i, true) {
                Err(Error::Exists) => continue,
                x => x?,
            };
            let moved = (|| {
                let info_key = key(&info, false)?;
                #[cfg(test)]
                self.0.at("write")?;
                // 不逐項強制寫入磁碟，傳統硬碟每次約需 80 毫秒。程式中斷時紀錄仍在系統快取，
                // 只有斷電可能遺失紀錄，此時項目內容仍完整留在 $R。
                info.write_all(&record(&original, size, now()))?;
                #[cfg(test)]
                self.0.at("rename")?;
                vacant(&r)?;
                if !item.folder {
                    guard_links(&source.file, &item.path, &r)?;
                }
                verify_before(&source.file)?;
                rename_handle(&source.file, &r, item.folder)?;
                Ok(info_key)
            })();
            let info_key = match moved {
                Ok(k) => k,
                Err(error) => {
                    if remove_info(&info).is_err() {
                        return Err(Error::Other(format!("{error}，未能清除本次回收紀錄")));
                    }
                    if error == Error::Exists {
                        continue;
                    }
                    if matches!(
                        verify(&source.file, &exact(&item.path)?, item),
                        Err(Error::Missing | Error::Changed)
                    ) {
                        return Err(Error::Changed);
                    }
                    return Err(error);
                }
            };
            #[cfg(test)]
            self.0.at("verify").map_err(|_| Error::UnverifiedMove)?;
            let id = verify(&source.file, &r, item).map_err(|_| Error::UnverifiedMove)?;
            return Ok(Receipt {
                original: item.clone(),
                recycled: Item {
                    path: r,
                    proof: None,
                    key: id,
                    folder: item.folder,
                },
                info_key,
            });
        }
        Err(Error::Invalid("無法取得未使用的回收名稱"))
    }

    fn restore(&self, receipt: &Receipt) -> Result<Item> {
        let item = &receipt.original;
        let normal = ordinary(&item.path)?;
        let destination = exact(&normal)?;
        let stored = &receipt.recycled;
        let source = checked(&stored.path, stored.folder, Some(stored.key))?;
        let _held = parents(destination.parent().ok_or(Error::Protected)?).map_err(|e| {
            if e == Error::Missing {
                Error::MissingParent
            } else {
                e
            }
        })?;
        vacant(&destination)?;
        if !item.folder {
            guard_links(&source.file, &stored.path, &destination)?;
        }
        rename_handle(&source.file, &destination, item.folder)?;
        let id = key(&source.file, item.folder)?;
        let _ = cleanup(receipt, &normal);
        Ok(Item {
            path: item.path.clone(),
            proof: None,
            key: id,
            folder: item.folder,
        })
    }
}
