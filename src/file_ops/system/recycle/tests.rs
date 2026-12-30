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
