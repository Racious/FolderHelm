//! 更新偏好：只記住使用者要略過的版本，存在每位使用者的 `LocalAppData\FolderHelm.Settings`。

use std::{
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
};

use super::Version;

const FILE_NAME: &str = "update.json";
const SKIPPED: &str = "skipped_version";
/// 正常內容不到 100 位元組；過大即視為損壞。
const MAX_SIZE: u64 = 4096;
/// 暫存檔撞名時最多改名的次數，用完即回報失敗。
const MAX_RENAMES: u32 = 9;

/// 偏好的存放處。會讀寫磁碟，只能在背景執行緒呼叫。
pub trait PreferenceStore: Send + Sync {
    /// 內容損壞時回傳 `InvalidData`。
    fn skipped(&self) -> io::Result<Option<Version>>;
    /// `None` 表示不略過任何版本。
    fn set_skipped(&self, version: Option<Version>) -> io::Result<()>;
}

/// 自動檢查是否該提示這一版。讀不到偏好時寧可提示。
pub fn should_prompt(store: &dyn PreferenceStore, version: Version) -> bool {
    store.skipped().ok().flatten() != Some(version)
}

/// 略過這一版。已經記住同一版時不必重寫，因此無法寫入也算成功。
pub fn skip(store: &dyn PreferenceStore, version: Version) -> io::Result<()> {
    if matches!(store.skipped(), Ok(Some(skipped)) if skipped == version) {
        return Ok(());
    }
    store.set_skipped(Some(version))
}

/// 解除對這一版的略過；其他版本的略過不受影響。
pub fn stop_skipping(store: &dyn PreferenceStore, version: Version) -> io::Result<()> {
    match store.skipped() {
        Ok(Some(skipped)) if skipped == version => store.set_skipped(None),
        // 損壞的內容不會略過任何版本，無須處理。
        Err(error) if error.kind() != io::ErrorKind::InvalidData => Err(error),
        _ => Ok(()),
    }
}

pub struct FilePreferences {
    folder: Option<PathBuf>,
}

impl FilePreferences {
    /// 目前使用者的偏好。取不到系統位置時，讀寫都會回報錯誤。
    pub fn for_current_user() -> Self {
        Self {
            // 與 Velopack 的安裝根目錄分離，避免首次安裝與移除程式干擾偏好。
            folder: local_app_data().map(|root| root.join("FolderHelm.Settings")),
        }
    }

    pub fn in_folder(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: Some(folder.into()),
        }
    }

    fn folder(&self) -> io::Result<&Path> {
        self.folder
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到使用者設定位置"))
    }
}

impl PreferenceStore for FilePreferences {
    fn skipped(&self) -> io::Result<Option<Version>> {
        let file = match fs::File::open(self.folder()?.join(FILE_NAME)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut text = String::new();
        file.take(MAX_SIZE + 1).read_to_string(&mut text)?;
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "更新偏好內容損壞");
        if text.len() as u64 > MAX_SIZE {
            return Err(damaged());
        }
        let data: Value = serde_json::from_str(&text).map_err(|_| damaged())?;
        let version = data[SKIPPED].as_str().and_then(Version::parse);
        version.map(Some).ok_or_else(damaged)
    }

    fn set_skipped(&self, version: Option<Version>) -> io::Result<()> {
        let folder = self.folder()?;
        let path = folder.join(FILE_NAME);
        let Some(version) = version else {
            return match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            };
        };
        fs::create_dir_all(folder)?;
        // 先完整寫入同資料夾的暫存檔再換名，中途失敗不會破壞原本的內容。
        let (temporary, mut file) = create_temporary(folder)?;
        let text = json!({ SKIPPED: version.to_string() }).to_string();
        let result = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temporary, &path));
        if result.is_err() {
            // 只清理本次建立的檔案；原本的錯誤才是要回報的原因。
            drop(file);
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

/// 建立本次專用的暫存檔。同名檔案不論來源都不碰，改用下一個名稱。
fn create_temporary(folder: &Path) -> io::Result<(PathBuf, fs::File)> {
    let process = std::process::id();
    let mut attempt = 0;
    loop {
        let path = folder.join(match attempt {
            0 => format!("{FILE_NAME}.{process}.tmp"),
            _ => format!("{FILE_NAME}.{process}-{attempt}.tmp"),
        });
        match fs::File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < MAX_RENAMES => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn local_app_data() -> Option<PathBuf> {
    // SAFETY: 成功時回傳的緩衝區由本函式讀完後釋放一次。
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Some(path)
    }
}
