//! 模擬「上次執行留下檔案，這次啟動才清理」。留下檔案的物件都先丟棄，只靠磁碟上的內容重建。
//!
//! 檔案、紀錄、DPAPI 與驗簽都是真的；只有安裝登記、公鑰與時鐘換成測試用的。

use std::{
    cell::Cell,
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
    process::Command,
    sync::{Barrier, mpsc},
    time::{Duration, Instant},
};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

use super::*;
use crate::update::{
    cleanup::{
        Kept, Summary,
        tests::{Area, HOUR, TICK, junction, updater_name},
    },
    installed::{Product, product_code},
    staging::{Details, Proof, ReadyPackage, last_activity},
};

const OLD: Version = Version::new(0, 1, 0);
const NEW: Version = Version::new(0, 1, 1);
const SELECTION: Selection = Selection {
    current: OLD,
    chosen: NEW,
};
const PROGRAM: &[u8] = b"installed program";

/// 只存在測試記憶體的金鑰。
fn key() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

/// `version` 已安裝在 `root` 之下的登記。
struct Registered<'a> {
    root: &'a Path,
    version: Version,
}

impl InstallerRecords for Registered<'_> {
    fn related_products(&self, _: &str) -> io::Result<Vec<String>> {
        Ok(vec![product_code(self.version)])
    }

    fn product(&self, _: &str) -> io::Result<Option<Product>> {
        Ok(Some(Product {
            installed: true,
            version: self.version.to_string(),
        }))
    }

    fn component(&self, _: &str, _: &str) -> io::Result<Option<PathBuf>> {
        Ok(Some(self.root.join(INSTALLED_PATH)))
    }
}

/// 以 `root` 為使用者資料夾，模擬安裝版 `current` 啟動後的清理。
pub fn clean_as_installed(
    root: &Path,
    trusted_key: &[u8],
    current: Version,
    now: SystemTime,
) -> Summary {
    let app = root.join(INSTALLED_PATH);
    if !app.exists() {
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, PROGRAM).unwrap();
    }
    let records = Registered {
        root,
        version: current,
    };
    let site = Site {
        trusted_key: Some(trusted_key),
        history: &[],
        current,
        local_app_data: root,
        running: &app,
        records: &records,
        now: &|| now,
        paused: &|| false,
    };
    finished(clean_with(&site))
}

/// 檔案最後活動的時間。
pub fn last_used(path: &Path) -> SystemTime {
    last_activity(&attributes(path)).unwrap().unwrap()
}

fn attributes(path: &Path) -> fs::File {
    let file = fs::OpenOptions::new().access_mode(0x80).open(path);
    file.unwrap()
}

fn finished(result: Result<Cleanup, Skipped>) -> Summary {
    match result {
        Ok(Cleanup::Finished(summary)) => summary,
        other => panic!("{other:?}"),
    }
}

fn manifest(content: &[u8], version: Version) -> Vec<u8> {
    let sha256: String = Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        r#"{{"schema":1,"product":"FolderHelm","target":"windows-x86_64","version":"{version}","asset":"FolderHelm-{version}-x64.msi","size":{},"sha256":"{sha256}"}}"#,
        content.len()
    )
    .into_bytes()
}

fn package_name() -> String {
    package_name_of(NEW)
}

fn package_name_of(version: Version) -> String {
    let random = staging::random_name().unwrap();
    format!("FolderHelm-{version}-x64-{random}.msi")
}

/// 依正式流程驗簽、建檔並從磁碟重驗的套件，尚未留下紀錄。
fn package(area: &Area, content: &[u8]) -> ReadyPackage {
    package_of(area, content, SELECTION)
}

fn package_of(area: &Area, content: &[u8], selection: Selection) -> ReadyPackage {
    let manifest = manifest(content, selection.chosen);
    let signature = key().sign(&manifest).to_bytes().to_vec();
    let trusted = key().verifying_key().to_bytes();
    let verified = verify_manifest(Some(&trusted), &manifest, &signature, selection).unwrap();
    let name = || Ok(package_name_of(selection.chosen));
    let mut draft = area.folder().create(name).unwrap();
    draft.write_all(content).unwrap();
    draft.finish(&verified).unwrap().with_proof(Proof {
        manifest,
        signature,
    })
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().into()
}

/// 留下一份套件與紀錄，回傳檔名。
fn leave_package(area: &Area, content: &[u8]) -> String {
    let package = package(area, content);
    package.record(SELECTION).unwrap();
    name_of(package.path())
}

/// 留下一份交接程式的副本與紀錄，回傳檔名。
fn leave_updater(area: &Area, content: &[u8], version: Version) -> String {
    let mut draft = area.folder().create(|| Ok(updater_name())).unwrap();
    draft.write_all(content).unwrap();
    let copy = draft.seal(&Sha256::digest(content).into()).unwrap();
    copy.record_updater(version).unwrap();
    name_of(copy.path())
}

fn record_path(area: &Area, name: &str) -> PathBuf {
    let folder = area.root().join(r"FolderHelm\update-records");
    folder.join(format!("{name}.record"))
}

fn later(area: &Area, name: &str, idle: Duration) -> SystemTime {
    last_used(&area.path(name)) + idle
}

fn clean(area: &Area, current: Version, now: SystemTime) -> Summary {
    let trusted = key().verifying_key().to_bytes();
    clean_as_installed(&area.root(), &trusted, current, now)
}

/// 1000 小時後清理，檔案因 `reason` 保留。
fn assert_kept(area: &Area, name: &str, reason: Kept) {
    let summary = clean(area, OLD, later(area, name, 1000 * HOUR));
    assert!(summary.deleted.is_empty(), "{summary:?}");
    assert_eq!(summary.reason(name), Some(reason), "{summary:?}");
}

/// 現有檔案的紀錄。同一個帳戶的程式可以寫入任意內容。
fn record_for(area: &Area, name: &str, origin: Origin) -> Record {
    record_in(&area.root(), name, origin)
}

fn record_in(root: &Path, name: &str, origin: Origin) -> Record {
    let path = root.join(r"FolderHelm\updates").join(name);
    let content = fs::read(&path).unwrap();
    let details = Details::read(&attributes(&path)).unwrap();
    Record {
        name: name.into(),
        identity: details.identity,
        created: details.created,
        size: details.size,
        sha256: Sha256::digest(content).into(),
        origin,
    }
}

fn origin_of(content: &[u8]) -> Origin {
    origin_with(content, SELECTION)
}

/// 以既有打包模組產生真正的 MSI；只產生檔案，不安裝。
fn real_msi() -> Vec<u8> {
    let area = Area::new();
    let folder = area.root().join("packages");
    fs::create_dir(&folder).unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/update/install/packages.ps1");
    let made = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-Folder")
        .arg(&folder)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    fs::read(folder.join("good.msi")).unwrap()
}

#[test]
fn a_package_left_by_an_earlier_run_is_cleaned_once() {
    let content = real_msi();
    // 沒有更新成功與更新成功後，都能清理當時下載的套件。
    for current in [OLD, NEW] {
        let area = Area::new();
        let name = leave_package(&area, &content);
        let boundary = later(&area, &name, 24 * HOUR);
        let early = clean(&area, current, boundary);
        assert_eq!(early.reason(&name), Some(Kept::Recent));
        assert!(record_path(&area, &name).exists());
        // 前一次為了核對而讀取過，重新取得最後活動時間。
        let now = later(&area, &name, 25 * HOUR);

        let first = clean(&area, current, now);
        assert_eq!(first.deleted, [name.as_str()], "{first:?}");
        assert_eq!(first.deleted_bytes, content.len() as u64);
        assert!(!area.path(&name).exists() && !record_path(&area, &name).exists());

        let second = clean(&area, current, now);
        assert!(second.deleted.is_empty() && second.failed.is_empty());
        assert_eq!(second.deleted_bytes, 0);
        area.assert_outside_untouched();
    }
}

#[test]
fn one_tick_past_24_hours_is_enough() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let now = later(&area, &name, 24 * HOUR + TICK);
    assert_eq!(clean(&area, OLD, now).deleted, [name.as_str()]);
}

#[test]
fn the_original_manifest_must_verify_again() {
    let area = Area::new();
    let content = b"package";
    let name = {
        let package = package(&area, content);
        name_of(package.path())
    };
    // 沒有紀錄就沒有證據。
    assert_kept(&area, &name, Kept::NoEvidence);

    let Origin::Package {
        manifest,
        signature,
        ..
    } = origin_of(content)
    else {
        unreachable!()
    };
    let origin = |current: &str, chosen: &str, manifest: &str, signature: &[u8]| Origin::Package {
        current: current.into(),
        chosen: chosen.into(),
        manifest: manifest.into(),
        signature: signature.into(),
    };
    let mut broken = signature.clone();
    broken[10] ^= 1;
    let other = SigningKey::from_bytes(&[8; 32]).sign(manifest.as_bytes());
    let edited = manifest.replace("0.1.1", "0.1.2");
    for forged in [
        origin("0.1.0", "0.1.1", &manifest, &broken),
        origin("0.1.0", "0.1.1", &manifest, &signature[..63]),
        origin("0.1.0", "0.1.1", &manifest, &other.to_bytes()),
        origin("0.1.0", "0.1.2", &edited, &signature),
        origin("0.1.0", "0.1.1", &format!("{manifest} "), &signature),
        // 不是當時選擇的版本，或不是升級。
        origin("0.1.0", "0.1.2", &manifest, &signature),
        origin("0.1.1", "0.1.1", &manifest, &signature),
        origin("0.2.0", "0.1.1", &manifest, &signature),
        origin("", "0.1.1", &manifest, &signature),
        // 簽章正確，但屬於內容不同的套件。
        origin_of(b"PACKAGE"),
        origin_of(b"longer package"),
    ] {
        let record = record_for(&area, &name, forged);
        records::save(&area.root(), &record).unwrap();
        assert_kept(&area, &name, Kept::NoEvidence);
        fs::remove_file(record_path(&area, &name)).unwrap();
    }

    // 其他條件不變，換成正確的紀錄就能清理。
    let record = record_for(&area, &name, origin_of(content));
    records::save(&area.root(), &record).unwrap();
    let now = later(&area, &name, 25 * HOUR);
    assert_eq!(clean(&area, OLD, now).deleted, [name.as_str()]);
}

#[test]
fn the_file_name_must_match_the_signed_version() {
    let area = Area::new();
    let other = package_name().replace("0.1.1", "0.1.2");
    let lock = "install.lock".to_string();
    for name in [other, lock, "使用者的檔案.msi".into()] {
        drop(area.folder());
        fs::write(area.path(&name), "package").unwrap();
        let record = record_for(&area, &name, origin_of(b"package"));
        records::save(&area.root(), &record).unwrap();
        assert_kept(&area, &name, Kept::NoEvidence);
    }
}

#[test]
fn a_record_alone_never_authorises_deletion() {
    let area = Area::new();
    drop(area.folder());
    // 同一個帳戶的程式，替任意檔案寫下有效的紀錄。
    let victim = updater_name();
    fs::write(area.path(&victim), "someone else's program").unwrap();
    for version in ["0.1.0", "0.1.1", ""] {
        let origin = Origin::Updater {
            version: version.into(),
        };
        let record = record_for(&area, &victim, origin);
        records::save(&area.root(), &record).unwrap();
        assert_eq!(records::load(&area.root()).unwrap(), [record]);
        assert_kept(&area, &victim, Kept::NoEvidence);
        fs::remove_file(record_path(&area, &victim)).unwrap();
    }
    // 謊報內容，讓紀錄看起來與安裝版相同。
    let origin = Origin::Updater {
        version: OLD.to_string(),
    };
    let mut record = record_for(&area, &victim, origin);
    record.sha256 = Sha256::digest(PROGRAM).into();
    records::save(&area.root(), &record).unwrap();
    assert_kept(&area, &victim, Kept::Changed);
}

#[test]
fn updater_copies_must_match_the_installed_program() {
    let area = Area::new();
    let same = leave_updater(&area, PROGRAM, OLD);
    let other = leave_updater(&area, b"another program", OLD);
    let old = leave_updater(&area, PROGRAM, Version::new(0, 0, 9));
    let now = later(&area, &old, 25 * HOUR);

    // 已更新成新版：留下的都是舊版副本，無法證明。
    let app = area.root().join(INSTALLED_PATH);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, "new program").unwrap();
    let updated = clean(&area, NEW, now);
    assert!(updated.deleted.is_empty(), "{updated:?}");
    for name in [&same, &other, &old] {
        assert_eq!(updated.reason(name), Some(Kept::NoEvidence));
        assert!(record_path(&area, name).exists());
    }

    // 仍是原版：只清理內容與版本都相同的那一份。
    fs::write(&app, PROGRAM).unwrap();
    let summary = clean(&area, OLD, now);
    assert_eq!(summary.deleted, [same.as_str()], "{summary:?}");
    assert_eq!(summary.deleted_bytes, PROGRAM.len() as u64);
    assert_eq!(summary.reason(&other), Some(Kept::NoEvidence));
    assert_eq!(summary.reason(&old), Some(Kept::NoEvidence));
}

#[test]
fn damaged_or_moved_records_are_ignored() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let path = record_path(&area, &name);
    let good = fs::read(&path).unwrap();
    let readable = |needle: &str| good.windows(needle.len()).any(|at| at == needle.as_bytes());
    assert!(!readable("FolderHelm") && !readable("0.1.1"), "沒有加密");

    let flipped = |at: usize| {
        let mut bytes = good.clone();
        bytes[at] ^= 1;
        bytes
    };
    for bytes in [
        Vec::new(),
        b"{}".to_vec(),
        good[..good.len() - 1].to_vec(),
        good[..good.len() / 2].to_vec(),
        flipped(good.len() / 2),
        flipped(good.len() - 1),
        vec![0; records::MAX_SIZE + 1],
    ] {
        fs::write(&path, &bytes).unwrap();
        assert_kept(&area, &name, Kept::NoEvidence);
        assert_eq!(fs::read(&path).unwrap(), bytes, "不認得的內容不動");
    }

    // 把別的檔案的紀錄搬來用。
    let other = leave_package(&area, b"package");
    fs::rename(record_path(&area, &other), &path).unwrap();
    assert!(records::load(&area.root()).unwrap().is_empty());
    fs::remove_file(area.path(&other)).unwrap();
    assert_kept(&area, &name, Kept::NoEvidence);

    // 內容正確，但還有其他名稱指向它，或其實是資料夾。
    fs::write(&path, &good).unwrap();
    let link = area.outside().join("link");
    fs::hard_link(&path, &link).unwrap();
    assert_kept(&area, &name, Kept::NoEvidence);
    fs::remove_file(&link).unwrap();
    fs::remove_file(&path).unwrap();
    junction(&path, &area.outside());
    assert_kept(&area, &name, Kept::NoEvidence);
    area.assert_outside_untouched();
    fs::remove_dir(&path).unwrap();

    fs::write(&path, &good).unwrap();
    let now = later(&area, &name, 25 * HOUR);
    assert!(clean(&area, OLD, now).deleted.contains(&name.into()));
}

#[test]
fn a_linked_record_folder_is_rejected() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let folder = area.root().join(r"FolderHelm\update-records");
    let moved = area.root().join("moved");
    fs::rename(&folder, &moved).unwrap();
    junction(&folder, &moved);
    let loaded = records::load(&area.root());
    assert!(matches!(loaded, Err(StagingError::UnsafePath)));
    // 也不能經由連結寫到別處。
    let record = record_for(&area, &name, origin_of(b"package"));
    let saved = records::save(&area.root(), &record);
    assert!(matches!(saved, Err(StagingError::UnsafePath)));
    assert_eq!(fs::read_dir(&moved).unwrap().count(), 1);
    fs::remove_dir(&folder).unwrap();
}

#[test]
fn an_old_record_cannot_be_replayed() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let record = fs::read(record_path(&area, &name)).unwrap();
    let now = later(&area, &name, 25 * HOUR);
    assert_eq!(clean(&area, OLD, now).deleted, [name.as_str()]);

    // 放回舊紀錄，並以同名、同內容的新檔案頂替。
    fs::write(record_path(&area, &name), &record).unwrap();
    fs::write(area.path(&name), "package").unwrap();
    assert_kept(&area, &name, Kept::Replaced);

    // 檔案不在時，只回收紀錄。
    fs::remove_file(area.path(&name)).unwrap();
    let summary = clean(&area, OLD, now);
    assert_eq!((summary.deleted.len(), summary.deleted_bytes), (0, 0));
    assert!(!record_path(&area, &name).exists());
}

/// 檔案識別碼相同、建立時間不同，也不是當初的檔案。
#[test]
fn the_creation_time_must_match() {
    let area = Area::new();
    let name = {
        let package = package(&area, b"package");
        name_of(package.path())
    };
    let mut record = record_for(&area, &name, origin_of(b"package"));
    record.created += 1;
    records::save(&area.root(), &record).unwrap();
    assert_kept(&area, &name, Kept::Replaced);
}

#[test]
fn discarded_files_take_their_records_along() {
    let area = Area::new();
    let package = package(&area, b"package");
    package.record(SELECTION).unwrap();
    let path = record_path(&area, &name_of(package.path()));
    assert!(path.exists());
    // 另一個程序接手後刪除的，也會回收同一筆紀錄。
    let second = package.second_lock().unwrap();
    let (identity, verified) = (package.identity(), package.manifest().clone());
    let adopted = ReadyPackage::adopt(&area.root(), &second, identity, &verified).unwrap();
    drop((package, second));
    adopted.discard().unwrap();
    assert!(!path.exists());

    let mut draft = area.folder().create(|| Ok(updater_name())).unwrap();
    draft.write_all(b"copy").unwrap();
    let copy = draft.seal(&Sha256::digest(b"copy").into()).unwrap();
    copy.record_updater(OLD).unwrap();
    let path = record_path(&area, &name_of(copy.path()));
    assert!(path.exists());
    assert_eq!(copy.discard(), None);
    assert!(!path.exists());
}

#[test]
fn records_are_limited_and_failures_leave_nothing() {
    let area = Area::new();
    let blocked = area.root().join(r"FolderHelm\update-records");
    let package = package(&area, b"package");
    // 同名的檔案占住位置，無法建立資料夾。
    fs::write(&blocked, "使用者的檔案").unwrap();
    assert!(package.record(SELECTION).is_err());
    assert_eq!(fs::read(&blocked).unwrap(), "使用者的檔案".as_bytes());
    let name = name_of(package.path());
    drop(package);
    fs::remove_file(&blocked).unwrap();

    let mut large = record_for(&area, &name, origin_of(b"package"));
    large.origin = Origin::Updater {
        version: "0".repeat(records::MAX_SIZE),
    };
    assert!(records::save(&area.root(), &large).is_err());
    assert_eq!(fs::read_dir(&blocked).unwrap().count(), 0);

    let record = record_for(&area, &name, origin_of(b"package"));
    records::save(&area.root(), &record).unwrap();
    let saved = fs::read(record_path(&area, &name)).unwrap();
    // 不覆寫既有的紀錄。
    assert!(records::save(&area.root(), &record).is_err());
    assert_eq!(fs::read(record_path(&area, &name)).unwrap(), saved);
    for number in 1..records::MAX_RECORDS {
        fs::write(blocked.join(format!("占位 {number}")), "").unwrap();
    }
    let other = Record {
        name: package_name(),
        ..record
    };
    assert!(records::save(&area.root(), &other).is_err());
    let count = fs::read_dir(&blocked).unwrap().count();
    assert_eq!(count, records::MAX_RECORDS);
}

/// 建檔途中中斷：草稿沒有紀錄，只能保留。
#[test]
fn unfinished_files_are_kept() {
    let area = Area::new();
    let mut draft = area.folder().create(|| Ok(package_name())).unwrap();
    draft.write_all(b"pack").unwrap();
    drop(draft);
    let result = "install-result.json.0123456789abcdef0123456789abcdef.tmp";
    fs::write(area.path(result), "{}").unwrap();
    let name = leave_package(&area, b"package");
    let now = later(&area, &name, 1000 * HOUR);
    let summary = clean(&area, OLD, now);
    assert_eq!(summary.deleted, [name.as_str()]);
    assert_eq!(summary.reason(result), Some(Kept::NoEvidence));
    // 草稿、結果暫存與兩個鎖。
    assert_eq!(summary.kept.len(), 4, "{summary:?}");
}

#[test]
fn only_a_verified_installation_with_a_key_cleans() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let now = later(&area, &name, 1000 * HOUR);
    let root = area.root();
    let app = root.join(INSTALLED_PATH);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, PROGRAM).unwrap();
    let portable = area.root().join("folderhelm.exe");
    fs::copy(&app, &portable).unwrap();

    let trusted = key().verifying_key().to_bytes();
    let run = |trusted_key: Option<&[u8]>, running: &Path, registered: Version| {
        clean_with(&Site {
            trusted_key,
            history: &[],
            current: OLD,
            local_app_data: &root,
            running,
            records: &Registered {
                root: &root,
                version: registered,
            },
            now: &|| now,
            paused: &|| false,
        })
    };
    assert!(matches!(run(None, &app, OLD), Err(Skipped::NoKey)));
    assert!(matches!(
        run(Some(&[0; 32]), &app, OLD),
        Err(Skipped::NoKey)
    ));
    let portable = run(Some(&trusted), &portable, OLD);
    assert!(matches!(
        portable,
        Err(Skipped::NotInstalled(NotInstalled::DifferentFile))
    ));
    let copy = area.path(leave_updater(&area, PROGRAM, OLD));
    let updater = run(Some(&trusted), &copy, OLD);
    assert!(matches!(updater, Err(Skipped::NotInstalled(_))));
    let unclear = run(Some(&trusted), &app, NEW);
    assert!(matches!(unclear, Err(Skipped::NotInstalled(_))));
    assert!(area.path(&name).exists());

    // 換成別的公鑰：流程照走，但無法證明。
    let other = SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes();
    let summary = finished(run(Some(&other), &app, OLD));
    assert_eq!(summary.reason(&name), Some(Kept::NoEvidence));

    // 更新進行中。
    let folder = area.folder();
    let lock = folder.lock().unwrap().unwrap();
    let busy = run(Some(&trusted), &app, OLD);
    assert!(matches!(busy, Ok(Cleanup::Busy)));
    assert!(record_path(&area, &name).exists());
    drop(lock);
    let summary = finished(run(Some(&trusted), &app, OLD));
    assert!(summary.deleted.contains(&name.into()), "{summary:?}");
}

#[test]
fn nothing_is_created_when_there_was_no_update() {
    let area = Area::new();
    let root = area.root();
    let app = root.join(INSTALLED_PATH);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, PROGRAM).unwrap();
    let trusted = key().verifying_key().to_bytes();
    let run = || {
        clean_with(&Site {
            trusted_key: Some(&trusted),
            history: &[],
            current: OLD,
            local_app_data: &root,
            running: &app,
            records: &Registered {
                root: &root,
                version: OLD,
            },
            now: &SystemTime::now,
            paused: &|| false,
        })
    };
    assert!(matches!(run(), Ok(Cleanup::NoFolder)));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    // 有暫存位置但沒有紀錄時，不另外建立資料夾或鎖。
    drop(area.folder());
    assert!(matches!(run(), Ok(Cleanup::Finished(_))));
    assert_eq!(fs::read_dir(root.join("FolderHelm")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(area.path("")).unwrap().count(), 0);
}

#[test]
fn an_update_takes_priority_at_any_point() {
    let area = Area::new();
    let content = vec![5; 3 * 1024 * 1024];
    let name = leave_package(&area, &content);
    let root = area.root();
    let app = root.join(INSTALLED_PATH);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, PROGRAM).unwrap();
    let trusted = key().verifying_key().to_bytes();
    let run = |allowed: u32| {
        let asked = Cell::new(0);
        let now = later(&area, &name, 25 * HOUR);
        let result = clean_with(&Site {
            trusted_key: Some(&trusted),
            history: &[],
            current: OLD,
            local_app_data: &root,
            running: &app,
            records: &Registered {
                root: &root,
                version: OLD,
            },
            now: &|| now,
            // 前 `allowed` 次詢問時還沒開始更新。
            paused: &|| {
                asked.set(asked.get() + 1);
                asked.get() > allowed
            },
        });
        (finished(result), asked.get())
    };
    // 開始前，以及核對內容的每一塊之前。共 3 塊，加上讀到結尾的一次。
    for allowed in 0..5 {
        let (summary, asked) = run(allowed);
        assert_eq!(summary.reason(&name), Some(Kept::Busy), "{allowed}");
        assert_eq!(asked, allowed + 1, "讓開之後仍在工作");
        assert!(area.path(&name).exists());
    }
    let (summary, _) = run(5);
    assert_eq!(summary.deleted_bytes, content.len() as u64);
}

#[test]
fn simultaneous_launches_count_each_file_once() {
    for _ in 0..10 {
        let area = Area::new();
        let names = [
            leave_package(&area, b"package"),
            leave_package(&area, b"another package"),
        ];
        let now = later(&area, &names[1], 25 * HOUR);
        // 先放好安裝版，兩邊才不會搶著建立。
        clean(&area, OLD, now - 25 * HOUR);
        let now = names.each_ref().map(|name| later(&area, name, 25 * HOUR));
        let now = now.into_iter().max().unwrap();
        let start = Barrier::new(2);
        let run = || {
            start.wait();
            let root = area.root();
            let trusted = key().verifying_key().to_bytes();
            clean_with(&Site {
                trusted_key: Some(&trusted),
                history: &[],
                current: OLD,
                local_app_data: &root,
                running: &root.join(INSTALLED_PATH),
                records: &Registered {
                    root: &root,
                    version: OLD,
                },
                now: &|| now,
                paused: &|| false,
            })
            .unwrap()
        };
        let results = thread::scope(|scope| {
            let other = scope.spawn(run);
            [run(), other.join().unwrap()]
        });
        let last = Cleanup::Finished(clean(&area, OLD, now));
        let mut deleted = Vec::new();
        for result in results.into_iter().chain([last]) {
            if let Cleanup::Finished(summary) = result {
                deleted.extend(summary.deleted);
            }
        }
        deleted.sort();
        let mut expected = names.map(std::ffi::OsString::from);
        expected.sort();
        assert_eq!(deleted, expected);
    }
}

#[test]
fn production_cleanup_is_off() {
    assert!(!ENABLED);
    assert!(!GATE.enabled);
    // 即使其他條件都符合，也不會開始。
    let gate = Gate::new(ENABLED);
    gate.allow();
    assert!(!gate.start(|| panic!("正式清理不該執行")));
}

#[test]
fn an_eligible_launch_cleans_at_most_once() {
    let (sender, received) = mpsc::channel();
    let work = || {
        let sender = sender.clone();
        move || sender.send(thread::current().id()).unwrap()
    };
    let gate = Gate::new(true);
    assert!(!gate.start(work()), "尚未確認是安裝版");
    gate.allow();
    assert!(gate.start(work()));
    assert!(!gate.start(work()));
    let ran = received.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_ne!(ran, thread::current().id());

    // 先開始了更新。
    let gate = Gate::new(true);
    gate.allow();
    gate.pause();
    assert!(!gate.start(work()) && gate.is_paused());
    drop(sender);
    assert!(received.recv().is_err(), "多執行了一次");
}

/// 目前安裝 0.1.1，要更新到 0.1.2。
const NEXT: Selection = Selection {
    current: NEW,
    chosen: Version::new(0, 1, 2),
};

fn records_folder(area: &Area) -> PathBuf {
    area.root().join(r"FolderHelm\update-records")
}

/// 紀錄資料夾內所有項目的名稱與內容；資料夾沒有內容。
fn snapshot(folder: &Path) -> BTreeMap<OsString, Option<Vec<u8>>> {
    let entries = fs::read_dir(folder).unwrap().map(Result::unwrap);
    entries
        .map(|entry| (entry.file_name(), fs::read(entry.path()).ok()))
        .collect()
}

/// 模擬安裝版 `current` 的一次啟動，不預設結果。
fn launch(area: &Area, current: Version, now: SystemTime) -> Result<Cleanup, Skipped> {
    launch_knowing(&[], area, current, now)
}

/// 同 [`launch`]，但新版內建了 `history`。
fn launch_knowing(
    history: &[Release],
    area: &Area,
    current: Version,
    now: SystemTime,
) -> Result<Cleanup, Skipped> {
    let root = area.root();
    let app = root.join(INSTALLED_PATH);
    if !app.exists() {
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, PROGRAM).unwrap();
    }
    clean_with(&Site {
        trusted_key: Some(&key().verifying_key().to_bytes()),
        history,
        current,
        local_app_data: &root,
        running: &app,
        records: &Registered {
            root: &root,
            version: current,
        },
        now: &|| now,
        paused: &|| false,
    })
}

/// 每次成功更新都留下一份舊副本；紀錄額滿後，下一份套件仍能留下證據並清理。
#[test]
fn old_updater_records_make_room_for_the_next_package() {
    let area = Area::new();
    let earliest = leave_updater(&area, b"program 0.0.9", Version::new(0, 0, 9));
    let same = leave_updater(&area, PROGRAM, OLD);
    let mut copies = vec![earliest.clone(), same.clone()];
    for number in 2..records::MAX_RECORDS {
        let content = format!("program {number}");
        copies.push(leave_updater(&area, content.as_bytes(), OLD));
    }
    // 升級後啟動：副本無法證明，紀錄也先留著，退回舊版時還能重新驗證。
    let now = later(&area, copies.last().unwrap(), 25 * HOUR);
    let upgraded = finished(launch(&area, NEW, now));
    assert!(upgraded.deleted.is_empty(), "{upgraded:?}");
    assert_eq!(
        records::load(&area.root()).unwrap().len(),
        records::MAX_RECORDS
    );

    let content = real_msi();
    let package = package_of(&area, &content, NEXT);
    package.record(NEXT).unwrap();
    let name = name_of(package.path());
    drop(package);
    let kept = records::load(&area.root()).unwrap();
    assert_eq!(kept.len(), records::MAX_RECORDS);
    let has = |name: &str| kept.iter().any(|record| record.name == name);
    // 只讓出需要的一筆，從最舊的版本開始。
    assert!(has(&name) && !has(&earliest) && has(&same));

    let now = later(&area, &name, 25 * HOUR);
    let summary = finished(launch(&area, NEW, now));
    assert_eq!(summary.deleted, [name.as_str()], "{summary:?}");
    assert_eq!(summary.deleted_bytes, content.len() as u64);
    assert!(copies.iter().all(|copy| area.path(copy).exists()));

    // 退回舊版：留著的紀錄仍可重新驗證。
    let summary = finished(launch(&area, OLD, now));
    assert_eq!(summary.deleted, [same.as_str()], "{summary:?}");
}

/// 整個暫存位置都不在了：紀錄已沒有作用，也不重新建立資料夾。
#[test]
fn records_are_recycled_when_the_whole_folder_is_gone() {
    let area = Area::new();
    let package = leave_package(&area, b"package");
    let copy = leave_updater(&area, PROGRAM, OLD);
    let now = later(&area, &copy, 25 * HOUR);
    fs::write(records_folder(&area).join("未知.record"), "?").unwrap();
    fs::remove_dir_all(area.path("")).unwrap();
    for _ in 0..2 {
        assert!(matches!(launch(&area, OLD, now), Ok(Cleanup::NoFolder)));
        assert!(!area.path("").exists());
        assert!(!record_path(&area, &package).exists() && !record_path(&area, &copy).exists());
        // 不認得的內容不動。
        assert_eq!(snapshot(&records_folder(&area)).len(), 1);
    }
}

/// 未知檔案再多，也不會擠掉有效的紀錄。
#[test]
fn unknown_files_do_not_hide_valid_records() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let folder = records_folder(&area);
    for number in 0..records::MAX_RECORDS {
        fs::write(folder.join(format!("!{number}")), "?").unwrap();
        fs::write(folder.join(format!("!{number}.record")), "?").unwrap();
    }
    let unknown = 2 * records::MAX_RECORDS;
    let now = later(&area, &name, 25 * HOUR);
    let summary = finished(launch(&area, OLD, now));
    assert_eq!(summary.deleted, [name.as_str()], "{summary:?}");
    assert_eq!(snapshot(&folder).len(), unknown);

    // 名額被未知檔案占滿時不留紀錄，也不刪除它們。
    let before = snapshot(&folder);
    assert!(package(&area, b"package").record(SELECTION).is_err());
    assert_eq!(snapshot(&folder), before);
}

/// 同時寫入的執行緒不會一起超過上限。
#[test]
fn simultaneous_saves_stay_within_the_limit() {
    const WRITERS: usize = 8;
    for _ in 0..5 {
        let area = Area::new();
        leave_package(&area, b"package");
        let folder = records_folder(&area);
        for number in 1..records::MAX_RECORDS - 2 {
            fs::write(folder.join(format!("占位 {number}")), "").unwrap();
        }
        let packages: Vec<_> = (0..WRITERS).map(|_| package(&area, b"package")).collect();
        let start = Barrier::new(WRITERS);
        let saved = thread::scope(|scope| {
            let writers = packages.iter().map(|package| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    package.record(SELECTION).is_ok()
                })
            });
            let writers: Vec<_> = writers.collect();
            let results = writers.into_iter().map(|writer| writer.join().unwrap());
            results.filter(|saved| *saved).count()
        });
        assert!((1..=2).contains(&saved), "{saved}");
        let count = snapshot(&folder).len();
        assert_eq!(count, records::MAX_RECORDS - 2 + saved);
    }
}

fn origin_with(content: &[u8], selection: Selection) -> Origin {
    let manifest = manifest(content, selection.chosen);
    Origin::Package {
        current: selection.current.to_string(),
        chosen: selection.chosen.to_string(),
        signature: key().sign(&manifest).to_bytes().to_vec(),
        manifest: String::from_utf8(manifest).unwrap(),
    }
}

/// 名額用完時，仍有用或無法確認的內容都不讓出。
#[test]
fn useful_or_unclear_records_are_never_given_up() {
    let area = Area::new();
    drop(area.folder());
    let folder = records_folder(&area);
    let add = |name: String, origin: Origin| {
        fs::write(area.path(&name), "content").unwrap();
        let record = record_for(&area, &name, origin);
        records::save(&area.root(), &record).unwrap();
        record_path(&area, &name)
    };
    let updater = |version: &str| Origin::Updater {
        version: version.into(),
    };
    // 仍有用：舊版當時下載的套件、同版與較新的副本，以及版本無法辨識的副本。
    for _ in 0..20 {
        add(package_name(), origin_of(b"content"));
        add(updater_name(), updater("0.1.1"));
        add(updater_name(), updater("0.2.0"));
    }
    add(updater_name(), updater("不明"));
    // 無法確認：損壞的，以及還有其他名稱的舊副本紀錄。
    let damaged = add(updater_name(), updater("0.1.0"));
    fs::write(&damaged, "damaged").unwrap();
    let linked = add(updater_name(), updater("0.1.0"));
    fs::hard_link(&linked, area.root().join("link")).unwrap();
    // 連往外部的資料夾。
    junction(&folder.join("連結.record"), &area.outside());
    let before = snapshot(&folder);
    assert_eq!(before.len(), records::MAX_RECORDS);

    let next = package_of(&area, b"next", NEXT);
    for _ in 0..2 {
        assert!(next.record(NEXT).is_err());
        assert_eq!(snapshot(&folder), before);
    }
    area.assert_outside_untouched();

    // 只要出現一筆可以讓出的，就能恢復，其餘不變。
    fs::remove_file(&damaged).unwrap();
    let old = add(updater_name(), updater("0.1.0"));
    next.record(NEXT).unwrap();
    assert!(!old.exists());
    let after = snapshot(&folder);
    let unchanged = |(name, content): (&OsString, _)| {
        after.get(name) == Some(content) || name == damaged.file_name().unwrap()
    };
    assert!(before.iter().all(unchanged));
    fs::remove_dir(folder.join("連結.record")).unwrap();
}

/// 額滿時，檔案已不存在的紀錄最先讓出；所指的檔案與其他紀錄都不動。
#[test]
fn records_of_missing_files_are_given_up_first() {
    let area = Area::new();
    let old = leave_updater(&area, b"old program", OLD);
    let missing = leave_package(&area, b"package");
    fs::remove_file(area.path(&missing)).unwrap();
    for number in 2..records::MAX_RECORDS {
        fs::write(records_folder(&area).join(format!("占位 {number}")), "").unwrap();
    }
    package_of(&area, b"next", NEXT).record(NEXT).unwrap();
    assert!(!record_path(&area, &missing).exists());
    assert!(record_path(&area, &old).exists());

    // 再來一份：這次才輪到舊副本的紀錄，副本本體仍在。
    package_of(&area, b"next", NEXT).record(NEXT).unwrap();
    assert!(!record_path(&area, &old).exists());
    assert_eq!(fs::read(area.path(&old)).unwrap(), b"old program");
    let count = snapshot(&records_folder(&area)).len();
    assert_eq!(count, records::MAX_RECORDS);
}

/// 無法確認暫存位置的內容時，不能當成檔案已不存在。
#[test]
fn an_unclear_folder_recycles_nothing() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    leave_updater(&area, PROGRAM, OLD);
    let now = later(&area, &name, 25 * HOUR);
    let updates = area.root().join(r"FolderHelm\updates");
    let moved = area.root().join("moved");
    fs::rename(&updates, &moved).unwrap();
    let before = snapshot(&records_folder(&area));
    let assert_kept = |reason: &str| {
        assert!(launch(&area, OLD, now).is_err(), "{reason}");
        assert!(records::recycle(&area.root()).is_err(), "{reason}");
        assert_eq!(snapshot(&records_folder(&area)), before, "{reason}");
    };

    junction(&updates, &area.outside());
    assert_kept("連往別處");
    fs::remove_dir(&updates).unwrap();

    let gone = area.root().join("gone");
    fs::create_dir(&gone).unwrap();
    junction(&updates, &gone);
    fs::remove_dir(&gone).unwrap();
    assert_kept("連往不存在的位置");
    fs::remove_dir(&updates).unwrap();

    fs::write(&updates, "使用者的檔案").unwrap();
    assert_kept("同名的檔案");
    fs::remove_file(&updates).unwrap();

    fs::rename(&moved, &updates).unwrap();
    let exclusive = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(0x0200_0000)
        .open(&updates)
        .unwrap();
    assert_kept("無法讀取");
    drop(exclusive);

    // 恢復之後，留下的紀錄仍然有用。
    let summary = finished(launch(&area, OLD, now));
    assert_eq!(summary.deleted.len(), 2, "{summary:?}");
    area.assert_outside_untouched();
}

/// 其他程式一直占用紀錄時，在有限時間內放棄，不改動任何內容。
#[test]
fn a_busy_record_folder_is_skipped() {
    let area = Area::new();
    let name = leave_package(&area, b"package");
    let now = later(&area, &name, 25 * HOUR);
    let next = package(&area, b"next");
    let before = snapshot(&records_folder(&area));
    let (ready, held) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    thread::scope(|scope| {
        let area = &area;
        scope.spawn(move || {
            let _held = records::hold(&area.root());
            ready.send(()).unwrap();
            let _ = released.recv();
        });
        held.recv().unwrap();
        let started = Instant::now();
        assert!(next.record(SELECTION).is_err());
        assert!(launch(area, OLD, now).is_err());
        assert!(records::recycle(&area.root()).is_err());
        let identity = Details::read(&attributes(&area.path(&name)))
            .unwrap()
            .identity;
        assert!(records::forget(&area.root(), &name, identity).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
        drop(release);
    });
    assert_eq!(snapshot(&records_folder(&area)), before);
    assert!(area.path(&name).exists());
    next.record(SELECTION).unwrap();
}

const WRITER_ROOT: &str = "FOLDERHELM_TEST_WRITER_ROOT";
const WRITER_NUMBER: &str = "FOLDERHELM_TEST_WRITER_NUMBER";

/// 不同程序同時在上限附近寫入：不會超過上限，也不會讓出別人剛寫好的紀錄。
///
/// 子程序執行的是同一個測試，以環境變數分辨。
#[test]
fn separate_processes_share_the_limit() {
    const WRITERS: usize = 3;
    const EACH: usize = 4;
    let origin = || Origin::Updater {
        version: NEW.to_string(),
    };
    if let Some(root) = std::env::var_os(WRITER_ROOT) {
        let root = Path::new(&root);
        let number = std::env::var(WRITER_NUMBER).unwrap();
        while !root.join("start").exists() {
            thread::sleep(Duration::from_millis(1));
        }
        for item in 0..EACH {
            let record = record_in(root, &format!("{number}-{item}"), origin());
            if records::save(root, &record).is_ok() {
                fs::write(root.join(format!("saved-{number}-{item}")), "").unwrap();
            }
        }
        return;
    }

    let area = Area::new();
    let old = leave_updater(&area, b"old program", OLD);
    let folder = records_folder(&area);
    for number in 1..records::MAX_RECORDS - 4 {
        fs::write(folder.join(format!("占位 {number}")), "").unwrap();
    }
    let children: Vec<_> = (0..WRITERS)
        .map(|number| {
            for item in 0..EACH {
                fs::write(area.path(format!("{number}-{item}")), "content").unwrap();
            }
            let test = "update::cleanup::startup::tests::separate_processes_share_the_limit";
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test])
                .env(WRITER_ROOT, area.root())
                .env(WRITER_NUMBER, number.to_string())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    fs::write(area.root().join("start"), "").unwrap();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }

    // 回報成功的紀錄都還在，而且沒有超過上限。
    let names = (0..WRITERS).flat_map(|number| (0..EACH).map(move |item| (number, item)));
    let mut saved = 0;
    for (number, item) in names {
        let reported = area.root().join(format!("saved-{number}-{item}")).exists();
        let name = format!("{number}-{item}");
        assert_eq!(record_path(&area, &name).exists(), reported, "{name}");
        saved += usize::from(reported);
    }
    // 4 個空位，加上舊副本讓出的一個。
    assert!((1..=5).contains(&saved), "{saved}");
    assert!(snapshot(&folder).len() <= records::MAX_RECORDS);
    assert_eq!(record_path(&area, &old).exists(), saved < 5);
    assert!(area.path(&old).exists());
}

/// 0.1.0 的主程式，內容與任何新版都不同。
fn old_program() -> Vec<u8> {
    (0..300_000_u32)
        .flat_map(|number| number.to_le_bytes())
        .collect()
}

fn release(version: Version, content: &[u8]) -> Release {
    let sha256: String = Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Release::new(version, content.len() as u64, &sha256)
}

fn install_program(area: &Area, content: &[u8]) -> PathBuf {
    let app = area.root().join(INSTALLED_PATH);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, content).unwrap();
    app
}

/// 用同一份歷史清理，檔案因 `reason` 保留。
fn assert_old_kept(history: &[Release], area: &Area, current: Version, name: &str, reason: Kept) {
    let now = later(area, name, 1000 * HOUR);
    let summary = finished(launch_knowing(history, area, current, now));
    assert!(summary.deleted.is_empty(), "{summary:?}");
    assert_eq!(summary.reason(name), Some(reason), "{summary:?}");
    assert!(fs::symlink_metadata(area.path(name)).is_ok());
}

/// 舊版更新時留下副本，所有物件都已放開；內容不同的新版啟動後才清理。相鄰與跳版都一樣。
#[test]
fn an_old_updater_is_cleaned_by_a_newer_version() {
    let content = old_program();
    let history = [
        release(Version::new(0, 0, 9), b"0.0.9"),
        release(OLD, &content),
        release(NEW, b"0.1.1"),
    ];
    for (known, current) in [(&history[..2], NEW), (&history[..], Version::new(0, 3, 0))] {
        let area = Area::new();
        // 與正式流程相同，從已安裝的主程式複製。
        let app = install_program(&area, &content);
        let name = leave_updater(&area, &fs::read(&app).unwrap(), OLD);
        fs::write(&app, "new program").unwrap();
        let unknown = updater_name();
        fs::write(area.path(&unknown), &content).unwrap();

        let boundary = later(&area, &name, 24 * HOUR);
        let early = finished(launch_knowing(known, &area, current, boundary));
        assert_eq!(early.reason(&name), Some(Kept::Recent));
        assert_eq!((early.deleted.len(), early.deleted_bytes), (0, 0));

        let now = later(&area, &name, 25 * HOUR);
        let first = finished(launch_knowing(known, &area, current, now));
        assert_eq!(first.deleted, [name.as_str()], "{first:?}");
        assert_eq!(first.deleted_bytes, 1_200_000);
        assert!(!area.path(&name).exists() && !record_path(&area, &name).exists());
        // 內容相同但沒有紀錄的檔案，不能事後採信。
        assert_eq!(first.reason(&unknown), Some(Kept::NoEvidence));

        let second = finished(launch_knowing(known, &area, current, now));
        assert_eq!((second.deleted.len(), second.deleted_bytes), (0, 0));
        assert!(second.failed.is_empty());
        assert_eq!(fs::read(&app).unwrap(), b"new program");
        assert_eq!(fs::read(area.path(&unknown)).unwrap(), content);
        area.assert_outside_untouched();
    }
}

#[test]
fn an_old_updater_needs_exactly_one_matching_release() {
    let area = Area::new();
    install_program(&area, b"new program");
    let content = old_program();
    let name = leave_updater(&area, &content, OLD);
    let right = release(OLD, &content);
    let other = release(OLD, b"another build");
    let mut longer = content.clone();
    longer.push(0);
    for history in [
        &[][..],
        &[release(Version::new(0, 0, 9), &content)],
        &[release(NEW, &content)],
        &[other],
        &[release(OLD, &longer)],
        &[wrong_size(&content)],
        // 互相矛盾。
        &[right, other],
        &[other, right],
        &[right, release(Version::new(0, 0, 9), &content)],
        &[right, wrong_size(&content)],
        &[right, right],
    ] {
        assert_old_kept(history, &area, NEW, &name, Kept::NoEvidence);
    }
    let now = later(&area, &name, 25 * HOUR);
    let summary = finished(launch_knowing(&[right], &area, NEW, now));
    assert_eq!(summary.deleted, [name.as_str()]);
}

/// 雜湊正確，只有長度不對。
fn wrong_size(content: &[u8]) -> Release {
    let sha256: String = Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Release::new(OLD, content.len() as u64 + 1, &sha256)
}

/// 同版只看目前安裝的內容；較新的副本即使在歷史中也不清理。
#[test]
fn history_only_applies_to_older_versions() {
    let area = Area::new();
    install_program(&area, b"new program");
    let content = old_program();
    let same = leave_updater(&area, &content, NEW);
    let newer = leave_updater(&area, &content, Version::new(0, 2, 0));
    for version in [NEW, Version::new(0, 2, 0)] {
        let history = [release(version, &content)];
        assert_old_kept(&history, &area, NEW, &same, Kept::NoEvidence);
        assert_old_kept(&history, &area, NEW, &newer, Kept::NoEvidence);
        // 退回更舊的版本時也一樣。
        assert_old_kept(&history, &area, OLD, &same, Kept::NoEvidence);
    }
}

/// 歷史只能證明副本的來源，不能取代紀錄、簽章或檔案本身的核對。
#[test]
fn history_replaces_no_other_check() {
    let area = Area::new();
    install_program(&area, b"new program");
    let content = old_program();
    let history = [release(OLD, &content)];
    let updater = || Origin::Updater {
        version: OLD.to_string(),
    };
    let leave = |name: String, content: &[u8], origin| {
        drop(area.folder());
        fs::write(area.path(&name), content).unwrap();
        let mut record = record_for(&area, &name, origin);
        record.size = old_program().len() as u64;
        record.sha256 = Sha256::digest(old_program()).into();
        records::save(&area.root(), &record).unwrap();
        name
    };
    let kept = |name: &str, reason| {
        assert_old_kept(&history, &area, NEW, name, reason);
        fs::remove_file(record_path(&area, name)).unwrap();
        fs::remove_file(area.path(name)).unwrap();
    };

    // 紀錄謊稱內容是舊版：長度不同，或長度相同而內容不同。
    let mut forged = content.clone();
    kept(&leave(updater_name(), b"mine", updater()), Kept::Changed);
    forged[1000] ^= 1;
    kept(&leave(updater_name(), &forged, updater()), Kept::Changed);
    // 名稱或來源不是交接程式。套件只看簽章，歷史不能代替。
    for name in [package_name(), "使用者的檔案.exe".into()] {
        kept(&leave(name, &content, updater()), Kept::NoEvidence);
    }
    let package = origin_of(b"other");
    kept(&leave(package_name(), &content, package), Kept::NoEvidence);
    let package = origin_of(&content);
    kept(&leave(updater_name(), &content, package), Kept::NoEvidence);

    // 紀錄損壞。
    let name = leave_updater(&area, &content, OLD);
    fs::write(record_path(&area, &name), "damaged").unwrap();
    kept(&name, Kept::NoEvidence);
    // 同名、同內容的另一個檔案。
    let name = leave_updater(&area, &content, OLD);
    fs::remove_file(area.path(&name)).unwrap();
    fs::write(area.path(&name), &content).unwrap();
    kept(&name, Kept::Replaced);
    // 換成連結：外部的內容不受影響。
    let name = leave_updater(&area, &content, OLD);
    let now = later(&area, &name, 1000 * HOUR);
    fs::remove_file(area.path(&name)).unwrap();
    junction(&area.path(&name), &area.outside());
    let summary = finished(launch_knowing(&history, &area, NEW, now));
    assert_eq!(summary.reason(&name), Some(Kept::NotPlainFile));
    fs::remove_dir(area.path(&name)).unwrap();
    area.assert_outside_untouched();

    // 還有其他名稱、正在使用：排除後才能清理。
    let name = leave_updater(&area, &content, OLD);
    let link = area.root().join("link");
    fs::hard_link(area.path(&name), &link).unwrap();
    assert_old_kept(&history, &area, NEW, &name, Kept::HardLinked);
    fs::remove_file(&link).unwrap();
    let open = fs::File::open(area.path(&name)).unwrap();
    assert_old_kept(&history, &area, NEW, &name, Kept::InUse);
    drop(open);
    let now = later(&area, &name, 25 * HOUR);
    let summary = finished(launch_knowing(&history, &area, NEW, now));
    assert_eq!(summary.deleted, [name.as_str()], "{summary:?}");
}

/// 紀錄已讓出的副本一直保留；其餘的清理後，名額也跟著空出來。
#[test]
fn an_old_updater_without_its_record_stays() {
    let area = Area::new();
    install_program(&area, b"new program");
    let mut copies: Vec<_> = (0..records::MAX_RECORDS)
        .map(|_| leave_updater(&area, b"old program", OLD))
        .collect();
    let package = package_of(&area, b"next", NEXT);
    package.record(NEXT).unwrap();
    copies.push(name_of(package.path()));
    drop(package);
    let evicted: Vec<_> = copies
        .iter()
        .filter(|name| !record_path(&area, name).exists())
        .collect();
    let [evicted] = evicted[..] else {
        panic!("應該只讓出一筆：{evicted:?}");
    };

    let history = [release(OLD, b"old program")];
    let now = later(&area, copies.last().unwrap(), 25 * HOUR);
    let summary = finished(launch_knowing(&history, &area, NEW, now));
    assert_eq!(summary.deleted.len(), records::MAX_RECORDS);
    assert_eq!(summary.reason(evicted), Some(Kept::NoEvidence));
    assert_eq!(fs::read(area.path(evicted)).unwrap(), b"old program");
    assert!(records::load(&area.root()).unwrap().is_empty());
}

#[test]
fn an_old_updater_waits_for_updates_and_other_launches() {
    let area = Area::new();
    let app = install_program(&area, b"new program");
    let content = old_program();
    let history = [release(OLD, &content)];
    let name = leave_updater(&area, &content, OLD);
    let now = later(&area, &name, 25 * HOUR);

    let folder = area.folder();
    let lock = folder.lock().unwrap().unwrap();
    let busy = launch_knowing(&history, &area, NEW, now);
    assert!(matches!(busy, Ok(Cleanup::Busy)), "{busy:?}");
    drop((lock, folder));

    let root = area.root();
    let run = |allowed: u32| {
        let asked = Cell::new(0);
        let result = clean_with(&Site {
            trusted_key: Some(&key().verifying_key().to_bytes()),
            current: NEW,
            local_app_data: &root,
            running: &app,
            records: &Registered {
                root: &root,
                version: NEW,
            },
            history: &history,
            now: &|| now,
            paused: &|| {
                asked.set(asked.get() + 1);
                asked.get() > allowed
            },
        });
        (finished(result), asked.get())
    };
    // 開始前，以及讀取每一塊之前。共 2 塊，加上讀到結尾的一次。
    for allowed in 0..4 {
        let (summary, asked) = run(allowed);
        assert_eq!(summary.reason(&name), Some(Kept::Busy), "{allowed}");
        assert_eq!(asked, allowed + 1);
    }
    // 兩個程式同時清理，只計算一次。
    let start = Barrier::new(2);
    let clean = || {
        start.wait();
        launch_knowing(&history, &area, NEW, now).unwrap()
    };
    let results = thread::scope(|scope| {
        let other = scope.spawn(clean);
        [clean(), other.join().unwrap()]
    });
    let last = launch_knowing(&history, &area, NEW, now).unwrap();
    let deleted = results
        .into_iter()
        .chain([last])
        .map(|result| match result {
            Cleanup::Finished(summary) => summary.deleted_bytes,
            _ => 0,
        });
    assert_eq!(deleted.sum::<u64>(), content.len() as u64);
}

/// 只有舊版副本時，不讀取目前的主程式。
#[test]
fn the_installed_program_is_read_only_for_same_version_copies() {
    let area = Area::new();
    let app = install_program(&area, PROGRAM);
    let history = [release(OLD, b"old program")];
    let old = leave_updater(&area, b"old program", OLD);
    let now = later(&area, &old, 25 * HOUR);
    let root = area.root();
    let run = || {
        let asked = Cell::new(0);
        let result = clean_with(&Site {
            trusted_key: Some(&key().verifying_key().to_bytes()),
            current: NEW,
            local_app_data: &root,
            running: &app,
            records: &Registered {
                root: &root,
                version: NEW,
            },
            history: &history,
            now: &|| now,
            paused: &|| {
                asked.set(asked.get() + 1);
                false
            },
        });
        (finished(result).deleted, asked.get())
    };
    // 開始前一次；讀取一塊內容並確認結尾，共兩次。
    assert_eq!(run(), (vec![old.into()], 3));

    // 有同版副本時多讀一次主程式，也是兩次。
    let same = leave_updater(&area, PROGRAM, NEW);
    let old = leave_updater(&area, b"old program", OLD);
    let last = [&same, &old].map(|name| later(&area, name, 25 * HOUR));
    let now = last.into_iter().max().unwrap();
    let summary = finished(launch_knowing(&history, &area, NEW, now));
    let mut expected = [OsString::from(same), OsString::from(old)];
    expected.sort();
    assert_eq!(summary.deleted, expected);
}
