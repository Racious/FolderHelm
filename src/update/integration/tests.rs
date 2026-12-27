//! 啟動判斷與正式底層的接線。更新工作的流程以替身測試，見 `tests/update_ui.rs`。

use std::{cell::Cell, io::Write};

use super::*;
use crate::update::{
    installed::product_code,
    staging::{
        Folder,
        tests::{MANIFEST, Root, SELECTION, public_key, signature},
    },
    verify::verify_manifest,
};

fn report() -> Report {
    Report {
        from: "0.1.0".into(),
        to: "0.1.1".into(),
        outcome: Outcome::Installed,
        reopened: None,
        leftover: Vec::new(),
    }
}

/// 模擬系統登記，取得真正的安裝證明。
fn installation() -> Installation {
    use crate::update::installed::{InstallerRecords, Product, identify_with};

    struct Records(PathBuf);
    impl InstallerRecords for Records {
        fn related_products(&self, _: &str) -> io::Result<Vec<String>> {
            Ok(vec![product_code(Version::new(0, 1, 0))])
        }
        fn product(&self, _: &str) -> io::Result<Option<Product>> {
            Ok(Some(Product {
                installed: true,
                version: "0.1.0".into(),
            }))
        }
        fn component(&self, _: &str, _: &str) -> io::Result<Option<PathBuf>> {
            Ok(Some(self.0.clone()))
        }
    }

    let root = Root::new();
    let app = root.0.join(INSTALLED_PATH);
    std::fs::create_dir_all(app.parent().unwrap()).unwrap();
    std::fs::write(&app, "樣本").unwrap();
    let version = Version::new(0, 1, 0);
    identify_with(&Records(app.clone()), &root.0, &app, version).unwrap()
}

#[test]
fn startup_state_decides_what_is_allowed() {
    let installed = installation();
    let missing = || Err(NotInstalled::NotRegistered);
    let known = |edition, finished| Startup::Known { edition, finished };
    let broken = || Err("暫時無法讀取".to_string());

    for trusted in [true, false] {
        let edition = match trusted {
            true => Edition::Automatic,
            false => Edition::Untrusted,
        };
        // 執行位置寫法不同但仍核實為安裝版，結果相同。
        for at_home in [true, false] {
            let check = |status| inspect(Ok(at_home), || Ok(installed.clone()), trusted, || status);
            assert_eq!(check(Ok(Status::InProgress)), Startup::InProgress);
            assert_eq!(check(Ok(Status::Idle)), known(edition.clone(), None));
            assert_eq!(
                check(Ok(Status::Finished(report()))),
                known(edition.clone(), Some(report()))
            );
            assert_eq!(check(broken()), Startup::Unknown("暫時無法讀取".into()));
        }
        // 安裝途中登記可能不完整，仍須看得到進行中與結果，但不能自動更新。
        let check = |status| inspect(Ok(true), missing, trusted, || status);
        let unverified = Edition::Unverified(NotInstalled::NotRegistered);
        assert_eq!(check(Ok(Status::InProgress)), Startup::InProgress);
        assert_eq!(check(broken()), Startup::Unknown("暫時無法讀取".into()));
        assert_eq!(
            check(Ok(Status::Finished(report()))),
            known(unverified, Some(report()))
        );
    }

    let lost = inspect(
        Err(io::Error::other("找不到")),
        || Ok(installed.clone()),
        true,
        || Ok(Status::Idle),
    );
    assert!(matches!(lost, Startup::Unknown(_)));
}

#[test]
fn portable_copy_never_takes_the_installed_result() {
    let asked = Cell::new(0);
    let startup = inspect(
        Ok(false),
        || Err(NotInstalled::DifferentFile),
        true,
        || {
            asked.set(asked.get() + 1);
            Ok(Status::Finished(report()))
        },
    );
    let portable = Startup::Known {
        edition: Edition::Portable,
        finished: None,
    };
    assert_eq!((startup, asked.get()), (portable, 0));
}

#[test]
fn same_place_ignores_how_the_path_is_written() {
    let root = Root::new();
    let app = root.0.join("程式.exe");
    std::fs::write(&app, "樣本").unwrap();
    let upper = PathBuf::from(app.to_str().unwrap().to_uppercase());
    let detour = root.0.join(".").join("程式.exe");
    assert!(is_same_place(&app, &upper));
    assert!(is_same_place(&detour, &app));
    let other = root.0.join("其他.exe");
    assert!(!is_same_place(&app, &other), "不存在的檔案");
    std::fs::write(&other, "樣本").unwrap();
    assert!(!is_same_place(&app, &other), "內容相同的副本");
}

/// 真實的套件經正式接線交出；沒有公鑰時立即退回，而且由更新工作刪除。
#[test]
fn real_package_is_refused_without_a_key_and_removed() {
    assert!(!download::trust_available());

    /// 直接交出已備妥的套件，之後全走正式接線。
    struct Prepared(std::sync::Mutex<Option<ReadyPackage>>);
    impl UpdateBackend for Prepared {
        fn startup(&self) -> Startup {
            unreachable!()
        }
        fn download(
            &self,
            _: Version,
            _: &Cancellation,
            _: &mut dyn FnMut(Progress),
        ) -> Result<Box<dyn Package>, Failure> {
            Ok(Box::new(self.0.lock().unwrap().take().unwrap()))
        }
    }

    let root = Root::new();
    let key = public_key();
    let manifest =
        verify_manifest(Some(&key), MANIFEST.as_bytes(), &signature(), SELECTION).unwrap();
    let mut draft = Folder::open(&root.0)
        .unwrap()
        .create(|| Ok("套件.msi".into()))
        .unwrap();
    draft.write_all(b"abc").unwrap();
    let package = draft.finish(&manifest).unwrap();
    assert_eq!(root.files().unwrap(), ["套件.msi"]);

    let backend = Prepared(std::sync::Mutex::new(Some(package)));
    let (_job, events) = Job::start(std::sync::Arc::new(backend), SELECTION.chosen).unwrap();
    let events: Vec<_> = futures::executor::block_on(futures::StreamExt::collect(events));
    let [Event::Preparing, Event::Stopped(stopped)] = &events[..] else {
        panic!("{events:?}");
    };
    let StopReason::Failed(reason) = &stopped.reason else {
        panic!("{stopped:?}");
    };
    assert!(reason.contains("沒有內建更新公鑰"), "{reason}");
    assert!(stopped.leftover.is_empty());
    assert!(root.files().unwrap().is_empty(), "套件沒有刪除");
}

#[test]
fn recorded_text_is_cleaned_before_display() {
    let (title, text) = describe(&Report {
        from: "壞掉\u{202E}".into(),
        outcome: Outcome::NotStarted {
            reason: "長".repeat(5000),
        },
        ..report()
    });
    assert_eq!(title, "更新沒有完成");
    assert!(text.contains("不明版本") && !text.contains('\u{202E}'));
    assert!(text.chars().count() < 400);
}

#[test]
fn files_left_by_the_last_update_are_listed() {
    let report = |leftover| Report {
        leftover,
        ..report()
    };
    let (_, text) = describe(&report(vec![
        r"C:\樣本\交接.exe".into(),
        "壞\u{202E}掉".into(),
    ]));
    assert!(
        text.contains(r"C:\樣本\交接.exe") && text.contains("壞掉"),
        "{text}"
    );
    // 紀錄檔遭改動時，內容仍有上限。
    let (_, text) = describe(&report(vec!["長".repeat(5000); 1000]));
    assert!(text.chars().count() < 4000);
}

#[test]
fn only_an_automatic_edition_may_clean_up() {
    let known = |edition, finished| Startup::Known { edition, finished };
    assert!(allows_cleanup(&known(Edition::Automatic, None)));
    assert!(allows_cleanup(&known(Edition::Automatic, Some(report()))));
    for startup in [
        Startup::InProgress,
        Startup::Unknown("不明".into()),
        known(Edition::Portable, None),
        known(Edition::Untrusted, None),
        known(Edition::Unverified(NotInstalled::NotRegistered), None),
    ] {
        assert!(!allows_cleanup(&startup), "{startup:?}");
    }
}
