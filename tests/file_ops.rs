//! 只操作測試自行建立的暫存目錄。保護位置只做辨識。
use folderhelm::{
    file_ops::{Error, FileOps, Local, create_folder, validate},
    paths::exact,
};
use std::{
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::core::GUID;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "folderhelm-a-{:032x}",
            GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&dir).unwrap();
        Self(exact(&dir).unwrap())
    }
    fn file(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, b"original").unwrap();
        p
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn names() {
    for s in [
        "",
        " ",
        ".",
        "..",
        "a.",
        "x ",
        "nul",
        "Con.txt",
        "PRN",
        "AUX",
        "COM¹.foo",
        "lpt²",
        "com³",
        "COM9",
        "LPT1",
        "CON .abc",
        "a\nb",
    ] {
        assert!(validate(s).is_err(), "{s}");
    }
    for c in "\\/:*?\"<>|".chars() {
        assert!(validate(&format!("a{c}z")).is_err());
    }
    for s in [".gitignore", "中文😀", "a.b.c", "COM10", "noext"] {
        assert!(validate(s).is_ok());
    }
    let max = format!("{}x", "😀".repeat(127));
    assert!(validate(&max).is_ok());
    assert!(validate(&(max.clone() + "y")).is_err());
    let tmp = Temp::new();
    let item = Local.inspect(&tmp.file("a"), false).unwrap();
    let long = Local.rename(&item, &max, false).unwrap();
    assert!(long.path.as_os_str().len() > 260);
    assert_eq!(fs::read(long.path).unwrap(), b"original");
}

#[test]
fn no_replace_or_stale_source() {
    let tmp = Temp::new();
    let a = tmp.file("a.txt");
    let b = tmp.0.join("b.txt");
    fs::write(&b, b"keep").unwrap();
    let old = Local.inspect(&a, false).unwrap();
    assert_eq!(Local.rename(&old, "b.txt", false), Err(Error::Exists));
    assert_eq!(fs::read(&b).unwrap(), b"keep");
    assert_eq!(fs::read(&a).unwrap(), b"original");
    fs::rename(&a, tmp.0.join("away")).unwrap();
    assert_eq!(Local.rename(&old, "z", false), Err(Error::Missing));
    fs::write(&a, b"replacement").unwrap();
    assert_eq!(Local.rename(&old, "z", false), Err(Error::Changed));
    assert_eq!(fs::read(a).unwrap(), b"replacement");
    assert!(!tmp.0.join("z").exists());
}

#[test]
fn case_literal_and_sharing() {
    let tmp = Temp::new();
    for name in ["test.txt", "one.", "two "] {
        let original = tmp.file(name);
        let item = Local.inspect(&original, false).unwrap();
        let to = if name == "test.txt" {
            "TEST.TXT"
        } else {
            "normal"
        };
        let renamed = Local.rename(&item, to, false).unwrap();
        assert!(has(&tmp.0, to));
        let observed = Local.inspect(&renamed.path, false).unwrap();
        assert_eq!(renamed.key, observed.key, "{name}");
        Local.rename(&renamed, name, true).unwrap();
        assert!(has(&tmp.0, name));
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&original)
            .unwrap();
        assert_eq!(Local.rename(&item, "busy", false), Err(Error::Busy));
    }
}
fn has(dir: &Path, name: &str) -> bool {
    fs::read_dir(dir)
        .unwrap()
        .any(|e| e.unwrap().file_name() == name)
}

#[test]
fn readonly_keeps_content() {
    let tmp = Temp::new();
    let file = tmp.file("a");
    let mut perm = fs::metadata(&file).unwrap().permissions();
    perm.set_readonly(true);
    fs::set_permissions(&file, perm.clone()).unwrap();
    let item = Local.inspect(&file, false).unwrap();
    let actual = match Local.rename(&item, "b", false) {
        Ok(done) => done.path,
        Err(Error::Denied) => file,
        other => panic!("{other:?}"),
    };
    perm.set_readonly(false);
    fs::set_permissions(&actual, perm).unwrap();
    assert_eq!(fs::read(actual).unwrap(), b"original");
}

#[test]
fn create_collision_and_only_empty() {
    let tmp = Temp::new();
    let file = tmp.file("新增資料夾");
    let dir = create_folder(&Local, &tmp.0).unwrap();
    assert_eq!(dir.path, tmp.0.join("新增資料夾 (2)"));
    assert_eq!(fs::read(file).unwrap(), b"original");
    let child = dir.path.join("keep");
    fs::write(&child, b"x").unwrap();
    assert_eq!(Local.undo_create(&dir), Err(Error::NotEmpty));
    assert_eq!(fs::read(&child).unwrap(), b"x");
    fs::remove_file(child).unwrap();
    Local.undo_create(&dir).unwrap();
    assert!(!dir.path.exists());
    fs::create_dir(&dir.path).unwrap();
    assert_eq!(Local.undo_create(&dir), Err(Error::Changed));
    assert!(dir.path.exists());
}

#[test]
fn protected_and_junction() {
    let tmp = Temp::new();
    let root = tmp.0.ancestors().last().unwrap();
    assert_eq!(Local.inspect(root, true), Err(Error::Protected));
    let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    assert_eq!(Local.inspect(&profile, true), Err(Error::Protected));
    let real = tmp.0.join("real");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("keep"), b"x").unwrap();
    let link = tmp.0.join("alias");
    let normal = |p: &Path| {
        p.to_str()
            .unwrap()
            .strip_prefix(r"\\?\")
            .unwrap()
            .to_owned()
    };
    fs::create_dir(&link).unwrap();
    let original = Local.inspect(&link, true).unwrap();
    fs::remove_dir(&link).unwrap();
    let status = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J", &normal(&link), &normal(&real)])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let result = Local.inspect(&link, true);
    let nested = Local.inspect(&link.join("keep"), false);
    assert_eq!(Local.rename(&original, "other", false), Err(Error::Changed));
    assert_eq!(Local.undo_create(&original), Err(Error::Changed));
    fs::remove_dir(&link).unwrap();
    assert!(result.is_err() && nested.is_err());
    assert_eq!(fs::read(real.join("keep")).unwrap(), b"x");
}

use folderhelm::file_ops::{Action, History, Item};
fn rename(item: Item, name: &str, initial: bool) -> Action {
    Action::Rename {
        item,
        name: name.into(),
        initial,
    }
}

#[test]
fn history_create_merge_replay() {
    let tmp = Temp::new();
    let mut h = History::default();
    let dir = h
        .perform(&Local, Action::Create(tmp.0.clone()))
        .unwrap()
        .after
        .unwrap();
    let one = h
        .perform(&Local, rename(dir, "draft", true))
        .unwrap()
        .after
        .unwrap();
    assert_eq!(h.counts(), (1, 0));
    h.perform(&Local, rename(one, "DRAFT", false)).unwrap();
    assert!(has(&tmp.0, "DRAFT"));
    h.perform(&Local, Action::Undo).unwrap();
    assert!(has(&tmp.0, "draft"));
    let extra = tmp.file("draft\\extra");
    assert_eq!(
        h.perform(&Local, Action::Undo).unwrap_err().reason,
        Error::NotEmpty
    );
    assert_eq!(h.counts(), (1, 1));
    fs::remove_file(extra).unwrap();
    h.perform(&Local, Action::Undo).unwrap();
    assert!(!has(&tmp.0, "draft"));
    let occupied = tmp.file("draft");
    assert_eq!(
        h.perform(&Local, Action::Redo).unwrap_err().reason,
        Error::Exists
    );
    assert_eq!(fs::read(&occupied).unwrap(), b"original");
    fs::remove_file(occupied).unwrap();
    h.perform(&Local, Action::Redo).unwrap();
    assert!(has(&tmp.0, "draft"));
    h.perform(&Local, Action::Redo).unwrap();
    assert!(has(&tmp.0, "DRAFT"));
    assert_eq!(h.counts(), (2, 0));
}

#[test]
fn history_retry_and_discard() {
    let tmp = Temp::new();
    let mut h = History::default();
    let a = Local.inspect(&tmp.file("a"), false).unwrap();
    let b = h
        .perform(&Local, rename(a, "b", false))
        .unwrap()
        .after
        .unwrap();
    h.perform(&Local, rename(b, "c", false)).unwrap();
    let occupied = tmp.file("b");
    assert_eq!(
        h.perform(&Local, Action::Undo).unwrap_err().reason,
        Error::Exists
    );
    assert_eq!(h.counts(), (2, 0));
    fs::remove_file(occupied).unwrap();
    h.perform(&Local, Action::Undo).unwrap();
    assert!(has(&tmp.0, "b"));
    fs::rename(tmp.0.join("b"), tmp.0.join("moved")).unwrap();
    tmp.file("b");
    assert!(h.perform(&Local, Action::Undo).unwrap_err().discarded);
    assert_eq!(h.counts(), (0, 1));
    assert!(has(&tmp.0, "b"));
}

#[test]
fn history_bound_and_branch() {
    let tmp = Temp::new();
    let mut h = History::default();
    let mut file = Local.inspect(&tmp.file("first"), false).unwrap();
    for n in 0..51 {
        file = h
            .perform(&Local, rename(file, &n.to_string(), false))
            .unwrap()
            .after
            .unwrap();
    }
    assert_eq!(h.counts(), (50, 0));
    h.perform(&Local, Action::Undo).unwrap();
    assert_eq!(h.counts(), (49, 1));
    h.perform(&Local, Action::Create(tmp.0.clone())).unwrap();
    assert_eq!(h.counts(), (50, 0));
    assert!(h.perform(&Local, Action::Redo).is_err());
}

#[test]
fn link_replacement() {
    let tmp = Temp::new();
    let a = tmp.file("a");
    let target = tmp.file("target");
    let item = Local.inspect(&a, false).unwrap();
    fs::remove_file(&a).unwrap();
    match std::os::windows::fs::symlink_file(&target, &a) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!("略過符號連結：{error}");
            return;
        }
        Err(error) => panic!("建立符號連結失敗：{error}"),
    }
    assert_eq!(Local.inspect(&a, false), Err(Error::Link));
    assert_eq!(Local.rename(&item, "new", false), Err(Error::Changed));
    assert!(a.is_symlink());
    assert_eq!(fs::read(&target).unwrap(), b"original");
}

#[test]
fn link_replacement_by_junction() {
    let tmp = Temp::new();
    let a = tmp.file("a");
    let item = Local.inspect(&a, false).unwrap();
    fs::remove_file(&a).unwrap();
    let target = tmp.0.join("target");
    fs::create_dir(&target).unwrap();
    let keep = tmp.file("target\\keep");
    let status = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J", "a", "target"])
        .current_dir(tmp.0.to_str().unwrap().strip_prefix(r"\\?\").unwrap())
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    assert_eq!(Local.rename(&item, "new", false), Err(Error::Changed));
    assert!(!tmp.0.join("new").exists());
    fs::remove_dir(&a).unwrap();
    assert_eq!(fs::read(keep).unwrap(), b"original");
}

#[test]
fn folder_with_open_file() {
    let tmp = Temp::new();
    let folder = tmp.0.join("folder");
    fs::create_dir(&folder).unwrap();
    let child = tmp.file("folder\\child");
    let item = Local.inspect(&folder, true).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&child)
        .unwrap();
    let err = Local.rename(&item, "moved", false).unwrap_err();
    assert_eq!(err, Error::FolderRenameDenied);
    let msg = err.to_string();
    assert!(msg.contains("權限不足") && msg.contains("資料夾內可能有檔案正在使用"));
    assert!(!msg.contains("唯讀") && !Error::Denied.to_string().contains("唯讀"));
    drop(held);
    let moved = Local.rename(&item, "moved", false).unwrap();
    assert_eq!(fs::read(moved.path.join("child")).unwrap(), b"original");
}

#[test]
fn hard_links_keep_both_names() {
    let tmp = Temp::new();
    let a = tmp.file("h1");
    let b = tmp.0.join("h2");
    fs::hard_link(&a, &b).unwrap();
    let item = Local.inspect(&a, false).unwrap();
    assert_eq!(Local.rename(&item, "h2", false), Err(Error::Exists));
    assert_eq!(Local.rename(&item, "H2", false), Err(Error::Exists));
    for path in [&a, &b] {
        assert_eq!(fs::read(path).unwrap(), b"original");
    }
    let mut h = History::default();
    h.perform(&Local, rename(item, "H1", false)).unwrap();
    assert!(has(&tmp.0, "H1") && has(&tmp.0, "h2"));
    h.perform(&Local, Action::Undo).unwrap();
    assert!(has(&tmp.0, "h1") && has(&tmp.0, "h2"));
    h.perform(&Local, Action::Redo).unwrap();
    assert!(has(&tmp.0, "H1") && has(&tmp.0, "h2"));
}

#[test]
fn hard_links_block_replay() {
    let tmp = Temp::new();
    let a = tmp.file("original");
    let b = tmp.0.join("renamed");
    let mut h = History::default();
    h.perform(
        &Local,
        rename(Local.inspect(&a, false).unwrap(), "renamed", false),
    )
    .unwrap();
    for (action, source, dest) in [(Action::Undo, &b, &a), (Action::Redo, &a, &b)] {
        fs::hard_link(source, dest).unwrap();
        let counts = h.counts();
        assert_eq!(
            h.perform(&Local, action.clone()).unwrap_err().reason,
            Error::Exists
        );
        assert_eq!(h.counts(), counts);
        for path in [&a, &b] {
            assert_eq!(fs::read(path).unwrap(), b"original");
        }
        fs::remove_file(dest).unwrap();
        h.perform(&Local, action).unwrap();
        assert!(dest.exists() && !source.exists());
    }
}
