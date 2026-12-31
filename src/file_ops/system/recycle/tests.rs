use super::*;
use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "folderhelm-trash-{:032x}",
            windows::core::GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&p).unwrap();
        fs::create_dir(p.join("mock")).unwrap();
        Self(p)
    }
    fn bin(&self) -> Bin<Fake> {
        Bin(Fake {
            path: self.0.join("mock"),
            limit: Ok(100),
            counter: AtomicUsize::new(0),
            fixed: false,
            hook: Box::new(|_| Ok(())),
        })
    }
    fn file(&self, name: &str) -> Item {
        let p = self.0.join(name);
        fs::write(&p, b"original").unwrap();
        Local.inspect(&p, false).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
struct Fake {
    path: PathBuf,
    limit: Result<u64>,
    counter: AtomicUsize,
    fixed: bool,
    hook: Box<dyn Fn(&str) -> Result<()> + Send + Sync>,
}
impl Environment for Fake {
    fn authorize(&self, file: &File) -> Result<()> {
        let _ = environment::owner(file)?;
        (self.hook)("owner")
    }
    fn attributes(&self, path: &Path) -> Result<u32> {
        let name = path.file_name().unwrap().to_string_lossy();
        Ok(match name.as_ref() {
            "offline" => 0x1000,
            "recall" => 0x40000,
            "cloud" => 0x400000,
            _ => 0,
        })
    }
    fn notify(&self) {
        (self.hook)("notify").unwrap()
    }
    fn location(&self, _: &Path) -> Result<PathBuf> {
        (self.hook)("location")?;
        Ok(self.path.clone())
    }
    fn limit(&self, _: &Path) -> Result<u64> {
        (self.hook)("limit")?;
        self.limit.clone()
    }
    fn suffix(&self) -> Result<String> {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        Ok(format!("{:06}", if self.fixed { 0 } else { n }))
    }
    fn at(&self, stage: &str) -> Result<()> {
        (self.hook)(stage)
    }
}
fn empty(bin: &Bin<Fake>) {
    assert_eq!(fs::read_dir(&bin.0.path).unwrap().count(), 0)
}
fn reject(bin: &Bin<Fake>, item: &Item) {
    let before = fs::symlink_metadata(&item.path).unwrap().len();
    assert!(bin.recycle(item).is_err());
    assert_eq!(fs::symlink_metadata(&item.path).unwrap().len(), before);
    empty(bin);
}
fn junction(dir: &Path, name: &str, target: &str) {
    let output = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J", name, target])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}")
}

#[test]
fn recycle_roundtrip_bytes() {
    let tmp = Temp::new();
    for name in ["中文😀.test.txt", "without", "dir.v2"] {
        let bin = tmp.bin();
        let item = if name == "dir.v2" {
            let p = tmp.0.join(name);
            fs::create_dir(&p).unwrap();
            tmp.file("dir.v2/child");
            Local.inspect(&p, true).unwrap()
        } else {
            tmp.file(name)
        };
        let start = now();
        let receipt = bin.recycle(&item).unwrap();
        let end = now();
        assert!(!item.path.exists());
        let ext = match name {
            "without" => "",
            "dir.v2" => ".v2",
            _ => ".txt",
        };
        assert_eq!(
            receipt.recycled.path,
            exact(&bin.0.path.join(format!("$R000000{ext}"))).unwrap()
        );
        let b = fs::read(bin.0.path.join(format!("$I000000{ext}"))).unwrap();
        let time = u64::from_le_bytes(b[16..24].try_into().unwrap());
        assert!(time >= start && time <= end);
        let name = item.path.to_str().unwrap();
        let mut bytes = vec![];
        bytes.extend(2u64.to_le_bytes());
        bytes.extend(8u64.to_le_bytes());
        bytes.extend(time.to_le_bytes());
        bytes.extend(((name.encode_utf16().count() + 1) as u32).to_le_bytes());
        for c in name.encode_utf16().chain([0]) {
            bytes.extend(c.to_le_bytes())
        }
        assert_eq!(b, bytes);
        bin.restore(&receipt).unwrap();
        let file = if item.folder {
            item.path.join("child")
        } else {
            item.path
        };
        assert_eq!(fs::read(file).unwrap(), b"original");
        empty(&bin);
    }
}

#[test]
fn recycle_conflicts_and_failures() {
    for prefix in ["$I", "$R"] {
        let tmp = Temp::new();
        let mut bin = tmp.bin();
        let item = tmp.file("a");
        let keep = bin.0.path.join(format!("{prefix}000000"));
        fs::write(&keep, b"keep").unwrap();
        bin.0.fixed = true;
        assert!(bin.recycle(&item).is_err());
        assert_eq!(bin.0.counter.load(Ordering::Relaxed), 32);
        assert_eq!(fs::read(&item.path).unwrap(), b"original");
        bin.0.fixed = false;
        bin.0.counter.store(0, Ordering::Relaxed);
        let r = bin.recycle(&item).unwrap();
        assert!(r.recycled.path.ends_with("$R000001"));
        bin.restore(&r).unwrap();
        assert_eq!(fs::read(keep).unwrap(), b"keep");
        assert_eq!(fs::read(item.path).unwrap(), b"original");
    }
    for stage in ["write", "rename", "verify"] {
        let tmp = Temp::new();
        let mut bin = tmp.bin();
        let item = tmp.file("a");
        let keep = tmp.file("mock/keep");
        bin.0.hook = Box::new(move |at| {
            if stage == at {
                Err(Error::Denied)
            } else {
                Ok(())
            }
        });
        let e = bin.recycle(&item).unwrap_err();
        assert_eq!(fs::read(keep.path).unwrap(), b"original");
        if stage == "verify" {
            assert_eq!(e, Error::UnverifiedMove);
            assert_eq!(fs::read(bin.0.path.join("$R000000")).unwrap(), b"original");
            assert!(bin.0.path.join("$I000000").exists());
        } else {
            assert_eq!(fs::read(item.path).unwrap(), b"original");
            assert_eq!(fs::read_dir(&bin.0.path).unwrap().count(), 1)
        }
    }
    let tmp = Temp::new();
    let bin = tmp.bin();
    let item = tmp.file("a");
    fs::create_dir(bin.0.path.join("$I000000")).unwrap();
    let mut bin = bin;
    bin.0.fixed = true;
    assert!(bin.recycle(&item).is_err());
    assert!(bin.0.path.join("$I000000").is_dir());
    assert_eq!(fs::read(item.path).unwrap(), b"original");
}

#[test]
fn recycle_rejections() {
    let tmp = Temp::new();
    let mut bin = tmp.bin();
    let item = tmp.file("a");
    for limit in [
        Ok(8),
        Ok(7),
        Err(Error::RecycleSettings),
        Err(Error::Denied),
    ] {
        bin.0.limit = limit;
        reject(&bin, &item)
    }
    bin.0.limit = Ok(9);
    bin.0.hook = Box::new(|stage| {
        if stage == "location" {
            Err(Error::Invalid("非 NTFS"))
        } else {
            Ok(())
        }
    });
    reject(&bin, &item);
    bin.0.hook = Box::new(|_| Ok(()));
    let mut missing = tmp.bin();
    missing.0.path = tmp.0.join("missing");
    assert!(missing.recycle(&item).is_err());
    assert!(!missing.0.path.exists());
    empty(&bin);
    let r = bin.recycle(&item).unwrap();
    bin.restore(&r).unwrap();
    empty(&bin);
    for n in ["a.", "a "] {
        let p = exact(&tmp.0.join(n)).unwrap();
        fs::write(&p, b"special").unwrap();
        reject(&bin, &Local.inspect(&p, false).unwrap());
        assert_eq!(fs::read(p).unwrap(), b"special");
        assert_eq!(fs::read(&item.path).unwrap(), b"original");
    }
    let f = tmp.0.join("dir");
    fs::create_dir(&f).unwrap();
    let dir = Local.inspect(&f, true).unwrap();
    tmp.file("dir/one");
    tmp.file("dir/two");
    bin.0.limit = Ok(15);
    reject(&bin, &dir);
    let old = tmp.file("old");
    fs::rename(&old.path, tmp.0.join("moved")).unwrap();
    fs::write(&old.path, b"replacement").unwrap();
    reject(&bin, &old);
    assert_eq!(fs::read(old.path).unwrap(), b"replacement");
}

#[test]
fn recycle_lengths() {
    for nested in [false, true] {
        for n in [259, 260] {
            let tmp = Temp::new();
            let bin = tmp.bin();
            let parent = tmp.0.join("dir");
            fs::create_dir(&parent).unwrap();
            let path = parent.join("x".repeat(n - 1 - parent.as_os_str().encode_wide().count()));
            fs::write(exact(&path).unwrap(), b"test").unwrap();
            let item = Local
                .inspect(if nested { &parent } else { &path }, nested)
                .unwrap();
            if n == 260 {
                reject(&bin, &item)
            } else {
                let r = bin.recycle(&item).unwrap();
                bin.restore(&r).unwrap();
                empty(&bin)
            }
            assert_eq!(fs::read(exact(&path).unwrap()).unwrap(), b"test");
        }
    }
}

#[test]
fn recycle_restore_guards() {
    let tmp = Temp::new();
    let bin = tmp.bin();
    fs::create_dir(tmp.0.join("parent")).unwrap();
    fs::create_dir(tmp.0.join("outside")).unwrap();
    let item = tmp.file("parent/a");
    let r = bin.recycle(&item).unwrap();
    fs::remove_dir(tmp.0.join("parent")).unwrap();
    assert_eq!(bin.restore(&r), Err(Error::MissingParent));
    junction(&tmp.0, "parent", "outside");
    assert!(bin.restore(&r).is_err());
    assert!(!tmp.0.join("outside/a").exists());
    fs::remove_dir(tmp.0.join("parent")).unwrap();
    fs::create_dir(tmp.0.join("parent")).unwrap();
    fs::hard_link(&r.recycled.path, &item.path).unwrap();
    assert_eq!(bin.restore(&r), Err(Error::Exists));
    assert_eq!(fs::read(&item.path).unwrap(), b"original");
    fs::remove_file(&item.path).unwrap();
    let info = bin.0.path.join("$I000000");
    let mut bytes = fs::read(&info).unwrap();
    bytes[28] ^= 1;
    fs::write(&info, &bytes).unwrap();
    bin.restore(&r).unwrap();
    assert_eq!(fs::read(info).unwrap(), bytes);
    assert_eq!(fs::read(item.path).unwrap(), b"original");
}

#[test]
fn recycle_junction_and_late_changes() {
    let tmp = Temp::new();
    let mut bin = tmp.bin();
    let dir = tmp.0.join("dir");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(tmp.0.join("outside")).unwrap();
    fs::write(tmp.0.join("outside/keep"), [1; 500]).unwrap();
    junction(&dir, "alias", r"..\outside");
    let d = Local.inspect(&dir, true).unwrap();
    let p = dir.join("late");
    bin.0.hook = Box::new(move |stage| {
        if stage == "checked" {
            fs::write(&p, [2; 200]).unwrap()
        }
        Ok(())
    });
    let r = bin.recycle(&d).unwrap();
    bin.restore(&r).unwrap();
    assert_eq!(fs::read(dir.join("late")).unwrap(), [2; 200]);
    assert_eq!(fs::read(tmp.0.join("outside/keep")).unwrap(), [1; 500]);
    fs::remove_dir(dir.join("alias")).unwrap();
    let item = tmp.file("grow");
    let p = item.path.clone();
    let limit = Arc::new(AtomicUsize::new(100));
    let changed = limit.clone();
    bin.0.hook = Box::new(move |stage| {
        if stage == "limit" && changed.load(Ordering::Relaxed) == 0 {
            return Err(Error::RecycleSettings);
        }
        if stage == "checked" {
            assert!(fs::rename(&p, p.with_extension("other")).is_err());
            let held = OpenOptions::new().write(true).open(&p).unwrap();
            held.set_len(200).unwrap();
            changed.store(0, Ordering::Relaxed);
        }
        Ok(())
    });
    let r = bin.recycle(&item).unwrap();
    assert_eq!(limit.load(Ordering::Relaxed), 0);
    assert_eq!(bin.0.limit(&tmp.0), Err(Error::RecycleSettings));
    bin.restore(&r).unwrap();
    assert_eq!(fs::read(item.path).unwrap().len(), 200);
}

#[test]
fn recycle_owner_cloud_and_bin() {
    let tmp = Temp::new();
    let mut bin = tmp.bin();
    let item = tmp.file("item");
    for sid in ["S-1-5-18", "S-1-5-32-544", "S-1-5-21-1"] {
        assert!(environment::trusted(sid, "S-1-5-21-1"))
    }
    assert!(!environment::trusted("S-1-5-21-2", "S-1-5-21-1"));
    for err in [Error::Denied, Error::RecycleSettings] {
        bin.0.hook = Box::new(move |stage| {
            if stage == "owner" {
                Err(err.clone())
            } else {
                Ok(())
            }
        });
        reject(&bin, &item);
        assert_eq!(bin.0.counter.load(Ordering::Relaxed), 0);
    }
    let bin = tmp.bin();
    for name in ["offline", "recall", "cloud"] {
        let child = tmp.file(name);
        reject(&bin, &child);
        assert!(
            bin.inspect(&child.path, false)
                .unwrap_err()
                .to_string()
                .contains("雲端")
        );
        let dir = tmp.0.join(format!("dir-{name}"));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join(name)).unwrap();
        fs::write(dir.join(name).join("keep"), b"x").unwrap();
        let folder = Local.inspect(&dir, true).unwrap();
        reject(&bin, &folder);
        assert_eq!(fs::read(dir.join(name).join("keep")).unwrap(), b"x");
    }
    assert_eq!(
        check_root_entry(Path::new(r"\\?\Z:\$RECYC~1.BIN\u\x"), |first| {
            assert_eq!(first, Path::new(r"\\?\Z:\$RECYC~1.BIN"));
            Ok("$Recycle.Bin".into())
        }),
        Err(Error::Protected)
    );
    for path in [r"Z:\$ReCyCle.Bin", r"D:\$RECYCLE.BIN\user\file"] {
        // 純路徑拒絕，不送出檔案系統查詢。
        assert_eq!(ordinary(Path::new(path)), Err(Error::Protected));
    }
    assert!(ordinary(Path::new(r"D:\$Recycle.Bin2\x")).is_ok());
    assert_eq!(bin.0.counter.load(Ordering::Relaxed), 0);
    empty(&bin);
    assert_eq!(fs::read(item.path).unwrap(), b"original");
}

#[test]
fn recycle_reading_and_replaced() {
    let tmp = Temp::new();
    let bin = tmp.bin();
    let item = tmp.file("photo.png");
    let read = File::open(&item.path).unwrap();
    let r = bin.recycle(&item).unwrap();
    assert_eq!(read.metadata().unwrap().len(), 8);
    drop(read);
    bin.restore(&r).unwrap();
    let exclusive = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&item.path)
        .unwrap();
    assert_eq!(bin.recycle(&item).unwrap_err(), Error::Busy);
    empty(&bin);
    drop(exclusive);
    let r = bin.recycle(&item).unwrap();
    fs::rename(&r.recycled.path, tmp.0.join("elsewhere")).unwrap();
    assert_eq!(bin.restore(&r), Err(Error::Missing));
    fs::write(&r.recycled.path, b"replacement").unwrap();
    assert_eq!(bin.restore(&r), Err(Error::Changed));
    assert_eq!(fs::read(r.recycled.path).unwrap(), b"replacement");
}

use crate::file_ops::{Action, History};
#[test]
fn recycle_history_partial() {
    let tmp = Temp::new();
    let mut bin = tmp.bin();
    let count = Arc::new(AtomicUsize::new(0));
    let events = count.clone();
    bin.0.hook = Box::new(move |at| {
        if at == "notify" {
            events.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    });
    let mut h = History::default();
    let a = tmp.file("a");
    let b = tmp.file("b");
    let c = tmp.file("c");
    fs::rename(&b.path, tmp.0.join("other")).unwrap();
    let r = h.trash(&bin, vec![Ok(a.clone()), Ok(b.clone()), Ok(c.clone())]);
    assert_eq!((r.moved.len(), r.failures.len()), (2, 1));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(h.counts(), (1, 0));
    tmp.file("a");
    let r = h.replay_trash(&bin, false).unwrap();
    assert!(r.restoring);
    assert_eq!((r.moved.len(), r.failures.len()), (1, 1));
    assert!(c.path.exists());
    assert_eq!(h.counts(), (1, 1));
    fs::remove_file(&a.path).unwrap();
    assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 1);
    assert_eq!(h.counts(), (0, 1));
    assert_eq!(h.trash_count(true), Some(2));
    assert!(h.trash(&bin, vec![Ok(b)]).moved.is_empty());
    assert_eq!(h.counts(), (0, 1));
    assert_eq!(count.load(Ordering::SeqCst), 3);
    bin.0.limit = Ok(1);
    let r = h.replay_trash(&bin, true).unwrap();
    assert!(r.redo);
    assert_eq!(r.failures.len(), 2);
    assert_eq!(count.load(Ordering::SeqCst), 3);
    bin.0.limit = Ok(100);
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 2);
    assert_eq!(count.load(Ordering::SeqCst), 4);
    assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 2);
    assert!(a.path.exists() && c.path.exists());
    assert_eq!(count.load(Ordering::SeqCst), 5);
}
#[test]
fn recycle_history_mixed() {
    let tmp = Temp::new();
    let bin = tmp.bin();
    let mut h = History::default();
    let dir = h
        .perform(&Local, Action::Create(tmp.0.clone()))
        .unwrap()
        .after
        .unwrap();
    let renamed = h
        .perform(
            &Local,
            Action::Rename {
                item: dir,
                name: "mix".into(),
                initial: false,
            },
        )
        .unwrap()
        .after
        .unwrap();
    assert_eq!(h.trash(&bin, vec![Ok(renamed)]).moved.len(), 1);
    for _ in 0..2 {
        assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 1);
        for _ in 0..2 {
            h.perform(&Local, Action::Undo).unwrap();
        }
        assert_eq!(h.counts(), (0, 3));
        for _ in 0..2 {
            h.perform(&Local, Action::Redo).unwrap();
        }
        assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
        assert!(!tmp.0.join("mix").exists());
    }
}
#[test]
fn recycle_history_stop_and_discard() {
    let tmp = Temp::new();
    let mut bin = tmp.bin();
    let mut h = History::default();
    let i = AtomicUsize::new(0);
    bin.0.hook = Box::new(move |at| {
        if at == "verify" && i.fetch_add(1, Ordering::Relaxed) == 1 {
            Err(Error::Changed)
        } else {
            Ok(())
        }
    });
    let r = h.trash(
        &bin,
        vec![Ok(tmp.file("a")), Ok(tmp.file("b")), Ok(tmp.file("c"))],
    );
    assert_eq!(r.moved.len(), 1);
    assert!(r.uncertain.is_some());
    assert_eq!(r.skipped, 1);
    assert_eq!(fs::read(tmp.0.join("c")).unwrap(), b"original");
    assert_eq!(h.trash_count(false), Some(1));
    fs::rename(bin.0.path.join("$R000000"), tmp.0.join("taken")).unwrap();
    let r = h.replay_trash(&bin, false).unwrap();
    assert!(r.failures[0].discarded);
    assert_eq!(h.counts(), (0, 0));
}

mod trash_ui;

#[test]
fn recycle_history_copy() {
    let t = Temp::new();
    let bin = t.bin();
    let mut h = History::default();
    let folder = h
        .perform(&Local, Action::Create(t.0.clone()))
        .unwrap()
        .after
        .unwrap();
    let a = t.file("a");
    let b = t.file("b");
    h.copied(vec![a.clone(), b.clone()]);
    assert!(!h.restores(false));
    let locked = super::open(&a.path, FILE_GENERIC_READ.0).unwrap();
    let r = h.replay_trash(&bin, false).unwrap();
    assert_eq!((r.moved.len(), r.failures.len()), (1, 1));
    assert!(!r.restoring);
    drop(locked);
    assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 1);
    h.copied(vec![]);
    assert_eq!(h.trash_count(true), Some(2));
    h.perform(&Local, Action::Undo).unwrap();
    assert!(!folder.path.exists());
    h.perform(&Local, Action::Redo).unwrap();
    assert!(h.restores(true));
    fs::write(&a.path, b"other").unwrap();
    let r = h.replay_trash(&bin, true).unwrap();
    assert!(r.restoring && r.redo);
    assert_eq!(r.failures[0].reason, Error::Exists);
    assert_eq!(fs::read(&a.path).unwrap(), b"other");
    fs::rename(&a.path, t.0.join("other")).unwrap();
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
    assert_eq!(h.trash_count(false), Some(2));
    let renamed = h
        .perform(
            &Local,
            Action::Rename {
                item: Local.inspect(&a.path, false).unwrap(),
                name: "renamed".into(),
                initial: false,
            },
        )
        .unwrap()
        .after
        .unwrap();
    assert_eq!(h.trash(&bin, vec![Ok(renamed)]).moved.len(), 1);
    assert!(h.replay_trash(&bin, false).unwrap().restoring);
    h.perform(&Local, Action::Undo).unwrap();
    assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 2);
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 2);
    h.perform(&Local, Action::Redo).unwrap();
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
    assert_eq!(fs::read(&b.path).unwrap(), b"original");
}

#[test]
fn recycle_history_copy_folder() {
    let t = Temp::new();
    let bin = t.bin();
    let mut h = History::default();
    let folder = Local.create(&t.0, "copied").unwrap();
    let mut stale = folder.clone();
    stale.key.1 ^= 1;
    h.copied(vec![stale]);
    let child = folder.path.join("later");
    fs::write(&child, b"keep").unwrap();
    let mut absent = t.bin();
    absent.0.limit = Err(NO_BIN);
    assert_eq!(
        h.replay_trash(&absent, false).unwrap().failures[0].reason,
        NO_BIN
    );
    assert_eq!(fs::read(&child).unwrap(), b"keep");
    assert!(h.replay_trash(&bin, false).is_none());
    // 永久失敗的紀錄已移除，另建一筆測試有回收筒時的往返。
    h.copied(vec![folder.clone()]);
    assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 1);
    assert!(!folder.path.exists());
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
    assert_eq!(fs::read(&child).unwrap(), b"keep");
}

#[test]
fn copy_undo_policy() {
    let t = Temp::new();
    let mut bin = t.bin();
    let a = t.file("copy");
    assert_eq!(bin.check_volume(&a), Ok(()));
    for reason in [
        NO_BIN,
        Error::Protected,
        Error::Link,
        Error::RecycleSettings,
        Error::Missing,
        Error::Changed,
        Error::Busy,
        Error::Denied,
        Error::Offline,
        Error::FolderRenameDenied,
        Error::Other("retry".into()),
    ] {
        let retry = matches!(
            reason,
            Error::Busy
                | Error::Denied
                | Error::Offline
                | Error::FolderRenameDenied
                | Error::Other(_)
        );
        let mut h = History::default();
        let earlier = h
            .perform(&Local, Action::Create(t.0.clone()))
            .unwrap()
            .after
            .unwrap();
        h.copied(vec![a.clone()]);
        bin.0.limit = Err(reason.clone());
        assert_eq!(bin.check_volume(&a), Err(reason.clone()));
        let result = h.replay_trash(&bin, false).unwrap();
        assert_eq!(result.failures[0].reason, reason);
        assert_eq!(result.failures[0].discarded, !retry);
        assert_eq!(fs::read(&a.path).unwrap(), b"original");
        if retry {
            assert_eq!(h.trash_count(false), Some(1));
            bin.0.limit = Ok(100);
            assert_eq!(h.replay_trash(&bin, false).unwrap().moved.len(), 1);
            assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
            // 還原後可再復原，下一個案例獨立驗證。
        } else {
            assert_eq!(h.trash_count(false), None);
            h.perform(&Local, Action::Undo).unwrap();
            assert!(!earlier.path.exists());
        }
    }
}
#[test]
fn copy_undo_mixed() {
    let t = Temp::new();
    let mut bin = t.bin();
    let mut h = History::default();
    let earlier = h
        .perform(&Local, Action::Create(t.0.clone()))
        .unwrap()
        .after
        .unwrap();
    let big = t.file("large");
    let small = t.file("small");
    fs::write(&big.path, [4; 110]).unwrap();
    h.copied(vec![big.clone(), small.clone()]);
    let batch = h.replay_trash(&bin, false).unwrap();
    assert_eq!(batch.failures[0].reason, TOO_LARGE);
    assert!(batch.failures[0].discarded);
    assert_eq!(batch.moved.len(), 1);
    assert_eq!(fs::read(&big.path).unwrap(), [4; 110]);
    assert!(!small.path.exists());
    h.perform(&Local, Action::Undo).unwrap();
    assert!(!earlier.path.exists());
    h.perform(&Local, Action::Redo).unwrap();
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
    assert_eq!(fs::read(&small.path).unwrap(), b"original");
    let mut h = History::default();
    h.trash(&bin, vec![Ok(Local.inspect(&small.path, false).unwrap())]);
    h.replay_trash(&bin, false).unwrap();
    bin.0.limit = Err(NO_BIN);
    assert!(!h.replay_trash(&bin, true).unwrap().failures[0].discarded);
    assert_eq!(h.trash_count(true), Some(1));
}

use crate::file_ops::copy::{Choice, Monitor, Progress, simulated_cross};
struct Watch<F>(F);
impl<F: FnMut(&Progress) -> bool> Monitor for Watch<F> {
    fn proceed(&mut self, p: &Progress) -> bool {
        (self.0)(p)
    }
    fn conflict(&mut self, _: &Path) -> Choice {
        Choice::Keep
    }
}
#[test]
fn move_cross_failures() {
    for mode in 0..12 {
        let t = Temp::new();
        let mut bin = t.bin();
        let file = t.file("source");
        let dest = t.0.join("dest");
        fs::create_dir(&dest).unwrap();
        let target = dest.join("source");
        match mode {
            1 => bin.0.limit = Err(NO_BIN),
            2 => bin.0.limit = Ok(1),
            3 | 4 | 5 => {
                bin.0.hook = Box::new(move |s| {
                    if s == ["checked", "write", "rename"][mode - 3] {
                        Err(Error::Denied)
                    } else {
                        Ok(())
                    }
                })
            }
            _ => (),
        }
        let mut once = false;
        let report = simulated_cross(
            vec![file.path.clone()],
            &dest,
            &mut Watch(|p: &Progress| {
                if mode == 6 && p.bytes > 0 {
                    return false;
                }
                if p.done > 0 && !once {
                    once = true;
                    match mode {
                        7 => return false,
                        8 => fs::write(&file.path, b"modified!").unwrap(),
                        9 => fs::remove_file(&file.path).unwrap(),
                        10 => {
                            fs::rename(&file.path, t.0.join("old")).unwrap();
                            fs::write(&file.path, b"new").unwrap()
                        }
                        11 => fs::write(&target, b"changed!").unwrap(),
                        _ => (),
                    }
                }
                true
            }),
            &bin,
        );
        assert_eq!(
            report.moved.len(),
            usize::from(mode == 0),
            "{mode}: {report:?}"
        );
        assert!(!report.upload);
        if mode == 0 {
            assert!(!file.path.exists());
            assert_eq!(
                fs::read(&report.across[0].stored.recycled.path).unwrap(),
                b"original"
            )
        } else {
            empty(&bin);
            if mode != 9 {
                assert_eq!(
                    fs::read(&file.path).unwrap(),
                    match mode {
                        8 => b"modified!" as &[u8],
                        10 => b"new",
                        _ => b"original",
                    }
                )
            }
        }
        if mode == 6 {
            assert!(report.cancelled && fs::read_dir(&dest).unwrap().count() == 0)
        } else {
            assert_eq!(
                fs::read(target).unwrap(),
                if mode == 11 { b"changed!" } else { b"original" }
            )
        }
        if mode == 7 {
            assert!(report.cancelled)
        }
    }
}
#[test]
fn move_cross_tree() {
    for mode in 0..5 {
        let t = Temp::new();
        let bin = t.bin();
        let src = t.0.join("tree");
        let dest = t.0.join("dest");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(src.join("x"), b"ok").unwrap();
        let outside = t.file("outside_file");
        if mode == 1 {
            fs::create_dir(t.0.join("outside")).unwrap();
            fs::write(t.0.join("outside/ext"), b"outside").unwrap();
            junction(&t.0, r"tree\link", "outside")
        }
        let mut once = false;
        let r = simulated_cross(
            vec![src.clone()],
            &dest,
            &mut Watch(|p: &Progress| {
                if p.done > 0 && p.done == p.count && !once {
                    once = true;
                    match mode {
                        2 => fs::write(src.join("added"), b"new").unwrap(),
                        3 => fs::remove_file(src.join("x")).unwrap(),
                        4 => fs::write(src.join("x"), b"changed").unwrap(),
                        _ => (),
                    }
                }
                true
            }),
            &bin,
        );
        assert_eq!(r.moved.len(), usize::from(mode == 0), "{mode}: {r:?}");
        assert_eq!(fs::read(dest.join("tree/x")).unwrap(), b"ok");
        assert_eq!(src.exists(), mode != 0);
        if mode == 1 {
            assert!(!dest.join("tree/link").exists());
            assert_eq!(fs::read(t.0.join("outside/ext")).unwrap(), b"outside")
        }
        if mode == 2 {
            assert_eq!(fs::read(src.join("added")).unwrap(), b"new")
        }
        assert_eq!(fs::read(outside.path).unwrap(), b"original");
    }
}

#[test]
fn move_history_mixed() {
    use crate::file_ops::copy::move_local;
    let t = Temp::new();
    let bin = t.bin();
    let mut h = History::default();
    let dest = t.0.join("dest");
    fs::create_dir(&dest).unwrap();
    let a = t.file("a");
    let b = t.file("b");
    let c = t.file("c");
    let renamed = h
        .perform(
            &Local,
            Action::Rename {
                item: a.clone(),
                name: "aa".into(),
                initial: false,
            },
        )
        .unwrap()
        .after
        .unwrap();
    let mut watch = Watch(|_: &Progress| true);
    let mut report = move_local(vec![renamed.path.clone()], &dest, &mut watch);
    let mut cross = simulated_cross(vec![b.path.clone()], &dest, &mut watch, &bin);
    let mut missing = t.bin();
    missing.0.limit = Err(NO_BIN);
    let partial = simulated_cross(vec![c.path.clone()], &dest, &mut watch, &missing);
    report.created.extend(cross.created);
    report.moved.extend(cross.moved);
    report.across.append(&mut cross.across);
    report.created.extend(partial.created);
    assert_eq!(report.created.len(), 3);
    h.moved(&mut report);
    let extra = t.file("extra");
    h.copied(vec![extra.clone()]);
    h.trash(&bin, vec![Ok(c.clone())]);
    assert!(h.replay_trash(&bin, false).unwrap().restoring);
    assert!(!h.replay_trash(&bin, false).unwrap().restoring);
    fs::write(&renamed.path, b"occupied").unwrap();
    let result = h.replay_moves(Some(&bin), false);
    assert_eq!(result.failures[0].reason, Error::Exists);
    assert_eq!(result.moved.len(), 2);
    assert_eq!(fs::read(&renamed.path).unwrap(), b"occupied");
    assert_eq!(fs::read(&b.path).unwrap(), b"original");
    fs::rename(&renamed.path, t.0.join("other")).unwrap();
    assert_eq!(h.replay_moves(Some(&bin), false).moved.len(), 1);
    assert_eq!(h.move_count(true), Some(3));
    h.perform(&Local, Action::Undo).unwrap();
    assert!(a.path.exists());
    h.perform(&Local, Action::Redo).unwrap();
    let redo = h.replay_moves(Some(&bin), true);
    assert!(redo.failures.is_empty(), "{:?}", redo.failures);
    for name in ["aa", "b", "c"] {
        assert_eq!(fs::read(dest.join(name)).unwrap(), b"original")
    }
    assert!(!b.path.exists() && c.path.exists());
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
    assert_eq!(h.replay_trash(&bin, true).unwrap().moved.len(), 1);
}
#[test]
fn move_history_cross_guards() {
    for mode in 0..6 {
        let t = Temp::new();
        let bin = t.bin();
        let mut h = History::default();
        let a = t.file("a");
        let dest = t.0.join("dest");
        fs::create_dir(&dest).unwrap();
        let after = dest.join("a");
        let mut report = simulated_cross(
            vec![a.path.clone()],
            &dest,
            &mut Watch(|_: &Progress| true),
            &bin,
        );
        h.moved(&mut report);
        let mut failed = t.bin();
        match mode {
            0 => fs::remove_file(&after).unwrap(),
            1 => fs::write(&after, b"edited copy").unwrap(),
            2 => failed.0.limit = Err(NO_BIN),
            3 => failed.0.limit = Err(Error::Busy),
            _ => (),
        }
        let result = h.replay_moves(Some(&failed), false);
        assert_eq!(result.completed, usize::from(mode >= 4));
        assert_eq!(result.retained, (1..=3).contains(&mode));
        assert_eq!(fs::read(&a.path).unwrap(), b"original");
        if mode < 4 {
            assert_eq!(result.failures.len(), 1);
            if mode > 0 {
                assert_eq!(
                    fs::read(&after).unwrap(),
                    if mode == 1 {
                        b"edited copy" as &[u8]
                    } else {
                        b"original"
                    }
                )
            }
            assert_eq!(h.move_count(true), None);
            if mode != 3 {
                assert_eq!(h.move_count(false), None);
                continue;
            }
            assert_eq!(h.replay_moves(Some(&bin), false).moved.len(), 1);
        }
        if mode == 4 {
            fs::write(&a.path, b"edited original").unwrap();
            assert_eq!(h.replay_moves(Some(&bin), true).failures.len(), 1);
            assert!(!after.exists());
            assert_eq!(fs::read(a.path).unwrap(), b"edited original");
        } else {
            if mode == 5 {
                fs::write(&after, b"occupied").unwrap();
                assert_eq!(
                    h.replay_moves(Some(&bin), true).failures[0].reason,
                    Error::Exists
                );
                assert_eq!(fs::read(&after).unwrap(), b"occupied");
                assert_eq!(fs::read(&a.path).unwrap(), b"original");
                fs::rename(&after, t.0.join("other")).unwrap();
            }
            assert_eq!(h.replay_moves(Some(&bin), true).moved.len(), 1);
            assert_eq!(fs::read(after).unwrap(), b"original");
        }
    }
}
#[test]
fn move_history_missing_parent() {
    let t = Temp::new();
    let mut h = History::default();
    let d = t.0.join("d");
    let src = t.0.join("src");
    fs::create_dir(&d).unwrap();
    fs::create_dir(&src).unwrap();
    let a = t.file("src/a");
    let mut r = crate::file_ops::copy::move_local(
        vec![a.path.clone()],
        &d,
        &mut Watch(|_: &Progress| true),
    );
    h.moved(&mut r);
    fs::remove_dir(&src).unwrap();
    assert_eq!(
        h.replay_moves(None, false).failures[0].reason,
        Error::MissingParent
    );
    assert_eq!(fs::read(d.join("a")).unwrap(), b"original");
    fs::create_dir(&src).unwrap();
    assert_eq!(h.replay_moves(None, false).moved.len(), 1);
    assert_eq!(fs::read(a.path).unwrap(), b"original")
}

struct Cloud;
impl Cloud {
    fn at(root: &Path) -> Self {
        identity::SIMULATE.replace(Some(fs::canonicalize(root).unwrap()));
        assert!(identity::portable(&open(root, 0).unwrap()));
        Self
    }
    fn change() {
        identity::GENERATION.set(identity::GENERATION.get() + 1)
    }
}
impl Drop for Cloud {
    fn drop(&mut self) {
        identity::UPLOADED.set(None);
        identity::SIMULATE.replace(None);
        identity::GENERATION.set(0)
    }
}

#[test]
fn portable_cross() {
    let t = Temp::new();
    let bin = t.bin();
    let dest = t.0.join("cloud");
    fs::create_dir(&dest).unwrap();
    let _mock = Cloud::at(&dest);
    let tree = t.0.join("tree");
    fs::create_dir(&tree).unwrap();
    for (name, data) in [
        ("a", "abc"),
        ("empty", ""),
        ("tree/one", "one"),
        ("tree/two", "two"),
    ] {
        fs::write(t.0.join(name), data).unwrap()
    }
    let mut during = false;
    let r = simulated_cross(
        ["a", "empty", "tree"].map(|s| t.0.join(s)).to_vec(),
        &dest,
        &mut Watch(|p: &Progress| {
            if !p.scanning {
                if p.bytes > 0 && p.done == 0 {
                    during = true
                }
                Cloud::change();
            }
            true
        }),
        &bin,
    );
    assert!(during);
    assert!(r.upload);
    assert!(r.across.iter().all(|a| a.duplicate.is_portable()));
    assert_eq!(r.moved.len(), 3, "{r:?}");
    for (name, data) in [
        ("a", "abc"),
        ("empty", ""),
        ("tree/one", "one"),
        ("tree/two", "two"),
    ] {
        assert_eq!(fs::read_to_string(dest.join(name)).unwrap(), data);
        assert!(!t.0.join(name).exists())
    }
    for a in &r.across {
        assert!(a.stored.recycled.path.exists())
    }
    let original = t.file("only-copy");
    let mut absent = t.bin();
    absent.0.limit = Err(NO_BIN);
    let copied = simulated_cross(
        vec![original.path.clone()],
        &dest,
        &mut Watch(|_: &Progress| true),
        &absent,
    );
    assert!(!copied.upload && copied.moved.is_empty() && copied.created.len() == 1);
    assert!(original.path.exists());
}

#[test]
fn portable_replay() {
    let t = Temp::new();
    let dest = t.0.join("to");
    fs::create_dir(&dest).unwrap();
    let _mock = Cloud::at(&t.0);
    let mut h = History::default();
    let mut item = h
        .perform(&Local, Action::Create(t.0.clone()))
        .unwrap()
        .after
        .unwrap();
    for (i, name) in ["first", "second", "third"].iter().enumerate() {
        Cloud::change();
        let old = item.key;
        item = h
            .perform(
                &Local,
                Action::Rename {
                    item,
                    name: (*name).into(),
                    initial: i == 0,
                },
            )
            .unwrap()
            .after
            .unwrap();
        assert_ne!(old, item.key);
        assert_eq!(item.key, Local.inspect(&item.path, true).unwrap().key);
        assert_eq!(h.counts(), (i + 1, 0));
    }
    let f = t.file("source");
    let mut r = copy::move_local(
        vec![item.path.clone(), f.path.clone()],
        &dest,
        &mut Watch(|_: &Progress| true),
    );
    assert_eq!(r.moved.len(), 2, "{r:?}");
    assert!(!r.upload);
    h.moved(&mut r);
    for redo in [false, true, false] {
        Cloud::change();
        if redo {
            for _ in 0..3 {
                h.perform(&Local, Action::Redo).unwrap();
            }
        }
        let b = h.replay_moves(None, redo);
        assert!(b.failures.is_empty(), "{:?}", b.failures);
        assert_eq!(b.moved.len(), 2);
        assert_eq!(dest.join("third").exists(), redo);
        assert_eq!(
            fs::read(if redo {
                dest.join("source")
            } else {
                f.path.clone()
            })
            .unwrap(),
            b"original"
        );
        if !redo {
            for _ in 0..3 {
                h.perform(&Local, Action::Undo).unwrap();
            }
            assert!(!item.path.exists())
        }
    }
}

#[test]
fn portable_rejections() {
    let t = Temp::new();
    let a = t.file("a");
    let mut wrong = a.clone();
    wrong.key.1 ^= 1;
    assert_eq!(Local.rename(&wrong, "other", false), Err(Error::Changed));
    assert_eq!(fs::read(&a.path).unwrap(), b"original");
    let _mock = Cloud::at(&t.0);
    let file = Local.inspect(&a.path, false).unwrap();
    for case in 0..6 {
        let mut bad = file.clone();
        let Some(identity::Proof::File(size, time)) = &mut bad.proof else {
            panic!()
        };
        match case {
            0 => *size += 1,
            1 => *time += 1,
            // 舊值較早，不能因為新值碰巧等於修改時間就接受。
            2 => bad.key.2 -= 1,
            3 => bad.key.2 = 0,
            4 => bad.key.0 += 1,
            _ => bad.folder = true,
        }
        assert_eq!(Local.rename(&bad, "other", false), Err(Error::Unconfirmed));
        assert_eq!(fs::read(&a.path).unwrap(), b"original");
        assert!(!t.0.join("other").exists())
    }
    let dir = Local.create(&t.0, "dir").unwrap();
    fs::write(dir.path.join("child"), b"keep").unwrap();
    assert_eq!(Local.rename(&dir, "other", false), Err(Error::Unconfirmed));
    assert!(Local.undo_create(&dir).is_err());
    let mut item = Local.inspect(&dir.path, true).unwrap();
    item = Local.rename(&item, "renamed", false).unwrap();
    fs::write(item.path.join("child"), b"longer").unwrap();
    assert_eq!(Local.rename(&item, "dir", true), Err(Error::Unconfirmed));
    assert!(!dir.path.exists());
    assert_eq!(fs::read(item.path.join("child")).unwrap(), b"longer");
    assert_eq!(Error::Unconfirmed.to_string(), "無法確認是否為原項目");
}

#[test]
fn portable_move_guard() {
    let t = Temp::new();
    let _mock = Cloud::at(&t.0);
    let dir = Local.create(&t.0, "src").unwrap();
    let dest = t.0.join("to");
    fs::create_dir(&dest).unwrap();
    fs::write(dir.path.join("one"), b"one").unwrap();
    let mut r = copy::move_local(
        vec![dir.path.clone()],
        &dest,
        &mut Watch(|_: &Progress| true),
    );
    assert_eq!(r.moved.len(), 1);
    let mut h = History::default();
    h.moved(&mut r);
    let live = dest.join("src");
    fs::write(live.join("two"), b"two").unwrap();
    let b = h.replay_moves(None, false);
    assert_eq!(b.failures[0].reason, Error::Unconfirmed);
    assert!(!dir.path.exists());
    assert_eq!(fs::read(live.join("one")).unwrap(), b"one");
    assert_eq!(fs::read(live.join("two")).unwrap(), b"two");
    assert_eq!(
        identity::compare(Key(1, 2, 0), Key(1, 2, 0), Some(()), Some(())),
        Err(Error::Unconfirmed)
    );
    assert_eq!(
        identity::compare(Key(1, 2, 3), Key(1, 4, 3), None::<()>, None),
        Err(Error::Changed)
    );
}

fn upload_now() {
    identity::UPLOADED.set(Some(true));
    Cloud::change()
}
#[test]
fn upload_time_copy() {
    for phase in 0..3 {
        for name in ["regular", "empty", "tree"] {
            let t = Temp::new();
            let dest = t.0.join("destination");
            fs::create_dir(&dest).unwrap();
            let src = t.0.join(name);
            if name == "tree" {
                fs::create_dir_all(src.join("inside")).unwrap();
                fs::write(src.join("a"), b"first").unwrap();
                fs::write(src.join("inside/b"), b"second").unwrap()
            } else {
                fs::write(&src, if name == "empty" { "" } else { "data" }).unwrap()
            }
            let _mock = Cloud::at(&dest);
            identity::UPLOADED.set(Some(false));
            let mut bin = t.bin();
            if phase == 2 {
                bin.0.hook = Box::new(|stage| {
                    if stage == "rename" {
                        upload_now()
                    }
                    Ok(())
                })
            }
            let mut start = false;
            let mut ticks = 0;
            let r = simulated_cross(
                vec![src.clone()],
                &dest,
                &mut Watch(|p: &Progress| {
                    if !p.scanning && phase == 0 && !start && p.done == usize::from(name == "tree")
                    {
                        ticks += 1;
                        if (name == "empty" && ticks >= 2) || p.bytes > 0 {
                            start = true;
                            upload_now()
                        }
                    }
                    if phase == 1 && p.done == p.count && p.done > 0 {
                        upload_now()
                    }
                    true
                }),
                &bin,
            );
            assert_eq!(identity::UPLOADED.get(), Some(true), "{name}/{phase}");
            assert_eq!(r.moved.len(), 1, "{name}/{phase} {r:?}");
            assert!(!src.exists());
            assert!(r.across[0].stored.recycled.path.exists());
            let target = dest.join(name);
            if name == "tree" {
                assert_eq!(fs::read(target.join("a")).unwrap(), b"first");
                assert_eq!(fs::read(target.join("inside/b")).unwrap(), b"second")
            } else {
                assert_eq!(
                    fs::read_to_string(target).unwrap(),
                    if name == "empty" { "" } else { "data" }
                );
                assert_eq!(r.created[0].key.2, r.across[0].live.key.2);
                assert_ne!(r.created[0].key.2, u64::MAX - 1)
            }
        }
    }
}

#[test]
fn upload_time_replay() {
    for folder in [false, true] {
        for moving in [false, true] {
            let t = Temp::new();
            let dest = t.0.join("dest");
            fs::create_dir(&dest).unwrap();
            let src = t.0.join("a");
            if folder {
                fs::create_dir(&src).unwrap();
                fs::write(src.join("child"), b"x").unwrap()
            } else {
                fs::write(&src, b"x").unwrap()
            }
            let _mock = Cloud::at(&t.0);
            identity::UPLOADED.set(Some(false));
            let mut h = History::default();
            let to = if moving {
                let mut r =
                    copy::move_local(vec![src.clone()], &dest, &mut Watch(|_: &Progress| true));
                h.moved(&mut r);
                dest.join("a")
            } else {
                h.perform(
                    &Local,
                    Action::Rename {
                        item: Local.inspect(&src, folder).unwrap(),
                        name: "b".into(),
                        initial: false,
                    },
                )
                .unwrap();
                t.0.join("b")
            };
            upload_now();
            for redo in [false, true, false] {
                if moving {
                    let b = h.replay_moves(None, redo);
                    assert_eq!(b.completed, 1, "{:?}", b.failures)
                } else {
                    h.perform(&Local, if redo { Action::Redo } else { Action::Undo })
                        .unwrap();
                }
                assert_eq!(src.exists(), !redo);
                assert_eq!(to.exists(), redo);
            }
            identity::UPLOADED.set(Some(false));
            if moving {
                assert_eq!(
                    h.replay_moves(None, true).failures[0].reason,
                    Error::Unconfirmed
                )
            } else {
                assert_eq!(
                    h.perform(&Local, Action::Redo).unwrap_err().reason,
                    Error::Unconfirmed
                )
            }
            assert!(!to.exists());
            assert_eq!(
                fs::read(if folder { src.join("child") } else { src }).unwrap(),
                b"x"
            )
        }
    }
}
#[test]
fn upload_time_reject() {
    let t = Temp::new();
    let a = t.file("a");
    let mut fake = a.clone();
    fake.key.2 = u64::MAX - 1;
    // NTFS 使用完整鍵，即使現值等於原修改時間也不能接受。
    let modified =
        std::os::windows::fs::MetadataExt::last_write_time(&fs::metadata(&a.path).unwrap());
    let mut strict_now = a.key;
    strict_now.2 = modified;
    assert_eq!(
        identity::compare(fake.key, strict_now, None::<(u64, u64)>, None),
        Err(Error::Changed)
    );
    assert_eq!(Local.rename(&fake, "to", false), Err(Error::Changed));
    let _mock = Cloud::at(&t.0);
    upload_now();
    let current = Local.inspect(&a.path, false).unwrap();
    let time = current.key.2;
    for (created, modified, size) in [
        (time - 1, time, 8),
        (time + 1, time + 1, 8),
        (time + 1, time, 9),
        (0, time, 8),
    ] {
        let mut bad = current.clone();
        bad.key.2 = created;
        bad.proof = Some(identity::Proof::File(size, modified));
        assert_eq!(Local.rename(&bad, "to", false), Err(Error::Unconfirmed));
    }
    identity::UPLOADED.set(Some(false));
    for created in [time, time - 1, time + 10] {
        let mut bad = current.clone();
        bad.key.2 = created;
        assert_eq!(Local.rename(&bad, "to", false), Err(Error::Unconfirmed));
    }
    let mut folder = Local.create(&t.0, "folder").unwrap();
    folder.key.2 += 1;
    assert_eq!(Local.rename(&folder, "to", false), Err(Error::Unconfirmed));
    assert!(folder.path.is_dir());
    assert!(!t.0.join("to").exists());
    assert_eq!(fs::read(a.path).unwrap(), b"original")
}

#[test]
fn post_rename_replay() {
    for moving in [true, false] {
        let t = Temp::new();
        let _cloud = Cloud::at(&t.0);
        let a = t.file("source");
        let mut h = History::default();
        let earlier = h
            .perform(&Local, Action::Create(t.0.clone()))
            .unwrap()
            .after
            .unwrap();
        if moving {
            let dest = t.0.join("dest");
            fs::create_dir(&dest).unwrap();
            let mut r =
                copy::move_local(vec![a.path.clone()], &dest, &mut Watch(|_: &Progress| true));
            h.moved(&mut r)
        } else {
            h.perform(
                &Local,
                Action::Rename {
                    item: a.clone(),
                    name: "renamed".into(),
                    initial: false,
                },
            )
            .unwrap();
        }
        identity::FAIL_REOPEN.lock().unwrap().push(a.path.clone());
        if moving {
            let b = h.replay_moves(None, false);
            assert!(b.arrived[0].unverified());
            assert_eq!(b.completed, 1);
            assert!(b.failures.is_empty());
        } else {
            let c = h.perform(&Local, Action::Undo).unwrap();
            assert!(c.after.unwrap().unverified());
        }
        assert_eq!(h.counts(), (1, 0));
        h.perform(&Local, Action::Undo).unwrap();
        assert!(!earlier.path.exists());
        assert_eq!(fs::read(a.path).unwrap(), b"original")
    }
}
