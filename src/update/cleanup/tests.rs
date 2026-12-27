//! 使用 `target/tmp` 內以隨機名稱建立的真實檔案，不碰使用者的資料夾，也不碰其他樣本。

use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::Write,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::PathBuf,
    process::{Command, Stdio},
    sync::Barrier,
    thread,
};

use sha2::{Digest, Sha256};

use super::*;
use crate::update::{
    staging::{
        Sealed, system_time,
        tests::{MANIFEST, SELECTION, public_key, signature},
    },
    verify::verify_manifest,
};

pub const HOUR: Duration = Duration::from_secs(60 * 60);
/// 檔案時間的最小單位。
pub const TICK: Duration = Duration::from_nanos(100);
const READ_ATTRIBUTES: u32 = 0x80;

/// 模擬的 LocalAppData，結束時刪除。旁邊的 `外部` 是不可被碰到的哨兵。
pub struct Area(PathBuf);

impl Area {
    pub fn new() -> Self {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        fs::create_dir_all(&parent).unwrap();
        let path = parent.join(format!("更新清理 {}", staging::random_name().unwrap()));
        // 已存在就失敗，因此結束時刪除的一定是自己建立的。
        fs::create_dir(&path).unwrap();
        let area = Self(std::path::absolute(path).unwrap());
        fs::create_dir_all(area.root()).unwrap();
        fs::create_dir(area.outside()).unwrap();
        fs::write(area.outside().join("哨兵.txt"), "keep").unwrap();
        area
    }

    pub fn root(&self) -> PathBuf {
        self.0.join("LocalAppData")
    }

    pub fn outside(&self) -> PathBuf {
        self.0.join("外部")
    }

    pub fn assert_outside_untouched(&self) {
        let sentinel = self.outside().join("哨兵.txt");
        assert_eq!(fs::read(sentinel).unwrap(), b"keep");
        assert_eq!(fs::read_dir(self.outside()).unwrap().count(), 1);
    }

    pub fn folder(&self) -> Folder {
        Folder::open(&self.root()).unwrap()
    }

    pub fn path(&self, name: impl AsRef<Path>) -> PathBuf {
        self.root().join(r"FolderHelm\updates").join(name)
    }

    /// 以正式的建檔流程建立並鎖住一份交接程式的副本。
    fn sealed_as(&self, name: &str, content: &[u8]) -> Sealed {
        let mut draft = self.folder().create(|| Ok(name.into())).unwrap();
        draft.write_all(content).unwrap();
        draft.seal(&Sha256::digest(content).into()).unwrap()
    }

    /// 留下一份已放開的交接程式副本。
    fn updater(&self, size: usize) -> Evidence {
        let sealed = self.sealed_as(&updater_name(), &vec![7; size]);
        sealed.evidence().unwrap()
    }

    /// 所有相關檔案最後活動的時間，加上 `idle`。
    fn clock(&self, evidence: &[Evidence], idle: Duration) -> SystemTime {
        let last = |known: &Evidence| {
            let file = OpenOptions::new()
                .access_mode(READ_ATTRIBUTES)
                .open(self.path(&known.name));
            staging::last_activity(&file.unwrap()).unwrap().unwrap()
        };
        evidence.iter().map(last).max().unwrap() + idle
    }

    fn clean(&self, evidence: &[Evidence], now: SystemTime) -> Summary {
        self.clean_during(evidence, &|| now)
    }

    fn clean_during(&self, evidence: &[Evidence], now: &dyn Fn() -> SystemTime) -> Summary {
        match clean_in(&self.root(), evidence, now, &|| false).unwrap() {
            Cleanup::Finished(summary) => summary,
            other => panic!("{other:?}"),
        }
    }

    /// 閒置 25 小時後清理，唯一的證據因 `reason` 而保留。
    fn assert_kept(&self, known: &Evidence, now: SystemTime, reason: Kept) {
        let summary = self.clean(std::slice::from_ref(known), now);
        assert_nothing_deleted(&summary);
        assert_eq!(summary.reason(&known.name), Some(reason));
        assert!(fs::symlink_metadata(self.path(&known.name)).is_ok());
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Summary {
    pub fn reason(&self, name: impl AsRef<OsStr>) -> Option<Kept> {
        let mut kept = self.kept.iter();
        let found = kept.find(|(kept, _)| kept == name.as_ref());
        found.map(|(_, reason)| *reason)
    }
}

pub fn updater_name() -> String {
    format!("FolderHelm-updater-{}.exe", staging::random_name().unwrap())
}

fn assert_nothing_deleted(summary: &Summary) {
    assert!(summary.deleted.is_empty(), "{summary:?}");
    assert!(summary.failed.is_empty(), "{summary:?}");
    assert_eq!(summary.deleted_bytes, 0);
}

pub fn junction(link: &Path, target: &Path) {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[test]
fn proven_idle_files_are_deleted_once() {
    let area = Area::new();
    let evidence = [area.updater(1024), area.updater(2048)];
    let now = area.clock(&evidence, 25 * HOUR);

    let first = area.clean(&evidence, now);
    assert_eq!((first.deleted.len(), first.deleted_bytes), (2, 3072));
    assert!(first.failed.is_empty(), "{first:?}");
    for known in &evidence {
        assert!(first.deleted.contains(&known.name));
        assert!(!area.path(&known.name).exists());
    }

    let second = area.clean(&evidence, now);
    assert_nothing_deleted(&second);
    // 只剩清理時用到的兩個鎖。
    assert_eq!(second.kept.len(), 2, "{second:?}");
    assert_eq!(second.reason("install.lock"), Some(Kept::NoEvidence));
    assert_eq!(second.reason("install-result.lock"), Some(Kept::NoEvidence));
    area.assert_outside_untouched();
}

#[test]
fn a_verified_package_can_be_deleted() {
    let area = Area::new();
    let key = public_key();
    let manifest =
        verify_manifest(Some(&key), MANIFEST.as_bytes(), &signature(), SELECTION).unwrap();
    let name = format!(
        "FolderHelm-0.1.1-x64-{}.msi",
        staging::random_name().unwrap()
    );
    let mut draft = area.folder().create(|| Ok(name.clone())).unwrap();
    draft.write_all(b"abc").unwrap();
    let package = draft.finish(&manifest).unwrap();
    let evidence = [package.evidence()];
    let now = area.clock(&evidence, 25 * HOUR);

    // 仍由下載或交接流程持有時不能碰。
    area.assert_kept(&evidence[0], now, Kept::InUse);
    drop(package);
    let summary = area.clean(&evidence, now);
    assert_eq!(summary.deleted, [OsString::from(name)]);
    assert_eq!(summary.deleted_bytes, 3);
}

#[test]
fn idle_time_must_exceed_24_hours() {
    let area = Area::new();
    let known = area.updater(10);
    let at = |idle| area.clock(std::slice::from_ref(&known), idle);
    let boundary = at(24 * HOUR);
    let future = at(Duration::ZERO) - TICK;
    area.assert_kept(&known, future, Kept::UnclearTime);
    area.assert_kept(&known, at(Duration::ZERO), Kept::Recent);
    area.assert_kept(&known, boundary - TICK, Kept::Recent);
    area.assert_kept(&known, boundary, Kept::Recent);
    let summary = area.clean(std::slice::from_ref(&known), boundary + TICK);
    assert_eq!(summary.deleted_bytes, 10);
}

/// 檔案系統沒有記錄的時間為 0。無法在 NTFS 上造出這種檔案，只驗證判斷本身。
#[test]
fn unreadable_times_are_never_old() {
    let old = 132_000_000_000_000_000;
    assert!(system_time([old; 4]).is_some());
    for at in 0..4 {
        for bad in [0, -1, i64::MIN] {
            let mut times = [old; 4];
            times[at] = bad;
            assert_eq!(system_time(times), None);
        }
    }
    assert_eq!(
        system_time([116_444_736_000_000_000; 4]),
        Some(SystemTime::UNIX_EPOCH)
    );
    // 四個時間以最晚的為準。
    for at in 0..4 {
        let mut times = [old; 4];
        times[at] = old + 1;
        assert_eq!(system_time(times), system_time([old + 1; 4]));
    }
    let unclear = check_idle(None, SystemTime::now());
    assert!(matches!(unclear, Err(Stop::Kept(Kept::UnclearTime))));
}

#[test]
fn replaced_or_modified_files_are_kept() {
    let area = Area::new();
    let known = area.updater(1024);
    let path = area.path(&known.name);
    let later = area.clock(std::slice::from_ref(&known), 1000 * HOUR);

    // 同一個檔案，長度相同但內容不同。
    fs::write(&path, vec![8; 1024]).unwrap();
    area.assert_kept(&known, later, Kept::Changed);
    fs::write(&path, vec![7; 1025]).unwrap();
    area.assert_kept(&known, later, Kept::Changed);
    fs::write(&path, vec![7; 1023]).unwrap();
    area.assert_kept(&known, later, Kept::Changed);

    // 名稱與內容都相同，但不是同一個檔案。
    let other = area.path("other");
    fs::write(&other, vec![7; 1024]).unwrap();
    fs::rename(&other, &path).unwrap();
    area.assert_kept(&known, later, Kept::Replaced);
    assert_eq!(fs::read(&path).unwrap(), vec![7; 1024]);
}

#[test]
fn a_moved_file_is_not_followed() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    let moved = updater_name();
    fs::rename(area.path(&known.name), area.path(&moved)).unwrap();
    let summary = area.clean(&[known], now);
    assert_nothing_deleted(&summary);
    assert_eq!(summary.reason(&moved), Some(Kept::NoEvidence));
}

#[test]
fn unknown_files_and_forged_records_are_kept() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    let outside = area.outside().join("哨兵.txt");
    let updater = updater_name();
    let package = "FolderHelm-0.1.1-x64-0123456789abcdef0123456789abcdef.msi";
    // 結果宣稱這些檔案都是更新留下的，包括資料夾外的檔案。
    let record = serde_json::json!({
        "finished": true,
        "report": {
            "from": "0.1.0", "to": "0.1.1", "outcome": "Installed", "reopened": null,
            "leftover": [area.path(&updater), area.path(package), outside],
        },
    })
    .to_string();
    let files = [
        (updater.as_str(), "未知"),
        (package, "未知"),
        ("install-result.json", &record),
        (
            "install-result.json.0123456789abcdef0123456789abcdef.tmp",
            &record,
        ),
        ("update.json", "{}"),
        ("使用者的檔案.txt", "未知"),
    ];
    for (name, content) in files {
        fs::write(area.path(name), content).unwrap();
    }
    let preferences = area.root().join(r"FolderHelm\update.json");
    fs::write(&preferences, "偏好").unwrap();
    let nested = area.path("子資料夾");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join(&known.name), vec![7; 10]).unwrap();

    let summary = area.clean(std::slice::from_ref(&known), now);
    assert_eq!(summary.deleted, [known.name.clone()]);
    assert!(summary.failed.is_empty(), "{summary:?}");
    for (name, content) in files {
        assert_eq!(summary.reason(name), Some(Kept::NoEvidence), "{name}");
        assert_eq!(fs::read(area.path(name)).unwrap(), content.as_bytes());
    }
    assert_eq!(summary.reason("子資料夾"), Some(Kept::NoEvidence));
    assert_eq!(fs::read(nested.join(&known.name)).unwrap(), vec![7; 10]);
    assert_eq!(fs::read(preferences).unwrap(), "偏好".as_bytes());
    area.assert_outside_untouched();
}

#[test]
fn only_names_used_by_the_updater_qualify() {
    const RANDOM: &str = "0123456789abcdef0123456789abcdef";
    let updater = format!("FolderHelm-updater-{RANDOM}.exe");
    let package = format!("FolderHelm-0.1.1-x64-{RANDOM}.msi");
    let own = |source, name: &str| is_own_name(source, name.as_ref());
    assert!(own(Source::Updater, &updater) && own(Source::Package, &package));
    assert!(!own(Source::Package, &updater) && !own(Source::Updater, &package));
    for name in [
        "",
        "install.lock",
        "install-result.lock",
        "install-result.json",
        "update.json",
        "FolderHelm-updater-.exe",
        "FolderHelm-updater-0123.exe",
        &updater.to_uppercase(),
        &updater.replace("abc", "ABC"),
        &format!(r"..\{updater}"),
        &format!("{updater}:stream"),
        &format!("{updater}."),
        &format!("FolderHelm-x-x64-{RANDOM}.msi"),
        &format!("FolderHelm-0.1.1-{RANDOM}.msi"),
    ] {
        let either = own(Source::Updater, name) || own(Source::Package, name);
        assert!(!either, "{name}");
    }

    // 即使有證據，名稱不符規則也不刪除。
    let area = Area::new();
    let known = area.sealed_as("install-result.json", b"{}").evidence();
    let known = known.unwrap();
    let now = area.clock(std::slice::from_ref(&known), 25 * HOUR);
    area.assert_kept(&known, now, Kept::NoEvidence);
}

#[test]
fn folders_and_links_in_place_of_the_file_are_kept() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    let path = area.path(&known.name);

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("內容.txt"), "keep").unwrap();
    area.assert_kept(&known, now, Kept::NotPlainFile);
    assert_eq!(fs::read(path.join("內容.txt")).unwrap(), b"keep");

    fs::remove_dir_all(&path).unwrap();
    junction(&path, &area.outside());
    area.assert_kept(&known, now, Kept::NotPlainFile);
    area.assert_outside_untouched();
    fs::remove_dir(&path).unwrap();
}

/// 把檔案變成重解析點，身分與內容都不變。使用自訂類型，因此不像符號連結需要特殊權限。
fn make_reparse_point(path: &Path) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_size: u32,
            output: *mut c_void,
            output_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    const SET_REPARSE_POINT: u32 = 0x0009_00A4;
    // 自訂類型的編號、資料長度 0、保留欄位，以及識別這個類型的 GUID。
    let mut data = [0u8; 24];
    data[..4].copy_from_slice(&0x0000_4648u32.to_le_bytes());
    data[8..].copy_from_slice(b"FolderHelm tests");
    let file = OpenOptions::new().write(true).open(path).unwrap();
    let mut returned = 0;
    // SAFETY: 控制代碼在 file 存活期間有效；輸入長度與緩衝區相符，沒有輸出。
    let done = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(done, 0, "{}", io::Error::last_os_error());
}

#[test]
fn a_reparse_point_is_kept_even_if_it_is_the_original_file() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    make_reparse_point(&area.path(&known.name));
    area.assert_kept(&known, now, Kept::NotPlainFile);
}

#[test]
fn a_linked_folder_is_rejected() {
    for link in ["FolderHelm", r"FolderHelm\updates"] {
        let area = Area::new();
        let known = area.updater(10);
        let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
        // 內容完全相同，只是經由目錄連接點才到得了。
        let moved = area.0.join("moved");
        fs::rename(area.root().join(link), &moved).unwrap();
        junction(&area.root().join(link), &moved);
        let result = clean_in(&area.root(), &[known], &|| now, &|| false);
        assert!(
            matches!(result, Err(StagingError::UnsafePath)),
            "{result:?}"
        );
        let files = if link == "FolderHelm" {
            moved.join("updates")
        } else {
            moved
        };
        assert_eq!(fs::read_dir(files).unwrap().count(), 1);
        fs::remove_dir(area.root().join(link)).unwrap();
    }
}

#[test]
fn hard_links_are_kept_even_when_added_during_the_check() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    let path = area.path(&known.name);
    let link = area.0.join("link");
    let summary = area.clean_during(std::slice::from_ref(&known), &|| {
        fs::hard_link(&path, &link).unwrap();
        now
    });
    assert_nothing_deleted(&summary);
    assert_eq!(summary.reason(&known.name), Some(Kept::HardLinked));

    area.assert_kept(&known, now, Kept::HardLinked);
    assert_eq!(fs::read(&link).unwrap(), vec![7; 10]);
}

#[test]
fn files_in_use_are_kept() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    // 即使對方允許刪除，仍視為使用中。
    let reader = File::open(area.path(&known.name)).unwrap();
    area.assert_kept(&known, now, Kept::InUse);
    drop(reader);
    assert_eq!(area.clean(&[known], now).deleted_bytes, 10);
}

/// 交接程序執行期間，它自己的執行檔不能被刪除。
#[test]
fn a_running_program_is_not_deleted() {
    let area = Area::new();
    let program = PathBuf::from(std::env::var_os("ComSpec").unwrap());
    let content = fs::read(program).unwrap();
    let sealed = area.sealed_as(&updater_name(), &content);
    let known = sealed.evidence().unwrap();
    drop(sealed);
    let path = area.path(&known.name);
    // 等待輸入，直到管線關閉。
    let mut running = Command::new(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let now = area.clock(std::slice::from_ref(&known), 25 * HOUR);
    let summary = area.clean(std::slice::from_ref(&known), now);
    let still_running = running.try_wait().unwrap().is_none();
    drop(running.stdin.take());
    running.wait().unwrap();

    assert!(still_running);
    assert!(summary.deleted.is_empty(), "{summary:?}");
    assert_eq!(fs::read(&path).unwrap(), content);
}

#[test]
fn nothing_can_change_the_file_between_the_check_and_the_deletion() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 25 * HOUR);
    let path = area.path(&known.name);
    let summary = area.clean_during(std::slice::from_ref(&known), &|| {
        assert!(fs::write(&path, "other").is_err());
        assert!(fs::read(&path).is_err());
        assert!(fs::rename(&path, area.path("moved")).is_err());
        assert!(fs::remove_file(&path).is_err());
        now
    });
    assert_eq!(summary.deleted_bytes, 10);
}

#[test]
fn an_update_in_progress_stops_the_cleanup() {
    let area = Area::new();
    let known = area.updater(10);
    let now = area.clock(std::slice::from_ref(&known), 1000 * HOUR);
    let evidence = [known];
    let folder = area.folder();
    let busy = || {
        let result = clean_in(&area.root(), &evidence, &|| now, &|| false).unwrap();
        assert!(matches!(result, Cleanup::Busy), "{result:?}");
        assert!(area.path(&evidence[0].name).exists());
    };
    let update = folder.lock().unwrap().unwrap();
    busy();
    drop(update);
    let record = folder.lock_record(Duration::from_secs(1)).unwrap();
    busy();
    drop(record);

    // 核對期間才開始的更新也算；清理不會因為正在核對而擋住它。
    let update = std::cell::RefCell::new(None);
    let summary = area.clean_during(&evidence, &|| {
        *update.borrow_mut() = Some(folder.lock().unwrap().expect("清理擋住了更新"));
        now
    });
    assert_nothing_deleted(&summary);
    assert_eq!(summary.reason(&evidence[0].name), Some(Kept::Busy));
    drop(update);
    assert_eq!(area.clean(&evidence, now).deleted_bytes, 10);
    // 兩個鎖都已放開。
    assert!(folder.try_lock_both().unwrap().is_some());
}

#[test]
fn simultaneous_cleanups_count_each_file_once() {
    for _ in 0..20 {
        let area = Area::new();
        let evidence = [area.updater(1024), area.updater(2048)];
        let now = area.clock(&evidence, 25 * HOUR);
        let start = Barrier::new(2);
        let run = || {
            start.wait();
            clean_in(&area.root(), &evidence, &|| now, &|| false).unwrap()
        };
        let results = thread::scope(|scope| {
            let other = scope.spawn(run);
            [run(), other.join().unwrap()]
        });
        let mut deleted = Vec::new();
        let mut bytes = 0;
        // 互相讓開時可能兩邊都保留，留給下一次清理。
        for result in results
            .into_iter()
            .chain([Cleanup::Finished(area.clean(&evidence, now))])
        {
            if let Cleanup::Finished(summary) = result {
                deleted.extend(summary.deleted);
                bytes += summary.deleted_bytes;
            }
        }
        deleted.sort();
        let mut expected = evidence.clone().map(|known| known.name);
        expected.sort();
        assert_eq!((deleted.as_slice(), bytes), (expected.as_slice(), 3072));
    }
}

#[test]
fn one_failure_does_not_stop_the_others() {
    let area = Area::new();
    let evidence = [area.updater(10), area.updater(20), area.updater(30)];
    let read_only = area.path(&evidence[0].name);
    let set_read_only = |value| {
        let mut permissions = fs::metadata(&read_only).unwrap().permissions();
        permissions.set_readonly(value);
        fs::set_permissions(&read_only, permissions).unwrap();
    };
    // Windows 拒絕刪除唯讀檔。
    set_read_only(true);
    // 只開著屬性不算使用中，但檔案要等它關閉才會消失。
    let watcher = OpenOptions::new()
        .access_mode(READ_ATTRIBUTES)
        .open(area.path(&evidence[1].name))
        .unwrap();
    let now = area.clock(&evidence, 25 * HOUR);

    let summary = area.clean(&evidence, now);
    assert_eq!(summary.deleted, [evidence[2].name.clone()], "{summary:?}");
    assert_eq!(summary.deleted_bytes, 30);
    let mut failed: Vec<_> = summary.failed.iter().map(|(name, _)| name).collect();
    failed.sort();
    let mut expected = [&evidence[0].name, &evidence[1].name];
    expected.sort();
    assert_eq!(failed, expected);
    assert_eq!(fs::read(&read_only).unwrap(), vec![7; 10]);
    drop(watcher);
    assert!(!area.path(&evidence[1].name).exists());

    // 原因排除後可以重試。
    set_read_only(false);
    let now = area.clock(&evidence[..1], 25 * HOUR);
    assert_eq!(area.clean(&evidence, now).deleted_bytes, 10);
}

#[test]
fn missing_folders_are_not_created() {
    let area = Area::new();
    let elsewhere = Area::new();
    let evidence = [elsewhere.updater(10)];
    let clean = |evidence: &[Evidence]| {
        let result = clean_in(&area.root(), evidence, &SystemTime::now, &|| false).unwrap();
        assert!(matches!(result, Cleanup::NoFolder), "{result:?}");
    };
    clean(&evidence);
    assert_eq!(fs::read_dir(area.root()).unwrap().count(), 0);
    fs::create_dir(area.root().join("FolderHelm")).unwrap();
    clean(&evidence);
    let inside = fs::read_dir(area.root().join("FolderHelm")).unwrap();
    assert_eq!(inside.count(), 0);

    // 沒有證據時只列出，連鎖都不建立。
    fs::create_dir(area.path("")).unwrap();
    fs::write(area.path("檔案"), "keep").unwrap();
    let summary = area.clean(&[], SystemTime::now());
    assert_nothing_deleted(&summary);
    assert_eq!(summary.kept, [("檔案".into(), Kept::NoEvidence)]);
    assert_eq!(fs::read_dir(area.path("")).unwrap().count(), 1);
}
