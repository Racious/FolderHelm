//! 發行者與套件內容的驗證。
//!
//! `real_` 開頭的測試使用 `packaging/build.ps1` 以官方 vpk 產生的套件，必須先執行它；其餘測試使用
//! 當場產生的小型套件與拋棄式金鑰。所有寫入都在 `CARGO_TARGET_TMPDIR`，不執行任何套件內容。

use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

use ed25519_dalek::{Signer, SigningKey};
use folderhelm::update::{CheckError, Outcome, Release, Version};
use folderhelm_velopack::{
    APP_ID, check,
    trust::{CHANNEL, TrustError, TrustedFeed, TrustedPackage, signed_message},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use velopack::{Error, UpdateCheck, UpdateManager, UpdateOptions, locator, sources::FileSource};
use zip::{ZipWriter, write::SimpleFileOptions};

const V010: Version = Version::new(0, 1, 0);
const V011: Version = Version::new(0, 1, 1);
const V012: Version = Version::new(0, 1, 2);
const NOTES: &str = "預覽測試\n- 第二行";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = format!("trust-{}-{name}", std::process::id());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder);
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), content).unwrap();
    }

    /// 建立已安裝 `version` 的隔離目錄。Update.exe 是空檔案，無法執行。
    fn install(&self, version: Version) -> locator::VelopackLocatorConfig {
        let root = self.0.join(format!("app-{version}"));
        fs::create_dir_all(root.join("current")).unwrap();
        fs::create_dir_all(root.join("packages")).unwrap();
        fs::write(root.join("Update.exe"), []).unwrap();
        let manifest = manifest(&version.to_string(), &[]);
        fs::write(root.join("current/sq.version"), manifest).unwrap();
        locator::create_config_from_root_dir(root)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn new_key() -> SigningKey {
    let mut seed = [0; 32];
    getrandom::fill(&mut seed).unwrap();
    SigningKey::from_bytes(&seed)
}

/// `changes` 取代指定元素的內容。
fn manifest(version: &str, changes: &[(&str, &str)]) -> String {
    let mut text = String::from("<package><metadata>");
    for (name, value) in [
        ("id", APP_ID),
        ("version", version),
        ("channel", CHANNEL),
        ("mainExe", "folderhelm-velopack.exe"),
        ("os", "win"),
        ("machineArchitecture", "x64"),
    ] {
        let changed = changes.iter().find(|change| change.0 == name);
        let value = changed.map_or(value, |change| change.1);
        text.push_str(&format!("<{name}>{value}</{name}>"));
    }
    text + "</metadata></package>"
}

fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in entries {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn package(manifest: &str) -> Vec<u8> {
    archive(&[
        ("app.nuspec", manifest),
        ("lib/app/sq.version", manifest),
        ("lib/app/folderhelm-velopack.exe", "x"),
    ])
}

fn name(version: &str) -> String {
    format!("{APP_ID}-{version}-full.nupkg")
}

fn asset(version: &str, content: &[u8]) -> Value {
    json!({
        "PackageId": APP_ID,
        "Version": version,
        "Type": "Full",
        "FileName": name(version),
        "SHA1": "",
        "SHA256": format!("{:X}", Sha256::digest(content)),
        "Size": content.len(),
        "NotesMarkdown": NOTES,
        "NotesHTML": "",
    })
}

fn feed(assets: Value) -> Vec<u8> {
    json!({ "Assets": assets }).to_string().into_bytes()
}

/// 由受信任的測試金鑰簽署後驗證。
fn trust(feed: &[u8]) -> Result<TrustedFeed, TrustError> {
    let key = new_key();
    let signature = key.sign(&signed_message(CHANNEL, feed)).to_bytes();
    TrustedFeed::verify(key.verifying_key().as_bytes(), feed, &signature)
}

/// 受信任的簽署者發行 0.1.1，套件內容為 `content`。
fn publish(folder: &Folder, content: &[u8]) -> Result<TrustedPackage, TrustError> {
    folder.write(&name("0.1.1"), content);
    let feed = trust(&feed(json!([asset("0.1.1", content)]))).unwrap();
    feed.open_package(V010, V011, &folder.0)
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/velopack-v2a")
}

fn real(version: &str) -> PathBuf {
    let folder = root().join("output").join(version);
    let ready = folder.join("releases.win.json.sig").exists();
    assert!(ready, "請先執行 experiments/velopack/packaging/build.ps1");
    folder
}

/// 公鑰由測試端另外提供，不從發行資料夾取得。
fn real_key() -> [u8; 32] {
    let key = fs::read(root().join("trust/public-key")).unwrap();
    key.try_into().unwrap()
}

/// 把實包複製到可以更動的資料夾。
fn copy_real(name: &str) -> Folder {
    let folder = Folder::new(name);
    for entry in fs::read_dir(real("0.1.1")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), folder.0.join(entry.file_name())).unwrap();
    }
    folder
}

#[test]
fn real_update_is_verified_and_offered() {
    let folder = Folder::new("offered");
    let feed = TrustedFeed::open(&real_key(), &real("0.1.1")).unwrap();
    let manager = UpdateManager::new(feed.clone(), None, Some(folder.install(V010))).unwrap();
    let notes = NOTES.to_string();
    let expected = Outcome::Available(Release {
        version: V011,
        notes,
    });
    assert_eq!(check(&manager), Ok(expected));

    let package = feed.open_package(V010, V011, &real("0.1.1")).unwrap();
    assert_eq!(package.version(), V011);
    let file = fs::read(real("0.1.1").join(name("0.1.1"))).unwrap();
    assert!(package.content() == file);
}

#[test]
fn real_update_is_not_offered_to_the_same_or_newer_version() {
    let folder = Folder::new("current");
    let feed = TrustedFeed::open(&real_key(), &real("0.1.1")).unwrap();
    for current in [V011, V012] {
        let manager = UpdateManager::new(feed.clone(), None, Some(folder.install(current)));
        let expected = Outcome::UpToDate { latest: V011 };
        assert_eq!(check(&manager.unwrap()), Ok(expected));
        let refused = feed.open_package(current, V011, &real("0.1.1"));
        assert_eq!(refused.unwrap_err(), TrustError::NotNewer);
    }
    // 清單也列出 0.1.0，但不能用來降版。
    let refused = feed.open_package(V011, V010, &real("0.1.1"));
    assert_eq!(refused.unwrap_err(), TrustError::NotNewer);
    let missing = feed.open_package(V010, V012, &real("0.1.1"));
    assert_eq!(missing.unwrap_err(), TrustError::Missing);
}

#[test]
fn real_feed_needs_the_right_key_and_signature() {
    let folder = copy_real("signature");
    let open = |key: &[u8; 32]| TrustedFeed::open(key, &folder.0).map(|_| ());
    let key = real_key();
    assert_eq!(open(&key), Ok(()));
    let other = new_key().verifying_key().to_bytes();
    assert_eq!(open(&other), Err(TrustError::Signature));
    assert_eq!(open(&[0; 32]), Err(TrustError::Key), "弱金鑰");

    let file = folder.0.join("releases.win.json.sig");
    let mut signature = fs::read(&file).unwrap();
    signature[10] ^= 1;
    fs::write(&file, &signature).unwrap();
    assert_eq!(open(&key), Err(TrustError::Signature), "改過的簽章");
    fs::write(&file, &signature[..63]).unwrap();
    assert_eq!(open(&key), Err(TrustError::Signature), "過短的簽章");
    fs::write(&file, [&signature[..], b"x"].concat()).unwrap();
    assert_eq!(open(&key), Err(TrustError::TooLarge), "過長的簽章");
    fs::remove_file(&file).unwrap();
    let missing = TrustError::Read(std::io::ErrorKind::NotFound);
    assert_eq!(open(&key), Err(missing), "沒有簽章");
}

#[test]
fn real_package_replacements_are_refused() {
    let folder = copy_real("replaced");
    let feed = TrustedFeed::open(&real_key(), &folder.0).unwrap();
    let open = || feed.open_package(V010, V011, &folder.0).map(|_| ());
    let original = fs::read(folder.0.join(name("0.1.1"))).unwrap();
    assert_eq!(open(), Ok(()));

    let mut flipped = original.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 1;
    folder.write(&name("0.1.1"), &flipped);
    assert_eq!(open(), Err(TrustError::Package("SHA-256")));
    folder.write(&name("0.1.1"), &original[..original.len() - 1]);
    assert_eq!(open(), Err(TrustError::Package("大小")));
    folder.write(&name("0.1.1"), [&original[..], b"x"].concat());
    assert_eq!(open(), Err(TrustError::Package("大小")));
    fs::remove_file(folder.0.join(name("0.1.1"))).unwrap();
    let missing = TrustError::Read(std::io::ErrorKind::NotFound);
    assert_eq!(open(), Err(missing));
}

/// 清單與套件一起換掉：SDK 照樣接受，簽章驗證拒絕。
#[test]
fn real_feed_and_package_replaced_together_are_refused() {
    let folder = copy_real("both");
    let content = package(&manifest("0.1.1", &[]));
    folder.write(&name("0.1.1"), &content);
    let replaced = feed(json!([asset("0.1.1", &content)]));
    folder.write("releases.win.json", replaced);

    let source = FileSource::new(&folder.0);
    let manager = UpdateManager::new(source, None, Some(folder.install(V010))).unwrap();
    let UpdateCheck::UpdateAvailable(update) = manager.check_for_updates().unwrap() else {
        panic!("SDK 的行為已改變");
    };
    manager.download_updates(&update, None).unwrap();

    let refused = TrustedFeed::open(&real_key(), &folder.0).unwrap_err();
    assert_eq!(refused, TrustError::Signature);
}

/// 受信任的簽署者把 0.1.0 的實包當成 0.1.1 發行。
#[test]
fn real_package_signed_as_another_version_is_refused() {
    let folder = Folder::new("mislabelled");
    let old = fs::read(real("0.1.0").join(name("0.1.0"))).unwrap();
    let refused = publish(&folder, &old).unwrap_err();
    assert_eq!(refused, TrustError::Package("版本"));
}

/// 驗證之後，磁碟上的檔案再怎麼改變都不影響結果。
#[test]
fn verified_data_is_not_read_again() {
    let folder = Folder::new("held");
    let content = package(&manifest("0.1.1", &[]));
    folder.write(&name("0.1.1"), &content);
    let key = new_key();
    let feed = feed(json!([asset("0.1.1", &content)]));
    folder.write("releases.win.json", &feed);
    let signature = key.sign(&signed_message(CHANNEL, &feed)).to_bytes();
    folder.write("releases.win.json.sig", signature);

    let trusted = TrustedFeed::open(key.verifying_key().as_bytes(), &folder.0).unwrap();
    let package = trusted.open_package(V010, V011, &folder.0).unwrap();
    folder.write("releases.win.json", "{}");
    folder.write(&name("0.1.1"), "replaced");
    let manager = UpdateManager::new(trusted, None, Some(folder.install(V010))).unwrap();
    assert!(matches!(check(&manager), Ok(Outcome::Available(_))));
    assert!(package.content() == content);
}

#[test]
fn signed_feeds_with_invalid_fields_are_refused() {
    for (field, value) in [
        ("PackageId", json!("Other.App")),
        ("Version", json!("0.1.2")),
        ("Version", json!("0.1.1-beta")),
        ("Type", json!("Delta")),
        ("FileName", json!(name("0.1.2"))),
        ("FileName", json!(format!("..\\{}", name("0.1.1")))),
        ("FileName", json!(format!("C:/{}", name("0.1.1")))),
        ("SHA256", json!("")),
        ("SHA256", json!("z".repeat(64))),
        ("Size", json!(0)),
        ("Size", json!(u64::MAX)),
    ] {
        let mut changed = asset("0.1.1", b"x");
        changed[field] = value.clone();
        let refused = trust(&feed(json!([changed]))).unwrap_err();
        // 版本改變時，先發現的是檔名不符。
        let expected = match value.as_str() {
            Some("0.1.2") => "FileName",
            _ => field,
        };
        assert_eq!(refused, TrustError::Asset(expected), "{field} {value}");
    }
}

#[test]
fn ambiguous_or_malformed_signed_feeds_are_refused() {
    let one = asset("0.1.1", b"x");
    let twice = trust(&feed(json!([one, one]))).unwrap_err();
    assert_eq!(twice, TrustError::Asset("Version"));

    let text = String::from_utf8(feed(json!([one]))).unwrap();
    for changed in [
        text.replace(r#""Size":1"#, r#""Size":1,"Size":2"#),
        text.replace(r#""Size":1"#, r#""Size":1,"size":2"#),
        text.replace(r#""Size":1"#, r#""Size":-1"#),
        text.replace(r#""Size":1,"#, ""),
        format!("{text}{text}"),
        "{}".into(),
        String::new(),
    ] {
        assert_ne!(changed, text);
        let refused = trust(changed.as_bytes()).unwrap_err();
        assert_eq!(refused, TrustError::Malformed, "{changed}");
    }
}

#[test]
fn feeds_of_other_channels_are_refused() {
    let key = new_key();
    let feed = feed(json!([asset("0.1.1", b"x")]));
    let verify = |message: &[u8]| {
        let signature = key.sign(message).to_bytes();
        TrustedFeed::verify(key.verifying_key().as_bytes(), &feed, &signature).map(|_| ())
    };
    assert_eq!(verify(&signed_message(CHANNEL, &feed)), Ok(()));
    let beta = signed_message("beta", &feed);
    assert_eq!(verify(&beta), Err(TrustError::Signature));
    assert_eq!(verify(&feed), Err(TrustError::Signature), "只簽清單");

    let folder = Folder::new("channel");
    let options = UpdateOptions {
        ExplicitChannel: Some("beta".into()),
        ..Default::default()
    };
    let source = trust(&feed).unwrap();
    let manager = UpdateManager::new(source, Some(options), Some(folder.install(V010))).unwrap();
    assert_eq!(check(&manager), Err(CheckError::Malformed));
}

/// 簽章、大小與雜湊都正確，但套件內容與清單不一致。
#[test]
fn signed_packages_with_other_contents_are_refused() {
    let folder = Folder::new("contents");
    let valid = manifest("0.1.1", &[]);
    assert!(publish(&folder, &package(&valid)).is_ok());

    for (change, part) in [
        (("id", "Other.App"), "識別碼"),
        (("version", "0.1.0"), "版本"),
        (("version", "0.1.1-beta"), "版本"),
        (("channel", "beta"), "通道"),
        (("mainExe", "other.exe"), "主程式"),
        (("os", "linux"), "平台"),
        (("machineArchitecture", "arm64"), "平台"),
    ] {
        let refused = publish(&folder, &package(&manifest("0.1.1", &[change])));
        assert_eq!(
            refused.unwrap_err(),
            TrustError::Package(part),
            "{change:?}"
        );
    }

    let old = manifest("0.1.0", &[]);
    let program = ("lib/app/folderhelm-velopack.exe", "x");
    let installed = ("lib/app/sq.version", valid.as_str());
    for (entries, part) in [
        (vec![("app.nuspec", valid.as_str()), installed], "主程式"),
        (
            vec![("app.nuspec", old.as_str()), installed, program],
            "資訊檔",
        ),
        (vec![("app.nuspec", valid.as_str()), program], "資訊檔"),
        (vec![installed, program], "資訊檔"),
        (
            vec![
                ("a.nuspec", valid.as_str()),
                ("b.nuspec", valid.as_str()),
                installed,
                program,
            ],
            "資訊檔",
        ),
    ] {
        let refused = publish(&folder, &archive(&entries)).unwrap_err();
        assert_eq!(refused, TrustError::Package(part));
    }
    let refused = publish(&folder, b"not a package").unwrap_err();
    assert_eq!(refused, TrustError::Package("格式"));
}

/// 驗證後不會把套件交給 SDK，安裝目錄維持原狀。
#[test]
fn nothing_is_downloaded() {
    let folder = Folder::new("download");
    let config = folder.install(V010);
    let packages = config.PackagesDir.clone();
    let source = trust(&feed(json!([asset("0.1.1", b"x")]))).unwrap();
    let manager = UpdateManager::new(source, None, Some(config)).unwrap();
    let UpdateCheck::UpdateAvailable(update) = manager.check_for_updates().unwrap() else {
        panic!("應該有新版");
    };
    let refused = manager.download_updates(&update, None);
    assert!(matches!(refused, Err(Error::NotSupported(_))));
    let files = fs::read_dir(packages).unwrap();
    let names: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
    assert!(
        !names
            .iter()
            .any(|name| name.to_string_lossy().contains("nupkg")),
        "{names:?}"
    );
}
