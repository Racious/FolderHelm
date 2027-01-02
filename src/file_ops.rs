//! 新建與重新命名。介面送出請求前先取身分，實際異動時再以同一個控制代碼核對。
pub mod clipboard;
mod history;
mod system;
pub use history::{Action, Change, Failure, History};
pub(crate) use history::{Batch, Prepared};
use std::path::{Path, PathBuf};
pub use system::{Local, copy};
pub(crate) use system::{Receipt, Recycler, system_recycler};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key(pub u64, pub u128, pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub key: Key,
    pub(crate) proof: Option<system::identity::Proof>,
    pub folder: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    UnverifiedMove,
    MissingParent,
    RecycleSettings,
    Changed,
    Unconfirmed,
    Exists,
    Protected,
    Link,
    Busy,
    Denied,
    FolderRenameDenied,
    NotEmpty,
    Offline,
    Invalid(&'static str),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnverifiedMove => "無法確認是否已移到資源回收筒，也無法透過操作紀錄復原或重做",
            Self::MissingParent => "原位置的上層資料夾已不存在",
            Self::RecycleSettings => "無法確認資源回收筒設定",
            Self::Missing => "找不到原項目，可能已被移動或刪除",
            Self::Changed => "原項目已被替換",
            Self::Unconfirmed => "無法確認是否為原項目",
            Self::Exists => "已有同名項目，請換一個名稱",
            Self::Protected => "這是受保護的資料夾",
            Self::Link => "無法操作連結、掛接點或經過連結的路徑",
            Self::Busy => "項目使用中，請關閉使用它的程式後再試",
            Self::Denied => "權限不足，無法完成操作",
            Self::FolderRenameDenied => "權限不足，或資料夾內可能有檔案正在使用",
            Self::NotEmpty => "資料夾已有內容，未移除",
            Self::Offline => "本機磁碟目前無法使用",
            Self::Invalid(reason) => reason,
            Self::Other(reason) => reason,
        })
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// 復原與重做的方向都可能用到，不寫死快捷鍵，也不斷言位置。
#[test]
fn unverified_move_is_neutral() {
    let text = Error::UnverifiedMove.to_string();
    assert!(text.starts_with("無法確認是否已移到資源回收筒"), "{text}");
    assert!(!text.contains("Ctrl"), "{text}");
}

pub fn validate(name: &str) -> Result<()> {
    let fail = |s| Err(Error::Invalid(s));
    if name.trim().is_empty() {
        return fail("名稱不能留白");
    }
    if matches!(name, "." | "..") {
        return fail("不能使用 . 或 .. 作為名稱");
    }
    if name.chars().any(char::is_control) {
        return fail("名稱不能含控制字元");
    }
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return fail("名稱含 Windows 不允許的符號");
    }
    if name.ends_with(['.', ' ']) {
        return fail("名稱結尾不能是句點或空格");
    }
    if name.encode_utf16().count() > 255 {
        return fail("名稱超過 255 個 UTF-16 單位");
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || port.is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
    {
        return fail("這是 Windows 保留的裝置名稱");
    }
    Ok(())
}

/// 僅允許同一父目錄中的單一名稱。復原由既有項目記錄提供原名。
pub trait FileOps: Send + Sync {
    fn inspect(&self, path: &Path, folder: bool) -> Result<Item>;
    fn create(&self, parent: &Path, name: &str) -> Result<Item>;
    fn rename(&self, item: &Item, name: &str, restore: bool) -> Result<Item>;
    fn undo_create(&self, item: &Item) -> Result<()>;
}

pub fn create_folder(ops: &dyn FileOps, parent: &Path) -> Result<Item> {
    for number in 1..=999 {
        let name = if number == 1 {
            "新增資料夾".to_owned()
        } else {
            format!("新增資料夾 ({number})")
        };
        match ops.create(parent, &name) {
            Err(Error::Exists) => continue,
            result => return result,
        }
    }
    Err(Error::Invalid("新增資料夾的名稱到 (999) 都已使用"))
}
