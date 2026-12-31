use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
};
use windows::core::GUID;
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "folderhelm-copy-{:x}",
            GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn forced_exit() {
    if let Some(root) = std::env::var_os("FOLDERHELM_COPY_TEST_PARENT") {
        let root = PathBuf::from(root);
        run(vec![root.join("source")], &root.join("dest"), |p| {
            if p.bytes == 0 {
                return true;
            }
            println!("paused");
            std::io::stdout().flush().unwrap();
            let mut s = String::new();
            std::io::stdin().read_line(&mut s).unwrap();
            false
        });
        panic!("callback not reached");
    }
    let t = Temp::new();
    let data = vec![42; 16 * 1024 * 1024];
    fs::write(t.0.join("source"), &data).unwrap();
    let dest = t.0.join("dest");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("existing"), b"safe").unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "forced_exit", "--nocapture"])
        .env("FOLDERHELM_COPY_TEST_PARENT", &t.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let paused = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .any(|x| x.unwrap().contains("paused"));
    child.kill().ok();
    child.wait().unwrap();
    assert!(paused);
    assert!(!dest.join("source").exists());
    let files: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .map(|f| f.unwrap().file_name())
        .collect();
    assert_eq!(files.len(), 2);
    assert!(
        files
            .iter()
            .any(|n| n.to_string_lossy().ends_with(".partial"))
    );
    assert_eq!(fs::read(t.0.join("source")).unwrap(), data);
    assert_eq!(fs::read(dest.join("existing")).unwrap(), b"safe");
}

use folderhelm::file_ops::{Error, copy::*};
use std::path::Path;
struct Watch<F>(F, Choice);
impl<F: FnMut(&Progress) -> bool> Monitor for Watch<F> {
    fn proceed(&mut self, p: &Progress) -> bool {
        (self.0)(p)
    }
    fn conflict(&mut self, _: &Path) -> Choice {
        self.1
    }
}
fn run(paths: Vec<PathBuf>, to: &Path, cb: impl FnMut(&Progress) -> bool) -> Report {
    copy(paths, to, &mut Watch(cb, Choice::Keep))
}
fn fixture() -> (Temp, PathBuf, PathBuf) {
    let t = Temp::new();
    let file = t.0.join("a.b.txt");
    let dest = t.0.join("to");
    fs::write(&file, b"source").unwrap();
    fs::create_dir(&dest).unwrap();
    (t, file, dest)
}
#[test]
fn files_and_names() {
    let (t, a, d) = fixture();
    let dot = t.0.join(".gitignore");
    let empty = t.0.join("empty");
    fs::write(&dot, []).unwrap();
    fs::write(&empty, []).unwrap();
    let r = run(vec![a.clone(), dot, empty], &t.0, |_| true);
    assert_eq!(r.created.len(), 3, "{r:?}");
    for n in ["a.b - 複製.txt", ".gitignore - 複製", "empty - 複製"] {
        assert!(t.0.join(n).exists())
    }
    let r = run(vec![a.clone()], &t.0, |_| true);
    assert_eq!(r.created[0].path, t.0.join("a.b - 複製 (2).txt"));
    fs::create_dir(d.join("a.b.txt")).unwrap();
    let r = run(vec![a.clone()], &d, |_| true);
    assert_eq!(r.created.len(), 1, "{r:?}");
    assert!(d.join("a.b.txt").is_dir());
    assert_eq!(fs::read(d.join("a.b - 複製.txt")).unwrap(), b"source");
    assert_eq!(fs::read(a).unwrap(), b"source");
}
#[test]
fn folders() {
    let (t, _, d) = fixture();
    let a = t.0.join("資料🧭");
    let b = a.join("2/3/4");
    fs::create_dir_all(&b).unwrap();
    fs::write(b.join("測試"), b"data").unwrap();
    fs::create_dir(b.join("空")).unwrap();
    for dest in [&a, &b, &PathBuf::from(a.to_str().unwrap().to_uppercase())] {
        let r = run(vec![a.clone()], dest, |_| true);
        assert!(r.created.is_empty() && !r.failures.is_empty(), "{r:?}");
    }
    fs::write(d.join("資料🧭"), b"old").unwrap();
    let r = run(vec![a.clone()], &d, |_| true);
    assert_eq!(r.created.len(), 1, "{r:?}");
    let to = d.join("資料🧭 - 複製/2/3/4");
    assert!(to.join("空").is_dir(), "{r:?}");
    assert_eq!(fs::read(to.join("測試")).unwrap(), b"data");
    assert_eq!(fs::read(d.join("資料🧭")).unwrap(), b"old");
    assert_eq!(fs::read(b.join("測試")).unwrap(), b"data");
}
#[test]
fn reject_late_changes() {
    for mode in 0..5 {
        let (t, a, d) = fixture();
        let final_path = d.join("a.b.txt");
        let mut once = false;
        let r = run(vec![a.clone()], &d, |p| {
            if !p.scanning && !once && (mode < 3 || p.bytes > 0) {
                once = true;
                match mode {
                    0 => fs::remove_file(&a).unwrap(),
                    1 => {
                        fs::rename(&a, t.0.join("old")).unwrap();
                        fs::write(&a, b"second").unwrap()
                    }
                    2 | 3 => fs::write(&final_path, b"old").unwrap(),
                    _ => {
                        if let Err(e) = fs::write(&a, b"source changed") {
                            assert_eq!(e.raw_os_error(), Some(32));
                            once = false;
                        }
                    }
                }
            }
            true
        });
        assert!(
            once && r.created.is_empty() && !r.failures.is_empty(),
            "{mode} {r:?}"
        );
        if mode == 2 || mode == 3 {
            assert_eq!(fs::read(&final_path).unwrap(), b"old");
            assert_eq!(fs::read(&a).unwrap(), b"source")
        } else {
            assert!(!final_path.exists())
        }
        if mode == 1 {
            assert_eq!(fs::read(t.0.join("old")).unwrap(), b"source");
            assert_eq!(fs::read(&a).unwrap(), b"second")
        }
        if mode == 4 {
            assert_eq!(fs::read(&a).unwrap(), b"source changed")
        }
        assert!(!fs::read_dir(d).unwrap().any(|e| {
            e.unwrap()
                .path()
                .extension()
                .is_some_and(|s| s == "partial")
        }));
    }
}
#[test]
fn cancel_and_partial() {
    let (t, a, d) = fixture();
    for scan in [true, false] {
        let r = run(vec![a.clone()], &d, |p| {
            if scan { !p.scanning } else { p.bytes == 0 }
        });
        assert!(r.cancelled && r.created.is_empty(), "{r:?}");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0)
    }
    let dir = t.0.join("src");
    fs::create_dir(&dir).unwrap();
    for n in ["x", "y"] {
        fs::write(dir.join(n), b"yes").unwrap()
    }
    let r = run(vec![t.0.join("absent"), dir.clone()], &d, |p| p.done < 2);
    assert_eq!(r.incomplete, 2, "{r:?}");
    assert!(r.cancelled && r.created.len() == 1, "{r:?}");
    assert_eq!(fs::read_dir(d.join("src")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    let r = run(vec![a.clone()], &d, |p| p.done == 0);
    assert!(!r.cancelled && r.created.len() == 1);
    assert_eq!(fs::read(&a).unwrap(), b"source");
}
#[test]
fn boundary() {
    let (t, _, d) = fixture();
    for len in [259, 260] {
        let name = "a".repeat(len - 1 - d.to_str().unwrap().encode_utf16().count());
        let a = t.0.join(&name);
        fs::write(&a, b"safe").unwrap();
        let r = run(vec![a.clone()], &d, |_| true);
        assert_eq!(r.created.len(), usize::from(len == 259), "{r:?}");
        if len == 260 {
            assert!(matches!(r.failures[0].1, Error::Invalid(_)))
        }
        assert_eq!(fs::read(a).unwrap(), b"safe");
    }
}

#[test]
fn junction_and_conflict() {
    let (t, file, d) = fixture();
    let dir = t.0.join("tree");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(t.0.join("outside")).unwrap();
    fs::write(t.0.join("outside/data"), b"safe").unwrap();
    fs::write(dir.join("ok"), b"keep").unwrap();
    assert!(
        Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", r"tree\alias", "outside"])
            .current_dir(&t.0)
            .output()
            .unwrap()
            .status
            .success()
    );
    let r = run(vec![dir.clone()], &d, |_| true);
    assert_eq!(r.failures.len(), 1, "{r:?}");
    assert!(!d.join("tree/alias").exists());
    assert_eq!(fs::read(d.join("tree/ok")).unwrap(), b"keep");
    assert_eq!(fs::read(t.0.join("outside/data")).unwrap(), b"safe");
    let r = copy(
        vec![file.clone(), dir],
        &d,
        &mut Watch(|_: &Progress| true, Choice::Cancel),
    );
    assert!(r.cancelled && r.created.is_empty() && !d.join("a.b.txt").exists());
    assert_eq!(fs::read(file).unwrap(), b"source");
}

#[test]
fn conflict_race_and_paused_cancel() {
    let (t, a, d) = fixture();
    fs::write(d.join("a.b.txt"), b"old").unwrap();
    let next = d.join("a.b - 複製.txt");
    let mut appeared = false;
    let r = run(vec![a.clone()], &d, |p| {
        if !p.scanning && !appeared {
            fs::write(&next, b"other").unwrap();
            appeared = true
        }
        true
    });
    assert!(r.created.is_empty() && r.failures[0].1 == Error::Exists);
    assert_eq!(fs::read(next).unwrap(), b"other");
    let data = vec![12; 8 * 1024 * 1024];
    let big = t.0.join("big");
    fs::write(&big, &data).unwrap();
    let (send, recv) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        let wait = std::sync::Mutex::new(wait);
        let to = &d;
        let src = &big;
        let worker = s.spawn(move || {
            run(vec![src.clone()], to, |p| {
                if p.bytes > 0 {
                    send.send(()).unwrap();
                    return wait.lock().unwrap().recv().unwrap();
                }
                true
            })
        });
        recv.recv_timeout(std::time::Duration::from_secs(15))
            .unwrap();
        resume.send(false).unwrap();
        assert!(worker.join().unwrap().cancelled);
    });
    assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
    assert_eq!(fs::read(d.join("a.b.txt")).unwrap(), b"old");
    assert_eq!(fs::read(a).unwrap(), b"source");
    assert_eq!(fs::read(big).unwrap(), data);
}

#[test]
fn sibling_files() {
    let t = Temp::new();
    let src = t.0.join("src");
    let dest = t.0.join("dest");
    fs::create_dir(&src).unwrap();
    fs::create_dir(&dest).unwrap();
    let count = 4;
    for i in 0..count {
        fs::write(src.join(i.to_string()), i32::to_le_bytes(i)).unwrap()
    }
    let report = run(vec![src.clone()], &dest, |_| true);
    assert_eq!(report.incomplete, 0);
    assert_eq!(report.created.len(), 1);
    for i in 0..count {
        let name = i.to_string();
        assert_eq!(fs::read(src.join(&name)).unwrap(), i.to_le_bytes());
        assert_eq!(
            fs::read(dest.join("src").join(&name)).unwrap(),
            i.to_le_bytes()
        );
    }
}
