//! 以官方 SDK 讀取本機發行清單。標示「SDK」的測試只驗證 SDK 的行為，其餘驗證轉接後的結果。
//!
//! 測試用的安裝目錄與發行清單都建在 `CARGO_TARGET_TMPDIR`，結束後刪除；不連線，也不安裝。

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use folderhelm::{
    cli::{Launch, Location},
    ui,
    update::{
        CheckError, Outcome, Release, Version,
        preferences::{PreferenceStore, skip, stop_skipping},
        state::Origin,
    },
};
use folderhelm_velopack::{APP_ID, check, prompts};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use velopack::{Error, UpdateCheck, UpdateManager, locator, sources::FileSource};

const EXE: &str = env!("CARGO_BIN_EXE_folderhelm-velopack");
const NOTES: &str = "預覽測試\n- 第二行";

/// 隔離的安裝目錄（0.1.0）與發行清單。
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let folder = format!("feed-{}-{name}", std::process::id());
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder);
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        for folder in ["app/current", "app/packages", "feed"] {
            fs::create_dir_all(fixture.0.join(folder)).unwrap();
        }
        // SDK 只確認檔案存在；空檔案無法執行，因此不可能真的套用更新。
        fs::write(fixture.0.join("app/Update.exe"), []).unwrap();
        let manifest = format!(
            "<package><metadata><id>{APP_ID}</id><version>0.1.0</version>\
             <mainExe>folderhelm-velopack.exe</mainExe><channel>win</channel></metadata></package>"
        );
        fs::write(fixture.0.join("app/current/sq.version"), manifest).unwrap();
        fixture
    }

    fn with_assets(name: &str, assets: Value) -> Self {
        let fixture = Self::new(name);
        fixture.publish(assets);
        fixture
    }

    fn publish(&self, assets: Value) {
        self.write_feed(&json!({ "Assets": assets }).to_string());
    }

    fn write_feed(&self, text: &str) {
        fs::write(self.feed().join("releases.win.json"), text).unwrap();
    }

    fn feed(&self) -> PathBuf {
        self.0.join("feed")
    }

    fn manager(&self) -> UpdateManager {
        let config = locator::create_config_from_root_dir(self.0.join("app"));
        UpdateManager::new(FileSource::new(self.feed()), None, Some(config)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn package_name(version: &str) -> String {
    format!("{APP_ID}-{version}-full.nupkg")
}

fn asset(version: &str, content: &[u8]) -> Value {
    json!({
        "PackageId": APP_ID,
        "Version": version,
        "Type": "Full",
        "FileName": package_name(version),
        "SHA1": "",
        "SHA256": format!("{:x}", Sha256::digest(content)),
        "Size": content.len(),
        "NotesMarkdown": NOTES,
        "NotesHtml": "",
    })
}

fn available(version: Version) -> Result<Outcome, CheckError> {
    let notes = NOTES.to_string();
    Ok(Outcome::Available(Release { version, notes }))
}

#[derive(Default)]
struct Memory(Mutex<Option<Version>>);

impl PreferenceStore for Memory {
    fn skipped(&self) -> io::Result<Option<Version>> {
        Ok(*self.0.lock().unwrap())
    }

    fn set_skipped(&self, version: Option<Version>) -> io::Result<()> {
        *self.0.lock().unwrap() = version;
        Ok(())
    }
}

#[test]
fn newer_version_is_reported_with_its_notes() {
    let assets = json!([asset("0.1.0", b"old"), asset("0.1.1", b"new")]);
    let fixture = Fixture::with_assets("newer", assets);
    assert_eq!(check(&fixture.manager()), available(Version::new(0, 1, 1)));
}

#[test]
fn same_and_older_versions_are_not_updates() {
    for (version, latest) in [
        ("0.1.0", Version::new(0, 1, 0)),
        ("0.0.9", Version::new(0, 0, 9)),
    ] {
        let fixture = Fixture::with_assets(version, json!([asset(version, b"x")]));
        let expected = Ok(Outcome::UpToDate { latest });
        assert_eq!(check(&fixture.manager()), expected, "{version}");
    }
    let empty = Fixture::with_assets("empty", json!([]));
    assert_eq!(check(&empty.manager()), Ok(Outcome::NoRelease));
}

#[test]
fn skipping_hides_only_that_version_from_automatic_checks() {
    let fixture = Fixture::with_assets("skip", json!([asset("0.1.1", b"x")]));
    let store = Memory::default();
    let shown = |origin| prompts(origin, &check(&fixture.manager()).unwrap(), &store);

    assert!(shown(Origin::Automatic));
    skip(&store, Version::new(0, 1, 1)).unwrap();
    assert!(!shown(Origin::Automatic));
    assert!(shown(Origin::Manual));

    fixture.publish(json!([asset("0.1.1", b"x"), asset("0.1.2", b"y")]));
    assert!(shown(Origin::Automatic));
}

#[test]
fn reminding_later_is_not_skipping() {
    let fixture = Fixture::with_assets("later", json!([asset("0.1.1", b"x")]));
    let store = Memory::default();
    let shown = || {
        prompts(
            Origin::Automatic,
            &check(&fixture.manager()).unwrap(),
            &store,
        )
    };

    // 既有畫面的「稍後提醒」就是解除對這一版的略過。
    stop_skipping(&store, Version::new(0, 1, 1)).unwrap();
    assert!(shown());
    skip(&store, Version::new(0, 1, 1)).unwrap();
    stop_skipping(&store, Version::new(0, 1, 1)).unwrap();
    assert!(shown());
}

#[test]
fn unreadable_feeds_are_never_updates() {
    let fixture = Fixture::new("unreadable");
    let manager = fixture.manager();
    assert_eq!(check(&manager), Err(CheckError::Offline), "沒有清單");
    for (text, expected) in [
        ("", Err(CheckError::Malformed)),
        ("not json {{{", Err(CheckError::Malformed)),
        ("[]", Err(CheckError::Malformed)),
        (r#"{"Assets":"0.1.1"}"#, Err(CheckError::Malformed)),
        // SDK 把缺少清單與無法辨識的版本都當成沒有發行。
        ("{}", Ok(Outcome::NoRelease)),
        (
            r#"{"Assets":[{"Type":"Full","Version":"new"}]}"#,
            Ok(Outcome::NoRelease),
        ),
    ] {
        fixture.write_feed(text);
        assert_eq!(check(&manager), expected, "{text}");
    }
}

/// SDK 會接受這些資料並回報有新版，由轉接層拒絕。
#[test]
fn incomplete_assets_accepted_by_the_sdk_are_refused() {
    let fixture = Fixture::new("incomplete");
    let manager = fixture.manager();
    for (field, value) in [
        ("PackageId", json!("Other.App")),
        ("FileName", json!("..\\..\\evil-full.nupkg")),
        ("FileName", json!("C:/evil-full.nupkg")),
        ("FileName", json!("")),
        ("SHA256", json!("")),
        ("SHA256", json!("z".repeat(64))),
        ("Size", json!(0)),
        ("Version", json!("0.1.1-beta")),
    ] {
        let mut changed = asset("0.1.1", b"x");
        changed[field] = value.clone();
        fixture.publish(json!([changed]));
        let sdk = manager.check_for_updates().unwrap();
        let accepted = matches!(sdk, UpdateCheck::UpdateAvailable(_));
        assert!(accepted, "SDK 的行為已改變：{field} {value}");
        let refused = Err(CheckError::Malformed);
        assert_eq!(check(&manager), refused, "{field} {value}");
    }
}

/// SDK：沒有安裝時無法建立管理員。
#[test]
fn sdk_manager_requires_an_installation() {
    let result = UpdateManager::new(FileSource::new("unused"), None, None);
    assert!(matches!(result, Err(Error::NotInstalled(_))));
}

/// SDK：雜湊只能發現檔案損壞。套件與清單一起被換掉時照樣通過，因此不能代替發行者驗證。
#[test]
fn sdk_checksum_does_not_prove_the_publisher() {
    let fixture = Fixture::with_assets("checksum", json!([asset("0.1.1", b"original")]));
    let manager = fixture.manager();
    let package = fixture.feed().join(package_name("0.1.1"));
    let download = || {
        let UpdateCheck::UpdateAvailable(update) = manager.check_for_updates().unwrap() else {
            panic!("應該有新版");
        };
        manager.download_updates(&update, None)
    };
    let stored = fixture.0.join("app/packages").join(package_name("0.1.1"));

    fs::write(&package, b"replaced").unwrap();
    assert!(matches!(download(), Err(Error::ChecksumInvalid(..))));
    assert!(!stored.exists());

    fixture.publish(json!([asset("0.1.1", b"replaced")]));
    download().unwrap();
    assert_eq!(fs::read(stored).unwrap(), b"replaced");
}

struct Smoke {
    code: Option<i32>,
    lines: Vec<String>,
}

fn run(exe: &Path, arguments: &[OsString]) -> Smoke {
    let output = Command::new(exe).args(arguments).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    Smoke {
        code: output.status.code(),
        lines: text.lines().map(str::to_owned).collect(),
    }
}

#[test]
fn smoke_without_installation_starts_velopack_before_gpui() {
    let smoke = run(Path::new(EXE), &["--smoke".into()]);
    assert_eq!(smoke.code, Some(0));
    assert_eq!(smoke.lines.len(), 3, "{:?}", smoke.lines);
    assert_eq!(smoke.lines[0], "1 Velopack 啟動流程：true");
    assert!(smoke.lines[1].starts_with("2 沒有安裝："));
    assert_eq!(smoke.lines[2], "3 GPUI 已啟動，視窗數：0");
}

/// 掛勾參數在其他工作之前就結束程式，證明啟動流程真的由 SDK 執行。
#[test]
fn hook_arguments_exit_before_anything_else() {
    let hook = ["--veloapp-install", "0.1.0", "--smoke"].map(OsString::from);
    let smoke = run(Path::new(EXE), &hook);
    assert_eq!(smoke.code, Some(0));
    assert!(smoke.lines.is_empty(), "{:?}", smoke.lines);
}

/// 執行檔放進隔離的安裝目錄後，SDK 能自行找到位置並讀取清單。
#[test]
fn smoke_in_an_isolated_layout_reads_the_feed() {
    let fixture = Fixture::with_assets("layout", json!([asset("0.1.1", b"x")]));
    let exe = fixture.0.join("app/current/folderhelm-velopack.exe");
    fs::copy(EXE, &exe).unwrap();
    let arguments = ["--smoke".into(), "--feed".into(), fixture.feed().into()];
    let smoke = run(&exe, &arguments);
    assert_eq!(smoke.code, Some(0));
    let found = &smoke.lines[1];
    assert!(found.starts_with(&format!("2 已安裝：{APP_ID} 0.1.0")));
    assert!(found.contains("Ok(Available("), "{found}");
    assert!(found.contains("預覽測試"), "{found}");
    assert_eq!(smoke.lines[2], "3 GPUI 已啟動，視窗數：0");
}

/// 非 Unicode 的路徑會讓 SDK panic，因此略過啟動流程。
#[test]
fn arguments_that_are_not_unicode_do_not_crash() {
    let argument = OsString::from_wide(&[0xD800]);
    let output = Command::new(EXE).arg(argument).output().unwrap();
    let message = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{message}");
    assert!(message.contains("啟動流程：false"), "{message}");
}

#[test]
fn demo_does_not_offer_the_existing_updater() {
    let launch = Launch::Browse {
        location: Location::Demo,
        measure: false,
    };
    assert!(!ui::offers_updates(&launch));
}
