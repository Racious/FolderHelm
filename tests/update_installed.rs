//! 安裝版辨識的測試。安裝登記以記憶體模擬，檔案是 `target/tmp` 內的真實檔案；不安裝任何東西。

use std::{
    fs, io,
    os::windows::fs::{symlink_dir, symlink_file},
    path::{Path, PathBuf},
    process::Command,
};

use folderhelm::update::{
    Version,
    installed::{
        INSTALLED_PATH, InstallerRecords, MAIN_COMPONENT, NotInstalled, Product, UPGRADE_CODE,
        identify, identify_with,
    },
};

/// 0.1.0 的產品代碼。
const PRODUCT: &str = "{F8E64E5D-8058-8DA0-AB29-B5309116E4FE}";
/// 各版的產品代碼，由 Node.js 另行計算，並與打包腳本的 `Get-ProductCode` 核對過。
const PRODUCT_CODES: [(Version, &str); 4] = [
    (Version::new(0, 1, 0), PRODUCT),
    (
        Version::new(0, 1, 1),
        "{1302FD36-EC48-83A8-8A49-1B35E1B51AEA}",
    ),
    (
        Version::new(0, 2, 0),
        "{D7045028-17B6-84B5-9BA0-915748CE0E82}",
    ),
    (
        Version::new(255, 255, 65_535),
        "{B007FFB0-C92C-83C5-A430-17CF2A8E9796}",
    ),
];
const CURRENT: Version = Version::new(0, 1, 0);

/// 目前使用者看得到的登記。`Err` 模擬查詢失敗。
///
/// 對任何產品代碼都提供相同的證據，是否接受完全由產品程式決定。
struct Records {
    products: Result<Vec<&'static str>, ()>,
    product: Result<Option<Product>, ()>,
    component: Result<Option<PathBuf>, ()>,
}

fn broken<T>(value: Result<T, ()>) -> io::Result<T> {
    value.map_err(|()| io::Error::from_raw_os_error(1610))
}

impl InstallerRecords for Records {
    fn related_products(&self, upgrade_code: &str) -> io::Result<Vec<String>> {
        if upgrade_code != UPGRADE_CODE {
            return Ok(Vec::new());
        }
        broken(self.products.clone()).map(|codes| codes.into_iter().map(String::from).collect())
    }

    fn product(&self, _product_code: &str) -> io::Result<Option<Product>> {
        broken(self.product.clone())
    }

    fn component(&self, _product_code: &str, component: &str) -> io::Result<Option<PathBuf>> {
        if component != MAIN_COMPONENT {
            return Ok(None);
        }
        broken(self.component.clone())
    }
}

/// 模擬的 LocalAppData，已放好安裝版執行檔；結束時刪除。
struct Machine {
    root: PathBuf,
    installed: PathBuf,
}

impl Machine {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("安裝 辨識-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let installed = root.join(INSTALLED_PATH);
        write(&installed);
        Self { root, installed }
    }

    fn records(&self) -> Records {
        Records {
            products: Ok(vec![PRODUCT]),
            product: Ok(Some(Product {
                installed: true,
                version: "0.1.0".into(),
            })),
            component: Ok(Some(self.installed.clone())),
        }
    }

    fn identify(&self, records: &Records, running: &Path) -> Result<(), NotInstalled> {
        identify_with(records, &self.root, running, CURRENT).map(|installation| {
            assert_eq!(installation.product_code(), PRODUCT);
            assert_eq!(installation.version(), CURRENT);
        })
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "folderhelm").unwrap();
}

#[test]
fn registered_program_is_recognized() {
    let machine = Machine::new("registered");
    let records = machine.records();
    assert_eq!(machine.identify(&records, &machine.installed), Ok(()));
    // Windows 的路徑不分大小寫，也可能帶有 `\\?\` 前綴。
    let upper = machine.root.join(INSTALLED_PATH.to_uppercase());
    assert_eq!(machine.identify(&records, &upper), Ok(()));
    let verbatim = PathBuf::from(format!(r"\\?\{}", machine.installed.display()));
    assert_eq!(machine.identify(&records, &verbatim), Ok(()));
}

#[test]
fn copies_and_lookalike_paths_are_portable() {
    let machine = Machine::new("copies");
    let records = machine.records();
    for other in [
        r"Desktop\folderhelm.exe",
        r"Programs\FolderHelm2\folderhelm.exe",
        r"Programs\FolderHelm\folderhelm.exe.exe",
        r"Programs\FolderHelm\old\folderhelm.exe",
    ] {
        let copy = machine.root.join(other);
        write(&copy);
        assert_eq!(
            machine.identify(&records, &copy),
            Err(NotInstalled::DifferentFile),
            "{other}"
        );
    }
    // 硬連結與安裝檔是同一份內容，但升級不會更新它。
    let link = machine.root.join("linked.exe");
    fs::hard_link(&machine.installed, &link).unwrap();
    assert_eq!(
        machine.identify(&records, &link),
        Err(NotInstalled::DifferentFile)
    );
    assert_eq!(machine.identify(&records, &machine.installed), Ok(()));
}

#[test]
fn missing_or_stale_registration_is_portable() {
    let machine = Machine::new("stale");
    let check = |change: fn(&mut Records)| {
        let mut records = machine.records();
        change(&mut records);
        machine.identify(&records, &machine.installed).unwrap_err()
    };
    // 其他產品不會出現在這個升級代碼之下，因此等同沒有登記。
    assert_eq!(
        check(|r| r.products = Ok(vec![])),
        NotInstalled::NotRegistered
    );
    assert_eq!(
        check(|r| r.products = Ok(vec![PRODUCT, "{00000000-0000-0000-0000-000000000000}"])),
        NotInstalled::Ambiguous
    );
    assert_eq!(
        check(|r| r.product = Ok(None)),
        NotInstalled::NotForThisUser
    );
    assert_eq!(
        check(|r| r.product.as_mut().unwrap().as_mut().unwrap().installed = false),
        NotInstalled::Incomplete
    );
    assert_eq!(
        check(|r| r.component = Ok(None)),
        NotInstalled::ComponentMissing
    );
}

/// 唯一一筆登記的產品代碼不對時，即使版本、元件與檔案全部相符也要拒絕。
#[test]
fn product_code_must_belong_to_the_running_version() {
    let machine = Machine::new("product");
    for wrong in [
        // 其他產品
        "{12345678-1234-4234-8234-123456789ABC}",
        "{00000000-0000-0000-0000-000000000000}",
        // 其他版本
        PRODUCT_CODES[1].1,
        PRODUCT_CODES[2].1,
        // 與正確代碼只差最後一個字
        "{F8E64E5D-8058-8DA0-AB29-B5309116E4FF}",
        // 格式異常
        "",
        "F8E64E5D-8058-8DA0-AB29-B5309116E4FE",
        "{F8E64E5D80588DA0AB29B5309116E4FE}",
        "{F8E64E5D-8058-8DA0-AB29-B5309116E4FE",
        " {F8E64E5D-8058-8DA0-AB29-B5309116E4FE}",
        "{F8E64E5D-8058-8DA0-AB29-B5309116E4FE}\0",
        "{Ｆ8E64E5D-8058-8DA0-AB29-B5309116E4FE}",
    ] {
        let mut records = machine.records();
        records.products = Ok(vec![wrong]);
        assert_eq!(
            identify_with(&records, &machine.root, &machine.installed, CURRENT),
            Err(NotInstalled::WrongProduct),
            "{wrong:?}"
        );
    }
}

/// 每一版只接受自己的產品代碼，並與獨立計算的固定值一致。
#[test]
fn each_version_accepts_only_its_own_product_code() {
    let machine = Machine::new("versions");
    for (running, _) in PRODUCT_CODES {
        for (version, code) in PRODUCT_CODES {
            let mut records = machine.records();
            records.products = Ok(vec![code]);
            records.product = Ok(Some(Product {
                installed: true,
                version: running.to_string(),
            }));
            let result = identify_with(&records, &machine.root, &machine.installed, running);
            if version == running {
                let installation = result.unwrap();
                assert_eq!(installation.product_code(), code);
                assert_eq!(installation.version(), running);
            } else {
                assert_eq!(result, Err(NotInstalled::WrongProduct), "{running} {code}");
            }
        }
    }
}

/// GUID 不分大小寫；接受後一律以標準的大寫形式提供。
#[test]
fn product_code_ignores_letter_case() {
    let machine = Machine::new("case");
    let mut records = machine.records();
    records.products = Ok(vec!["{f8e64e5d-8058-8da0-ab29-b5309116e4fe}"]);
    assert_eq!(machine.identify(&records, &machine.installed), Ok(()));
}

#[test]
fn registered_version_must_match_the_running_program() {
    let machine = Machine::new("version");
    for version in ["0.0.9", "0.1.1", "0.1.0.0", "0.1", "v0.1.0", " 0.1.0", ""] {
        let mut records = machine.records();
        records.product = Ok(Some(Product {
            installed: true,
            version: version.into(),
        }));
        assert_eq!(
            machine.identify(&records, &machine.installed),
            Err(NotInstalled::VersionMismatch),
            "{version:?}"
        );
    }
}

#[test]
fn registered_component_must_be_the_expected_file() {
    let machine = Machine::new("component");
    let other = machine.root.join(r"Elsewhere\folderhelm.exe");
    write(&other);
    let mut records = machine.records();
    // 登記與執行中的檔案一致，但不在預期的安裝位置。
    records.component = Ok(Some(other.clone()));
    assert_eq!(
        machine.identify(&records, &other),
        Err(NotInstalled::DifferentFile)
    );
    assert_eq!(
        machine.identify(&records, &machine.installed),
        Err(NotInstalled::DifferentFile)
    );
    for unsafe_path in [
        r"\\server\share\folderhelm.exe",
        r"21:\Software\FolderHelm\Installer",
        r"Programs\FolderHelm\folderhelm.exe",
        "",
    ] {
        records.component = Ok(Some(unsafe_path.into()));
        assert_eq!(
            machine.identify(&records, &machine.installed),
            Err(NotInstalled::UnsafePath),
            "{unsafe_path:?}"
        );
    }
}

#[test]
fn failed_queries_never_grant_installation() {
    let machine = Machine::new("failed");
    for change in [
        (|r| r.products = Err(())) as fn(&mut Records),
        |r| r.product = Err(()),
        |r| r.component = Err(()),
    ] {
        let mut records = machine.records();
        change(&mut records);
        let result = machine.identify(&records, &machine.installed);
        assert!(
            matches!(result, Err(NotInstalled::Unknown(_))),
            "{result:?}"
        );
    }
    // 登記還在，檔案卻已被刪除；或同名的是資料夾。
    let records = machine.records();
    fs::remove_file(&machine.installed).unwrap();
    for _ in 0..2 {
        let result = machine.identify(&records, &machine.installed);
        assert!(
            matches!(result, Err(NotInstalled::Unknown(_))),
            "{result:?}"
        );
        let _ = fs::create_dir(&machine.installed);
    }
}

#[test]
fn reparse_points_never_grant_installation() {
    // 安裝資料夾本身是目錄連接點，指向另一處的相同結構。
    let machine = Machine::new("junction");
    let folder = machine.installed.parent().unwrap();
    let target = machine.root.join("real");
    fs::rename(folder, &target).unwrap();
    let created = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([folder, &target])
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    assert!(machine.installed.is_file());
    assert_eq!(
        machine.identify(&machine.records(), &machine.installed),
        Err(NotInstalled::UnsafePath)
    );
    fs::remove_dir(folder).unwrap();

    // 建立符號連結需要開發人員模式或系統管理員權限；沒有權限時由上面的連接點涵蓋。
    let machine = Machine::new("symlink");
    let link = machine.root.join("link.exe");
    match symlink_file(&machine.installed, &link) {
        Ok(()) => assert_eq!(
            machine.identify(&machine.records(), &link),
            Err(NotInstalled::UnsafePath)
        ),
        Err(error) => eprintln!("略過符號連結：{error}"),
    }
    let folder = machine.root.join("folder");
    if symlink_dir(machine.installed.parent().unwrap(), &folder).is_ok() {
        assert_eq!(
            machine.identify(&machine.records(), &folder.join("folderhelm.exe")),
            Err(NotInstalled::UnsafePath)
        );
    }
}

/// 使用真實的 Windows Installer 唯讀查詢。測試程式不在安裝位置，無論本機是否裝了
/// FolderHelm 都不能判為安裝版；查詢本身必須成功。
#[test]
fn this_test_program_is_not_an_installation() {
    let result = identify();
    eprintln!("本機結果：{result:?}");
    assert!(
        matches!(&result, Err(reason) if !matches!(reason, NotInstalled::Unknown(_))),
        "{result:?}"
    );
}

/// 程式內的代碼與位置必須和 MSI 原始資料一致，否則安裝後永遠無法辨識。
#[test]
fn constants_match_the_package_source() {
    let table = |name: &str| {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/windows/tables");
        let text = fs::read_to_string(folder.join(name)).unwrap();
        text.lines().map(String::from).collect::<Vec<_>>()
    };
    assert!(table("Property.idt").contains(&format!("UpgradeCode\t{UPGRADE_CODE}")));
    assert!(table("Component.idt").contains(&format!(
        "MainExecutable\t{MAIN_COMPONENT}\tInstallFolder\t256\t\tFolderHelmExe"
    )));
    let long_name = |rows: Vec<String>, key: &str, column: usize| {
        let row = rows
            .iter()
            .find(|row| row.starts_with(key))
            .unwrap()
            .clone();
        let name = row.split('\t').nth(column).unwrap().to_owned();
        name.split('|').next_back().unwrap().to_owned()
    };
    let path = [
        long_name(
            table("Directory.idt"),
            "ProgramsFolder\tLocalAppDataFolder\t",
            2,
        ),
        long_name(table("Directory.idt"), "InstallFolder\tProgramsFolder\t", 2),
        long_name(table("File.idt"), "FolderHelmExe\tMainExecutable\t", 2),
    ]
    .join("\\");
    assert_eq!(path, INSTALLED_PATH);
}
