//! Windows Installer 與檔案身分的唯讀查詢。

use std::{
    ffi::OsString,
    fs, io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{
            ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, ERROR_UNKNOWN_PRODUCT, HANDLE, WIN32_ERROR,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
            FILE_NAME_NORMALIZED, FileIdInfo, GetFileInformationByHandleEx,
            GetFinalPathNameByHandleW,
        },
        System::{
            ApplicationInstallationAndServicing::{
                INSTALLPROPERTY_PRODUCTSTATE, INSTALLPROPERTY_VERSIONSTRING, INSTALLSTATE_ABSENT,
                INSTALLSTATE_BROKEN, INSTALLSTATE_LOCAL, INSTALLSTATE_NOTUSED, INSTALLSTATE_SOURCE,
                INSTALLSTATE_SOURCEABSENT, INSTALLSTATE_UNKNOWN, MSIINSTALLCONTEXT_USERUNMANAGED,
                MsiEnumRelatedProductsW, MsiGetComponentPathExW, MsiGetProductInfoExW,
            },
            Com::CoTaskMemFree,
        },
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use super::{InstallerRecords, Product};

/// 大括號、連字號在內的 GUID 長度，加上結尾的 NUL。
const GUID_BUFFER: usize = 39;
/// Windows 路徑的長度上限。
const PATH_BUFFER: usize = 32_768;
/// 產品狀態「已為這位使用者安裝」；只公告時為 `1`。
const STATE_INSTALLED: &str = "5";

pub struct WindowsInstaller;

impl InstallerRecords for WindowsInstaller {
    fn related_products(&self, upgrade_code: &str) -> io::Result<Vec<String>> {
        let upgrade_code = HSTRING::from(upgrade_code);
        let mut products = Vec::new();
        // 有兩筆就足以判定不明確，不必列完。
        for index in 0..2 {
            let mut buffer = [0u16; GUID_BUFFER];
            // SAFETY: 字串以 NUL 結尾且在呼叫期間存活；緩衝區符合規定的 39 個字元。
            let code = unsafe {
                MsiEnumRelatedProductsW(&upgrade_code, None, index, PWSTR(buffer.as_mut_ptr()))
            };
            match WIN32_ERROR(code) {
                ERROR_SUCCESS => products.push(text(&buffer)?),
                ERROR_NO_MORE_ITEMS => break,
                error => return Err(failure(error)),
            }
        }
        Ok(products)
    }

    fn product(&self, product_code: &str) -> io::Result<Option<Product>> {
        let Some(state) = product_info(product_code, INSTALLPROPERTY_PRODUCTSTATE)? else {
            return Ok(None);
        };
        let version = product_info(product_code, INSTALLPROPERTY_VERSIONSTRING)?;
        Ok(version.map(|version| Product {
            installed: state == STATE_INSTALLED,
            version,
        }))
    }

    fn component(&self, product_code: &str, component: &str) -> io::Result<Option<PathBuf>> {
        let (product_code, component) = (HSTRING::from(product_code), HSTRING::from(component));
        let mut buffer = vec![0u16; PATH_BUFFER];
        let mut length = PATH_BUFFER as u32;
        // SAFETY: 字串以 NUL 結尾且在呼叫期間存活；length 是緩衝區的實際長度。
        // 使用者為 NULL 時只查詢目前的使用者。此函式只查詢登記，不會觸發修復。
        let state = unsafe {
            MsiGetComponentPathExW(
                &product_code,
                &component,
                PCWSTR::null(),
                Some(MSIINSTALLCONTEXT_USERUNMANAGED),
                Some(PWSTR(buffer.as_mut_ptr())),
                Some(&mut length),
            )
        };
        match state {
            INSTALLSTATE_LOCAL => {
                let path = buffer
                    .get(..length as usize)
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| io::Error::other("元件路徑長度不正確"))?;
                Ok(Some(PathBuf::from(OsString::from_wide(path))))
            }
            INSTALLSTATE_ABSENT
            | INSTALLSTATE_BROKEN
            | INSTALLSTATE_NOTUSED
            | INSTALLSTATE_SOURCE
            | INSTALLSTATE_SOURCEABSENT
            | INSTALLSTATE_UNKNOWN => Ok(None),
            other => Err(io::Error::other(format!("元件狀態 {}", other.0))),
        }
    }
}

/// 只查詢安裝給目前使用者的產品；查無此產品時為 `None`。
fn product_info(product_code: &str, property: PCWSTR) -> io::Result<Option<String>> {
    let product_code = HSTRING::from(product_code);
    let mut buffer = [0u16; 64];
    let mut length = buffer.len() as u32;
    // SAFETY: 字串以 NUL 結尾且在呼叫期間存活；length 是緩衝區的實際長度。
    // 內容超過緩衝區時回傳錯誤，不會截斷。
    let code = unsafe {
        MsiGetProductInfoExW(
            &product_code,
            PCWSTR::null(),
            MSIINSTALLCONTEXT_USERUNMANAGED,
            property,
            Some(PWSTR(buffer.as_mut_ptr())),
            Some(&mut length),
        )
    };
    match WIN32_ERROR(code) {
        ERROR_SUCCESS => text(&buffer).map(Some),
        ERROR_UNKNOWN_PRODUCT => Ok(None),
        error => Err(failure(error)),
    }
}

fn failure(error: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(error.0 as i32)
}

fn text(buffer: &[u16]) -> io::Result<String> {
    let length = buffer.iter().position(|&unit| unit == 0);
    String::from_utf16(&buffer[..length.unwrap_or(buffer.len())]).map_err(io::Error::other)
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

/// 只看該項目本身，不跟隨。包含所有類型的重解析點，不只符號連結。
pub fn is_reparse_point(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
}

/// 開啟當下的檔案身分。`path` 是系統回報的實際路徑，用來分辨同一檔案的不同硬連結。
#[derive(Debug, PartialEq, Eq)]
pub struct FileIdentity {
    volume: u64,
    id: [u8; 16],
    path: Vec<u16>,
}

impl FileIdentity {
    pub fn read(path: &Path) -> io::Result<Self> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("不是一般檔案"));
        }
        let handle = HANDLE(file.as_raw_handle());
        let mut info = FILE_ID_INFO::default();
        let mut buffer = vec![0u16; PATH_BUFFER];
        // SAFETY: handle 在 file 存活期間有效；輸出緩衝區的大小與型別相符。
        let length = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )?;
            GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED)
        } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length >= buffer.len() {
            return Err(io::Error::other("檔案路徑過長"));
        }
        buffer.truncate(length);
        Ok(Self {
            volume: info.VolumeSerialNumber,
            id: info.FileId.Identifier,
            path: buffer,
        })
    }
}
