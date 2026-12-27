//! 以 Windows Installer 的唯讀資料庫 API 核對套件內容，不開啟安裝工作階段。
//!
//! 只檢查會影響更新結果的項目，讓日後的版本仍可增加其他檔案；完整的打包規格由
//! `packaging/windows/verify.ps1` 在發行前檢查。

use std::{fmt, io, path::Path};

use windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR},
        System::ApplicationInstallationAndServicing::{
            MSIDBOPEN_READONLY, MSIFILEHASHINFO, MSIHANDLE, MsiCloseHandle, MsiDatabaseOpenViewW,
            MsiGetFileHashW, MsiGetSummaryInformationW, MsiOpenDatabaseW, MsiRecordGetStringW,
            MsiSummaryInfoGetPropertyW, MsiViewExecute, MsiViewFetch,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR},
};

use crate::update::{
    Version,
    installed::{MAIN_COMPONENT, UPGRADE_CODE, product_code},
};

/// 摘要資訊的欄位編號。
const TEMPLATE: u32 = 7;
const WORD_COUNT: u32 = 15;
/// 套件不需要系統管理員權限。
const NO_ELEVATION: i32 = 8;
/// 64 位元元件。
const COMPONENT_64_BIT: i32 = 256;

/// 主程式在套件中的大小與 Windows Installer 檔案雜湊，用來確認安裝結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainFile {
    pub size: u64,
    pub hash: [u32; 4],
}

#[derive(Debug)]
pub enum MsiError {
    /// 不是安裝套件，或內容無法讀取。
    Unreadable(io::Error),
    /// 指出不符的項目。
    Unexpected(&'static str),
}

impl fmt::Display for MsiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => write!(f, "無法讀取安裝套件：{error}"),
            Self::Unexpected(item) => write!(f, "安裝套件的{item}不符，已停止更新。"),
        }
    }
}

impl From<io::Error> for MsiError {
    fn from(error: io::Error) -> Self {
        Self::Unreadable(error)
    }
}

/// 確認套件會把 `version` 的 64 位元主程式只安裝給目前使用者。
///
/// 依路徑開啟，因此呼叫端必須已鎖住檔案。
pub fn inspect(path: &Path, version: Version) -> Result<MainFile, MsiError> {
    let database = Database::open(path)?;
    let expect = |ok: bool, item| ok.then_some(()).ok_or(MsiError::Unexpected(item));

    let (template, flags) = database.summary()?;
    expect(template.starts_with("x64;"), "處理器架構")?;
    expect(flags & NO_ELEVATION != 0, "權限要求")?;

    let property = |name: &str| -> io::Result<Vec<String>> {
        let query = format!("SELECT `Value` FROM `Property` WHERE `Property` = '{name}'");
        Ok(database.rows(&query, 1)?.concat())
    };
    expect(property("ProductName")? == ["FolderHelm"], "產品名稱")?;
    expect(property("ProductVersion")? == [version.to_string()], "版本")?;
    expect(
        property("ProductCode")? == [product_code(version)],
        "產品代碼",
    )?;
    expect(property("UpgradeCode")? == [UPGRADE_CODE], "升級代碼")?;
    let machine = [property("ALLUSERS")?, property("MSIINSTALLPERUSER")?].concat();
    expect(machine.is_empty(), "安裝對象")?;

    let component = database.rows(
        &format!(
            "SELECT `Component`, `Directory_`, `Attributes`, `KeyPath`, `Condition` \
             FROM `Component` WHERE `ComponentId` = '{MAIN_COMPONENT}'"
        ),
        5,
    )?;
    let [component] = &component[..] else {
        return Err(MsiError::Unexpected("主程式元件"));
    };
    let [name, folder, attributes, key, condition] = &component[..] else {
        return Err(MsiError::Unexpected("主程式元件"));
    };
    let plain = attributes.parse() == Ok(COMPONENT_64_BIT) && condition.is_empty();
    expect(plain && is_identifier(key), "主程式元件")?;
    expect(database.is_program_folder(folder)?, "安裝位置")?;

    let file = database.rows(
        &format!("SELECT `Component_`, `FileName`, `FileSize` FROM `File` WHERE `File` = '{key}'"),
        3,
    )?;
    let [file] = &file[..] else {
        return Err(MsiError::Unexpected("主程式檔案"));
    };
    let long_name = file[1].rsplit('|').next();
    expect(
        file[0] == *name && long_name == Some("folderhelm.exe"),
        "主程式檔案",
    )?;
    let hash = database.rows(
        &format!(
            "SELECT `HashPart1`, `HashPart2`, `HashPart3`, `HashPart4` \
             FROM `MsiFileHash` WHERE `File_` = '{key}'"
        ),
        4,
    )?;
    let part = |at: usize| Some(hash.first()?[at].parse::<i32>().ok()? as u32);
    let hash = || Some([part(0)?, part(1)?, part(2)?, part(3)?]);
    match (file[2].parse(), hash()) {
        (Ok(size), Some(hash)) => Ok(MainFile { size, hash }),
        _ => Err(MsiError::Unexpected("主程式檔案")),
    }
}

/// 現有檔案的大小與 Windows Installer 檔案雜湊。依路徑讀取，呼叫端必須已鎖住檔案。
pub fn file(path: &Path) -> io::Result<MainFile> {
    let mut hash = MSIFILEHASHINFO {
        dwFileHashInfoSize: size_of::<MSIFILEHASHINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: 字串以 NUL 結尾；輸出結構的大小已依規定填入。
    check(unsafe { MsiGetFileHashW(&HSTRING::from(path), 0, &mut hash) })?;
    Ok(MainFile {
        size: std::fs::metadata(path)?.len(),
        hash: hash.dwData,
    })
}

/// 主鍵只含一般字元，可以安全放進查詢。
fn is_identifier(text: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.');
    !text.is_empty() && text.bytes().all(allowed)
}

fn check(code: u32) -> io::Result<()> {
    match WIN32_ERROR(code) {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error.0 as i32)),
    }
}

struct Handle(MSIHANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 由 Windows Installer 建立且只在此關閉一次；零值會被忽略。
        unsafe { MsiCloseHandle(self.0) };
    }
}

struct Database(Handle);

impl Database {
    fn open(path: &Path) -> io::Result<Self> {
        let mut database = Handle(MSIHANDLE::default());
        // SAFETY: 路徑以 NUL 結尾；MSIDBOPEN_READONLY 是規定的唯讀代號。
        check(unsafe {
            MsiOpenDatabaseW(&HSTRING::from(path), MSIDBOPEN_READONLY, &mut database.0)
        })?;
        Ok(Self(database))
    }

    fn rows(&self, query: &str, columns: u32) -> io::Result<Vec<Vec<String>>> {
        let mut view = Handle(MSIHANDLE::default());
        // SAFETY: 查詢以 NUL 結尾；所有控制代碼由 Handle 關閉。
        unsafe {
            check(MsiDatabaseOpenViewW(
                self.0.0,
                &HSTRING::from(query),
                &mut view.0,
            ))?;
            check(MsiViewExecute(view.0, MSIHANDLE::default()))?;
        }
        let mut rows = Vec::new();
        loop {
            let mut record = Handle(MSIHANDLE::default());
            // SAFETY: 同上。
            match WIN32_ERROR(unsafe { MsiViewFetch(view.0, &mut record.0) }) {
                ERROR_NO_MORE_ITEMS => return Ok(rows),
                code => check(code.0)?,
            }
            let fields = (1..=columns).map(|field| {
                text(|buffer, length| {
                    // SAFETY: length 是緩衝區的實際長度；內容過長時回傳錯誤，不會截斷。
                    unsafe { MsiRecordGetStringW(record.0, field, Some(buffer), Some(length)) }
                })
            });
            rows.push(fields.collect::<io::Result<_>>()?);
        }
    }

    fn summary(&self) -> io::Result<(String, i32)> {
        let mut summary = Handle(MSIHANDLE::default());
        // SAFETY: 路徑為 NULL 時使用已開啟的資料庫；0 表示不修改。
        check(unsafe { MsiGetSummaryInformationW(self.0.0, PCWSTR::null(), 0, &mut summary.0) })?;
        let (mut kind, mut value) = (0, 0);
        let template = text(|buffer, length| {
            // SAFETY: 輸出參數在呼叫期間存活；length 是緩衝區的實際長度。
            unsafe {
                MsiSummaryInfoGetPropertyW(
                    summary.0,
                    TEMPLATE,
                    &mut kind,
                    &mut value,
                    None,
                    Some(buffer),
                    Some(length),
                )
            }
        })?;
        // SAFETY: 同上；數值欄位不需要文字緩衝區。
        check(unsafe {
            MsiSummaryInfoGetPropertyW(
                summary.0, WORD_COUNT, &mut kind, &mut value, None, None, None,
            )
        })?;
        Ok((template, value))
    }

    /// 資料夾是否為 `LocalAppData\Programs\FolderHelm`。
    fn is_program_folder(&self, folder: &str) -> io::Result<bool> {
        let mut folder = folder.to_string();
        for expected in ["FolderHelm", "Programs"] {
            if !is_identifier(&folder) {
                return Ok(false);
            }
            let query = format!(
                "SELECT `Directory_Parent`, `DefaultDir` FROM `Directory` \
                 WHERE `Directory` = '{folder}'"
            );
            let rows = self.rows(&query, 2)?;
            let Some(row) = rows.first() else {
                return Ok(false);
            };
            if row[1].rsplit('|').next() != Some(expected) {
                return Ok(false);
            }
            folder = row[0].clone();
        }
        Ok(folder == "LocalAppDataFolder")
    }
}

fn text(read: impl FnOnce(PWSTR, &mut u32) -> u32) -> io::Result<String> {
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    check(read(PWSTR(buffer.as_mut_ptr()), &mut length))?;
    let content = buffer.get(..length as usize);
    String::from_utf16(content.ok_or(io::ErrorKind::InvalidData)?).map_err(io::Error::other)
}
