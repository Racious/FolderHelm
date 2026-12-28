//! 把檢查、下載與安裝交接串成畫面可用的流程。不依賴 GPUI。
//!
//! 一次更新由一條專用執行緒從頭負責到尾：套件、交接程序與提交後的等待都由它持有，
//! 因此不論畫面是否還在，每條結束路徑都會清理。畫面只能取消，或在就緒後放行。

#[cfg(test)]
mod tests;

use std::{
    ffi::OsStr,
    fmt, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

pub use super::install::{Outcome, Report, Status};
use super::{
    Version, clean_notes, cleanup,
    download::{self, Cancellation, DownloadError, Progress, ReadyPackage},
    install::{self, Committed, Handoff, Refused},
    installed::{self, INSTALLED_PATH, Installation, NotInstalled},
    staging,
};

/// 提交後，程式仍未結束時查詢交接程序是否已放棄的間隔。
const RECLAIM_INTERVAL: Duration = Duration::from_secs(1);
/// 結果紀錄中的每段文字最多顯示的字數。
const MAX_RECORD_CHARS: usize = 300;
/// 結果紀錄中最多列出的檔案數。正常情況不超過三個。
const MAX_RECORD_FILES: usize = 10;

/// 自動更新的底層。所有方法都會阻塞，不可在 UI 執行緒呼叫。
///
/// 正式執行檔使用 [`super::pack::Updates`]；測試則以無害的替身取代。
pub trait UpdateBackend: Send + Sync {
    /// 查詢上一次更新的狀態與目前的安裝方式。結果只會取得一次。
    fn startup(&self) -> Startup;

    /// 下載並驗證 `chosen`。失敗時必須已清理，或列出留下的檔案。
    fn download(
        &self,
        chosen: Version,
        cancellation: &Cancellation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Box<dyn Package>, Failure>;
}

/// 驗證過並鎖住的套件。不再使用時必須呼叫 `discard`。
pub trait Package: Send {
    /// 準備安裝，等交接程序就緒。尚未開始安裝。
    fn begin(self: Box<Self>, chosen: Version) -> Result<Box<dyn Ready>, Refusal>;
    /// 刪除套件。無法刪除時回傳留下的檔案。
    fn discard(self: Box<Self>) -> Option<PathBuf>;
}

/// 就緒的交接程序。
pub trait Ready: Send {
    fn cancel(self: Box<Self>) -> (Box<dyn Package>, Option<PathBuf>);
    /// 開始更新。成功後程式必須立刻結束。
    fn commit(self: Box<Self>) -> Result<Box<dyn Leaving>, Refusal>;
}

/// 已提交，等這個程式結束。必須持有到程式結束。
pub trait Leaving: Send {
    /// 交接程序已放棄時取回套件；仍在等待時退回自己。
    fn reclaim(self: Box<Self>) -> Result<Refusal, Box<dyn Leaving>>;
}

/// 沒有取得套件。
pub struct Failure {
    pub reason: String,
    pub leftover: Option<PathBuf>,
}

/// 沒有開始安裝，套件退回。
pub struct Refusal {
    pub reason: String,
    pub package: Box<dyn Package>,
    pub leftover: Option<PathBuf>,
}

/// 啟動時查得的狀況。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Startup {
    /// 更新正在進行。必須立刻結束，安裝程式才能取代執行檔。
    InProgress,
    Known {
        edition: Edition,
        /// 上一次更新的結果，只會出現一次。
        finished: Option<Report>,
    },
    /// 無法確認有沒有更新正在進行，因此不能自動更新。
    Unknown(String),
}

/// 可以使用的更新方式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edition {
    /// 已核實的安裝版，更新已開放，而且內建的公鑰可用。
    Automatic,
    /// 免安裝版。
    Portable,
    /// 安裝版，但更新尚未開放，或內建的公鑰不可用。
    Untrusted,
    /// 位在安裝位置，卻無法核實。
    Unverified(NotInstalled),
}

/// 正式使用的底層。公鑰、來源與位置都固定在程式內。
pub struct WindowsUpdates;

impl UpdateBackend for WindowsUpdates {
    fn startup(&self) -> Startup {
        let at_home = staging::local_app_data().and_then(|local| {
            let running = std::env::current_exe()?;
            Ok(is_same_place(&running, &local.join(INSTALLED_PATH)))
        });
        let startup = inspect(
            at_home,
            installed::identify,
            download::trust_available(),
            || install::status().map_err(|error| error.to_string()),
        );
        if allows_cleanup(&startup) {
            cleanup::allow();
        }
        startup
    }

    fn download(
        &self,
        chosen: Version,
        cancellation: &Cancellation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Box<dyn Package>, Failure> {
        cleanup::yield_to_update();
        match download::download(chosen, cancellation, progress) {
            Ok(package) => Ok(Box::new(package)),
            Err(failure) => Err(Failure {
                reason: DownloadError::to_string(&failure.reason),
                leftover: failure.leftover,
            }),
        }
    }
}

/// 只有確認可以自動更新的安裝版，而且沒有更新正在進行，才能清理更新留下的檔案。
fn allows_cleanup(startup: &Startup) -> bool {
    matches!(
        startup,
        Startup::Known {
            edition: Edition::Automatic,
            ..
        }
    )
}

/// 不分大小寫比較路徑；寫法不同時，再比較系統整理後的路徑。
pub(super) fn is_same_place(running: &Path, home: &Path) -> bool {
    let same = |one: &OsStr, other: &OsStr| one.eq_ignore_ascii_case(other);
    let actual = |path: &Path| std::fs::canonicalize(path).ok();
    same(running.as_os_str(), home.as_os_str())
        || actual(running)
            .zip(actual(home))
            .is_some_and(|(running, home)| same(running.as_os_str(), home.as_os_str()))
}

/// [`WindowsUpdates::startup`] 的判斷流程。
///
/// 位在安裝位置的程式即使無法核實也要查詢狀態，因為安裝途中登記本來就可能不完整。
/// 免安裝版則不查，避免取走安裝版的結果。
fn inspect(
    at_home: io::Result<bool>,
    identify: impl Fn() -> Result<Installation, NotInstalled>,
    trusted: bool,
    status: impl FnOnce() -> Result<Status, String>,
) -> Startup {
    let at_home = match at_home {
        Ok(at_home) => at_home,
        Err(error) => return Startup::Unknown(format!("找不到程式的位置：{error}")),
    };
    let known = |identity, finished| Startup::Known {
        edition: match identity {
            Ok(_) if trusted => Edition::Automatic,
            Ok(_) => Edition::Untrusted,
            Err(reason) if at_home => Edition::Unverified(reason),
            Err(_) => Edition::Portable,
        },
        finished,
    };
    // 在安裝位置時先查狀態，更新中才能儘快結束；其他位置要先知道是不是安裝版。
    let early = (!at_home).then(&identify);
    if let Some(Err(reason)) = early {
        return known(Err(reason), None);
    }
    let finished = match status() {
        Ok(Status::InProgress) => return Startup::InProgress,
        Ok(Status::Idle) => None,
        Ok(Status::Finished(report)) => Some(report),
        Err(reason) => return Startup::Unknown(reason),
    };
    known(early.unwrap_or_else(identify), finished)
}

impl From<Box<Refused>> for Refusal {
    fn from(refused: Box<Refused>) -> Self {
        Self {
            reason: refused.reason.to_string(),
            package: Box::new(refused.package),
            leftover: refused.leftover,
        }
    }
}

impl Package for ReadyPackage {
    fn begin(self: Box<Self>, chosen: Version) -> Result<Box<dyn Ready>, Refusal> {
        Ok(Box::new(install::begin(*self, chosen)?))
    }

    fn discard(self: Box<Self>) -> Option<PathBuf> {
        ReadyPackage::discard(*self).err()
    }
}

impl Ready for Handoff {
    fn cancel(self: Box<Self>) -> (Box<dyn Package>, Option<PathBuf>) {
        let (package, leftover) = Handoff::cancel(*self);
        (Box::new(package), leftover)
    }

    fn commit(self: Box<Self>) -> Result<Box<dyn Leaving>, Refusal> {
        Ok(Box::new(Handoff::commit(*self)?))
    }
}

impl Leaving for Committed {
    fn reclaim(self: Box<Self>) -> Result<Refusal, Box<dyn Leaving>> {
        match Committed::reclaim(*self) {
            Ok(refused) => Ok(refused.into()),
            Err(waiting) => Err(Box::new(waiting)),
        }
    }
}

/// 更新工作送給畫面的進度。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Progress(Progress),
    /// 下載完成，正在準備交接。
    Preparing,
    /// 就緒，等候 [`Job::proceed`]。
    Ready,
    /// 已提交，程式必須立刻結束。
    Committed,
    /// 工作已結束並清理，沒有安裝。這是最後一個事件。
    Stopped(Stopped),
}

/// 沒有安裝的原因，以及無法刪除的檔案。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub reason: StopReason,
    pub leftover: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    Cancelled,
    Failed(String),
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.reason {
            StopReason::Cancelled => f.write_str("已取消更新，沒有安裝任何內容。")?,
            StopReason::Failed(reason) => write!(f, "沒有安裝更新。{reason}")?,
        }
        for path in &self.leftover {
            write!(f, "\n暫存檔無法刪除，留待日後清理：{}", path.display())?;
        }
        Ok(())
    }
}

/// 執行中的更新工作。丟棄等同取消，但提交後不再受影響。
pub struct Job {
    cancellation: Cancellation,
    go: Option<mpsc::Sender<()>>,
}

impl Job {
    /// 在專用執行緒開始更新。事件依序送出，以 `Stopped` 結束；提交後則持續到程式結束。
    pub fn start(
        backend: std::sync::Arc<dyn UpdateBackend>,
        chosen: Version,
    ) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let (events, received) = unbounded();
        let (go, wait) = mpsc::channel();
        let cancellation = Cancellation::default();
        let worker = Worker {
            chosen,
            cancellation: cancellation.clone(),
            events,
            wait,
        };
        thread::Builder::new()
            .name("update".into())
            .spawn(move || worker.run(&*backend))?;
        let job = Self {
            cancellation,
            go: Some(go),
        };
        Ok((job, received))
    }

    /// 還能不能取消。放行之後就不能。
    pub fn can_cancel(&self) -> bool {
        self.go.is_some()
    }

    /// 要求取消；清理完成後會收到 `Stopped`。已放行時沒有作用。
    pub fn cancel(&mut self) {
        if self.go.take().is_some() {
            self.cancellation.cancel();
        }
    }

    /// 放行提交。這是取消的截止點；已取消時沒有作用。
    pub fn proceed(&mut self) {
        if let Some(go) = self.go.take() {
            // 工作若已結束，會另外送出原因。
            let _ = go.send(());
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct Worker {
    chosen: Version,
    cancellation: Cancellation,
    events: UnboundedSender<Event>,
    wait: mpsc::Receiver<()>,
}

impl Worker {
    fn run(self, backend: &dyn UpdateBackend) {
        let stopped = match self.prepare(backend) {
            Err(stopped) => stopped,
            Ok(leaving) => {
                self.send(Event::Committed);
                wait_until_reclaimed(leaving)
            }
        };
        self.send(Event::Stopped(stopped));
    }

    /// 下載、準備並提交。返回錯誤時已清理完畢。
    fn prepare(&self, backend: &dyn UpdateBackend) -> Result<Box<dyn Leaving>, Stopped> {
        let mut last = None;
        let package = backend
            .download(self.chosen, &self.cancellation, &mut |progress| {
                // 每 64 KiB 就會回報一次；百分比沒有改變就不必重畫。
                let shown = match progress {
                    Progress::Downloading { received, total } => (1, received * 100 / total.max(1)),
                    Progress::CheckingManifest => (0, 0),
                    Progress::Verifying => (2, 0),
                };
                if last.replace(shown) != Some(shown) {
                    self.send(Event::Progress(progress));
                }
            })
            .map_err(|failure| self.stopped(failure.reason, [failure.leftover, None]))?;
        if self.cancellation.is_cancelled() {
            return Err(self.cancelled([package.discard(), None]));
        }
        self.send(Event::Preparing);
        let ready = package
            .begin(self.chosen)
            .map_err(|refusal| self.refused(refusal))?;
        // 取消或畫面消失時，決定權會被放掉。
        let go = !self.cancellation.is_cancelled() && {
            self.send(Event::Ready);
            self.wait.recv().is_ok()
        };
        if !go {
            let (package, leftover) = ready.cancel();
            return Err(self.cancelled([leftover, package.discard()]));
        }
        ready.commit().map_err(|refusal| self.refused(refusal))
    }

    /// 畫面可能已經消失；工作仍須照原定順序清理。
    fn send(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    fn refused(&self, refusal: Refusal) -> Stopped {
        self.stopped(
            refusal.reason,
            [refusal.leftover, refusal.package.discard()],
        )
    }

    /// 取消後才出現的錯誤，對使用者來說就是取消。
    fn stopped(&self, reason: String, leftover: [Option<PathBuf>; 2]) -> Stopped {
        match self.cancellation.is_cancelled() {
            true => self.cancelled(leftover),
            false => failed(reason, leftover),
        }
    }

    fn cancelled(&self, leftover: [Option<PathBuf>; 2]) -> Stopped {
        Stopped {
            reason: StopReason::Cancelled,
            leftover: leftover.into_iter().flatten().collect(),
        }
    }
}

fn failed(reason: String, leftover: [Option<PathBuf>; 2]) -> Stopped {
    Stopped {
        reason: StopReason::Failed(reason),
        leftover: leftover.into_iter().flatten().collect(),
    }
}

/// 持有到程式結束。若程式沒能結束，等交接程序放棄後取回套件並刪除。
fn wait_until_reclaimed(mut leaving: Box<dyn Leaving>) -> Stopped {
    loop {
        thread::sleep(RECLAIM_INTERVAL);
        match leaving.reclaim() {
            Ok(refusal) => {
                return failed(
                    refusal.reason,
                    [refusal.leftover, refusal.package.discard()],
                );
            }
            Err(waiting) => leaving = waiting,
        }
    }
}

/// 更新結果的標題與說明。紀錄檔的內容只供顯示，因此先整理過。
pub fn describe(report: &Report) -> (&'static str, String) {
    let title = match report.outcome {
        Outcome::Installed => "更新完成",
        Outcome::RestartRequired | Outcome::RestartStarted => "需要重新開機",
        Outcome::Cancelled => "更新已取消",
        Outcome::Unconfirmed | Outcome::Unknown => "無法確認更新結果",
        Outcome::Busy | Outcome::Failed { .. } | Outcome::NotStarted { .. } => "更新沒有完成",
    };
    let version = |text: &str| match Version::parse(text) {
        Some(version) => format!("v{version}"),
        None => "不明版本".into(),
    };
    let shown =
        |text: &str| -> String { clean_notes(text).chars().take(MAX_RECORD_CHARS).collect() };
    let outcome = match &report.outcome {
        Outcome::NotStarted { reason } => {
            let reason = shown(reason);
            Outcome::NotStarted { reason }.to_string()
        }
        // 重新開機後才會再開啟程式並讀到這筆紀錄。
        Outcome::RestartStarted => "安裝程式已要求重新開機以完成更新。".into(),
        outcome => outcome.to_string(),
    };
    let mut text = format!(
        "由 {} 更新到 {}。{outcome}",
        version(&report.from),
        version(&report.to)
    );
    if matches!(report.outcome, Outcome::Unknown) {
        text.push_str("\n請到「設定」重新檢查更新。若仍無法安裝，請到官方發行頁下載並執行 FolderHelm-win-Setup.exe。");
    }
    for path in report.leftover.iter().take(MAX_RECORD_FILES) {
        text += &format!("\n暫存檔留待日後清理：{}", shown(path));
    }
    (title, text)
}
