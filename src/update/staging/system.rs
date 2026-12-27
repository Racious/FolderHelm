//! 以控制代碼操作檔案的 Windows 呼叫。

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    marker::PhantomData,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{
            ERROR_SHARING_VIOLATION, GENERIC_READ, HANDLE, HLOCAL, LocalFree, WAIT_ABANDONED,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_DISPOSITION_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES,
            FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo,
            FileDispositionInfo, FileIdInfo, GetFileInformationByHandle,
            GetFileInformationByHandleEx, GetFinalPathNameByHandleW, ReOpenFile,
            SetFileInformationByHandle,
        },
        System::Com::CoTaskMemFree,
        System::Threading::{
            CreateMutexW, GetCurrentThread, ReleaseMutex, SetThreadPriority,
            THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END, WaitForSingleObject,
        },
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
    },
    core::{GUID, HSTRING},
};

/// Windows 路徑的長度上限。
const PATH_BUFFER: usize = 32_768;

/// 磁碟區與檔案識別碼。檔案仍有控制代碼開著時，不會有其他檔案與它相同。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    volume: u64,
    id: [u8; 16],
}

pub struct Details {
    pub identity: FileIdentity,
    pub links: u32,
    pub size: u64,
    /// 建立時間，以 1601 年起的 100 奈秒為單位。
    pub created: u64,
    attributes: u32,
}

impl Details {
    pub fn read(file: &File) -> io::Result<Self> {
        let handle = HANDLE(file.as_raw_handle());
        let mut basic = BY_HANDLE_FILE_INFORMATION::default();
        let mut id = FILE_ID_INFO::default();
        // SAFETY: handle 在 file 存活期間有效；輸出緩衝區的大小與型別相符。
        unsafe {
            GetFileInformationByHandle(handle, &mut basic)?;
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )?;
        }
        Ok(Self {
            identity: FileIdentity {
                volume: id.VolumeSerialNumber,
                id: id.FileId.Identifier,
            },
            links: basic.nNumberOfLinks,
            size: u64::from(basic.nFileSizeHigh) << 32 | u64::from(basic.nFileSizeLow),
            created: u64::from(basic.ftCreationTime.dwHighDateTime) << 32
                | u64::from(basic.ftCreationTime.dwLowDateTime),
            attributes: basic.dwFileAttributes,
        })
    }

    fn has(&self, attribute: FILE_FLAGS_AND_ATTRIBUTES) -> bool {
        self.attributes & attribute.0 != 0
    }

    pub fn is_plain_file(&self) -> bool {
        !self.has(FILE_ATTRIBUTE_REPARSE_POINT) && !self.has(FILE_ATTRIBUTE_DIRECTORY)
    }

    pub fn is_plain_folder(&self) -> bool {
        !self.has(FILE_ATTRIBUTE_REPARSE_POINT) && self.has(FILE_ATTRIBUTE_DIRECTORY)
    }
}

/// 開啟資料夾並禁止改名與刪除。仍允許在其中新增、改名檔案，不影響更新偏好的儲存。
pub fn hold_folder(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
}

/// 只在沒有同名項目時建立，不跟隨連結。
pub fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

/// 開啟或建立不與任何人共用的檔案。已有人開啟時失敗。
pub fn open_exclusive(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
}

/// 其他程式正以不相容的方式使用檔案。
pub fn is_in_use(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32)
}

/// 對同一個檔案另開控制代碼，不經過路徑。
fn reopen(file: &File, access: u32, share: FILE_SHARE_MODE) -> io::Result<File> {
    // SAFETY: 原控制代碼在呼叫期間有效；成功時傳回的控制代碼只由新的 File 擁有。
    unsafe {
        let handle = ReOpenFile(
            HANDLE(file.as_raw_handle()),
            access,
            share,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        Ok(File::from_raw_handle(handle.0))
    }
}

const SHARE_ALL: FILE_SHARE_MODE =
    FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0);

pub fn reopen_for_attributes(file: &File) -> io::Result<File> {
    reopen(file, FILE_READ_ATTRIBUTES.0, SHARE_ALL)
}

/// 唯讀，且只分享讀取。還有人握有寫入或刪除權時會失敗。
pub fn reopen_locked(file: &File) -> io::Result<File> {
    reopen(file, GENERIC_READ.0, FILE_SHARE_READ)
}

/// 獨占開啟既有的項目，供核對後刪除。不建立、不跟隨連結；只要有人正在讀寫就會失敗。
///
/// 資料夾與連結也能開啟，由呼叫端依屬性拒絕。
pub fn open_for_removal(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(GENERIC_READ.0 | DELETE.0)
        .share_mode(0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
}

/// 建立、寫入、讀取與變更時間中最晚的一個。任何一個無法辨識時為 `None`。
pub fn last_activity(file: &File) -> io::Result<Option<SystemTime>> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: 控制代碼在 file 存活期間有效；輸出緩衝區的大小與型別相符。
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )?;
    }
    Ok(system_time([
        info.CreationTime,
        info.LastWriteTime,
        info.LastAccessTime,
        info.ChangeTime,
    ]))
}

/// 四個時間中最晚的一個。以 1601 年起的 100 奈秒為單位；檔案系統沒有記錄時為 0。
pub fn system_time(times: [i64; 4]) -> Option<SystemTime> {
    const TO_UNIX_EPOCH: Duration = Duration::from_secs(11_644_473_600);
    if times.iter().any(|&time| time <= 0) {
        return None;
    }
    let ticks = times.into_iter().max()? as u64;
    let since = Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100);
    SystemTime::UNIX_EPOCH
        .checked_sub(TO_UNIX_EPOCH)?
        .checked_add(since)
}

/// 刪除控制代碼所指的檔案。
pub fn delete(file: &File) -> io::Result<()> {
    dispose(&reopen(file, DELETE.0, SHARE_ALL)?)
}

/// 以這個控制代碼本身刪除檔案，關閉後生效。控制代碼必須具有刪除權。
pub fn dispose(target: &File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: 控制代碼在 target 存活期間有效；輸入緩衝區的大小與型別相符。
    unsafe {
        SetFileInformationByHandle(
            HANDLE(target.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )?;
    }
    Ok(())
}

/// 以目前使用者的 DPAPI 保護內容。只有同一個帳戶、以相同的 `purpose` 才能還原。
pub fn protect(plain: &[u8], purpose: &[u8]) -> io::Result<Vec<u8>> {
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 輸入在呼叫期間有效，函式不會寫入；成功時輸出由 take_blob 讀完並釋放。
    unsafe {
        CryptProtectData(
            &blob(plain)?,
            None,
            Some(&blob(purpose)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        Ok(take_blob(output))
    }
}

/// 還原 [`protect`] 的內容。任何更動都會失敗。
pub fn unprotect(sealed: &[u8], purpose: &[u8]) -> io::Result<Vec<u8>> {
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 同 protect。
    unsafe {
        CryptUnprotectData(
            &blob(sealed)?,
            None,
            Some(&blob(purpose)?),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
        Ok(take_blob(output))
    }
}

/// 只供輸入使用；結果不可活得比 `bytes` 久。
fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(io::Error::other)?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// 複製系統配置的內容後釋放。
///
/// # Safety
/// `output` 必須來自成功的 DPAPI 呼叫，而且只能傳入一次。
unsafe fn take_blob(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if output.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: 由呼叫端保證指標與長度有效，而且尚未釋放。
    unsafe {
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        bytes
    }
}

/// 跨程序的互斥，以資料夾的檔案識別碼命名，不在磁碟上留下檔案。
///
/// 持有者結束後由系統釋放。只能由取得它的執行緒放開，因此不可跨執行緒傳遞。
pub struct FolderLock {
    mutex: OwnedHandle,
    _thread: PhantomData<*const ()>,
}

impl FolderLock {
    /// 最多等待 `limit`；逾時為 `None`。
    pub fn acquire(folder: &File, limit: Duration) -> io::Result<Option<Self>> {
        let FileIdentity { volume, id } = Details::read(folder)?.identity;
        let id = u128::from_le_bytes(id);
        let name = HSTRING::from(format!(r"Global\FolderHelm-{volume:016x}-{id:032x}"));
        let limit = limit.as_millis().try_into().map_err(io::Error::other)?;
        // SAFETY: 名稱在呼叫期間有效；成功時取得的控制代碼只由 OwnedHandle 關閉。
        let (mutex, waited) = unsafe {
            let mutex = CreateMutexW(None, false, &name)?;
            let owned = OwnedHandle::from_raw_handle(mutex.0);
            (owned, WaitForSingleObject(mutex, limit))
        };
        match waited {
            // 前一個持有者中途結束：內容每次都重新核對，可以照常使用。
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Self {
                mutex,
                _thread: PhantomData,
            })),
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for FolderLock {
    fn drop(&mut self) {
        // SAFETY: 由目前的執行緒持有，控制代碼仍有效。
        let _ = unsafe { ReleaseMutex(HANDLE(self.mutex.as_raw_handle())) };
    }
}

/// 持有期間，目前執行緒的運算與磁碟讀寫都讓其他工作優先。持有時不可取得鎖。
pub struct LowPriority;

impl LowPriority {
    /// 系統拒絕時維持原本的優先順序。
    pub fn begin() -> Option<Self> {
        // SAFETY: 只影響目前的執行緒。
        let begun = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        begun.is_ok().then_some(Self)
    }
}

impl Drop for LowPriority {
    fn drop(&mut self) {
        // SAFETY: 只影響目前的執行緒。
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
    }
}

/// 系統回報的實際路徑。
pub fn actual_path(file: &File) -> io::Result<Vec<u16>> {
    let mut buffer = vec![0u16; PATH_BUFFER];
    // SAFETY: 控制代碼在 file 存活期間有效；緩衝區長度由 slice 帶入。
    let length = unsafe {
        GetFinalPathNameByHandleW(
            HANDLE(file.as_raw_handle()),
            &mut buffer,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= buffer.len() {
        return Err(io::Error::other("檔案路徑過長"));
    }
    buffer.truncate(length);
    Ok(buffer)
}

/// `path` 是否正好是 `folder` 之下名為 `name` 的項目。
pub fn is_child(path: &[u16], folder: &[u16], name: &OsStr) -> bool {
    let rest = path
        .strip_prefix(folder)
        .and_then(|rest| rest.strip_prefix(&[u16::from(b'\\')]));
    rest.is_some_and(|rest| rest.iter().copied().eq(name.encode_wide()))
}

/// 只看該項目本身，不跟隨。包含所有類型的重解析點。
pub fn is_reparse_point(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// 每次不同的檔名片段。
pub fn random_name() -> io::Result<String> {
    Ok(format!("{:032x}", GUID::new()?.to_u128()))
}

pub fn local_app_data() -> io::Result<PathBuf> {
    // SAFETY: 成功時回傳的緩衝區由本函式讀完後釋放一次。
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, None)?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Ok(path)
    }
}
