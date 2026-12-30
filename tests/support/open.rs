//! 開檔的替身：只記錄收到的路徑，不啟動任何程式。

use std::{
    ffi::OsStr,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use folderhelm::{
    enumerate::CancelToken,
    open::{OpenError, Opener, RevealTarget, Target},
};

#[derive(Default)]
pub struct FakeOpener {
    launched: Mutex<Vec<PathBuf>>,
    revealed: Mutex<Vec<PathBuf>>,
    failure: Mutex<Option<OpenError>>,
}

#[allow(dead_code, reason = "各測試檔使用的部分不同")]
impl FakeOpener {
    pub fn revealed(&self) -> Vec<PathBuf> {
        std::mem::take(&mut self.revealed.lock().unwrap())
    }

    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// 取出到目前為止交給系統的路徑。
    pub fn take(&self) -> Vec<PathBuf> {
        std::mem::take(&mut self.launched.lock().unwrap())
    }

    /// 之後每次開啟都回報這個結果，路徑仍會記錄。
    pub fn fail(&self, failure: impl Into<Option<OpenError>>) {
        *self.failure.lock().unwrap() = failure.into();
    }
}

impl Opener for FakeOpener {
    /// 不查詢系統，結果才不受測試機的設定影響。
    fn is_dangerous(&self, extension: &OsStr) -> bool {
        extension.eq_ignore_ascii_case(".flagged")
    }

    fn reveal(&self, target: &RevealTarget, cancel: &CancelToken) -> Result<(), OpenError> {
        if !cancel.is_cancelled() {
            self.revealed.lock().unwrap().push(target.path().into());
        }
        self.failure.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    fn launch(&self, target: &Target) -> Result<(), OpenError> {
        self.launched.lock().unwrap().push(target.path().into());
        self.failure.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}
