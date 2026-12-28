//! Velopack 全量更新。驗證與下載在工作執行緒；使用者放行前不落地。
mod source;
use super::{
    CheckError, GitHubReleases, Outcome, ReleaseSource, Response, Version,
    download::{Cancellation, Progress},
    evaluate,
    integration::{Edition, Failure, Leaving, Package, Ready, Refusal, Startup, UpdateBackend},
    staging,
};
use source::{SOURCE, Source};
use std::{
    fs::{self, File},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use trust::{CHANNEL, TrustedFeed, TrustedPackage};
use velopack::{
    UpdateCheck, UpdateManager, VelopackApp,
    locator::{LocationContext, auto_locate_app_manifest},
};
#[cfg(feature = "acceptance")]
pub mod acceptance;
mod cache;
mod receipt;
use super::integration::is_same_place;
pub mod trust;

const APP_ID: &str = if cfg!(feature = "acceptance") {
    "FolderHelm.VelopackV1"
} else {
    "FolderHelm"
};
const MAIN_EXE: &str = "folderhelm.exe";
pub struct Updates;

fn home() -> anyhow::Result<PathBuf> {
    Ok(staging::local_app_data()?.join(APP_ID))
}

fn plain(path: &Path, directory: bool) -> anyhow::Result<()> {
    let m = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        m.file_attributes() & 0x400 == 0 && m.is_dir() == directory,
        "拒絕非預期路徑"
    );
    Ok(())
}

fn installation() -> anyhow::Result<PathBuf> {
    let root = home()?;
    let current = root.join("current");
    let exe = current.join(MAIN_EXE);
    anyhow::ensure!(is_same_place(&std::env::current_exe()?, &exe), "不是安裝版");
    for d in [&root, &current, &root.join("packages")] {
        plain(d, true)?;
    }
    for f in [exe, current.join("sq.version"), root.join("Update.exe")] {
        plain(&f, false)?;
    }
    let l = auto_locate_app_manifest(LocationContext::FromCurrentExe)?;
    anyhow::ensure!(
        is_same_place(&l.get_root_dir(), &root)
            && is_same_place(&l.get_packages_dir(), &root.join("packages"))
            && is_same_place(&l.get_update_path(), &root.join("Update.exe"))
            && l.get_manifest_id() == APP_ID
            && l.get_manifest_channel() == CHANNEL
            && l.get_manifest_version().to_string() == Version::current().to_string()
            && !l.get_is_portable(),
        "安裝資訊不符"
    );
    Ok(root)
}

/// 只讓受管理的安裝版觸發 SDK 的舊版清理。未經使用者確認不得套用快取。
pub fn startup() {
    #[cfg(feature = "acceptance")]
    std::hint::black_box(concat!(
        "FH-PACK:FolderHelm.VelopackV1:",
        env!("CARGO_PKG_VERSION"),
        ";"
    ));
    #[cfg(not(feature = "acceptance"))]
    std::hint::black_box(concat!(
        "FH-PACK:FolderHelm:",
        env!("CARGO_PKG_VERSION"),
        ";"
    ));
    let hook = std::env::args_os()
        .nth(1)
        .is_some_and(|a| a.to_string_lossy().starts_with("--veloapp-"));
    if (hook || installation().is_ok()) && std::env::args_os().all(|s| s.to_str().is_some()) {
        VelopackApp::build().set_auto_apply_on_startup(false).run();
    }
}

fn failure(e: impl ToString) -> Failure {
    Failure {
        reason: e.to_string(),
        leftover: None,
    }
}

impl ReleaseSource for Updates {
    fn latest(&self) -> Result<Response, CheckError> {
        SOURCE.latest(GitHubReleases.latest()?)
    }
}

impl UpdateBackend for Updates {
    fn startup(&self) -> Startup {
        let Ok(root) = installation() else {
            return Startup::Known {
                edition: Edition::Portable,
                finished: None,
            };
        };
        let packages = root.join("packages");
        cache::cleanup(&packages);
        receipt::inspect(&packages, Version::current())
    }
    fn download(
        &self,
        v: Version,
        c: &Cancellation,
        p: &mut dyn FnMut(Progress),
    ) -> Result<Box<dyn Package>, Failure> {
        let root = installation().map_err(failure)?;
        let (feed, package) = SOURCE.download(v, c, p).map_err(failure)?;
        Ok(Box::new(Pending {
            root,
            feed,
            package,
        }))
    }
}

struct Pending {
    root: PathBuf,
    feed: TrustedFeed,
    package: TrustedPackage,
}
impl Pending {
    fn reject(self: Box<Self>, reason: impl ToString) -> Refusal {
        Refusal {
            reason: reason.to_string(),
            package: self,
            leftover: None,
        }
    }
    fn apply(&self) -> anyhow::Result<HandedOff> {
        anyhow::ensure!(self.root == installation()?, "安裝位置已改變");
        let m = UpdateManager::new(self.feed.clone(), None, None)?;
        let UpdateCheck::UpdateAvailable(info) = m.check_for_updates()? else {
            anyhow::bail!("沒有可用更新")
        };
        let target = &info.TargetFullRelease;
        let verified = self
            .feed
            .latest()
            .ok_or_else(|| anyhow::anyhow!("缺少完整更新包"))?;
        anyhow::ensure!(
            target.Version == self.package.version().to_string()
                && target.FileName == verified.FileName
                && target.SHA256 == verified.SHA256
                && target.PackageId == APP_ID,
            "更新目標已改變"
        );
        let path = self.root.join("packages").join(&target.FileName);
        let guard = cache::stage(&path, self.package.content())?;
        let args: Vec<&str> = if cfg!(feature = "acceptance") {
            vec!["--fh-restarted"]
        } else {
            vec![]
        };
        let record = receipt::begin(
            &self.root.join("packages"),
            Version::current(),
            self.package.version(),
        )?;
        if let Err(e) = m.wait_exit_then_apply_updates(&*info, true, true, args) {
            let _ = staging::dispose(&record);
            return Err(e.into());
        }
        Ok(HandedOff {
            _guard: guard,
            _record: record,
        })
    }
}

impl Package for Pending {
    fn begin(self: Box<Self>, v: Version) -> Result<Box<dyn Ready>, Refusal> {
        if self.package.version() != v {
            return Err(self.reject("更新版本改變"));
        }
        Ok(self)
    }
    fn discard(self: Box<Self>) -> Option<PathBuf> {
        None
    }
}
impl Ready for Pending {
    fn cancel(self: Box<Self>) -> (Box<dyn Package>, Option<PathBuf>) {
        (self, None)
    }
    fn commit(self: Box<Self>) -> Result<Box<dyn Leaving>, Refusal> {
        match self.apply() {
            Ok(handoff) => Ok(Box::new(handoff)),
            Err(e) => Err(self.reject(e)),
        }
    }
}
struct HandedOff {
    _guard: File,
    _record: File,
}
impl Leaving for HandedOff {
    fn reclaim(self: Box<Self>) -> Result<Refusal, Box<dyn Leaving>> {
        Err(self)
    }
}

#[cfg(all(feature = "acceptance", test))]
mod fixtures {
    use super::*;
    #[test]
    #[ignore = "requires pack.ps1 -Acceptance"]
    fn verifies_real_upgrade_without_installing() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/vp-acceptance");
        let key: [u8; 32] = fs::read(root.join("public-key"))
            .unwrap()
            .try_into()
            .unwrap();
        let dir = root.join("0.1.1");
        let feed = TrustedFeed::open(&key, &dir).unwrap();
        let old = Version::new(0, 1, 0);
        let new = Version::new(0, 1, 1);
        let asset = feed.latest().unwrap();
        assert_eq!(asset.NotesMarkdown, "預覽測試 0.1.1");
        let approved = feed.open_package(old, new, &dir).unwrap();
        assert_eq!(approved.version(), new);
        assert!(feed.open_package(new, new, &dir).is_err());
        let mut other = approved.content().to_vec();
        other[0] ^= 1;
        assert!(feed.verify_bytes(old, new, other).is_err());
        assert!(TrustedFeed::open(&[0; 32], &dir).is_err());
        assert!(installation().is_err());
    }
}
