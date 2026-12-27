//! 附件的官方網址，以及可以接受的轉址。
//!
//! 位置只記主機與路徑：協定固定為 HTTPS、連接埠固定為 443，沒有其他表示方式。

use std::time::Duration;

use crate::update::{
    CheckError, Version,
    http::{Exchange, Target},
};

/// 一份附件最多跟隨的轉址次數。
pub const MAX_REDIRECTS: usize = 3;
const HOST: &str = "github.com";
/// GitHub 存放發行附件的主機與路徑。
const ASSET_HOST: &str = "release-assets.githubusercontent.com";
const ASSET_FOLDER: &str = "/github-production-release-asset/";

/// 刻意不實作 `Debug`：路徑可能帶有暫時的存取簽名，不可寫入紀錄。
#[derive(Clone, PartialEq, Eq)]
pub struct Place {
    pub host: &'static str,
    /// 含查詢字串。
    pub path: String,
}

/// 開啟連線的方式。正式流程只有 [`WinHttp`]。
pub trait Origin {
    fn open(&self, place: &Place, step_timeout: Duration) -> Result<Exchange, CheckError>;
}

pub const HEADERS: &str = "Accept: application/octet-stream\r\n";

pub struct WinHttp;

impl Origin for WinHttp {
    fn open(&self, place: &Place, step_timeout: Duration) -> Result<Exchange, CheckError> {
        Exchange::open(&Target {
            host: place.host,
            port: 443,
            path: &place.path,
            headers: HEADERS,
            secure: true,
            step_timeout,
        })
    }
}

/// 指定版本的附件。`name` 只來自程式內的固定名稱與驗證過的清單。
pub fn asset(version: Version, name: &str) -> Place {
    Place {
        host: HOST,
        path: format!("/Racious/FolderHelm/releases/download/v{version}/{name}"),
    }
}

/// 解讀轉址目的地。只接受 GitHub 附件主機上的附件，其餘一律拒絕，包括相對網址。
pub fn redirect(location: &str) -> Option<Place> {
    let rest = location.strip_prefix("https://")?;
    let slash = rest.find('/')?;
    let (authority, path) = rest.split_at(slash);
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if !host.eq_ignore_ascii_case(ASSET_HOST) {
        return None;
    }
    let (file, query) = path.split_once('?').unwrap_or((path, ""));
    let asset = file.strip_prefix(ASSET_FOLDER)?;
    // 不含 `.`、`%` 與連續的斜線，因此沒有跳到其他資料夾的寫法。
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let folders = asset
        .split('/')
        .all(|part| !part.is_empty() && part.bytes().all(plain));
    // 一般的網址字元，不含空白、控制字元、反斜線與 `#`。
    let queries = query
        .bytes()
        .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'#' | b'\\' | b'"' | b'<' | b'>'));
    (folders && queries).then(|| Place {
        host: ASSET_HOST,
        path: path.into(),
    })
}
