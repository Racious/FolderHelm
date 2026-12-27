//! 把驗證過的套件交給獨立程序，在主程式結束後安裝、核對並重開。
//!
//! 主程式必須先結束，安裝程式才能取代執行檔；因此由執行檔的副本接手。套件在接手完成前後
//! 都有鎖，中間沒有空檔。目前沒有接到畫面。
//!
//! 呼叫端的順序：
//! 1. [`begin`] 準備並等交接程序就緒。失敗時什麼都沒發生，套件原樣退回。
//! 2. 確認所有視窗都可以關閉。使用者改變主意時呼叫 [`Handoff::cancel`]。
//! 3. [`Handoff::commit`] 之後立刻結束程式。若仍無法結束，用 [`Committed::reclaim`] 取回。
//! 4. 下次啟動時以 [`status`] 取得結果；`Finished` 或 `Idle` 即代表更新已結束。

mod msi;
mod process;
mod report;
mod takeover;
#[cfg(test)]
mod tests;

use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::windows::io::AsHandle,
    path::{Path, PathBuf},
    time::Duration,
};

use sha2::{Digest, Sha256};

pub use msi::MsiError;
use process::Process;
pub use report::{Outcome, Report, Status};
use takeover::{Offer, Reply};

use super::{
    Version,
    download::TRUSTED_KEY,
    installed::{self, InstallerRecords, NotInstalled, WindowsInstaller},
    staging::{self, FinishError, Folder, ReadyPackage, Sealed, StagingError},
    verify::{ManifestError, Selection, verify_manifest},
};

/// 交接程序的啟動參數。只選擇入口，不帶任何資料，也不授予權限。
const HANDOFF_ARGUMENT: &str = "--update-handoff";
const GO: &[u8] = b"go";
const STOP: &[u8] = b"stop";
const ACCEPTED: &[u8] = b"accepted";

const LIMITS: Limits = Limits {
    offer: Duration::from_secs(10),
    ready: Duration::from_secs(120),
    decision: Duration::from_secs(10 * 60),
    accepted: Duration::from_secs(10),
    exit: Duration::from_secs(60),
    closing: Duration::from_secs(5),
    release: Duration::from_secs(10),
    retry: Duration::from_secs(5),
};

struct Limits {
    /// 交接程序等待交接內容。
    offer: Duration,
    /// 主程式等待交接程序驗證完成。
    ready: Duration,
    /// 就緒後，等待主程式決定開始。
    decision: Duration,
    /// 主程式等待對方確認開始。
    accepted: Duration,
    /// 等待主程式結束。
    exit: Duration,
    /// 主程式關閉管線後，等待它結束；仍在執行就是反悔。
    closing: Duration,
    /// 主程式結束後，等待系統放開執行檔。
    release: Duration,
    /// 無法等待安裝程式時，再次嘗試的間隔。
    retry: Duration,
}

#[derive(Debug)]
pub enum InstallError {
    Manifest(ManifestError),
    NotInstalled(NotInstalled),
    /// 套件不是使用者選定的版本，或沒有附上可重新驗證的清單。
    NotChosen,
    /// 另一次更新正在進行。
    InProgress,
    /// 還有其他 FolderHelm 正在執行，須由使用者自行關閉。
    OtherInstances,
    Package(String),
    Msi(MsiError),
    /// 交接程序拒絕接手的原因。
    Refused(String),
    /// 要求更新的程式已經結束。
    Expired,
    /// 要求更新的不是已安裝的主程式。
    UnknownRequester,
    /// 主程式沒有在期限內結束。
    StillRunning,
    /// 等待期間原本的安裝被更動。
    Changed,
    Io(io::Error),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(error) => error.fmt(f),
            Self::NotInstalled(reason) => write!(f, "無法自動更新：{reason}。"),
            Self::NotChosen => f.write_str("套件不是選定的版本，已停止更新。"),
            Self::InProgress => f.write_str("另一次更新正在進行。"),
            Self::OtherInstances => {
                f.write_str("還有其他 FolderHelm 正在執行，請全部關閉後再更新。")
            }
            Self::Package(reason) | Self::Refused(reason) => f.write_str(reason),
            Self::Msi(error) => error.fmt(f),
            Self::Expired => f.write_str("這次更新已經過期，請重新開始。"),
            Self::UnknownRequester => f.write_str("要求更新的不是已安裝的 FolderHelm。"),
            Self::StillRunning => f.write_str("FolderHelm 沒有及時關閉，已停止更新。"),
            Self::Changed => f.write_str("安裝內容在更新前被更動，已停止更新。"),
            Self::Io(error) => write!(f, "無法準備更新：{error}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<ManifestError> for InstallError {
    fn from(error: ManifestError) -> Self {
        Self::Manifest(error)
    }
}

impl From<NotInstalled> for InstallError {
    fn from(error: NotInstalled) -> Self {
        Self::NotInstalled(error)
    }
}

impl From<MsiError> for InstallError {
    fn from(error: MsiError) -> Self {
        Self::Msi(error)
    }
}

impl From<io::Error> for InstallError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<FinishError> for InstallError {
    fn from(error: FinishError) -> Self {
        Self::Package(match error {
            FinishError::Staging(error) => error.to_string(),
            FinishError::Package(error) => error.to_string(),
        })
    }
}

/// 沒有開始安裝。套件仍由呼叫端保管，可以重試或刪除。
#[derive(Debug)]
pub struct Refused {
    pub reason: InstallError,
    pub package: ReadyPackage,
    /// 本次建立、但無法刪除的輔助檔案，留待日後清理。
    pub leftover: Option<PathBuf>,
}

/// 已啟動的安裝程式。
trait Installer {
    /// 等到結束並取得退出碼。
    fn wait(&mut self) -> io::Result<u32>;
}

impl Installer for Process {
    fn wait(&mut self) -> io::Result<u32> {
        Process::wait(self)
    }
}

/// 會影響電腦的兩個動作。正式流程只有 [`Windows`]。
trait System {
    fn start_installer(&self, package: &Path) -> io::Result<Box<dyn Installer>>;
    fn launch(&self, app: &Path) -> io::Result<()>;
}

struct Windows;

impl System for Windows {
    fn start_installer(&self, package: &Path) -> io::Result<Box<dyn Installer>> {
        let (app, arguments) = installer_command(&process::system_folder()?, package);
        Ok(Box::new(process::spawn(&app, &arguments, None)?))
    }

    fn launch(&self, app: &Path) -> io::Result<()> {
        process::spawn(app, OsStr::new(""), None).map(drop)
    }
}

/// 只顯示進度，不詢問、不重新開機，也不讓 Windows 代為關閉其他程式。
fn installer_command(system: &Path, package: &Path) -> (PathBuf, OsString) {
    let mut arguments = OsString::from("/i \"");
    arguments.push(package);
    arguments.push("\" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable");
    (system.join("msiexec.exe"), arguments)
}

/// 執行環境。正式流程由 [`Places::site`] 填入固定值；只有模組內的測試會換掉。
struct Site<'a> {
    trusted_key: Option<&'a [u8]>,
    current: Version,
    local_app_data: &'a Path,
    /// 目前程序的執行檔。
    running: &'a Path,
    records: &'a dyn InstallerRecords,
    system: &'a dyn System,
    limits: Limits,
    /// 啟動交接程序的參數。
    handoff: &'a str,
}

/// 正式流程使用的兩個位置，都由系統回報。
struct Places {
    local_app_data: PathBuf,
    running: PathBuf,
}

impl Places {
    fn find() -> io::Result<Self> {
        Ok(Self {
            local_app_data: staging::local_app_data()?,
            running: std::env::current_exe()?,
        })
    }

    fn site(&self) -> Site<'_> {
        Site {
            trusted_key: TRUSTED_KEY,
            current: Version::current(),
            local_app_data: &self.local_app_data,
            running: &self.running,
            records: &WindowsInstaller,
            system: &Windows,
            limits: LIMITS,
            handoff: HANDOFF_ARGUMENT,
        }
    }
}

/// 公鑰可用才繼續；驗證程式最先檢查公鑰，因此以空的內容呼叫。
fn check_key(key: Option<&[u8]>) -> Result<(), ManifestError> {
    let selection = Selection {
        current: Version::new(0, 0, 0),
        chosen: Version::new(0, 0, 1),
    };
    match verify_manifest(key, &[], &[], selection) {
        Err(error @ (ManifestError::MissingKey | ManifestError::UnusableKey)) => Err(error),
        _ => Ok(()),
    }
}

/// 準備安裝 `chosen`，等交接程序確認接手後返回。尚未開始安裝，主程式可以繼續使用。
///
/// 會讀寫磁碟並等待其他程序，不可在 UI 執行緒呼叫。套件只能交出一次；失敗時退回。
pub fn begin(package: ReadyPackage, chosen: Version) -> Result<Handoff, Box<Refused>> {
    match Places::find() {
        Ok(places) => begin_with(&places.site(), package, chosen),
        Err(error) => Err(Box::new(Refused {
            reason: error.into(),
            package,
            leftover: None,
        })),
    }
}

fn begin_with(
    site: &Site,
    package: ReadyPackage,
    chosen: Version,
) -> Result<Handoff, Box<Refused>> {
    let refused = |reason, package, leftover| {
        Box::new(Refused {
            reason,
            package,
            leftover,
        })
    };
    let (lock, copy) = match prepare(site, &package, chosen) {
        Ok(prepared) => prepared,
        Err((reason, leftover)) => return Err(refused(reason, package, leftover)),
    };
    match Helper::start(site, &package, chosen, &lock, copy) {
        Ok(helper) => Ok(Handoff {
            package,
            helper,
            local_app_data: site.local_app_data.into(),
            accepted: site.limits.accepted,
            _lock: lock,
        }),
        Err((reason, leftover)) => Err(refused(reason, package, leftover)),
    }
}

type Stopped = (InstallError, Option<PathBuf>);

fn stopped(error: impl Into<InstallError>) -> Stopped {
    (error.into(), None)
}

/// 重新核對所有條件，取得更新專用的鎖，並建立執行檔的副本。
fn prepare(
    site: &Site,
    package: &ReadyPackage,
    chosen: Version,
) -> Result<(File, Sealed), Stopped> {
    check_key(site.trusted_key).map_err(stopped)?;
    let proof = package
        .proof()
        .ok_or(InstallError::NotChosen)
        .map_err(stopped)?;
    let selection = Selection {
        current: site.current,
        chosen,
    };
    let manifest = verify_manifest(
        site.trusted_key,
        &proof.manifest,
        &proof.signature,
        selection,
    )
    .map_err(stopped)?;
    if manifest != *package.manifest() {
        return Err(stopped(InstallError::NotChosen));
    }
    installed::identify_with(
        site.records,
        site.local_app_data,
        site.running,
        site.current,
    )
    .map_err(stopped)?;

    let folder = Folder::open(site.local_app_data).map_err(stopped)?;
    let lock = report::lock_update(&folder).map_err(stopped)?;
    let lock = lock.ok_or(InstallError::InProgress).map_err(stopped)?;
    package.check().map_err(stopped)?;
    msi::inspect(package.path(), chosen).map_err(stopped)?;
    if process::others_running(&site.app(), &[std::process::id()]).map_err(stopped)? {
        return Err(stopped(InstallError::OtherInstances));
    }
    // 上一次的結果已沒有意義，不可和這一次混淆。
    report::clear(&folder).map_err(stopped)?;
    Ok((lock, copy_program(site, folder)?))
}

/// 複製已安裝的執行檔，核對後鎖住。
fn copy_program(site: &Site, folder: Folder) -> Result<Sealed, Stopped> {
    let mut source = process::open_locked(&site.app()).map_err(stopped)?;
    let failed = |failure: staging::Failure| (failure.reason.into(), failure.leftover);
    let mut copy = folder
        .create(|| {
            Ok(format!(
                "FolderHelm-updater-{}.exe",
                staging::random_name()?
            ))
        })
        .map_err(failed)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let copied = source.read(&mut buffer).and_then(|count| {
            hasher.update(&buffer[..count]);
            copy.write_all(&buffer[..count]).map(|()| count)
        });
        match copied {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => return Err(failed(copy.discard(StagingError::Io(error)))),
        }
    }
    let copy = copy.seal(&hasher.finalize().into()).map_err(failed)?;
    // 只供日後清理。寫不進去時副本會留下，不影響更新。
    let _ = copy.record_updater(site.current);
    Ok(copy)
}

/// 執行中的交接程序。關閉 `input` 就是要求它停止。
#[derive(Debug)]
struct Helper {
    process: Process,
    copy: Sealed,
    input: File,
    reply: File,
}

impl Helper {
    fn start(
        site: &Site,
        package: &ReadyPackage,
        chosen: Version,
        lock: &File,
        copy: Sealed,
    ) -> Result<Self, Stopped> {
        let launched = Self::launch(site, package, chosen, lock, &copy);
        let (process, input, reply) = match launched {
            Ok(launched) => launched,
            Err(error) => return Err((error, copy.discard())),
        };
        let mut helper = Self {
            process,
            copy,
            input,
            reply,
        };
        match helper.wait_until_ready(site.limits.ready) {
            Ok(()) => Ok(helper),
            Err(reason) => Err((reason, helper.stop())),
        }
    }

    fn launch(
        site: &Site,
        package: &ReadyPackage,
        chosen: Version,
        lock: &File,
        copy: &Sealed,
    ) -> Result<(Process, File, File), InstallError> {
        let proof = package.proof().ok_or(InstallError::NotChosen)?;
        let manifest = String::from_utf8(proof.manifest.clone()).map_err(io::Error::other)?;
        let (child_input, mut input) = process::pipe()?;
        let (reply, child_reply) = process::pipe()?;
        let process = process::spawn(copy.path(), OsStr::new(site.handoff), Some(&child_input))?;
        let offer = Offer {
            version: chosen.to_string(),
            manifest,
            signature: proof.signature.clone(),
            identity: package.identity(),
            package: process::give(&process, package.second_lock()?.as_handle())?,
            lock: process::give(&process, lock.as_handle())?,
            requester: process::give_self(&process)?,
            reply: process::give(&process, child_reply.as_handle())?,
        };
        // 先關閉這一側的子程序端，對方結束時才能察覺。
        drop((child_input, child_reply));
        let offer = serde_json::to_vec(&offer).map_err(io::Error::from)?;
        // 寫入失敗代表對方已結束；原因由等待就緒時回報。
        let _ = process::send(&mut input, &offer);
        Ok((process, input, reply))
    }

    fn wait_until_ready(&mut self, limit: Duration) -> Result<(), InstallError> {
        let reply = process::read(&mut self.reply, limit)?;
        let reply: Reply = serde_json::from_slice(&reply).map_err(io::Error::from)?;
        match reply.refused {
            None => Ok(()),
            Some(reason) => Err(InstallError::Refused(reason)),
        }
    }

    /// 要求停止，並在對方結束後刪除副本。不強制終止；無法刪除時回傳留下的檔案。
    fn stop(mut self) -> Option<PathBuf> {
        // 對方若剛好已確認開始，單純關閉管線會和程式正常結束無法區分。
        let _ = process::send(&mut self.input, STOP);
        drop((self.input, self.reply));
        let _ = self.process.has_exited(Duration::from_secs(5));
        self.copy.discard()
    }
}

/// 交接程序已接手並鎖住套件，等待開始。直接丟棄等同取消，但會留下執行檔副本。
#[derive(Debug)]
#[must_use = "請呼叫 commit 或 cancel"]
pub struct Handoff {
    package: ReadyPackage,
    helper: Helper,
    local_app_data: PathBuf,
    accepted: Duration,
    _lock: File,
}

impl Handoff {
    /// 開始更新。成功返回後必須立刻結束程式，安裝才會進行；失敗時不會安裝。
    pub fn commit(mut self) -> Result<Committed, Box<Refused>> {
        let accepted = process::send(&mut self.helper.input, GO)
            .and_then(|()| process::read(&mut self.helper.reply, self.accepted));
        match accepted {
            Ok(reply) if reply == ACCEPTED => Ok(Committed(self)),
            Ok(_) => Err(self.refuse(io::Error::from(io::ErrorKind::InvalidData).into())),
            // 關閉管線後，對方無法回覆確認，因此不會在之後才開始。
            Err(_) => Err(self.refuse(InstallError::Expired)),
        }
    }

    /// 不更新了。套件退回給呼叫端。
    pub fn cancel(self) -> (ReadyPackage, Option<PathBuf>) {
        (self.package, self.helper.stop())
    }

    fn refuse(self, reason: InstallError) -> Box<Refused> {
        let leftover = self.helper.stop();
        // 原因已由傳回值說明，不留到下次啟動再出現一次。鎖仍在手上，不會是別次更新的結果。
        if let Ok(folder) = Folder::open(&self.local_app_data) {
            let _ = report::clear(&folder);
        }
        Box::new(Refused {
            reason,
            package: self.package,
            leftover,
        })
    }
}

/// 交接程序正在等這個程式結束。
#[derive(Debug)]
#[must_use = "持有到程式結束"]
pub struct Committed(Handoff);

impl Committed {
    /// 程式沒有及時結束時，交接程序會放棄並離開；此時取回套件。仍在等待時退回自己。
    pub fn reclaim(self) -> Result<Box<Refused>, Self> {
        match self.0.helper.process.has_exited(Duration::ZERO) {
            Ok(true) => Ok(self.0.refuse(InstallError::StillRunning)),
            _ => Err(self),
        }
    }
}

/// 上一次更新的狀態。會讀取磁碟；結果取得後即移除。
pub fn status() -> Result<Status, StagingError> {
    report::take(&staging::local_app_data()?)
}

/// 程式以交接程序的身分啟動時，執行交接並回傳退出碼；一般啟動為 `None`。
///
/// 只認得單一固定參數。更新尚未開放，或標準輸入不是主程式建立的管線時，不做任何事就結束。
pub fn run_if_handoff(arguments: &[OsString]) -> Option<i32> {
    let [argument] = arguments else {
        return None;
    };
    if argument != HANDOFF_ARGUMENT {
        return None;
    }
    let input = process::input_pipe();
    let done = match (input, Places::find()) {
        (Some(input), Ok(places)) => takeover::receive(&places.site(), input).is_ok(),
        _ => false,
    };
    Some(if done { 0 } else { 1 })
}
