//! 安裝與登記由替身模擬，其餘是真實檔案、真實 MSI（只讀）與真實的跨程序交接。
//! 不執行 Windows Installer，也不碰使用者的資料夾。
//!
//! 跨程序測試把測試程式自己複製到模擬的安裝位置執行，再由它啟動交接程序。

use std::{
    cell::Cell,
    collections::HashMap,
    fs,
    os::windows::{
        fs::OpenOptionsExt,
        io::{FromRawHandle, OwnedHandle},
    },
    process::{Child, Command, Stdio},
    sync::{Barrier, OnceLock},
    thread,
    time::Instant,
};

use ed25519_dalek::{Signer, SigningKey};

use super::*;
use crate::update::{
    installed::{INSTALLED_PATH, Product},
    staging::{Proof, tests::Root},
};
use takeover::Takeover;

// 固定值取自工單與 packaging/windows/test.ps1，不由待測程式計算。
const OLD_CODE: &str = "{F8E64E5D-8058-8DA0-AB29-B5309116E4FE}";
const NEW_CODE: &str = "{1302FD36-EC48-83A8-8A49-1B35E1B51AEA}";
const OLD: Version = Version::new(0, 1, 0);
const NEW: Version = Version::new(0, 1, 1);
/// 與 packages.ps1 的內容相同。
const NEW_PROGRAM: &str = "FolderHelm install test payload 0.1.1";

/// 檔案正被使用（`ERROR_SHARING_VIOLATION`）、內容仍對應在記憶體中（`ERROR_USER_MAPPED_FILE`）。
/// 程式剛結束或系統正在掃描時會短暫出現。
const BUSY: [i32; 2] = [32, 1224];
/// 最多約兩秒；一直被占住時照樣回報失敗。
const BUSY_ATTEMPTS: u32 = 40;
const BUSY_PAUSE: Duration = Duration::from_millis(50);

/// 只在檔案暫時被占住時重試，其他錯誤立即回報。
fn retry_busy<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 1..BUSY_ATTEMPTS {
        match attempt() {
            Err(error)
                if error
                    .raw_os_error()
                    .is_some_and(|code| BUSY.contains(&code)) =>
            {
                thread::sleep(BUSY_PAUSE);
            }
            result => return result,
        }
    }
    attempt()
}

/// 覆寫模擬安裝位置上已存在的主程式。
fn replace_program(app: &Path, content: &str) -> io::Result<()> {
    retry_busy(|| fs::write(app, content))
}

/// 只存在測試記憶體的金鑰。
fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// 以既有打包模組產生的 MSI。整個測試程式只產生一次。
fn msi(name: &str) -> &'static [u8] {
    static PACKAGES: OnceLock<HashMap<String, Vec<u8>>> = OnceLock::new();
    let packages = PACKAGES.get_or_init(|| {
        let root = Root::new();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/update/install/packages.ps1");
        let made = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script)
            .arg("-Folder")
            .arg(&root.0)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let files = fs::read_dir(&root.0).unwrap().map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_stem().unwrap().to_str().unwrap().to_string();
            (name, fs::read(&path).unwrap())
        });
        files.collect()
    });
    &packages[name]
}

/// 模擬的安裝登記，存在檔案中，讓不同程序看到同一份。內容為「版本|產品代碼」。
struct Records(PathBuf);

impl Records {
    fn set(root: &Path, version: &str, code: &str) {
        fs::write(root.join("registered.txt"), format!("{version}|{code}")).unwrap();
    }

    fn get(&self) -> io::Result<(String, String)> {
        let text = fs::read_to_string(self.0.join("registered.txt"))?;
        let (version, code) = text.split_once('|').unwrap();
        Ok((version.into(), code.into()))
    }
}

impl InstallerRecords for Records {
    fn related_products(&self, _: &str) -> io::Result<Vec<String>> {
        let code = self.get()?.1;
        Ok(if code.is_empty() { vec![] } else { vec![code] })
    }

    fn product(&self, _: &str) -> io::Result<Option<Product>> {
        let version = self.get()?.0;
        // 空白代表安裝給其他使用者。
        Ok((!version.is_empty()).then_some(Product {
            installed: true,
            version,
        }))
    }

    fn component(&self, _: &str, _: &str) -> io::Result<Option<PathBuf>> {
        Ok(Some(self.0.join(INSTALLED_PATH)))
    }
}

/// 安裝程式的替身。行為由 `script.txt` 指定，經過寫入 `log.txt`。
struct FakeSystem(PathBuf);

impl FakeSystem {
    fn log(&self, line: &str) {
        let file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join("log.txt"));
        writeln!(file.unwrap(), "{line}").unwrap();
    }
}

struct FakeInstaller {
    code: u32,
    failures: u32,
}

impl Installer for FakeInstaller {
    fn wait(&mut self) -> io::Result<u32> {
        if self.failures > 0 {
            self.failures -= 1;
            return Err(io::Error::other("無法等待"));
        }
        Ok(self.code)
    }
}

impl System for FakeSystem {
    fn start_installer(&self, package: &Path) -> io::Result<Box<dyn Installer>> {
        self.log("install");
        // 像安裝程式一樣開啟讀取，並確認其他程式無法更動。
        assert!(fs::File::open(package).is_ok());
        self.log(if is_locked(package) {
            "locked"
        } else {
            "UNLOCKED"
        });
        assert!(matches!(report::take(&self.0).unwrap(), Status::InProgress));

        let script = fs::read_to_string(self.0.join("script.txt")).unwrap();
        let mut failures = 0;
        let mut code = 0;
        let app = self.0.join(INSTALLED_PATH);
        for word in script.split_whitespace() {
            match word {
                "refuse" => return Err(io::Error::other("無法啟動")),
                "update" => match replace_program(&app, NEW_PROGRAM) {
                    Ok(()) => Records::set(&self.0, "0.1.1", NEW_CODE),
                    // 最後檢查之後才開啟的程式會占住檔案，安裝程式無法取代。
                    Err(_) => {
                        self.log("blocked");
                        code = 1603;
                    }
                },
                "intrude" => drop(idle(&self.0)),
                "register" => Records::set(&self.0, "0.1.1", NEW_CODE),
                "wrong-file" => {
                    replace_program(&app, "FolderHelm install test payload 0.1.X").unwrap()
                }
                "damage" => replace_program(&app, "damaged").unwrap(),
                "lose-track" => failures = 3,
                number => code = number.parse().unwrap(),
            }
        }
        Ok(Box::new(FakeInstaller { code, failures }))
    }

    fn launch(&self, app: &Path) -> io::Result<()> {
        assert_eq!(app, self.0.join(INSTALLED_PATH));
        // 啟動當下檔案必須鎖住，啟動的才是核對過的內容。
        assert!(fs::write(app, "x").is_err());
        let new = fs::read(app).unwrap() == NEW_PROGRAM.as_bytes();
        self.log(if new { "launch new" } else { "launch old" });
        let fails = fs::read_to_string(self.0.join("launch-fails"));
        // 使用者剛好自行開啟程式並看到結果。
        if fails.as_ref().is_ok_and(|text| text == "take") {
            let taken = report::take(&self.0).unwrap();
            assert!(matches!(taken, Status::Finished(_)));
            self.log("taken");
        }
        match fails.is_ok() {
            true => Err(io::Error::other("無法啟動")),
            false => Ok(()),
        }
    }
}

fn is_locked(path: &Path) -> bool {
    let other = path.with_extension("other");
    fs::write(&other, "x").unwrap();
    let folder = path.parent().unwrap();
    let locked = fs::OpenOptions::new().write(true).open(path).is_err()
        && fs::remove_file(path).is_err()
        && fs::rename(path, path.with_extension("moved")).is_err()
        && fs::rename(&other, path).is_err()
        && fs::rename(folder, folder.with_extension("moved")).is_err();
    fs::remove_file(&other).unwrap();
    locked
}

/// 模擬的使用者環境。
struct World {
    root: Root,
    records: Records,
    system: FakeSystem,
    running: PathBuf,
    key: Vec<u8>,
}

impl World {
    /// 已安裝 0.1.0，主程式內容為 `program`。
    fn new(program: &[u8]) -> Self {
        let root = Root::new();
        let app = root.0.join(INSTALLED_PATH);
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::write(&app, program).unwrap();
        Records::set(&root.0, "0.1.0", OLD_CODE);
        fs::write(root.0.join("script.txt"), "0 update").unwrap();
        Self::at(root, app)
    }

    fn at(root: Root, running: PathBuf) -> Self {
        Self {
            records: Records(root.0.clone()),
            system: FakeSystem(root.0.clone()),
            running,
            key: key().verifying_key().to_bytes().to_vec(),
            root,
        }
    }

    fn app(&self) -> PathBuf {
        self.root.0.join(INSTALLED_PATH)
    }

    fn site(&self) -> Site<'_> {
        Site {
            trusted_key: Some(&self.key),
            current: OLD,
            local_app_data: &self.root.0,
            running: &self.running,
            records: &self.records,
            system: &self.system,
            limits: Limits {
                // 該被拒絕的交接若被接受，也能很快失敗。
                decision: Duration::from_secs(20),
                exit: Duration::from_secs(3),
                closing: Duration::from_millis(1500),
                release: Duration::from_secs(2),
                retry: Duration::from_millis(1),
                ..LIMITS
            },
            handoff: "update::install::tests::child_helper --exact --ignored --test-threads=1",
        }
    }

    fn package(&self, content: &[u8]) -> ReadyPackage {
        let sha256: String = Sha256::digest(content)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest = format!(
            r#"{{"schema":1,"product":"FolderHelm","target":"windows-x86_64","version":"0.1.1","asset":"FolderHelm-0.1.1-x64.msi","size":{},"sha256":"{sha256}"}}"#,
            content.len()
        );
        let signature = key().sign(manifest.as_bytes()).to_bytes().to_vec();
        let selection = Selection {
            current: OLD,
            chosen: NEW,
        };
        let verified =
            verify_manifest(Some(&self.key), manifest.as_bytes(), &signature, selection).unwrap();
        let folder = Folder::open(&self.root.0).unwrap();
        let mut draft = folder
            .create(|| Ok(format!("套件-{}.msi", staging::random_name()?)))
            .unwrap();
        draft.write_all(content).unwrap();
        draft.finish(&verified).unwrap().with_proof(Proof {
            manifest: manifest.into_bytes(),
            signature,
        })
    }

    fn log(&self) -> Vec<String> {
        let text = fs::read_to_string(self.root.0.join("log.txt")).unwrap_or_default();
        text.lines().map(Into::into).collect()
    }

    /// 專用資料夾中符合副檔名的檔案數。
    fn count(&self, extension: &str) -> usize {
        let files = self.root.files().unwrap_or_default();
        files
            .iter()
            .filter(|name| name.ends_with(extension))
            .count()
    }

    /// 主程式已結束、由交接程序接手後的狀態。
    fn takeover(&self) -> Takeover {
        let package = self.package(msi("good"));
        let lock = Folder::open(&self.root.0).unwrap().lock().unwrap().unwrap();
        let second = package.second_lock().unwrap();
        let (identity, manifest) = (package.identity(), package.manifest().clone());
        Takeover::new(&self.site(), manifest, identity, &second, lock).unwrap()
    }
}

fn begin_error(world: &World, content: &[u8], chosen: Version) -> InstallError {
    let refused = begin_with(&world.site(), world.package(content), chosen).unwrap_err();
    // 套件退回後仍鎖住，可以重試或刪除；輔助檔案都已清除。
    assert!(is_locked(refused.package.path()));
    assert_eq!(refused.leftover, None);
    refused.package.discard().unwrap();
    assert_eq!((world.count(".msi"), world.count(".exe")), (0, 0));
    assert!(world.log().is_empty(), "不該安裝或重開");
    refused.reason
}

#[test]
fn only_busy_files_are_retried_and_only_a_few_times() {
    // 前 `busy` 次失敗，之後成功；傳回結果與實際嘗試次數。
    let run = |code: i32, busy: u32| {
        let mut attempts = 0;
        let result = retry_busy(|| {
            attempts += 1;
            match attempts <= busy {
                true => Err(io::Error::from_raw_os_error(code)),
                false => Ok(attempts),
            }
        });
        (result.map_err(|error| error.raw_os_error()), attempts)
    };
    for code in [32, 1224] {
        assert_eq!(run(code, 0), (Ok(1), 1));
        assert_eq!(run(code, 2), (Ok(3), 3));
        // 最後一次才成功，以及始終被占住
        assert_eq!(run(code, 39), (Ok(40), 40));
        assert_eq!(run(code, u32::MAX), (Err(Some(code)), 40));
    }
    // 找不到檔案、拒絕存取、區段鎖定、磁碟已滿
    for code in [2, 5, 33, 112] {
        assert_eq!(run(code, u32::MAX), (Err(Some(code)), 1));
    }
    // 沒有系統錯誤碼
    let mut attempts = 0;
    let result: io::Result<()> = retry_busy(|| {
        attempts += 1;
        Err(io::Error::other("其他錯誤"))
    });
    assert!(result.is_err());
    assert_eq!(attempts, 1);
}

#[test]
fn program_released_shortly_after_is_still_replaced() {
    let world = World::new(b"old program");
    let holder = process::open_locked(&world.app()).unwrap();
    let error = fs::write(world.app(), "x").unwrap_err();
    assert_eq!(error.raw_os_error(), Some(32));
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(200));
            drop(holder);
        });
        replace_program(&world.app(), NEW_PROGRAM).unwrap();
    });
    assert_eq!(fs::read(world.app()).unwrap(), NEW_PROGRAM.as_bytes());

    // 一直被占住時放棄，內容不變。
    let _holder = process::open_locked(&world.app()).unwrap();
    let error = replace_program(&world.app(), "x").unwrap_err();
    assert_eq!(error.raw_os_error(), Some(32));
    assert_eq!(fs::read(world.app()).unwrap(), NEW_PROGRAM.as_bytes());
}

#[test]
fn installer_command_is_fixed() {
    let (app, arguments) = installer_command(
        Path::new(r"C:\Windows\System32"),
        Path::new(r"C:\使用者 甲\AppData\更新.msi"),
    );
    assert_eq!(app, Path::new(r"C:\Windows\System32\msiexec.exe"));
    assert_eq!(
        arguments,
        "/i \"C:\\使用者 甲\\AppData\\更新.msi\" /passive /norestart MSIRESTARTMANAGERCONTROL=Disable"
    );
    let system = process::system_folder().unwrap();
    assert!(system.is_absolute() && system.join("msiexec.exe").is_file());
}

#[test]
fn ordinary_starts_are_not_handoffs() {
    let parse = |arguments: &[&str]| {
        let arguments: Vec<OsString> = arguments.iter().map(Into::into).collect();
        run_if_handoff(&arguments)
    };
    for arguments in [
        &[][..],
        &[r"C:\"],
        &["--update-handoff", r"C:\x.msi"],
        &["--UPDATE-HANDOFF"],
        &["--update-handoff=1"],
    ] {
        assert_eq!(parse(arguments), None, "{arguments:?}");
    }
    // 更新尚未開放，因此一定拒絕。
    assert_eq!(parse(&["--update-handoff"]), Some(1));
}

#[test]
fn package_contents_are_checked() {
    let root = Root::new();
    let path = root.0.join("測試 套件.msi");
    let inspect = |name: &str, version| {
        fs::write(&path, msi(name)).unwrap();
        // 其他程式鎖住時仍能唯讀檢查。
        let _lock = process::open_locked(&path).unwrap();
        msi::inspect(&path, version)
    };
    let main = inspect("good", NEW).unwrap();
    assert_eq!(main.size, NEW_PROGRAM.len() as u64);
    let program = root.0.join("program");
    fs::write(&program, NEW_PROGRAM).unwrap();
    assert_eq!(msi::file(&program).unwrap(), main);
    fs::write(&program, NEW_PROGRAM.replace("0.1.1", "0.1.2")).unwrap();
    assert_ne!(msi::file(&program).unwrap(), main);

    for (name, item) in [
        ("version", "版本"),
        ("product-code", "產品代碼"),
        ("upgrade-code", "升級代碼"),
        ("name", "產品名稱"),
        ("all-users", "安裝對象"),
        ("component", "主程式元件"),
        ("condition", "主程式元件"),
        ("folder", "安裝位置"),
        ("file", "主程式檔案"),
        ("hash", "主程式檔案"),
        ("x86", "處理器架構"),
        ("elevated", "權限要求"),
    ] {
        let error = inspect(name, NEW).unwrap_err();
        assert!(
            matches!(error, MsiError::Unexpected(actual) if actual == item),
            "{name} {error:?}"
        );
    }
    assert!(inspect("good", Version::new(0, 1, 2)).is_err());
    fs::write(&path, "不是 MSI").unwrap();
    let error = msi::inspect(&path, NEW).unwrap_err();
    assert!(matches!(error, MsiError::Unreadable(_)));
}

#[test]
fn begin_refuses_unsuitable_packages_and_installations() {
    let world = World::new(b"old program");
    let good = msi("good");

    // 選定的版本改變、同版與舊版
    for (chosen, expected) in [
        (Version::new(0, 1, 2), ManifestError::NotChosen),
        (OLD, ManifestError::NotChosen),
        (Version::new(0, 0, 9), ManifestError::NotChosen),
    ] {
        let error = begin_error(&world, good, chosen);
        assert!(matches!(error, InstallError::Manifest(actual) if actual == expected));
    }
    let site = Site {
        current: NEW,
        ..world.site()
    };
    let refused = begin_with(&site, world.package(good), NEW).unwrap_err();
    assert!(matches!(
        refused.reason,
        InstallError::Manifest(ManifestError::NotNewer)
    ));
    refused.package.discard().unwrap();

    // 沒有公鑰，或套件沒有附上可重驗的清單
    let site = Site {
        trusted_key: None,
        ..world.site()
    };
    let refused = begin_with(&site, world.package(good), NEW).unwrap_err();
    assert!(matches!(
        refused.reason,
        InstallError::Manifest(ManifestError::MissingKey)
    ));
    refused.package.discard().unwrap();

    // 簽章正確，但 MSI 內容不是這一版；沒有開始更新，尚未顯示的結果要留著
    let folder = Folder::open(&world.root.0).unwrap();
    report::save(&folder, true, &sample_report("0.1.0")).unwrap();
    let error = begin_error(&world, msi("version"), NEW);
    let kept = report::take(&world.root.0).unwrap();
    assert_eq!(kept, Status::Finished(sample_report("0.1.0")));
    assert!(matches!(
        error,
        InstallError::Msi(MsiError::Unexpected("版本"))
    ));

    // 免安裝版、其他使用者、錯誤登記
    type Expect = fn(&NotInstalled) -> bool;
    let cases: [(&str, &str, Expect); 4] = [
        ("0.1.0", "", |e| *e == NotInstalled::NotRegistered),
        ("", OLD_CODE, |e| *e == NotInstalled::NotForThisUser),
        ("0.1.1", NEW_CODE, |e| *e == NotInstalled::WrongProduct),
        ("0.1.1", OLD_CODE, |e| *e == NotInstalled::VersionMismatch),
    ];
    for (version, code, expected) in cases {
        Records::set(&world.root.0, version, code);
        let error = begin_error(&world, good, NEW);
        assert!(
            matches!(&error, InstallError::NotInstalled(e) if expected(e)),
            "{error:?}"
        );
    }
    Records::set(&world.root.0, "0.1.0", OLD_CODE);

    // 執行的是副本
    let copy = world.root.0.join("copy.exe");
    fs::copy(world.app(), &copy).unwrap();
    let site = Site {
        running: &copy,
        ..world.site()
    };
    let refused = begin_with(&site, world.package(good), NEW).unwrap_err();
    assert!(matches!(
        refused.reason,
        InstallError::NotInstalled(NotInstalled::DifferentFile)
    ));
    refused.package.discard().unwrap();

    // 安裝資料夾被換成目錄連接點
    let programs = world.root.0.join("Programs");
    let target = world.root.0.join("target");
    fs::rename(&programs, &target).unwrap();
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&programs, &target])
        .output()
        .unwrap();
    assert!(made.status.success());
    let error = begin_error(&world, good, NEW);
    assert!(matches!(
        error,
        InstallError::NotInstalled(NotInstalled::UnsafePath)
    ));
    fs::remove_dir(&programs).unwrap();
}

#[test]
fn only_one_update_can_run() {
    let world = World::new(b"old program");
    let folder = Folder::open(&world.root.0).unwrap();
    let lock = folder.lock().unwrap().unwrap();
    assert!(folder.lock().unwrap().is_none());
    assert!(folder.confirm_lock(&lock).is_ok());
    assert_eq!(report::take(&world.root.0).unwrap(), Status::InProgress);
    let error = begin_error(&world, msi("good"), NEW);
    assert!(matches!(error, InstallError::InProgress));
    drop(lock);
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);

    // 不是獨占的檔案不能冒充鎖。
    let shared = fs::File::open(folder.path().join("install.lock")).unwrap();
    assert!(folder.confirm_lock(&shared).is_err());
}

#[test]
fn helper_that_cannot_start_leaves_everything_in_place() {
    // 已安裝的「程式」只是文字，系統無法執行。
    let world = World::new(b"old program");
    let error = begin_error(&world, msi("good"), NEW);
    assert!(matches!(error, InstallError::Io(_)), "{error:?}");
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
}

#[test]
fn results_are_verified_before_reopening() {
    let failed = |code| Outcome::Failed { code };
    let (old, new) = (Some("0.1.0"), Some("0.1.1"));
    let not_started = Outcome::NotStarted {
        reason: "無法準備更新：無法啟動".into(),
    };
    for (script, expected, reopened) in [
        ("0 update", Outcome::Installed, new),
        // 回報成功但核對不符，不算成功
        ("0", Outcome::Unconfirmed, old),
        ("0 register", Outcome::Unconfirmed, None),
        ("0 register wrong-file", Outcome::Unconfirmed, None),
        ("0 damage", Outcome::Unconfirmed, None),
        ("1602", Outcome::Cancelled, old),
        ("1603", failed(1603), old),
        ("1603 damage", failed(1603), None),
        ("1603 update", failed(1603), None),
        ("1618", Outcome::Busy, old),
        ("1638", failed(1638), old),
        ("3010 update", Outcome::RestartRequired, new),
        ("3010", Outcome::RestartRequired, None),
        ("1641 update", Outcome::RestartStarted, None),
        ("4294967295", failed(u32::MAX), old),
        ("refuse", not_started, old),
        // 暫時無法等待，不會重新安裝
        ("0 update lose-track", Outcome::Installed, new),
        ("1603 lose-track", failed(1603), old),
    ] {
        let world = World::new(b"old program");
        fs::write(world.root.0.join("script.txt"), script).unwrap();
        let report = world.takeover().install(&world.site());
        assert_eq!(report.outcome, expected, "{script}");
        assert_eq!(report.reopened.as_deref(), reopened, "{script}");
        assert_eq!((&*report.from, &*report.to), ("0.1.0", "0.1.1"));

        // 只安裝一次、全程鎖住，最多重開一次。
        let mut log = vec!["install", "locked"];
        match reopened {
            Some("0.1.0") => log.push("launch old"),
            Some(_) => log.push("launch new"),
            None => {}
        }
        assert_eq!(world.log(), log, "{script}");
        assert_eq!(world.count(".msi"), 0, "{script}");
        assert_eq!(report.leftover, [world.running.display().to_string()]);
        // 結果只取得一次。
        let status = report::take(&world.root.0).unwrap();
        assert_eq!(status, Status::Finished(report), "{script}");
        assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
    }
}

#[test]
fn changes_before_installing_stop_the_update() {
    // 原版內容、登記被更動
    for (change, reopened) in [
        ("program", None),
        ("records", None),
        ("busy", Some("0.1.0")),
    ] {
        let world = World::new(b"old program");
        let takeover = world.takeover();
        let mut holder = None;
        match change {
            "program" => replace_program(&world.app(), "changed").unwrap(),
            "records" => Records::set(&world.root.0, "0.1.1", NEW_CODE),
            // 其他程式占用主程式，且沒有在期限內放開
            _ => holder = Some(process::open_locked(&world.app()).unwrap()),
        }
        let report = takeover.install(&world.site());
        assert!(
            matches!(report.outcome, Outcome::NotStarted { .. }),
            "{change}"
        );
        assert_eq!(report.reopened.as_deref(), reopened, "{change}");
        assert!(!world.log().contains(&"install".to_string()), "{change}");
        drop(holder);
    }
}

#[test]
fn failure_to_reopen_or_clean_up_is_recorded() {
    let world = World::new(b"old program");
    fs::write(world.root.0.join("launch-fails"), "").unwrap();
    let takeover = world.takeover();
    // 其他程式開著套件，且不允許刪除。
    let name = world.root.files().unwrap();
    let name = name.iter().find(|name| name.ends_with(".msi")).unwrap();
    let path = world.root.updates().join(name);
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 2)
        .open(&path)
        .unwrap();
    let report = takeover.install(&world.site());
    assert_eq!(report.outcome, Outcome::Installed);
    assert_eq!(report.reopened, None);
    assert!(report.leftover.contains(&path.display().to_string()));
    let status = report::take(&world.root.0).unwrap();
    assert_eq!(status, Status::Finished(report));
    drop(holder);
}

#[test]
fn interrupted_updates_are_reported_as_unknown() {
    let world = World::new(b"old program");
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
    assert!(!world.root.updates().exists(), "查詢狀態不應建立資料夾");
    let folder = Folder::open(&world.root.0).unwrap();
    let report = Report {
        from: "0.1.0".into(),
        to: "0.1.1".into(),
        outcome: Outcome::Unknown,
        reopened: None,
        leftover: vec![],
    };
    report::save(&folder, false, &report).unwrap();
    let status = report::take(&world.root.0).unwrap();
    assert_eq!(status, Status::Finished(report));

    // 損壞的紀錄只會失敗一次。
    fs::write(folder.path().join(report::FILE_NAME), "{").unwrap();
    assert!(report::take(&world.root.0).is_err());
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
}

/// 不經過正常主程式、自行組出交接內容。
struct Forged {
    package: ReadyPackage,
    lock: File,
    /// 不是目前程序的要求者。
    requester: Option<Child>,
    // 最後才刪除資料夾，此時套件與鎖檔都已放開。
    world: World,
}

impl Forged {
    fn new() -> Self {
        let world = World::new(b"old program");
        Self {
            package: world.package(msi("good")),
            lock: Folder::open(&world.root.0)
                .unwrap()
                .lock()
                .unwrap()
                .unwrap(),
            requester: None,
            world,
        }
    }

    fn receive(self, change: impl FnOnce(&mut Offer)) -> InstallError {
        self.receive_at(None, change)
    }

    fn receive_at(self, file: Option<&File>, change: impl FnOnce(&mut Offer)) -> InstallError {
        let (input, mut sender) = process::pipe().unwrap();
        let (mut answer, reply) = process::pipe().unwrap();
        let second = self.package.second_lock().unwrap();
        let own = process::current().unwrap();
        let raw = |handle| process::give(&own, handle).unwrap();
        let proof = self.package.proof().unwrap();
        let requester = match &self.requester {
            Some(child) => raw(child.as_handle()),
            None => process::give_self(&own).unwrap(),
        };
        let mut offer = Offer {
            version: "0.1.1".into(),
            manifest: String::from_utf8(proof.manifest.clone()).unwrap(),
            signature: proof.signature.clone(),
            identity: self.package.identity(),
            package: raw(file.unwrap_or(&second).as_handle()),
            lock: raw(self.lock.as_handle()),
            requester,
            reply: raw(reply.as_handle()),
        };
        drop(reply);
        let numbers = |offer: &Offer| [offer.package, offer.lock, offer.requester, offer.reply];
        let given = numbers(&offer);
        change(&mut offer);
        process::send(&mut sender, &serde_json::to_vec(&offer).unwrap()).unwrap();
        let error = takeover::receive(&self.world.site(), input).unwrap_err();
        if numbers(&offer) != given {
            // 數值無效時一個都不會被接手；正式流程由交接程序結束時回收。
            // SAFETY: 四個控制代碼都是上面為這次測試建立，且沒有其他擁有者。
            drop(given.map(|number| unsafe { OwnedHandle::from_raw_handle(number as _) }));
        }
        // 有回覆時一定是拒絕。
        if let Ok(reply) = process::read(&mut answer, Duration::from_secs(1)) {
            let reply: Reply = serde_json::from_slice(&reply).unwrap();
            assert!(reply.refused.is_some());
        }
        assert!(self.world.log().is_empty());
        assert!(self.package.path().exists(), "套件不屬於交接程序");
        error
    }
}

#[test]
fn forged_or_expired_handoffs_are_refused() {
    // 其他條件都正確，但要求者（測試程式）不是已安裝的主程式
    let error = Forged::new().receive(|_| {});
    assert!(matches!(error, InstallError::UnknownRequester), "{error:?}");

    // 要求者已經結束
    let mut forged = Forged::new();
    let mut ended = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
    ended.wait().unwrap();
    forged.requester = Some(ended);
    let error = forged.receive(|_| {});
    assert!(matches!(error, InstallError::Expired), "{error:?}");

    // 清單、簽章或版本被改過
    let signature = |offer: &mut Offer| offer.signature[0] ^= 1;
    let manifest = |offer: &mut Offer| offer.manifest = offer.manifest.replace("0.1.1", "0.1.2");
    let version = |offer: &mut Offer| offer.version = "0.1.2".into();
    let same = |offer: &mut Offer| offer.version = "0.1.0".into();
    for change in [signature, manifest, version, same] as [fn(&mut Offer); 4] {
        let error = Forged::new().receive(change);
        assert!(matches!(error, InstallError::Manifest(_)), "{error:?}");
    }
    let error = Forged::new().receive(|offer| offer.version = "x".into());
    assert!(matches!(error, InstallError::NotChosen));

    // 無效或重複的控制代碼
    for change in [
        |offer: &mut Offer| offer.package = 0,
        |offer: &mut Offer| offer.lock = u64::MAX,
        |offer: &mut Offer| offer.requester = 0x7FFF_FFF0,
        |offer: &mut Offer| offer.lock = offer.package,
    ] as [fn(&mut Offer); 4]
    {
        let error = Forged::new().receive(change);
        assert!(matches!(error, InstallError::Io(_)), "{error:?}");
    }

    // 內容相同，但不是同一個檔案，或不在專用資料夾
    let forged = Forged::new();
    let other = forged.world.root.0.join("other.msi");
    fs::write(&other, msi("good")).unwrap();
    let other = File::open(&other).unwrap();
    let error = forged.receive_at(Some(&other), |_| {});
    assert!(matches!(error, InstallError::Package(_)), "{error:?}");

    // 鎖檔換成一般檔案
    let mut forged = Forged::new();
    forged.lock = File::open(forged.world.app()).unwrap();
    let error = forged.receive(|_| {});
    assert!(matches!(error, InstallError::Package(_)), "{error:?}");
}

#[test]
fn withdrawing_wins_over_exiting() {
    let world = World::new(b"old program");
    let mut ended = Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
    ended.wait().unwrap();
    let wait = |message: Option<&[u8]>| {
        let handle = ended.as_handle().try_clone_to_owned().unwrap();
        let ended = Process::from_handle(handle).unwrap();
        let (input, mut sender) = process::pipe().unwrap();
        if let Some(message) = message {
            process::send(&mut sender, message).unwrap();
        }
        drop(sender);
        takeover::wait_for_exit(&world.site(), &ended, &input)
    };
    assert!(wait(None).is_ok());
    // 主程式要求停止後才結束，不可安裝。
    assert!(matches!(wait(Some(STOP)), Err(InstallError::Expired)));
}

/// 等到標準輸入關閉才結束的程序，何時結束由測試決定。
fn waiting_process() -> Child {
    Command::new("cmd")
        .args(["/c", "set /p wait="])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// 主程式關閉管線後，交接程序是否接受它的結束。
fn wait_for_exit(world: &World, limits: Limits, child: &Child) -> Result<(), InstallError> {
    let (input, sender) = process::pipe().unwrap();
    drop(sender);
    wait_with(world, limits, child, &input)
}

fn wait_with(
    world: &World,
    limits: Limits,
    child: &Child,
    input: &File,
) -> Result<(), InstallError> {
    let handle = child.as_handle().try_clone_to_owned().unwrap();
    let site = Site {
        limits,
        ..world.site()
    };
    takeover::wait_for_exit(&site, &Process::from_handle(handle).unwrap(), input)
}

#[test]
fn exit_after_the_deadline_is_refused() {
    let world = World::new(b"old program");
    // 關閉管線後的等待比總期限長，仍以總期限為準。
    let mut late = waiting_process();
    let limits = Limits {
        exit: Duration::from_millis(200),
        closing: Duration::from_secs(4),
        ..LIMITS
    };
    let started = Instant::now();
    let waited = wait_for_exit(&world, limits, &late);
    let elapsed = started.elapsed();
    late.kill().unwrap();
    late.wait().unwrap();
    assert!(
        matches!(waited, Err(InstallError::StillRunning)),
        "{waited:?} {elapsed:?}"
    );
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");

    // 看到結束時已經到期，同樣不可採用。
    let limits = Limits {
        exit: Duration::ZERO,
        ..LIMITS
    };
    let waited = wait_for_exit(&world, limits, &late);
    assert!(matches!(waited, Err(InstallError::StillRunning)));

    // 期限內結束則接受。
    let mut timely = waiting_process();
    drop(timely.stdin.take());
    assert!(wait_for_exit(&world, LIMITS, &timely).is_ok());
    timely.wait().unwrap();
}

#[test]
fn success_after_the_deadline_does_not_count() {
    let limit = Duration::from_millis(100);
    // 第一次檢查還沒成立，第二次成立時已經到期。
    let mut checks = 0;
    let waited = process::wait_until(limit, |slice| {
        assert!(slice <= limit);
        checks += 1;
        if checks == 2 {
            thread::sleep(limit);
        }
        Ok::<_, ()>(checks == 2)
    });
    assert_eq!((waited, checks), (Ok(false), 2));
    // 期限內成立才算；檢查失敗則立即停止。
    assert_eq!(
        process::wait_until(LIMITS.exit, |_| Ok::<_, ()>(true)),
        Ok(true)
    );
    assert_eq!(process::wait_until(LIMITS.exit, |_| Err(())), Err(()));
}

#[test]
fn stop_request_is_noticed_while_the_main_program_runs() {
    let world = World::new(b"old program");
    let mut running = waiting_process();
    let (input, mut sender) = process::pipe().unwrap();
    process::send(&mut sender, STOP).unwrap();
    drop(sender);
    let limits = Limits {
        exit: Duration::from_secs(4),
        ..LIMITS
    };
    let waited = wait_with(&world, limits, &running, &input);
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(matches!(waited, Err(InstallError::Expired)), "{waited:?}");
}

fn sample_report(to: &str) -> Report {
    Report {
        from: "0.1.0".into(),
        to: to.into(),
        outcome: Outcome::Installed,
        reopened: None,
        leftover: vec![],
    }
}

#[test]
fn each_result_is_taken_once() {
    const READERS: usize = 8;
    let world = World::new(b"old program");
    let folder = Folder::open(&world.root.0).unwrap();
    // 交接程序重開新版時仍持有鎖；結束後則沒有。
    for held in [true, false] {
        let lock = held.then(|| folder.lock().unwrap().unwrap());
        for _ in 0..10 {
            report::save(&folder, true, &sample_report("0.1.1")).unwrap();
            let start = Barrier::new(READERS);
            let results: Vec<Status> = thread::scope(|scope| {
                let readers: Vec<_> = (0..READERS)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            report::take(&world.root.0).unwrap()
                        })
                    })
                    .collect();
                let results = readers.into_iter().map(|reader| reader.join().unwrap());
                results.collect()
            });
            let count = |status: &Status| results.iter().filter(|other| *other == status).count();
            assert_eq!(count(&Status::Finished(sample_report("0.1.1"))), 1);
            let rest = if held {
                Status::InProgress
            } else {
                Status::Idle
            };
            assert_eq!(count(&rest), READERS - 1, "{results:?}");
        }
        drop(lock);
    }
}

#[test]
fn waiting_reader_never_removes_a_newer_result() {
    let world = World::new(b"old program");
    let folder = Folder::open(&world.root.0).unwrap();
    report::save(&folder, true, &sample_report("0.1.1")).unwrap();
    let newer = fs::read_to_string(folder.path().join(report::FILE_NAME)).unwrap();
    let newer = newer.replace("0.1.1", "0.1.2");
    thread::scope(|scope| {
        // 由測試扮演正在寫入的程式。
        let writer = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(folder.path().join("install-result.lock"))
            .unwrap();
        let reader = scope.spawn(|| report::take(&world.root.0).unwrap());
        thread::sleep(Duration::from_millis(300));
        assert!(!reader.is_finished(), "寫入期間不可領取");
        fs::write(folder.path().join(report::FILE_NAME), &newer).unwrap();
        drop(writer);
        let taken = reader.join().unwrap();
        assert_eq!(taken, Status::Finished(sample_report("0.1.2")));
    });
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
}

#[test]
fn unreadable_result_is_kept() {
    let world = World::new(b"old program");
    let folder = Folder::open(&world.root.0).unwrap();
    report::save(&folder, true, &sample_report("0.1.1")).unwrap();
    // 其他程式暫時占住紀錄，但允許刪除。
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(4)
        .open(folder.path().join(report::FILE_NAME))
        .unwrap();
    assert!(report::take(&world.root.0).is_err());
    drop(holder);
    let status = report::take(&world.root.0).unwrap();
    assert_eq!(status, Status::Finished(sample_report("0.1.1")));
}

#[test]
fn result_taken_before_a_failed_launch_does_not_return() {
    let world = World::new(b"old program");
    fs::write(world.root.0.join("launch-fails"), "take").unwrap();
    let report = world.takeover().install(&world.site());
    assert_eq!(report.reopened, None);
    assert_eq!(world.log(), ["install", "locked", "launch new", "taken"]);
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);
}

#[test]
fn handoff_input_is_limited() {
    let world = World::new(b"old program");
    let receive = |site: &Site, bytes: &[u8]| {
        let (input, mut sender) = process::pipe().unwrap();
        sender.write_all(bytes).unwrap();
        drop(sender);
        takeover::receive(site, input).unwrap_err()
    };
    for bytes in [&b""[..], b"\x05", b"\x02\0\0\0{}", b"\xFF\xFF\xFF\xFF{"] {
        assert!(matches!(receive(&world.site(), bytes), InstallError::Io(_)));
    }
    // 沒有公鑰時不讀取內容
    let site = Site {
        trusted_key: None,
        ..world.site()
    };
    assert!(matches!(
        receive(&site, b""),
        InstallError::Manifest(ManifestError::MissingKey)
    ));

    // 對方開著管線卻不說話
    let (mut input, _sender) = process::pipe().unwrap();
    let started = Instant::now();
    let error = process::read(&mut input, Duration::from_millis(200)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// 分段送達的管線。時間由測試決定，不需要真的等待。
struct Paced {
    pipe: File,
    /// 每次最多可讀的位元組數。
    chunk: usize,
    reads: usize,
    clock_checks: Cell<usize>,
    started: Instant,
    /// 第幾次讀取完成時已經到期。
    late_read: Option<usize>,
    /// 第幾次查看時間時已經到期。
    late_check: Option<usize>,
}

impl Paced {
    /// 對方送出 `bytes` 後關閉管線。
    fn new(bytes: &[u8]) -> Self {
        let (pipe, mut sender) = process::pipe().unwrap();
        sender.write_all(bytes).unwrap();
        Self {
            pipe,
            chunk: 3,
            reads: 0,
            clock_checks: Cell::new(0),
            started: Instant::now(),
            late_read: None,
            late_check: None,
        }
    }

    fn read_message(&mut self) -> Result<Vec<u8>, io::ErrorKind> {
        process::read(self, Duration::from_secs(1)).map_err(|error| error.kind())
    }
}

impl Read for Paced {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reads += 1;
        self.pipe.read(buffer)
    }
}

impl process::Incoming for Paced {
    fn available(&mut self) -> io::Result<usize> {
        Ok(self.pipe.available()?.min(self.chunk))
    }

    fn now(&self) -> Instant {
        self.clock_checks.update(|count| count + 1);
        let late = self.late_read.is_some_and(|at| self.reads >= at)
            || self
                .late_check
                .is_some_and(|at| self.clock_checks.get() >= at);
        self.started + Duration::from_secs(if late { 1 } else { 0 })
    }
}

fn message(content: &[u8]) -> Vec<u8> {
    [&(content.len() as u32).to_le_bytes(), content].concat()
}

#[test]
fn message_read_after_the_deadline_is_refused() {
    // 長度分 2 次、內容分 3 次讀完；不論哪一次讀完時到期都要拒絕。
    let payload = message(b"payload");
    let mut on_time = Paced::new(&payload);
    assert_eq!(on_time.read_message(), Ok(b"payload".to_vec()));
    assert_eq!(on_time.reads, 5);
    for late_read in 1..=on_time.reads {
        let mut pipe = Paced::new(&payload);
        pipe.late_read = Some(late_read);
        assert_eq!(
            pipe.read_message(),
            Err(io::ErrorKind::TimedOut),
            "第 {late_read} 次讀取"
        );
    }
}

#[test]
fn deadline_covers_the_whole_message() {
    // 第一次查看時間是起算點；之後任何一次到期都要拒絕，包括交出訊息前的最後一次。
    // 次數＝起算 1 次、每次讀取前後各 1 次、交出前 1 次。
    for (content, checks) in [(&b"payload"[..], 1 + 5 * 2 + 1), (b"", 1 + 2 * 2 + 1)] {
        let content = message(content);
        let mut on_time = Paced::new(&content);
        assert_eq!(on_time.read_message().unwrap(), content[4..]);
        assert_eq!(on_time.clock_checks.get(), checks);
        for late_check in 2..=checks {
            let mut pipe = Paced::new(&content);
            pipe.late_check = Some(late_check);
            let error = pipe.read_message().unwrap_err();
            assert_eq!(error, io::ErrorKind::TimedOut, "第 {late_check} 次查看");
        }
    }
}

#[test]
fn late_length_is_not_interpreted() {
    for (length, on_time) in [(0, Ok(vec![])), (u32::MAX, Err(io::ErrorKind::InvalidData))] {
        let length = length.to_le_bytes();
        assert_eq!(Paced::new(&length).read_message(), on_time);
        let mut pipe = Paced::new(&length);
        pipe.late_read = Some(2);
        assert_eq!(pipe.read_message(), Err(io::ErrorKind::TimedOut));
    }
    // 期限內關閉管線仍是原本的錯誤，不會變成逾時。
    for bytes in [&b""[..], b"\x07\0", b"\x07\0\0\0pay"] {
        let error = Paced::new(bytes).read_message().unwrap_err();
        assert_ne!(error, io::ErrorKind::TimedOut);
    }
}

/// 讀取內容之前，程式被系統暫停一段時間。
struct Paused(File);

impl Read for Paused {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.len() == 7 {
            thread::sleep(Duration::from_millis(350));
        }
        self.0.read(buffer)
    }
}

impl process::Incoming for Paused {
    fn available(&mut self) -> io::Result<usize> {
        self.0.available()
    }
}

#[test]
fn pause_before_reading_does_not_extend_the_deadline() {
    let (pipe, mut sender) = process::pipe().unwrap();
    process::send(&mut sender, b"payload").unwrap();
    let read = process::read(&mut Paused(pipe), Duration::from_millis(120));
    assert_eq!(read.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

// ---- 以下為跨程序測試 ----

/// 由程式位置找出模擬的 LocalAppData；兩種程式都在它之下三層。
fn child_world() -> World {
    let running = std::env::current_exe().unwrap();
    let root = running.ancestors().nth(3).unwrap().into();
    World::at(Root(root), running)
}

/// 子程序不負責刪除測試資料夾。
fn leave(world: World, code: i32) -> ! {
    std::mem::forget(world);
    std::process::exit(code)
}

/// 交接程序。
#[test]
#[ignore = "由跨程序測試啟動"]
fn child_helper() {
    let world = child_world();
    let done = takeover::receive(&world.site(), process::input_pipe().unwrap());
    leave(world, i32::from(done.is_err()))
}

/// 記下主程式收到的「無法刪除」回報。系統忙碌時，程序結束後仍可能短暫占住執行檔。
fn note_leftover(root: &Path, leftover: Option<PathBuf>) {
    if let Some(path) = leftover {
        assert!(path.starts_with(root.join(r"FolderHelm\updates")));
        fs::write(root.join("leftover.txt"), "").unwrap();
    }
}

/// 已安裝的主程式。`mode.txt` 指定做法，結果寫入 `main.txt`。
#[test]
#[ignore = "由跨程序測試啟動"]
fn child_main() {
    let world = child_world();
    let root = world.root.0.clone();
    let say = |text: &str| fs::write(root.join("main.txt"), text).unwrap();
    let mode = fs::read_to_string(root.join("mode.txt")).unwrap();
    let mut package = world.package(msi_file(&root));
    if mode == "retry" {
        // 取消後，同一個套件可以再交接一次。
        let handoff = begin_with(&world.site(), package, NEW).unwrap();
        let (returned, leftover) = handoff.cancel();
        note_leftover(&root, leftover);
        package = returned;
    }
    let mut site = world.site();
    if mode == "impatient" {
        // 送出開始後完全不等確認。
        site.limits.accepted = Duration::ZERO;
    }
    let handoff = match begin_with(&site, package, NEW) {
        Ok(handoff) => handoff,
        Err(refused) => {
            say(&refused.reason.to_string());
            refused.package.discard().unwrap();
            leave(world, 0)
        }
    };
    match &*mode {
        "leave" => leave(world, 0),
        "late-instance" => drop(idle(&world.root.0)),
        _ => {}
    }
    let committed = match handoff.commit() {
        Ok(committed) => committed,
        Err(refused) => {
            note_leftover(&root, refused.leftover);
            refused.package.discard().unwrap();
            say(&refused.reason.to_string());
            leave(world, 0)
        }
    };
    match &*mode {
        // 送出開始後卻不結束
        "stay" => {
            let mut committed = committed;
            let refused = loop {
                match committed.reclaim() {
                    Ok(refused) => break refused,
                    Err(waiting) => committed = waiting,
                }
                thread::sleep(Duration::from_millis(50));
            };
            note_leftover(&root, refused.leftover);
            assert!(is_locked(refused.package.path()));
            refused.package.discard().unwrap();
            say(&refused.reason.to_string());
        }
        // 送出開始後反悔
        "withdraw" => {
            drop(committed);
            thread::sleep(Duration::from_secs(3));
        }
        _ => {}
    }
    leave(world, 0)
}

fn msi_file(root: &Path) -> &'static [u8] {
    fs::read(root.join("package.msi")).unwrap().leak()
}

/// 另一個執行中的 FolderHelm，直到 `stop.txt` 出現。
#[test]
#[ignore = "由跨程序測試啟動"]
fn child_idle() {
    let world = child_world();
    fs::write(world.root.0.join("idle.txt"), "").unwrap();
    let started = Instant::now();
    while !world.root.0.join("stop.txt").exists() && started.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(50));
    }
    fs::write(world.root.0.join("idle-ended.txt"), "").unwrap();
    leave(world, 0)
}

fn child(root: &Path, name: &str) -> Child {
    Command::new(root.join(INSTALLED_PATH))
        .arg(format!("update::install::tests::{name}"))
        .args(["--exact", "--ignored", "--test-threads=1", "--nocapture"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn idle(root: &Path) -> Child {
    let child = child(root, "child_idle");
    wait_for(|| root.join("idle.txt").exists());
    child
}

fn wait_for(done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(60), "等待過久");
        thread::sleep(Duration::from_millis(50));
    }
}

/// 以測試程式自己作為已安裝的主程式，執行到主程式結束。
fn run_main(mode: &str, before: impl FnOnce(&World)) -> World {
    let world = World::new(&fs::read(std::env::current_exe().unwrap()).unwrap());
    fs::write(world.root.0.join("mode.txt"), mode).unwrap();
    fs::write(world.root.0.join("package.msi"), msi("good")).unwrap();
    before(&world);
    assert!(
        child(&world.root.0, "child_main").wait().unwrap().success(),
        "{mode}"
    );
    world
}

impl World {
    /// 主程式回報無法刪除的副本數，最多一份。
    fn reported_leftover(&self) -> usize {
        usize::from(self.root.0.join("leftover.txt").exists())
    }

    fn said(&self) -> String {
        fs::read_to_string(self.root.0.join("main.txt")).unwrap_or_default()
    }

    /// 等交接程序離開；此時才能取得鎖。
    fn wait_for_helper(&self) {
        let folder = Folder::open(&self.root.0).unwrap();
        wait_for(|| folder.lock().unwrap().is_some());
        // 鎖先於程序放開；等副本真正結束，測試資料夾才能刪除。
        let files = self.root.files().unwrap();
        for copy in files.iter().filter(|name| name.ends_with(".exe")) {
            wait_for(|| !process::in_use(&self.root.updates().join(copy)).unwrap());
        }
    }

    fn finished(&self) -> Report {
        self.wait_for_helper();
        match report::take(&self.root.0).unwrap() {
            Status::Finished(report) => report,
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn handoff_installs_after_the_main_program_exits() {
    for mode in ["commit", "retry"] {
        let world = run_main(mode, |_| {});
        let report = world.finished();
        assert_eq!(report.outcome, Outcome::Installed, "{mode}");
        assert_eq!(report.reopened.as_deref(), Some("0.1.1"));
        assert_eq!(world.log(), ["install", "locked", "launch new"]);
        assert_eq!(world.count(".msi"), 0);
        // 執行中的副本不能刪除自己，留待日後清理。
        assert_eq!(world.count(".exe"), 1 + world.reported_leftover());
        assert_eq!(report.leftover.len(), 1);
        assert!(Path::new(&report.leftover[0]).starts_with(world.root.updates()));
    }
}

#[test]
fn failed_installation_reopens_the_original() {
    let world = run_main("commit", |world| {
        fs::write(world.root.0.join("script.txt"), "1603").unwrap();
    });
    let report = world.finished();
    assert_eq!(report.outcome, Outcome::Failed { code: 1603 });
    assert_eq!(report.reopened.as_deref(), Some("0.1.0"));
    assert_eq!(world.log(), ["install", "locked", "launch old"]);
}

#[test]
fn nothing_is_installed_unless_the_main_program_commits_and_exits() {
    // 就緒後直接結束，沒有送出開始
    let world = run_main("leave", |_| {});
    world.wait_for_helper();
    assert!(world.log().is_empty());
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);

    // 送出開始後一直沒有結束
    let world = run_main("stay", |_| {});
    world.wait_for_helper();
    assert_eq!(world.said(), InstallError::StillRunning.to_string());
    assert!(world.log().is_empty());
    let left = (world.count(".msi"), world.count(".exe"));
    assert_eq!(left, (0, world.reported_leftover()));
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);

    // 送出開始後等不到確認而放棄；原因已由傳回值說明，之後不再出現
    let world = run_main("impatient", |_| {});
    world.wait_for_helper();
    assert_eq!(world.said(), InstallError::Expired.to_string());
    assert!(world.log().is_empty());
    let left = (world.count(".msi"), world.count(".exe"));
    assert_eq!(left, (0, world.reported_leftover()));
    assert_eq!(report::take(&world.root.0).unwrap(), Status::Idle);

    // 送出開始後反悔
    let world = run_main("withdraw", |_| {});
    let report = world.finished();
    assert_eq!(
        report.outcome,
        Outcome::NotStarted {
            reason: InstallError::Expired.to_string()
        }
    );
    assert_eq!(report.reopened, None);
    assert!(world.log().is_empty());
}

#[test]
fn other_instances_are_never_closed() {
    // 一開始就有另一個執行個體
    let mut other = None;
    let world = run_main("commit", |world| other = Some(idle(&world.root.0)));
    assert_eq!(world.said(), InstallError::OtherInstances.to_string());
    assert!(world.log().is_empty());
    let mut other = other.unwrap();
    assert!(other.try_wait().unwrap().is_none(), "其他執行個體被關閉");
    fs::write(world.root.0.join("stop.txt"), "").unwrap();
    other.wait().unwrap();

    // 就緒之後才開啟的執行個體
    let world = run_main("late-instance", |_| {});
    let report = world.finished();
    assert_eq!(
        report.outcome,
        Outcome::NotStarted {
            reason: InstallError::OtherInstances.to_string()
        }
    );
    assert_eq!(report.reopened.as_deref(), Some("0.1.0"));
    assert_eq!(world.log(), ["launch old"]);
    assert!(!world.root.0.join("idle-ended.txt").exists());
    fs::write(world.root.0.join("stop.txt"), "").unwrap();
    wait_for(|| !process::in_use(&world.app()).unwrap());
}

#[test]
fn instance_opened_during_installation_is_left_alone() {
    // 最後一次檢查之後才開啟，無法事先擋下；只能如實回報失敗。
    let world = run_main("commit", |world| {
        fs::write(world.root.0.join("script.txt"), "intrude update").unwrap();
    });
    let report = world.finished();
    assert_eq!(report.outcome, Outcome::Failed { code: 1603 });
    assert_eq!(report.reopened.as_deref(), Some("0.1.0"));
    assert_eq!(world.log(), ["install", "locked", "blocked", "launch old"]);
    assert!(!world.root.0.join("idle-ended.txt").exists());
    fs::write(world.root.0.join("stop.txt"), "").unwrap();
    wait_for(|| !process::in_use(&world.app()).unwrap());
}

#[test]
fn simultaneous_requests_install_once() {
    let world = World::new(&fs::read(std::env::current_exe().unwrap()).unwrap());
    fs::write(world.root.0.join("mode.txt"), "commit").unwrap();
    fs::write(world.root.0.join("package.msi"), msi("good")).unwrap();
    let children = [
        child(&world.root.0, "child_main"),
        child(&world.root.0, "child_main"),
    ];
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    world.wait_for_helper();
    let log = world.log();
    let count = |word: &str| log.iter().filter(|line| *line == word).count();
    println!("{log:?} {}", world.said());
    assert_eq!(count("install"), count("locked"), "{log:?}");
    assert!(count("install") - count("blocked") <= 1, "{log:?}");
    // 第一次被占住而失敗後，另一方可以再更新一次；否則一定有一方被拒絕。
    assert!(count("blocked") > 0 || !world.said().is_empty(), "{log:?}");
}

/// 副本建立時留下的紀錄，內容就是核對過的安裝版程式。
#[test]
fn the_program_copy_is_recorded_when_it_is_made() {
    use crate::update::staging::records::{self, Origin};

    let world = World::new(b"installed program");
    let folder = Folder::open(&world.root.0).unwrap();
    let copy = copy_program(&world.site(), folder).unwrap();
    let name = copy.path().file_name().unwrap().to_str().unwrap();
    let [record] = &records::load(&world.root.0).unwrap()[..] else {
        panic!("應該只有一筆紀錄");
    };
    assert_eq!(record.name, name);
    let digest: [u8; 32] = Sha256::digest(b"installed program").into();
    assert_eq!(record.sha256, digest);
    let version = "0.1.0".into();
    assert_eq!(record.origin, Origin::Updater { version });
    assert_eq!(copy.discard(), None);
    assert!(records::load(&world.root.0).unwrap().is_empty());
}
