//! 只讀取確定留在本機、不必連線或下載的一般檔案。

use std::{
    ffi::{OsString, c_void},
    fs::{File, OpenOptions},
    io::{self, Read},
    mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
        FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_NAME_OPENED, FILE_TYPE_DISK, FileBasicInfo,
        FileIdInfo, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType,
        GetFinalPathNameByHandleW, WIN32_FIND_DATAW,
    },
};
use windows::core::HSTRING;

use super::{Failure, MAX_FILE_BYTES, Version};
use crate::{enumerate::CancelToken, paths};

/// 路徑中的任何一層出現一項就停下：裝置、連結與其他重解析點，以及內容不在本機的項目。
const REFUSED: u32 = FILE_ATTRIBUTE_DEVICE.0
    | FILE_ATTRIBUTE_REPARSE_POINT.0
    | FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;
/// 要讀取的檔案本身另外不能是資料夾。
const REFUSED_FILE: u32 = REFUSED | FILE_ATTRIBUTE_DIRECTORY.0;

/// 由開啟中的檔案取得的事實，不受之後的改名或替換影響。
pub(super) struct Facts {
    pub attributes: u32,
    /// 磁碟上的檔案，不是管線或裝置。
    pub on_disk: bool,
    /// 系統實際開啟的位置。
    pub path: PathBuf,
    pub version: Version,
}

/// 磁碟的操作。測試以替身確認拒絕時沒有讀取內容。
pub(super) trait Disk {
    type File: Read;
    /// 開啟之前，確認整條路徑留在本機並取得屬性。不開啟內容，也不跟隨連結。
    fn attributes(&self, path: &Path) -> Result<u32, Failure>;
    fn open(&self, path: &Path) -> Result<Self::File, Failure>;
    fn facts(&self, file: &Self::File) -> Result<Facts, Failure>;
}

/// 讀取整個檔案；版本與 `known` 相同時回傳 `None`，不讀取內容。
pub(super) fn read<D: Disk>(
    disk: &D,
    path: &Path,
    known: Option<Version>,
    cancel: &CancelToken,
) -> Result<Option<(Version, Vec<u8>)>, Failure> {
    let path = paths::exact(path).map_err(|_| Failure::NotLocalFile)?;
    if disk.attributes(&path)? & REFUSED_FILE != 0 {
        return Err(Failure::NotLocalFile);
    }
    let mut file = disk.open(&path)?;
    // 檢查之後路徑可能已被換掉，因此以開啟中的檔案再確認一次。
    let facts = disk.facts(&file)?;
    if facts.attributes & REFUSED_FILE != 0 || !facts.on_disk || !same_path(&facts.path, &path) {
        return Err(Failure::NotLocalFile);
    }
    if known == Some(facts.version) {
        return Ok(None);
    }
    if facts.version.size > MAX_FILE_BYTES {
        return Err(Failure::TooLarge);
    }
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let size = facts.version.size as usize;
    // 多留一個位元組，檔案變長時不必擴大緩衝區就能發現。
    let mut bytes = Vec::with_capacity(size + 1);
    (&mut file)
        .take(size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Unreadable)?;
    if bytes.len() != size || disk.facts(&file)?.version != facts.version {
        return Err(Failure::Changed);
    }
    Ok(Some((facts.version, bytes)))
}

/// 除了大小寫，兩個路徑完全相同。經過連結或使用短檔名時不同，一律不讀取。
fn same_path(a: &Path, b: &Path) -> bool {
    let units = |path: &Path| {
        char::decode_utf16(path.as_os_str().encode_wide().collect::<Vec<_>>())
            .map(|unit| match unit {
                Ok(letter) => (letter.to_lowercase().next(), 0),
                Err(error) => (None, error.unpaired_surrogate()),
            })
            .collect::<Vec<_>>()
    };
    units(a) == units(b)
}

/// 由磁碟根目錄往下逐層檢查，回傳最後一層的屬性。
///
/// `look` 查詢一個項目的屬性。遇到不允許的項目或錯誤就結束，不再查詢更深的位置。
pub(super) fn walk(
    path: &Path,
    is_local: impl FnOnce(&Path) -> bool,
    mut look: impl FnMut(&Path) -> io::Result<u32>,
) -> Result<u32, Failure> {
    let mut last = None;
    paths::check_local_with(
        path,
        |_| is_local(path),
        |step| {
            let attributes = look(step)?;
            last = Some(attributes);
            Ok(attributes & REFUSED != 0)
        },
    )
    .map_err(|_| Failure::NotLocalFile)?;
    // 磁碟根目錄不是檔案。
    last.ok_or(Failure::NotLocalFile)
}

/// 由上層資料夾的清單取得一個項目的屬性，不開啟項目本身。
///
/// 「開啟時才下載」的屬性只有清單會回報，而開啟這種項目就可能觸發下載。
pub(super) fn listed_attributes(path: &Path) -> io::Result<u32> {
    // 這些字元不能用於名稱，但查詢清單時會比對到其他項目。
    let wild = |byte: &u8| b"*?<>\"".contains(byte);
    if (path.file_name()).is_none_or(|name| name.as_encoded_bytes().iter().any(wild)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = HSTRING::from(path.as_os_str());
    let mut found = WIN32_FIND_DATAW::default();
    // SAFETY: `path` 以 NUL 結尾，`found` 可寫入且型別與查詢種類相符；取得的控制代碼只關閉一次。
    unsafe {
        let search = FindFirstFileExW(
            &path,
            FindExInfoBasic,
            (&raw mut found).cast(),
            FindExSearchNameMatch,
            None,
            Default::default(),
        )?;
        let _ = FindClose(search);
    }
    Ok(found.dwFileAttributes)
}

pub(super) struct Local;

impl Disk for Local {
    type File = File;

    fn attributes(&self, path: &Path) -> Result<u32, Failure> {
        walk(path, paths::is_local, listed_attributes)
    }

    fn open(&self, path: &Path) -> Result<File, Failure> {
        // 標準函式庫預設允許其他程式同時讀寫、改名與刪除。
        let flags =
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_SEQUENTIAL_SCAN;
        OpenOptions::new()
            .read(true)
            .custom_flags(flags.0)
            .open(path)
            .map_err(|_| Failure::Unreadable)
    }

    fn facts(&self, file: &File) -> Result<Facts, Failure> {
        let handle = HANDLE(file.as_raw_handle());
        let basic: FILE_BASIC_INFO = query(handle, FileBasicInfo)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: 控制代碼在呼叫期間有效，`info` 可寫入。
        unsafe { GetFileInformationByHandle(handle, &mut info) }
            .map_err(|_| Failure::Unreadable)?;
        let join = |high: u32, low: u32| (u64::from(high) << 32) | u64::from(low);
        let (volume, id) = match query::<FILE_ID_INFO>(handle, FileIdInfo) {
            Ok(info) => (
                info.VolumeSerialNumber,
                u128::from_le_bytes(info.FileId.Identifier),
            ),
            // FAT 等檔案系統沒有 128 位元的識別碼。
            Err(_) => (
                info.dwVolumeSerialNumber.into(),
                join(info.nFileIndexHigh, info.nFileIndexLow).into(),
            ),
        };
        Ok(Facts {
            attributes: basic.FileAttributes,
            // SAFETY: 控制代碼在呼叫期間有效。
            on_disk: unsafe { GetFileType(handle) } == FILE_TYPE_DISK,
            path: final_path(handle)?,
            version: Version {
                volume,
                file: id,
                size: join(info.nFileSizeHigh, info.nFileSizeLow),
                created: basic.CreationTime,
                written: basic.LastWriteTime,
                changed: basic.ChangeTime,
            },
        })
    }
}

fn query<T: Default>(handle: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T, Failure> {
    let mut value = T::default();
    // SAFETY: 控制代碼在呼叫期間有效；緩衝區與大小都來自 `value`。
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            (&raw mut value).cast::<c_void>(),
            mem::size_of::<T>() as u32,
        )
    }
    .map_err(|_| Failure::Unreadable)?;
    Ok(value)
}

fn final_path(handle: HANDLE) -> Result<PathBuf, Failure> {
    // 完整格式的路徑最多 32,767 個單位。
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: 控制代碼在呼叫期間有效，長度由 slice 帶入。
    let length = unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_OPENED) };
    match buffer.get(..length as usize) {
        Some(path) if length > 0 => Ok(OsString::from_wide(path).into()),
        _ => Err(Failure::Unreadable),
    }
}
