//! 把檔案交給 Windows 預設程式之前的檢查。真正交給系統的部分在 `windows`，不由此模組自行呼叫。

mod windows;

/// 檔案操作只比較身分，不以檔案大小或寫入時間判定是否換了項目。
pub(crate) fn file_key(file: &std::fs::File, folder: bool) -> Result<(u64, u128, u64), OpenError> {
    let id = windows::identify_handle(file, folder)?;
    Ok((id.volume, id.file, id.created))
}

use std::{
    ffi::{OsStr, OsString},
    fmt, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use crate::{
    enumerate::{CancelToken, ListError},
    paths,
};

/// 開啟檔案時與系統的往來。測試以替身取代，才不會啟動外部程式。
pub trait Opener: Send + Sync {
    /// 系統是否認為這個副檔名（含句點）有風險；用來補足固定清單。
    fn is_dangerous(&self, extension: &OsStr) -> bool;
    /// 交給使用者的預設程式。會等候系統處理，不可在 UI 執行緒呼叫。
    fn launch(&self, target: &Target) -> Result<(), OpenError>;
    /// 在檔案總管中選取項目。會等候系統處理，不可在 UI 執行緒呼叫。
    /// 取消只會阻止尚未交給系統的請求，已交出的請求無法收回。
    fn reveal(&self, target: &RevealTarget, cancel: &CancelToken) -> Result<(), OpenError>;
}

/// 真正交給 Windows 的實作。只供一般瀏覽使用；套件外無法取得，整合測試因此不會誤用。
pub(crate) fn system() -> Arc<dyn Opener> {
    Arc::new(windows::System)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    NotFound,
    NotAFile,
    AccessDenied,
    NotLocal,
    Redirected,
    /// 系統會把名稱解讀成另一個項目。
    Ambiguous,
    TooLong,
    /// 檢查之後，同一路徑的檔案換了或內容變了。
    Changed,
    NoProgram,
    Declined,
    InUse,
    Other(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "找不到檔案，可能已移動或刪除",
            Self::NotAFile => "這不是一般檔案，無法開啟",
            Self::AccessDenied => "沒有開啟這個檔案的權限",
            Self::NotLocal => "只能開啟本機磁碟上的檔案",
            Self::Redirected => "路徑經過連結或掛接點，無法確認實際的檔案，這一版不開啟",
            Self::Ambiguous => "Windows 可能把這個名稱當成另一個檔案，因此不開啟",
            Self::TooLong => "路徑太長，無法交給其他程式開啟",
            Self::Changed => "檔案在確認期間有變動，因此沒有開啟",
            Self::NoProgram => "沒有可以開啟這種檔案的預設程式",
            Self::Declined => "已在 Windows 的提示中取消開啟",
            Self::InUse => "檔案正由其他程式使用",
            Self::Other(message) => return write!(f, "Windows 無法開啟檔案：{message}"),
        })
    }
}

impl From<ListError> for OpenError {
    fn from(error: ListError) -> Self {
        match error {
            ListError::NotFound => Self::NotFound,
            ListError::NotAFolder => Self::NotAFile,
            ListError::AccessDenied => Self::AccessDenied,
            ListError::NotLocal => Self::NotLocal,
            ListError::Redirected => Self::Redirected,
            ListError::Other(message) => Self::Other(message),
        }
    }
}

impl From<io::Error> for OpenError {
    fn from(error: io::Error) -> Self {
        ListError::from(error).into()
    }
}

/// 開啟前必須先詢問的類型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Program,
    Script,
    Installer,
    Shortcut,
    Settings,
    /// 不在固定清單，但 Windows 認為有風險。
    Flagged,
}

const PROGRAMS: &[&str] = &[
    "exe", "com", "scr", "pif", "cpl", "msc", "hta", "jar", "chm", "hlp", "gadget", "xll", "wll",
];
/// 直譯器能單獨執行的腳本或其編譯檔。不論系統的判斷或關聯到哪個程式，都先詢問。
/// 同一後綴另有常見用途的不列入，例如 `ts`、`mts` 也是影片格式。
const SCRIPTS: &[&str] = &[
    "bat", "cmd", "btm", "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "psm1", "psd1", "pssc",
    "psrc", "cdxml", "js", "jse", "mjs", "cjs", "jsx", "jsxbin", "tsx", "cts", "coffee", "vb",
    "vbs", "vbe", "ws", "wsf", "wsh", "wsc", "sct", "py", "pyw", "pyc", "pyo", "pyz", "pyzw", "pl",
    "plx", "cgi", "rb", "rbw", "php", "php3", "php4", "php5", "php7", "php8", "phtml", "phar",
    "lua", "wlua", "luac", "tcl", "tk", "tbc", "sh", "bash", "zsh", "fish", "ksh", "csh", "tcsh",
    "nu", "ahk", "ahk2", "ah2", "au3", "a3x", "r", "jl", "groovy", "gvy", "gy", "gsh", "kts",
    "csx", "fsx", "fsscript", "kix", "rex", "rexx", "awk", "exs",
];
const INSTALLERS: &[&str] = &[
    "msi",
    "msp",
    "mst",
    "msu",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "vsix",
];
const SHORTCUTS: &[&str] = &[
    "lnk",
    "url",
    "website",
    "scf",
    "appref-ms",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "jnlp",
    "rdp",
];
const SETTINGS: &[&str] = &[
    "reg",
    "inf",
    "ins",
    "isp",
    "job",
    "settingcontent-ms",
    "theme",
    "themepack",
    "deskthemepack",
    "diagcab",
    "diagcfg",
    "diagpkg",
];

impl Risk {
    /// 只依名稱判斷，不讀取內容，也不解析捷徑的目標。
    pub fn of(name: &OsStr, is_dangerous: impl FnOnce(&OsStr) -> bool) -> Option<Self> {
        let extension = extension(name)?;
        let key = extension.to_string_lossy()[1..].to_lowercase();
        for (list, risk) in [
            (PROGRAMS, Self::Program),
            (SCRIPTS, Self::Script),
            (INSTALLERS, Self::Installer),
            (SHORTCUTS, Self::Shortcut),
            (SETTINGS, Self::Settings),
        ] {
            if list.contains(&key.as_str()) {
                return Some(risk);
            }
        }
        // 以類別識別碼當副檔名時，由系統元件而非預設程式處理。
        (key.starts_with('{') || is_dangerous(&extension)).then_some(Self::Flagged)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Program => "應用程式",
            Self::Script => "腳本",
            Self::Installer => "安裝程式",
            Self::Shortcut => "捷徑",
            Self::Settings => "系統設定檔",
            Self::Flagged => "Windows 列為有風險的類型",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Program => "開啟後會直接執行，可能變更這台電腦的資料或設定。",
            Self::Script => "開啟後可能執行其中的指令，變更這台電腦的資料或設定。",
            Self::Installer => "開啟後可能在這台電腦安裝或變更程式。",
            Self::Shortcut => {
                "開啟後會前往它指向的程式、檔案或網址。FolderHelm 不會檢查它指向哪裡。"
            }
            Self::Settings => "開啟後可能變更 Windows 的設定。",
            Self::Flagged => "開啟後可能執行程式，或變更這台電腦的資料或設定。",
        }
    }
}

/// 含句點的副檔名，與 Windows 相同取最後一個句點之後；`.exe` 這種名稱也算有副檔名。
pub fn extension(name: &OsStr) -> Option<OsString> {
    let units: Vec<u16> = name.encode_wide().collect();
    let dot = units.iter().rposition(|&unit| unit == u16::from(b'.'))?;
    (dot + 1 < units.len()).then(|| OsString::from_wide(&units[dot..]))
}

/// 供確認時顯示的文字。控制字元、改變文字方向或看不見的字元都換成代碼，避免偽裝副檔名。
pub fn visible(text: &OsStr) -> String {
    let mut result = String::new();
    for unit in char::decode_utf16(text.encode_wide()) {
        match unit {
            Ok(
                c @ ('\u{ad}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{e0000}'..='\u{e007f}'),
            ) => result.push_str(&format!("[U+{:04X}]", u32::from(c))),
            Ok(c) if c.is_control() => result.push_str(&format!("[U+{:04X}]", u32::from(c))),
            Ok(c) => result.push(c),
            Err(error) => result.push_str(&format!("[U+{:04X}]", error.unpaired_surrogate())),
        }
    }
    result
}

/// 某一時刻的某個檔案。大小與時間能察覺一般的原地改寫；兩者都沒有改變時無法察覺。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    volume: u64,
    file: u128,
    size: u64,
    created: u64,
    written: u64,
}

/// 已通過檢查的檔案。只能開啟一次，開啟前會再次比對識別碼、大小與時間。
#[derive(Debug)]
pub struct Target {
    path: PathBuf,
    identity: Identity,
    risk: Option<Risk>,
}

/// Windows 傳統路徑長度上限，含結尾的零。
const MAX_PATH: usize = 260;

impl Target {
    /// 確認路徑是本機的一般檔案，而且交給系統時不會變成另一個項目。會讀取磁碟，但不讀取檔案內容。
    pub fn prepare(path: &Path, opener: &dyn Opener) -> Result<Self, OpenError> {
        let (path, identity) = inspect(path)?;
        let name = path.file_name().ok_or(OpenError::NotAFile)?;
        let risk = Risk::of(name, |extension| opener.is_dangerous(extension));
        Ok(Self {
            path,
            identity,
            risk,
        })
    }

    /// 一般格式的完整路徑，已確認與 `\\?\` 格式指向同一個檔案。
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn risk(&self) -> Option<Risk> {
        self.risk
    }

    /// 再次確認後交給系統。已取消時什麼都不做。
    pub fn open(self, opener: &dyn Opener, cancel: &CancelToken) -> Result<(), OpenError> {
        if inspect(&self.path)?.1 != self.identity {
            return Err(OpenError::Changed);
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        opener.launch(&self)
    }
}

/// 顯示位置只允許選取，不能用來執行檔案。
pub struct RevealTarget {
    path: PathBuf,
    folder: bool,
    identity: Identity,
}

impl RevealTarget {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn send(
        path: &Path,
        folder: bool,
        opener: &dyn Opener,
        cancel: &CancelToken,
    ) -> Result<(), OpenError> {
        let (path, identity) = inspect_kind(path, folder)?;
        if path.file_name().is_none() {
            return Err(OpenError::Ambiguous);
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        opener.reveal(
            &Self {
                path,
                folder,
                identity,
            },
            cancel,
        )
    }
}

/// 檢查路徑，回傳一般格式的路徑與目前的檔案。
fn inspect(path: &Path) -> Result<(PathBuf, Identity), OpenError> {
    inspect_kind(path, false)
}

fn inspect_kind(path: &Path, folder: bool) -> Result<(PathBuf, Identity), OpenError> {
    let exact = paths::exact(path)?;
    // 其他程式不一定接受 `\\?\` 格式，因此交付一般格式，並排除兩者意義不同的名稱。
    let units: Vec<u16> = exact.as_os_str().encode_wide().skip(4).collect();
    let plain = PathBuf::from(OsString::from_wide(&units));
    let is_ambiguous = plain
        .components()
        .any(|part| matches!(part, Component::Normal(name) if is_ambiguous(name)));
    if is_ambiguous {
        return Err(OpenError::Ambiguous);
    }
    if units.len() >= MAX_PATH {
        return Err(OpenError::TooLong);
    }
    paths::check_local(&exact)?;
    let identity = windows::identify_kind(&exact, folder)?;
    if windows::identify_kind(&plain, folder).as_ref() != Ok(&identity) {
        return Err(OpenError::Ambiguous);
    }
    Ok((plain, identity))
}

/// Windows 會去掉結尾的句點與空白，也可能把裝置名稱（不論副檔名）當成裝置。
fn is_ambiguous(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    if name.ends_with(['.', ' ']) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.trim_end().to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let number = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    number.is_some_and(|number| {
        let mut number = number.chars();
        matches!(number.next(), Some('0'..='9' | '¹' | '²' | '³')) && number.next().is_none()
    })
}
