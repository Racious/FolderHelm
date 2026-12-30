//! 與 Windows 往來：辨識檔案，以及交給使用者的預設程式。

use std::{
    ffi::{OsStr, OsString, c_void},
    fs::{File, OpenOptions},
    mem,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    thread,
};

use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION,
            ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, HANDLE,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_READ_ATTRIBUTES, FileAttributeTagInfo,
            FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        },
        System::{
            Com::{
                COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
            },
            SystemServices::{
                IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK, IO_REPARSE_TAG_DEDUP,
            },
        },
        UI::Shell::{
            AssocIsDangerous, Common::ITEMIDLIST, GPFIDL_DEFAULT, ILCreateFromPathW, ILFree,
            SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
            SHGetPathFromIDListEx, SHOpenFolderAndSelectItems, ShellExecuteExW,
        },
    },
    core::{HSTRING, PCWSTR},
};

use super::{Identity, OpenError, Opener, RevealTarget, Target};
use crate::enumerate::CancelToken;
use crate::paths;

/// 一般的視窗顯示方式。常數所在的模組不需要為此啟用。
const SW_SHOWNORMAL: i32 = 1;

fn query<T: Default>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> windows::core::Result<T> {
    let mut value = T::default();
    // SAFETY: 控制代碼在呼叫期間有效；緩衝區與大小都來自 `value`。
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            class,
            (&raw mut value).cast::<c_void>(),
            mem::size_of::<T>() as u32,
        )?;
    }
    Ok(value)
}

/// 只查詢屬性，不讀取內容，也不跟隨連結。
pub(super) fn identify(path: &Path) -> Result<Identity, OpenError> {
    identify_kind(path, false)
}

pub(super) fn identify_kind(path: &Path, folder: bool) -> Result<Identity, OpenError> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
        .open(path)?;
    identify_handle(&file, folder)
}

pub(super) fn identify_handle(file: &File, folder: bool) -> Result<Identity, OpenError> {
    let metadata = file.metadata()?;
    let attributes = metadata.file_attributes();
    if (attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0) != folder || (!folder && !metadata.is_file())
    {
        return Err(if metadata.is_symlink() {
            OpenError::Redirected
        } else {
            OpenError::NotAFile
        });
    }
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        let tag = query::<FILE_ATTRIBUTE_TAG_INFO>(file, FileAttributeTagInfo)
            .map_err(open_error)?
            .ReparseTag;
        // 雲端同步與重複資料刪除只改變內容的存放方式，檔案仍是這一個。
        if tag & !IO_REPARSE_TAG_CLOUD_MASK != IO_REPARSE_TAG_CLOUD && tag != IO_REPARSE_TAG_DEDUP {
            return Err(OpenError::Redirected);
        }
    }
    let (volume, id) = match query::<FILE_ID_INFO>(file, FileIdInfo) {
        Ok(info) => (
            info.VolumeSerialNumber,
            u128::from_le_bytes(info.FileId.Identifier),
        ),
        // FAT 等檔案系統沒有 128 位元的識別碼。
        Err(_) => {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: 控制代碼在呼叫期間有效，`info` 可寫入。
            unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
                .map_err(open_error)?;
            let id = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
            (info.dwVolumeSerialNumber.into(), id.into())
        }
    };
    Ok(Identity {
        volume,
        file: id,
        size: metadata.file_size(),
        created: metadata.creation_time(),
        written: metadata.last_write_time(),
    })
}

fn open_error(error: windows::core::Error) -> OpenError {
    let code = error.code();
    for (known, result) in [
        (ERROR_FILE_NOT_FOUND, OpenError::NotFound),
        (ERROR_PATH_NOT_FOUND, OpenError::NotFound),
        (ERROR_ACCESS_DENIED, OpenError::AccessDenied),
        (ERROR_NO_ASSOCIATION, OpenError::NoProgram),
        (ERROR_CANCELLED, OpenError::Declined),
        (ERROR_SHARING_VIOLATION, OpenError::InUse),
    ] {
        if code == known.to_hresult() {
            return result;
        }
    }
    OpenError::Other(error.message())
}

/// 系統對某個檔案的識別資料。以此交付，系統不會再解讀文字路徑，
/// 例如把沒有副檔名的 `foo` 補成旁邊的 `foo.exe`。
struct Item(*mut ITEMIDLIST);

impl Item {
    fn new(path: &Path) -> Result<Self, OpenError> {
        // SAFETY: 參數是以零結尾的字串，在呼叫期間有效。
        let item = Self(unsafe { ILCreateFromPathW(&HSTRING::from(path)) });
        if item.0.is_null() {
            return Err(OpenError::Ambiguous);
        }
        Ok(item)
    }

    fn path(&self) -> Option<PathBuf> {
        let mut buffer = [0; super::MAX_PATH];
        // SAFETY: `self.0` 是有效的識別資料；長度由緩衝區決定。
        unsafe { SHGetPathFromIDListEx(self.0, &mut buffer, GPFIDL_DEFAULT) }
            .as_bool()
            .then(|| {
                let end = buffer.iter().position(|&unit| unit == 0);
                OsString::from_wide(&buffer[..end.unwrap_or(buffer.len())]).into()
            })
    }

    /// 取得識別資料，並由它反查路徑，確認系統認定的就是同一個檔案。
    fn of(path: &Path, identity: &Identity) -> Result<Self, OpenError> {
        let item = Self::new(path)?;
        let found = item.path().ok_or(OpenError::Ambiguous)?;
        if found.file_name() != path.file_name() {
            return Err(OpenError::Ambiguous);
        }
        if identify(&paths::exact(&found)?)? != *identity {
            return Err(OpenError::Changed);
        }
        Ok(item)
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: 由 `ILCreateFromPathW` 配置，只釋放一次；允許空值。
        unsafe { ILFree(Some(self.0)) };
    }
}

/// 殼層擴充可能需要單執行緒的 COM 環境。
struct Apartment;

impl Apartment {
    fn new() -> Result<Self, OpenError> {
        // SAFETY: 由 `Drop` 在同一執行緒配對釋放。
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(open_error)?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 與 `new` 成功的初始化配對。
        unsafe { CoUninitialize() };
    }
}

pub(super) struct System;

impl Opener for System {
    fn is_dangerous(&self, extension: &OsStr) -> bool {
        let extension: Vec<u16> = extension.encode_wide().chain([0]).collect();
        // SAFETY: 參數是以零結尾的字串，在呼叫期間有效。
        unsafe { AssocIsDangerous(PCWSTR(extension.as_ptr())) }.as_bool()
    }

    fn reveal(&self, target: &RevealTarget, cancel: &CancelToken) -> Result<(), OpenError> {
        thread::scope(|scope| {
            thread::Builder::new()
                .spawn_scoped(scope, || {
                    let _apartment = Apartment::new()?;
                    let item = selection(target)?;
                    if cancel.is_cancelled() {
                        return Ok(());
                    }
                    // SAFETY: 傳入有效的絕對 PIDL，子項陣列為空表示在上一層選取該項目本身。
                    unsafe { SHOpenFolderAndSelectItems(item.0, None, 0) }.map_err(open_error)
                })?
                .join()
                .unwrap_or_else(|_| Err(OpenError::Other("定位時發生未預期的錯誤".into())))
        })
    }

    fn launch(&self, target: &Target) -> Result<(), OpenError> {
        // 專用執行緒才能確定 COM 環境，也不影響共用的背景執行緒。
        thread::scope(|scope| {
            scope
                .spawn(|| execute(target))
                .join()
                .unwrap_or_else(|_| Err(OpenError::Other("處理時發生未預期的錯誤".into())))
        })
    }
}

fn selection(target: &RevealTarget) -> Result<Item, OpenError> {
    let item = Item::new(target.path())?;
    let found = item.path().ok_or(OpenError::Ambiguous)?;
    if found.file_name() != target.path.file_name() {
        return Err(OpenError::Ambiguous);
    }
    if super::inspect_kind(&found, target.folder)?.1 != target.identity {
        return Err(OpenError::Changed);
    }
    // 殼層會展開上層的 8.3 短名。另核對父目錄，不能只憑檔案識別碼接受其他目錄的硬連結。
    if found.parent() != target.path.parent() {
        let parent_id = |path: &Path| -> Result<_, OpenError> {
            let parent = path.parent().ok_or(OpenError::Ambiguous)?;
            let id = super::inspect_kind(parent, true)?.1;
            Ok((id.volume, id.file))
        };
        if parent_id(&found)? != parent_id(target.path())? {
            return Err(OpenError::Ambiguous);
        }
    }
    Ok(item)
}

/// 使用預設動作，不帶參數、不要求提權，也不略過系統的安全性提示。
fn execute(target: &Target) -> Result<(), OpenError> {
    let _apartment = Apartment::new()?;
    let item = Item::of(&target.path, &target.identity)?;
    // 與檔案總管相同，以檔案所在的資料夾為工作目錄；否則會沿用 FolderHelm 的安裝目錄，妨礙更新。
    let folder = HSTRING::from(target.path.parent().ok_or(OpenError::NotAFile)?);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // 這個執行緒沒有訊息迴圈，隨後就結束，因此必須等候完成。錯誤由 FolderHelm 顯示。
        fMask: SEE_MASK_IDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL,
        lpIDList: item.0.cast(),
        ..Default::default()
    };
    // SAFETY: 結構中的指標在呼叫期間都有效，其餘欄位為零。
    unsafe { ShellExecuteExW(&mut info) }.map_err(open_error)
}

/// 只驗證交付前的準備，不呼叫 `execute` 或 `launch`。
#[cfg(test)]
mod tests {
    use std::fs;

    use windows::Win32::Foundation::{ERROR_DDE_FAIL, WIN32_ERROR};

    use super::*;

    fn sample(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("folderhelm-open-{name}-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn menu_selection_preflight() {
        let root = sample("menu");
        struct Sample(PathBuf);
        impl Drop for Sample {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let _sample = Sample(root.clone());
        let file = root.join("中文 空格 & %TEMP%,e\u{301}😀.txt");
        fs::write(&file, b"").unwrap();
        let _apartment = Apartment::new().unwrap();
        for (path, folder) in [(&root, true), (&file, false)] {
            let (plain, identity) = super::super::inspect_kind(path, folder).unwrap();
            assert!(super::super::inspect_kind(path, !folder).is_err());
            let target = RevealTarget {
                path: plain,
                folder,
                identity,
            };
            let found = selection(&target).unwrap().path().unwrap();
            assert_eq!(found.file_name(), target.path().file_name());
            assert_eq!(
                fs::canonicalize(found).unwrap(),
                fs::canonicalize(path).unwrap()
            );
            if !folder {
                fs::remove_file(path).unwrap();
                assert!(selection(&target).is_err());
            }
        }
    }

    #[test]
    fn items_refer_to_the_same_file() {
        let _apartment = Apartment::new().unwrap();
        let root = sample("識別");
        let unpaired = OsString::from_wide(&[0x61, 0xd800, 0x2e, 0x74, 0x78, 0x74]);
        let names = [
            "foo",
            "foo.exe",
            "相片 & 100%.png",
            "%TEMP%",
            "a,b.txt",
            "x.lnk",
        ];
        for name in names.iter().map(OsString::from).chain([unpaired]) {
            let path = root.join(&name);
            fs::write(&path, b"").unwrap();
            let identity = identify(&path).unwrap();
            let item = Item::of(&path, &identity).unwrap();
            assert_eq!(item.path().unwrap().file_name(), Some(name.as_os_str()));
        }
        // `foo` 消失後，不得改為旁邊的 `foo.exe`。
        let foo = root.join("foo");
        let identity = identify(&foo).unwrap();
        fs::remove_file(&foo).unwrap();
        assert!(Item::of(&foo, &identity).is_err());
        fs::write(&foo, b"other").unwrap();
        assert_eq!(Item::of(&foo, &identity).err(), Some(OpenError::Changed));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn windows_flags_programs_but_not_documents() {
        for (extension, expected) in [(".exe", true), (".EXE", true), (".lnk", true)]
            .into_iter()
            .chain([".txt", ".png", ".pdf"].map(|extension| (extension, false)))
        {
            assert_eq!(
                System.is_dangerous(extension.as_ref()),
                expected,
                "{extension}"
            );
        }
    }

    #[test]
    fn windows_errors_have_readable_reasons() {
        let error = |code: WIN32_ERROR| open_error(code.to_hresult().into());
        assert_eq!(error(ERROR_NO_ASSOCIATION), OpenError::NoProgram);
        assert_eq!(error(ERROR_CANCELLED), OpenError::Declined);
        assert_eq!(error(ERROR_ACCESS_DENIED), OpenError::AccessDenied);
        assert_eq!(error(ERROR_FILE_NOT_FOUND), OpenError::NotFound);
        assert!(matches!(error(ERROR_DDE_FAIL), OpenError::Other(text) if !text.is_empty()));
    }
}
