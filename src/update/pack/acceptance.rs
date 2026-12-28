//! 只編進 acceptance 測試版，無任意來源、安裝位置或執行檔參數。
use super::*;
use std::io::{Read, Write};
const KIT: &str = r"C:\FolderHelmTest";
fn feed() -> PathBuf {
    Path::new(KIT).join("feed")
}
pub(super) fn source() -> anyhow::Result<TrustedFeed> {
    let key: [u8; 32] = fs::read(Path::new(KIT).join("public-key"))?
        .try_into()
        .map_err(|_| anyhow::anyhow!("test key"))?;
    Ok(TrustedFeed::open(&key, &feed())?)
}
pub(super) fn read_package(name: &str, n: u64) -> anyhow::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(feed().join(name))?
        .take(n + 1)
        .read_to_end(&mut b)?;
    Ok(b)
}
fn mark(name: &str) -> anyhow::Result<()> {
    let p = staging::local_app_data()?.join(format!("fh-{name}"));
    writeln!(
        File::create_new(p)?,
        "{} {}",
        Version::current(),
        std::process::id()
    )?;
    Ok(())
}

pub fn run(args: &[std::ffi::OsString], restarted: bool) -> anyhow::Result<()> {
    let root = installation()?;
    let name = std::env::var("USERNAME")?;
    anyhow::ensure!(
        name.starts_with("fha-")
            && name.len() == 12
            && name[4..].bytes().all(|b| b.is_ascii_hexdigit())
    );
    anyhow::ensure!(fs::read_to_string(Path::new(KIT).join("account"))? == name);
    let v = Version::current();
    let old = Version::new(0, 1, 0);
    let next = Version::new(0, 1, 1);
    anyhow::ensure!(args.len() == 1);
    match args[0].to_str() {
        Some("--fh-probe") if !restarted => {
            anyhow::ensure!(matches!(
                Updates.startup(),
                Startup::Known {
                    edition: Edition::Automatic,
                    finished: None
                }
            ));
            mark(&format!("probe-{v}"))
        }
        // 模擬已放行後助手中斷、舊版仍在。下一程序須讀到一次未完成通知。
        Some("--fh-interrupted") if !restarted && v == old => {
            drop(receipt::begin(&root.join("packages"), old, next)?);
            Ok(())
        }
        Some("--fh-recover") if !restarted && v == old => {
            check_result(super::super::integration::Outcome::Unknown)?;
            mark("recovered")
        }
        Some("--fh-restarted") if restarted && v == next => {
            check_result(super::super::integration::Outcome::Installed)?;
            mark("restart")
        }
        Some("--fh-upgrade") if !restarted && v == Version::new(0, 1, 0) => {
            let pending = Updates
                .download(next, &Cancellation::default(), &mut |_| {})
                .map_err(|f| anyhow::anyhow!(f.reason))?;
            let ready = pending.begin(next).map_err(|f| anyhow::anyhow!(f.reason))?;
            anyhow::ensure!(root == installation()?);
            let guard = ready.commit().map_err(|f| anyhow::anyhow!(f.reason))?;
            std::mem::forget(guard); // 同正式版，持有檔案直到程序退出
            Ok(())
        }
        _ => anyhow::bail!("unexpected validation launch"),
    }
}

fn check_result(expected: super::super::integration::Outcome) -> anyhow::Result<()> {
    let Startup::Known {
        edition: Edition::Automatic,
        finished: Some(report),
    } = Updates.startup()
    else {
        anyhow::bail!("missing result")
    };
    anyhow::ensure!(report.from == "0.1.0" && report.to == "0.1.1" && report.outcome == expected);
    anyhow::ensure!(matches!(
        Updates.startup(),
        Startup::Known { finished: None, .. }
    ));
    Ok(())
}
