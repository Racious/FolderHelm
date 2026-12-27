//! 交接程序：接手套件、等主程式結束、執行一次安裝並核對結果。
//!
//! 主程式交來的內容一律視為不可信。能否安裝，只看程式內建公鑰對清單的簽章，以及這裡
//! 自行查到的安裝狀態；任何人直接啟動這個入口，都得不到其他權限。

use std::{
    fs::File,
    io,
    os::windows::io::OwnedHandle,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{
    ACCEPTED, GO, InstallError, Installer, Site,
    msi::{self, MainFile},
    process::{self, Process},
    report::{self, Outcome, Report},
};
use crate::update::{
    Version,
    installed::{self, INSTALLED_PATH, Registered},
    staging::{FileIdentity, Folder, ReadyPackage, StagingError, hash_file},
    verify::{Selection, VerifiedManifest, verify_manifest},
};

/// 主程式經管線交來的內容。控制代碼已由主程式直接複製進來，這裡只傳數值。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub version: String,
    pub manifest: String,
    pub signature: Vec<u8>,
    pub identity: FileIdentity,
    pub package: u64,
    pub lock: u64,
    pub requester: u64,
    pub reply: u64,
}

/// 交接程序的回覆；沒有內容代表已就緒。
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub refused: Option<String>,
}

pub fn receive(site: &Site, mut input: File) -> Result<(), InstallError> {
    // 沒有可用的公鑰就不讀取任何內容。
    super::check_key(site.trusted_key)?;
    let offer = process::read(&mut input, site.limits.offer)?;
    let offer: Offer = serde_json::from_slice(&offer).map_err(io::Error::from)?;
    let [package, lock, requester, reply] =
        process::receive([offer.package, offer.lock, offer.requester, offer.reply])?;
    let mut reply = File::from(reply);
    if !process::is_pipe(&reply) {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    let accepted = accept(site, &offer, package, lock, requester);
    let refused = accepted.as_ref().err().map(ToString::to_string);
    process::send(
        &mut reply,
        &serde_json::to_vec(&Reply { refused }).map_err(io::Error::from)?,
    )?;
    let (requester, takeover) = accepted?;

    // 主程式取消或結束時管線會關閉；太久沒有決定則視為過期。
    if process::read(&mut input, site.limits.decision)? != GO {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    // 主程式若已放棄等待，這裡會寫入失敗而停止。
    process::send(&mut reply, ACCEPTED)?;
    if let Err(reason) = wait_for_exit(site, &requester, &input) {
        takeover.give_up(site, &reason);
        return Err(reason);
    }
    takeover.install(site);
    Ok(())
}

/// 等主程式結束。期限內沒有結束，或主程式要求停止、關閉管線反悔時，不可開始安裝。
pub fn wait_for_exit(site: &Site, requester: &Process, input: &File) -> Result<(), InstallError> {
    let mut closed: Option<Instant> = None;
    let exited = process::wait_until(site.limits.exit, |slice| {
        let exited = requester.has_exited(slice)?;
        // 開始之後的任何內容都是要求停止，即使主程式隨後就結束。
        if process::has_message(input) {
            return Err(InstallError::Expired);
        }
        // 結束中的程式也會關閉管線；很快就會結束的才是正常離開。
        if closed.is_none() && !process::is_open(input) {
            closed = Some(Instant::now());
        }
        if closed.is_some_and(|closed| closed.elapsed() >= site.limits.closing) {
            return Err(InstallError::Expired);
        }
        Ok(exited)
    })?;
    match exited {
        true => Ok(()),
        false => Err(InstallError::StillRunning),
    }
}

fn accept(
    site: &Site,
    offer: &Offer,
    package: OwnedHandle,
    lock: OwnedHandle,
    requester: OwnedHandle,
) -> Result<(Process, Takeover), InstallError> {
    let chosen = Version::parse(&offer.version).ok_or(InstallError::NotChosen)?;
    let selection = Selection {
        current: site.current,
        chosen,
    };
    let manifest = verify_manifest(
        site.trusted_key,
        offer.manifest.as_bytes(),
        &offer.signature,
        selection,
    )?;

    let takeover = Takeover::new(
        site,
        manifest,
        offer.identity,
        &File::from(package),
        File::from(lock),
    )?;
    // 要求者必須是仍在執行的安裝版主程式。
    let requester = Process::from_handle(requester)?;
    if requester.has_exited(Duration::ZERO)? {
        return Err(InstallError::Expired);
    }
    if !takeover.registered.is(&requester.image()?)? {
        return Err(InstallError::UnknownRequester);
    }
    if process::others_running(&site.app(), &[requester.id()])? {
        return Err(InstallError::OtherInstances);
    }
    Ok((requester, takeover))
}

/// 已接手的更新。持有期間套件不能被寫入、改名或刪除，也不能開始另一次更新。
pub struct Takeover {
    package: ReadyPackage,
    folder: Folder,
    registered: Registered,
    /// 原版主程式的 SHA-256。
    original: [u8; 32],
    /// 新版主程式應有的內容。
    expected: MainFile,
    // 最後才釋放。
    _lock: File,
}

impl Takeover {
    pub fn new(
        site: &Site,
        manifest: VerifiedManifest,
        identity: FileIdentity,
        package: &File,
        lock: File,
    ) -> Result<Self, InstallError> {
        let folder = Folder::open(site.local_app_data)?;
        folder.confirm_lock(&lock)?;
        let package = ReadyPackage::adopt(site.local_app_data, package, identity, &manifest)?;
        let expected = msi::inspect(package.path(), manifest.version())?;
        let registered = installed::inspect_with(site.records, site.local_app_data, site.current)?;
        let original = hash_file(&mut process::open_locked(&site.app())?)?;
        // 執行中的副本必須與安裝版相同，兩者才會有相同的公鑰與規則。
        if hash_file(&mut process::open_locked(site.running)?)? != original {
            return Err(InstallError::UnknownRequester);
        }
        Ok(Self {
            package,
            folder,
            registered,
            original,
            expected,
            _lock: lock,
        })
    }

    fn report(&self, site: &Site, outcome: Outcome) -> Report {
        Report {
            from: site.current.to_string(),
            to: self.package.version().to_string(),
            outcome,
            reopened: None,
            leftover: vec![site.running.display().to_string()],
        }
    }

    /// 主程式還在執行，不安裝。套件仍屬於主程式，因此只記錄，不刪除。
    fn give_up(&self, site: &Site, reason: &InstallError) {
        let reason = reason.to_string();
        let mut report = self.report(site, Outcome::NotStarted { reason });
        let package = self.package.path().display().to_string();
        report.leftover.push(package);
        let _ = report::save(&self.folder, true, &report);
    }

    /// 主程式已結束。安裝一次，核對並記錄結果，最後重開核實過的程式。
    pub fn install(self, site: &Site) -> Report {
        let mut report = self.report(site, Outcome::Unknown);
        report.outcome = match self.start(site, &report) {
            Ok(installer) => outcome(wait(installer, site.limits.retry)),
            Err(error) => Outcome::NotStarted {
                reason: error.to_string(),
            },
        };

        let app = match report.outcome {
            Outcome::Installed | Outcome::RestartRequired => {
                let updated = self.updated(site);
                if updated.is_none() && report.outcome == Outcome::Installed {
                    report.outcome = Outcome::Unconfirmed;
                    self.untouched(site)
                } else {
                    updated
                }
            }
            // 即將重新開機，不再啟動程式。
            Outcome::RestartStarted => None,
            _ => self.untouched(site),
        };
        report.reopened = app.as_ref().map(|app| app.version.to_string());

        // 安裝程式已結束，才解除保護。
        if let Err(path) = self.package.discard() {
            report.leftover.push(path.display().to_string());
        }
        // 先寫好結果再開啟程式，讓它一啟動就能讀到。
        let _ = report::save(&self.folder, true, &report);
        if let Some(app) = app
            && site.system.launch(&app.path).is_err()
        {
            report.reopened = None;
            let _ = report::amend(&self.folder, &report);
        }
        report
    }

    /// 最後一次確認後啟動安裝程式。任何一項不符都不啟動。
    fn start(&self, site: &Site, report: &Report) -> Result<Box<dyn Installer>, InstallError> {
        let app = site.app();
        // 主程式結束後，系統還需要一點時間才會放開執行檔。
        let released = process::wait_until(site.limits.release, |_| {
            process::in_use(&app).map(|in_use| !in_use)
        })?;
        if !released {
            return Err(InstallError::OtherInstances);
        }
        if self.untouched(site).is_none() {
            return Err(InstallError::Changed);
        }
        self.package.check()?;
        // 沒有紀錄就不開始，否則中斷後無從得知曾經安裝過。
        report::save(&self.folder, false, report)?;
        Ok(site.system.start_installer(self.package.path())?)
    }

    /// 原版仍完整時，鎖住並回傳它。
    fn untouched(&self, site: &Site) -> Option<App> {
        let app = App::find(site, site.current)?;
        let mut file = app.lock.try_clone().ok()?;
        (hash_file(&mut file).ok()? == self.original).then_some(app)
    }

    /// 新版的登記、版本與檔案內容都正確時，鎖住並回傳它。
    fn updated(&self, site: &Site) -> Option<App> {
        let app = App::find(site, self.package.version())?;
        (msi::file(&app.path).ok()? == self.expected).then_some(app)
    }
}

/// 已登記的主程式。持有期間不能被替換，因此啟動的就是核對過的檔案。
struct App {
    path: PathBuf,
    version: Version,
    lock: File,
}

impl App {
    fn find(site: &Site, version: Version) -> Option<Self> {
        let path = site.app();
        let lock = process::open_locked(&path).ok()?;
        // 鎖住之後才核對登記，查到的就是鎖住的檔案。
        installed::inspect_with(site.records, site.local_app_data, version).ok()?;
        Some(Self {
            path,
            version,
            lock,
        })
    }
}

/// 等到安裝程式結束。等待本身失敗時結果仍不明，因此持續保護套件並重試等待，不重新安裝。
fn wait(mut installer: Box<dyn Installer>, retry: Duration) -> u32 {
    loop {
        match installer.wait() {
            Ok(code) => return code,
            Err(_) => thread::sleep(retry),
        }
    }
}

/// Windows Installer 的退出碼。`Installed` 之後仍須核對才算數。
fn outcome(code: u32) -> Outcome {
    match code {
        0 => Outcome::Installed,
        1602 => Outcome::Cancelled,
        1618 => Outcome::Busy,
        1641 => Outcome::RestartStarted,
        3010 => Outcome::RestartRequired,
        code => Outcome::Failed { code },
    }
}

impl Site<'_> {
    pub fn app(&self) -> PathBuf {
        self.local_app_data.join(INSTALLED_PATH)
    }
}

impl From<StagingError> for InstallError {
    fn from(error: StagingError) -> Self {
        Self::Package(error.to_string())
    }
}
