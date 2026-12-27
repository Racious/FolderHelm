//! 使用 `target/tmp` 內的真實檔案，不碰使用者的資料夾。

use std::{
    fs,
    io::Read,
    os::windows::fs::OpenOptionsExt,
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

use super::*;
use crate::update::verify::{Selection, verify_manifest};

pub const MANIFEST: &str =
    include_str!("../../../tests/fixtures/update/verify/FolderHelm-update.json");
const SIGNATURE: &str = include_str!("../../../tests/fixtures/update/verify/signature.hex");
const PUBLIC_KEY: &str = include_str!("../../../tests/fixtures/update/verify/test-public-key.hex");

pub const SELECTION: Selection = Selection {
    current: Version::new(0, 1, 0),
    chosen: Version::new(0, 1, 1),
};

fn hex(text: &str) -> Vec<u8> {
    let byte = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(byte).collect()
}

pub fn signature() -> Vec<u8> {
    hex(SIGNATURE)
}

/// 只供測試的公開金鑰，見 `tests/update_verify.rs`。
pub fn public_key() -> Vec<u8> {
    hex(PUBLIC_KEY)
}

/// 記載「abc」三個位元組的清單。
fn abc() -> VerifiedManifest {
    let key = public_key();
    verify_manifest(Some(&key), MANIFEST.as_bytes(), &signature(), SELECTION).unwrap()
}

/// 模擬的 LocalAppData，結束時刪除。
pub struct Root(pub PathBuf);

impl Root {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp")
            .join(format!("更新 下載 {}-{number}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        // `/` 與 `\` 混用的路徑無法直接和系統回報的比較，先整理成一致的寫法。
        Self(std::path::absolute(path).unwrap())
    }

    pub fn updates(&self) -> PathBuf {
        self.0.join(r"FolderHelm\updates")
    }

    /// 專用資料夾內的檔名；資料夾不存在時為 `None`。
    pub fn files(&self) -> Option<Vec<String>> {
        let entries = fs::read_dir(self.updates()).ok()?;
        let name = |entry: io::Result<fs::DirEntry>| entry.unwrap().file_name();
        Some(
            entries
                .map(|entry| name(entry).into_string().unwrap())
                .collect(),
        )
    }

    fn draft(&self, content: &[u8]) -> Draft {
        let folder = Folder::open(&self.0).unwrap();
        let mut draft = folder.create(|| Ok("套件.msi".into())).unwrap();
        draft.write_all(content).unwrap();
        draft
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn junction(link: &Path, target: &Path) {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// 其他程式不能更動檔案，但可以像安裝程式一樣開來讀取。
fn assert_locked(path: &Path) {
    let moved = path.with_extension("moved");
    assert!(fs::OpenOptions::new().write(true).open(path).is_err());
    assert!(fs::OpenOptions::new().append(true).open(path).is_err());
    assert!(fs::write(path, "abd").is_err());
    assert!(fs::rename(path, &moved).is_err());
    assert!(fs::remove_file(path).is_err());
    let other = path.with_extension("other");
    fs::write(&other, "abd").unwrap();
    assert!(fs::rename(&other, path).is_err(), "被其他檔案取代");
    fs::remove_file(&other).unwrap();
}

#[test]
fn ready_package_stays_locked_until_released() {
    let root = Root::new();
    let draft = root.draft(b"abc");
    let path = root.updates().join("套件.msi");
    assert_locked(&path);

    let package = draft.finish(&abc()).unwrap();
    assert_eq!(package.path(), path);
    assert_eq!(package.version(), Version::new(0, 1, 1));
    assert_eq!(package.manifest(), &abc());
    assert_locked(&path);
    // 安裝程式開啟時只分享讀取；本程式若還握有寫入權，這裡就會失敗。
    let mut reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    let mut content = String::new();
    reader.read_to_string(&mut content).unwrap();
    assert_eq!(content, "abc");
    let same = system::Details::read(&reader).unwrap().identity;
    assert_eq!(package.identity(), same);
    drop(reader);

    // 上層資料夾也不能被換掉；偏好檔仍可照常以改名方式儲存。
    let folder = root.0.join("FolderHelm");
    assert!(fs::rename(&folder, root.0.join("moved")).is_err());
    assert!(fs::rename(root.updates(), folder.join("moved")).is_err());
    fs::write(folder.join("update.json.tmp"), "{}").unwrap();
    fs::rename(folder.join("update.json.tmp"), folder.join("update.json")).unwrap();

    // 之後另外建立的硬連結也不能用來改寫內容。
    let link = root.0.join("link.msi");
    fs::hard_link(&path, &link).unwrap();
    assert!(fs::write(&link, "abd").is_err());

    drop(package);
    assert_eq!(fs::read(&path).unwrap(), b"abc");
    fs::write(&path, "abd").unwrap();
}

#[test]
fn only_the_exact_content_is_accepted_and_failures_are_removed() {
    let root = Root::new();
    fs::create_dir_all(root.updates()).unwrap();
    let neighbour = root.updates().join("別人的檔案.msi");
    fs::write(&neighbour, "keep").unwrap();
    for content in ["", "ab", "abd", "abcd", "Xabc", "abc\0"] {
        let failure = root.draft(content.as_bytes()).finish(&abc()).unwrap_err();
        assert!(
            matches!(failure.reason, FinishError::Package(_)),
            "{content:?}"
        );
        assert_eq!(failure.leftover, None);
        assert_eq!(root.files().unwrap(), ["別人的檔案.msi"], "{content:?}");
    }
    let package = root.draft(b"abc").finish(&abc()).unwrap();
    package.discard().unwrap();
    assert_eq!(root.files().unwrap(), ["別人的檔案.msi"]);
    assert_eq!(fs::read(&neighbour).unwrap(), b"keep");
}

#[test]
fn existing_names_are_never_reused() {
    let root = Root::new();
    fs::create_dir_all(root.updates().join("資料夾.msi")).unwrap();
    fs::write(root.updates().join("檔案.msi"), "keep").unwrap();
    let mut names = ["檔案.msi", "資料夾.msi", "新的.msi"].into_iter();
    let folder = Folder::open(&root.0).unwrap();
    let draft = folder.create(|| Ok(names.next().unwrap().into())).unwrap();
    assert_eq!(draft.place.path, root.updates().join("新的.msi"));
    drop(draft);

    let folder = Folder::open(&root.0).unwrap();
    let mut tries = 0;
    let failure = folder
        .create(|| {
            tries += 1;
            Ok("檔案.msi".into())
        })
        .unwrap_err();
    assert!(matches!(&failure.reason, StagingError::Io(error)
        if error.kind() == io::ErrorKind::AlreadyExists));
    assert_eq!((tries, failure.leftover), (MAX_NAMES, None));
    assert_eq!(fs::read(root.updates().join("檔案.msi")).unwrap(), b"keep");
}

#[test]
fn junctions_are_rejected_without_touching_their_target() {
    let unsafe_path = |root: &Path| {
        let result = Folder::open(root);
        assert!(
            matches!(result, Err(StagingError::UnsafePath)),
            "{result:?}"
        );
    };
    // 分別把第一層、第二層與上層換成目錄連接點。
    for link in ["FolderHelm", r"FolderHelm\updates"] {
        let root = Root::new();
        let target = root.0.join("target");
        fs::create_dir(&target).unwrap();
        fs::create_dir_all(root.0.join(link).parent().unwrap()).unwrap();
        junction(&root.0.join(link), &target);
        unsafe_path(&root.0);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0, "{link}");
        fs::remove_dir(root.0.join(link)).unwrap();
    }
    let root = Root::new();
    let target = root.0.join("target");
    fs::create_dir(&target).unwrap();
    junction(&root.0.join("link"), &target);
    unsafe_path(&root.0.join("link"));
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    fs::remove_dir(root.0.join("link")).unwrap();

    unsafe_path(Path::new(r"\\127.0.0.1\share"));
}

#[test]
fn a_second_name_for_the_file_is_rejected() {
    let root = Root::new();
    let draft = root.draft(b"abc");
    let link = root.0.join("link.msi");
    fs::hard_link(&draft.place.path, &link).unwrap();
    let failure = draft.finish(&abc()).unwrap_err();
    assert!(matches!(
        failure.reason,
        FinishError::Staging(StagingError::Replaced)
    ));
    // 只移除自己建立的名稱，別人建立的連結不動。
    assert_eq!(failure.leftover, None);
    assert_eq!(root.files().unwrap(), Vec::<String>::new());
    assert_eq!(fs::read(&link).unwrap(), b"abc");
}

#[test]
fn a_different_file_never_passes_the_identity_check() {
    let root = Root::new();
    let draft = root.draft(b"abc");
    // 內容與檔名都相同，但不是同一個檔案。
    let other = root.0.join("套件.msi");
    fs::write(&other, "abc").unwrap();
    let result = draft.place.check(&File::open(&other).unwrap());
    assert!(matches!(result, Err(StagingError::Replaced)));

    // 寫入空檔期間若檔案被移走，控制代碼仍指向它，但位置不符。
    let Draft { file, place } = draft;
    drop(file);
    let moved = root.updates().join("移走.msi");
    fs::rename(&place.path, &moved).unwrap();
    fs::write(&place.path, "abc").unwrap();
    let locked = system::reopen_locked(&place.anchor).unwrap();
    assert!(matches!(place.check(&locked), Err(StagingError::Replaced)));
    drop(locked);
    // 清理時刪除的是自己建立的檔案，不是後來放在原位的檔案。
    let path = place.path.clone();
    assert_eq!(place.abandon(()).leftover, None);
    assert!(!moved.exists());
    assert_eq!(fs::read(&path).unwrap(), b"abc");
}

#[test]
fn locking_fails_while_someone_else_can_write() {
    let root = Root::new();
    let Draft { file, place } = root.draft(b"abc");
    drop(file);
    let writer = fs::OpenOptions::new()
        .write(true)
        .open(&place.path)
        .unwrap();
    assert!(system::reopen_locked(&place.anchor).is_err());
    drop(writer);
    assert!(system::reopen_locked(&place.anchor).is_ok());
}

#[test]
fn files_that_cannot_be_removed_are_reported() {
    let root = Root::new();
    let draft = root.draft(b"abd");
    let path = draft.place.path.clone();
    // 其他程式開著檔案，且不允許刪除。
    let holder = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 2)
        .open(&path)
        .unwrap();
    let failure = draft.finish(&abc()).unwrap_err();
    assert!(matches!(
        failure.reason,
        FinishError::Package(PackageError::DigestMismatch)
    ));
    assert_eq!(failure.leftover, Some(path.clone()));
    drop(holder);
    assert!(path.exists());
}

#[test]
fn random_names_are_plain_and_distinct() {
    let (first, second) = (random_name().unwrap(), random_name().unwrap());
    assert_ne!(first, second);
    for name in [first, second] {
        assert_eq!(name.len(), 32);
        assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}
