use folderhelm::file_ops::copy::*;
use std::{
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "folderhelm-move-{:x}",
            windows::core::GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&p).unwrap();
        fs::create_dir(p.join("dest")).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
struct Go(Option<PathBuf>, bool);
impl Monitor for Go {
    fn conflict(&mut self, _: &Path) -> Choice {
        Choice::Keep
    }
    fn proceed(&mut self, p: &Progress) -> bool {
        if !p.scanning {
            if let Some(path) = self.0.take() {
                fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                fs::write(path, b"late").unwrap()
            }
            if self.1 && p.done == 1 {
                return false;
            }
        }
        true
    }
}
fn run(src: &Path, d: &Path) -> Report {
    move_local(vec![src.into()], d, &mut Go(None, false))
}
#[test]
fn direct() {
    let t = Temp::new();
    let d = t.0.join("dest");
    let a = t.0.join("中😀.md");
    fs::write(&a, b"A").unwrap();
    fs::create_dir(d.join("中😀.md")).unwrap();
    let b = d.join("中😀 (2).md");
    let r = move_local(vec![a.clone()], &d, &mut Go(Some(b.clone()), false));
    assert!(r.moved.is_empty());
    assert_eq!(fs::read(&b).unwrap(), b"late");
    assert_eq!(fs::read(&a).unwrap(), b"A");
    let r = run(&a, &d);
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert!(!a.exists());
    assert_eq!(fs::read(d.join("中😀 (3).md")).unwrap(), b"A");
    assert!(d.join("中😀.md").is_dir());
    let f = t.0.join("folder");
    fs::create_dir(&f).unwrap();
    let child = f.join("in");
    fs::create_dir(&child).unwrap();
    let file = f.join("x");
    fs::write(&file, b"x").unwrap();
    fs::write(d.join("folder"), b"old").unwrap();
    for dest in [
        &f,
        &child,
        &t.0,
        &PathBuf::from(f.to_str().unwrap().to_uppercase()),
    ] {
        assert!(run(&f, dest).moved.is_empty());
        assert_eq!(fs::read(&file).unwrap(), b"x");
    }
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert!(run(&f, &d).moved.is_empty());
    assert_eq!(fs::read(d.join("folder")).unwrap(), b"old");
    drop(lock);
    assert_eq!(fs::read(file).unwrap(), b"x");
    let r = run(&f, &d);
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert!(d.join("folder (2)/in").is_dir());
    assert_eq!(fs::read(d.join("folder (2)/x")).unwrap(), b"x");
    assert_eq!(fs::read(d.join("folder")).unwrap(), b"old");
}
#[test]
fn limits_and_cancel() {
    let t = Temp::new();
    let d = t.0.join("dest");
    for folder in [false, true] {
        for len in [259, 260] {
            let prefix = if folder { d.join("f") } else { d.clone() };
            let name = "x".repeat(len - prefix.as_os_str().len() - 1);
            let source = if folder {
                let p = t.0.join("f");
                fs::create_dir(&p).unwrap();
                p
            } else {
                t.0.clone()
            };
            fs::write(source.join(&name), b"data").unwrap();
            let a = if folder {
                source.clone()
            } else {
                source.join(&name)
            };
            let r = run(&a, &d);
            assert_eq!(r.moved.len(), usize::from(len == 259), "{r:?}");
            assert_eq!(
                fs::read(if len == 259 {
                    prefix.join(&name)
                } else {
                    source.join(&name)
                })
                .unwrap(),
                b"data"
            );
        }
    }
    let p = ["a", "b"].map(|s| t.0.join(s));
    for a in &p {
        fs::write(a, b"safe").unwrap()
    }
    let r = move_local(p.to_vec(), &d, &mut Go(None, true));
    assert!(r.cancelled);
    assert_eq!(r.moved.len(), 1);
    assert_eq!(fs::read(d.join("a")).unwrap(), b"safe");
    assert_eq!(fs::read(&p[1]).unwrap(), b"safe");
}
#[test]
fn attributes_and_junction() {
    use windows::{Win32::Storage::FileSystem::*, core::HSTRING};
    let t = Temp::new();
    let d = t.0.join("dest");
    let f = t.0.join("tree");
    fs::create_dir(&f).unwrap();
    fs::create_dir(t.0.join("outside")).unwrap();
    fs::write(t.0.join("outside/a"), b"safe").unwrap();
    assert!(
        std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", r"tree\alias", "outside"])
            .current_dir(&t.0)
            .output()
            .unwrap()
            .status
            .success()
    );
    let file = f.join("ro");
    fs::write(&file, b"x").unwrap();
    unsafe {
        SetFileAttributesW(
            &HSTRING::from(file.as_path()),
            FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN,
        )
        .unwrap()
    }
    let r = run(&f, &d);
    let p = if f.exists() { file } else { d.join("tree/ro") };
    let attrs = unsafe { GetFileAttributesW(&HSTRING::from(p.as_path())) };
    unsafe { SetFileAttributesW(&HSTRING::from(p.as_path()), FILE_ATTRIBUTE_NORMAL).unwrap() }
    assert_eq!(attrs & 3, 3);
    assert_eq!(r.moved.len(), 1, "{r:?}");
    assert_eq!(fs::read(t.0.join("outside/a")).unwrap(), b"safe");
    assert!(d.join("tree/alias").exists());
}
