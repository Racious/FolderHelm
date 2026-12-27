//! 正常啟動後的背景清理。**正式版預設關閉**，見 [`ENABLED`]。
//!
//! 上次執行留下的紀錄不能直接相信，這裡逐筆重新驗證來源，才交給 [`clean_in`]：
//!
//! - 套件：以程式內建的公鑰驗證原始清單，名稱、長度與內容都以清單為準。
//! - 交接程式的副本：與目前已核實的安裝版同版時，內容必須相同；較舊時，必須與程式內建的
//!   正式發行指紋（[`history`]）完全相符。其餘一律保留。
//!
//! 驗證結果只能用來刪除檔案，不能用來安裝。

use std::{
    cmp::Ordering::{Equal, Greater, Less},
    fs,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::SystemTime,
};

use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use super::{
    Cleanup, Evidence, clean_in, hash_unless,
    history::{self, Release},
    package_version,
};
use crate::update::{
    Version,
    download::{TRUSTED_KEY, is_usable},
    installed::{self, INSTALLED_PATH, InstallerRecords, NotInstalled, WindowsInstaller},
    staging::{
        self, Source, StagingError,
        records::{self, Origin, Record},
    },
    verify::{Selection, verify_manifest},
};

/// 正式清理的開關，與更新公鑰無關：填入公鑰不會啟用清理。
/// 完成隔離環境的升級與回復驗收之前不可改為 `true`。
const ENABLED: bool = false;

static GATE: Gate = Gate::new(ENABLED);

/// 啟動查詢已確認這是可以自動更新的安裝版，而且沒有更新正在進行。
pub(in crate::update) fn allow() {
    GATE.allow();
}

/// 即將開始更新。進行中的清理盡快停止，這次執行也不再清理。
pub(in crate::update) fn yield_to_update() {
    GATE.pause();
}

/// 主視窗開啟後呼叫。立即返回；每次執行最多清理一次。
pub fn start() {
    GATE.start(|| {
        // 目前沒有顯示結果的地方。無法清理時檔案只會留下。
        let _ = clean_current_user();
    });
}

/// 決定這次執行能不能清理。
struct Gate {
    enabled: bool,
    allowed: AtomicBool,
    paused: AtomicBool,
    started: AtomicBool,
}

impl Gate {
    const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            allowed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            started: AtomicBool::new(false),
        }
    }

    fn allow(&self) {
        self.allowed.store(true, Ordering::SeqCst);
    }

    fn pause(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// 條件都符合時，在獨立執行緒執行一次 `work`。程式結束時不等待它。
    fn start(&self, work: impl FnOnce() + Send + 'static) -> bool {
        let ready = self.enabled && self.allowed.load(Ordering::SeqCst) && !self.is_paused();
        ready
            && !self.started.swap(true, Ordering::SeqCst)
            && thread::Builder::new()
                .name("cleanup".into())
                .spawn(work)
                .is_ok()
    }
}

/// 沒有清理的原因。
#[derive(Debug)]
#[allow(dead_code, reason = "正式流程目前不顯示原因")]
enum Skipped {
    /// 沒有可用的公鑰，無法證明任何套件。
    NoKey,
    NotInstalled(NotInstalled),
    Failed(StagingError),
}

impl<E: Into<StagingError>> From<E> for Skipped {
    fn from(error: E) -> Self {
        Self::Failed(error.into())
    }
}

/// 執行環境。正式流程由 [`clean_current_user`] 填入固定值；只有模組內的測試會換掉。
struct Site<'a> {
    trusted_key: Option<&'a [u8]>,
    current: Version,
    local_app_data: &'a Path,
    running: &'a Path,
    records: &'a dyn InstallerRecords,
    history: &'a [Release],
    now: &'a dyn Fn() -> SystemTime,
    paused: &'a dyn Fn() -> bool,
}

fn clean_current_user() -> Result<Cleanup, Skipped> {
    clean_with(&Site {
        trusted_key: TRUSTED_KEY,
        current: Version::current(),
        local_app_data: &staging::local_app_data()?,
        running: &std::env::current_exe()?,
        records: &WindowsInstaller,
        history: history::RELEASES,
        now: &SystemTime::now,
        paused: &|| GATE.is_paused(),
    })
}

fn clean_with(site: &Site) -> Result<Cleanup, Skipped> {
    if !is_usable(site.trusted_key) {
        return Err(Skipped::NoKey);
    }
    site.identify().map_err(Skipped::NotInstalled)?;

    let root = site.local_app_data;
    let recorded = records::load(root)?;
    // 只有同版的副本需要和安裝版比對，沒有時不讀取整個主程式。
    let needs_program = |record: &Record| match &record.origin {
        Origin::Updater { version } => Version::parse(version) == Some(site.current),
        Origin::Package { .. } => false,
    };
    let program = match recorded.iter().any(needs_program) {
        true => site.program(),
        false => None,
    };
    let evidence: Vec<_> = recorded
        .iter()
        .filter_map(|record| site.verify(record, program))
        .collect();
    let cleanup = clean_in(root, &evidence, site.now, site.paused)?;
    // 整個暫存位置都不在時，紀錄同樣沒有作用。忙碌時留到下次。
    if matches!(cleanup, Cleanup::Finished(_) | Cleanup::NoFolder) {
        let _ = records::recycle(root);
    }
    Ok(cleanup)
}

impl Site<'_> {
    fn identify(&self) -> Result<installed::Installation, NotInstalled> {
        installed::identify_with(
            self.records,
            self.local_app_data,
            self.running,
            self.current,
        )
    }

    /// 目前安裝版主程式的 SHA-256。先鎖住檔案再核對登記，算的就是核對過的檔案。
    fn program(&self) -> Option<[u8; 32]> {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(self.local_app_data.join(INSTALLED_PATH))
            .ok()?;
        self.identify().ok()?;
        hash_unless(&mut file, self.paused).ok()?
    }

    /// 重新驗證一筆紀錄。無法證明來源時為 `None`，檔案因此保留。
    fn verify(&self, record: &Record, program: Option<[u8; 32]>) -> Option<Evidence> {
        let source = match &record.origin {
            Origin::Package {
                current,
                chosen,
                manifest,
                signature,
            } => {
                let selection = Selection {
                    current: Version::parse(current)?,
                    chosen: Version::parse(chosen)?,
                };
                let manifest =
                    verify_manifest(self.trusted_key, manifest.as_bytes(), signature, selection)
                        .ok()?;
                let matches = package_version(record.name.as_ref()) == Some(manifest.version())
                    && record.size == manifest.size()
                    && record.sha256 == *manifest.sha256();
                matches.then_some(Source::Package)?
            }
            Origin::Updater { version } => {
                let version = Version::parse(version)?;
                let proven = match version.cmp(&self.current) {
                    Less => {
                        history::is_released(self.history, version, record.size, &record.sha256)
                    }
                    Equal => program == Some(record.sha256),
                    Greater => false,
                };
                proven.then_some(Source::Updater)?
            }
        };
        Some(Evidence {
            source,
            name: record.name.clone().into(),
            identity: record.identity,
            created: record.created,
            size: record.size,
            sha256: record.sha256,
        })
    }
}

#[cfg(test)]
pub(in crate::update) mod tests;
