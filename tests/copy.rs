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

const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3";
/// 附加在檔名文字之後，不用 join，避免單一字母的檔名被當成磁碟代號。
fn stream(path: &Path, name: &str) -> PathBuf {
    let mut full = path.as_os_str().to_owned();
    full.push(format!(":{name}"));
    full.into()
}
/// 由系統列出全部串流，再逐一讀出原始位元組。
fn streams(path: &Path) -> Vec<(String, i64, Vec<u8>)> {
    use windows::{
        Win32::{
            Foundation::ERROR_HANDLE_EOF,
            Storage::FileSystem::{
                FindClose, FindFirstStreamW, FindNextStreamW, FindStreamInfoStandard,
                WIN32_FIND_STREAM_DATA,
            },
        },
        core::HSTRING,
    };
    let mut found = vec![];
    let mut data = WIN32_FIND_STREAM_DATA::default();
    let out = (&raw mut data).cast();
    // SAFETY: 名稱與輸出結構在列舉期間有效，搜尋控制代碼只關閉一次。
    unsafe {
        let search =
            FindFirstStreamW(&HSTRING::from(path), FindStreamInfoStandard, out, None).unwrap();
        loop {
            let end = data.cStreamName.iter().position(|&u| u == 0).unwrap();
            found.push((
                String::from_utf16(&data.cStreamName[..end]).unwrap(),
                data.StreamSize,
            ));
            if let Err(e) = FindNextStreamW(search, out) {
                assert_eq!(e.code(), ERROR_HANDLE_EOF.to_hresult());
                break;
            }
        }
        FindClose(search).unwrap();
    }
    let mut all: Vec<_> = found
        .into_iter()
        .map(|(name, size)| {
            let mut full = path.as_os_str().to_owned();
            full.push(&name);
            (name, size, fs::read(full).unwrap())
        })
        .collect();
    all.sort();
    all
}
/// 依事先定義的資料組成預期結果，不從來源讀取。
fn expected(main: &[u8], named: &[(&str, &[u8])]) -> Vec<(String, i64, Vec<u8>)> {
    let mut all = vec![("::$DATA".to_owned(), main.len() as i64, main.to_vec())];
    all.extend(
        named
            .iter()
            .map(|(n, d)| (format!(":{n}:$DATA"), d.len() as i64, d.to_vec())),
    );
    all.sort();
    all
}
fn names(dir: &Path) -> Vec<std::ffi::OsString> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect()
}
#[test]
fn downloaded_file_keeps_its_zone() {
    let t = Temp::new();
    let d = t.0.join("to");
    fs::create_dir(&d).unwrap();
    let plain = t.0.join("plain.txt");
    let download = t.0.join("download.txt");
    fs::write(&plain, b"plain").unwrap();
    fs::write(&download, b"content").unwrap();
    fs::write(stream(&download, "Zone.Identifier"), ZONE).unwrap();
    let r = run(vec![plain.clone(), download.clone()], &d, |_| true);
    println!("failures={:?}", r.failures);
    println!("source={:?}", streams(&download));
    println!("dest={:?}", names(&d));
    let marked = expected(b"content", &[("Zone.Identifier", ZONE)]);
    assert_eq!(streams(&d.join("plain.txt")), expected(b"plain", &[]));
    assert_eq!(streams(&download), marked, "來源不變");
    assert!(r.failures.is_empty() && !r.possible_partial, "{r:?}");
    assert_eq!(r.created.len(), 2);
    assert_eq!(streams(&d.join("download.txt")), marked);
    assert_eq!(names(&d).len(), 2);
}
/// 含空串流、中文名稱、二進位，以及超過多個區塊的串流。
fn many() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("Zone.Identifier", ZONE.to_vec()),
        ("空的", vec![]),
        ("中文📎", (0..=255).collect()),
        (
            "large",
            (0..3 * 1024 * 1024 + 7).map(|i| (i % 251) as u8).collect(),
        ),
    ]
}
fn write_streams(path: &Path, main: &[u8], named: &[(&'static str, Vec<u8>)]) {
    fs::write(path, main).unwrap();
    for (name, data) in named {
        fs::write(stream(path, name), data).unwrap();
    }
}
fn expect(main: &[u8], named: &[(&'static str, Vec<u8>)]) -> Vec<(String, i64, Vec<u8>)> {
    let named: Vec<_> = named.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    expected(main, &named)
}
fn set_readonly(path: &Path, on: bool) {
    let mut p = fs::metadata(path).unwrap().permissions();
    p.set_readonly(on);
    fs::set_permissions(path, p).unwrap();
}
#[test]
fn named_streams_in_files_and_folders() {
    let t = Temp::new();
    let d = t.0.join("to");
    let folder = t.0.join("資料夾");
    let inner = folder.join("內層");
    fs::create_dir(&d).unwrap();
    fs::create_dir_all(&inner).unwrap();
    let all = many();
    let zone = all[..1].to_vec();
    let empty = t.0.join("空主檔");
    let locked = folder.join("唯讀.bin");
    write_streams(&empty, b"", &zone);
    write_streams(&locked, b"main", &all);
    write_streams(&inner.join("a"), b"deep", &zone);
    fs::write(inner.join("無串流"), b"plain").unwrap();
    set_readonly(&locked, true);
    let time = fs::metadata(&locked).unwrap().modified().unwrap();
    let r = run(vec![empty.clone(), folder.clone()], &d, |_| true);
    assert!(r.failures.is_empty() && !r.possible_partial, "{r:?}");
    assert_eq!((r.created.len(), r.incomplete), (2, 0));
    let copied = d.join("資料夾");
    for (from, to, want) in [
        (empty, d.join("空主檔"), expect(b"", &zone)),
        (
            locked.clone(),
            copied.join("唯讀.bin"),
            expect(b"main", &all),
        ),
        (
            inner.join("a"),
            copied.join("內層/a"),
            expect(b"deep", &zone),
        ),
        (
            inner.join("無串流"),
            copied.join("內層/無串流"),
            expect(b"plain", &[]),
        ),
    ] {
        assert!(streams(&from) == want, "來源 {from:?}");
        assert!(streams(&to) == want, "目的 {to:?}");
    }
    let m = fs::metadata(copied.join("唯讀.bin")).unwrap();
    assert!(m.permissions().readonly() && m.modified().unwrap() == time);
    assert_eq!(names(&copied).len(), 2);
    assert_eq!(names(&copied.join("內層")).len(), 2);
    for p in [locked, copied.join("唯讀.bin")] {
        set_readonly(&p, false);
    }
}
#[test]
fn named_streams_never_overwrite() {
    let t = Temp::new();
    let d = t.0.join("to");
    fs::create_dir(&d).unwrap();
    let a = t.0.join("file.txt");
    let zone = many()[..1].to_vec();
    let old = vec![("old", b"keep".to_vec())];
    write_streams(&a, b"new", &zone);
    write_streams(&d.join("file.txt"), b"existing", &old);
    let r = copy(
        vec![a.clone()],
        &d,
        &mut Watch(|_: &Progress| true, Choice::Skip),
    );
    assert!(r.created.is_empty());
    assert_eq!(names(&d).len(), 1);
    let r = run(vec![a.clone()], &d, |_| true);
    assert!(r.failures.is_empty(), "{r:?}");
    assert_eq!(streams(&d.join("file.txt")), expect(b"existing", &old));
    assert_eq!(streams(&d.join("file - 複製.txt")), expect(b"new", &zone));
    assert_eq!(streams(&a), expect(b"new", &zone));
}
/// 在每一個回呼點取消，都不能留下暫存檔或不完整的複本。
#[test]
fn cancel_with_named_streams() {
    let t = Temp::new();
    let a = t.0.join("file.txt");
    let all = many();
    write_streams(&a, b"main", &all);
    let want = expect(b"main", &all);
    let mut cancelled = 0;
    for stop in 0.. {
        let d = t.0.join(format!("to{stop}"));
        fs::create_dir(&d).unwrap();
        let mut left = stop;
        let r = run(vec![a.clone()], &d, |_| {
            left -= 1;
            left >= 0
        });
        assert!(streams(&a) == want);
        if !r.cancelled {
            assert!(r.failures.is_empty(), "{r:?}");
            assert!(streams(&d.join("file.txt")) == want);
            break;
        }
        assert!(r.created.is_empty() && !r.possible_partial, "{stop} {r:?}");
        assert!(names(&d).is_empty(), "{stop}");
        cancelled += 1;
    }
    // 五個串流都至少經過開始與結束。
    assert!(cancelled >= 10, "{cancelled}");
}
/// 在每一個回呼點嘗試移開暫存檔，並在原位置放入別人的檔案。
#[test]
fn a_replaced_partial_is_never_accepted_or_deleted() {
    let t = Temp::new();
    let a = t.0.join("file.txt");
    let zone = many()[..2].to_vec();
    write_streams(&a, b"main", &zone);
    let want = expect(b"main", &zone);
    let (mut replaced, mut refused) = (0, 0);
    for cancel in [false, true] {
        for at in 0.. {
            let d = t.0.join(format!("to{cancel}{at}"));
            let aside = t.0.join(format!("aside{cancel}{at}"));
            fs::create_dir(&d).unwrap();
            let mut calls = 0;
            let mut swapped = None;
            let r = run(vec![a.clone()], &d, |_| {
                calls += 1;
                if calls != at + 1 {
                    return true;
                }
                let Some(name) = names(&d).pop() else {
                    return true;
                };
                let partial = d.join(name);
                match fs::rename(&partial, &aside) {
                    Ok(()) => {
                        fs::write(&partial, b"someone else").unwrap();
                        swapped = Some(partial);
                    }
                    Err(e) => {
                        assert!(matches!(e.raw_os_error(), Some(5 | 32)), "{e}");
                        refused += 1;
                    }
                }
                !cancel
            });
            assert!(streams(&a) == want, "來源不變");
            if let Some(partial) = swapped {
                replaced += 1;
                assert!(r.created.is_empty(), "{cancel} {at} {r:?}");
                assert_eq!(fs::read(partial).unwrap(), b"someone else");
                assert!(r.possible_partial, "{cancel} {at} {r:?}");
            } else if r.created.len() == 1 {
                assert!(streams(&d.join("file.txt")) == want);
            } else {
                assert!(r.cancelled && names(&d).is_empty(), "{r:?}");
            }
            if calls <= at {
                break;
            }
        }
    }
    println!("replaced={replaced} refused={refused}");
    assert!(replaced + refused > 0);
}

/// 資料夾沒有主內容，沒有具名串流時系統直接回報列舉結束。
fn folder_streams(dir: &Path) -> Vec<(String, i64, Vec<u8>)> {
    use windows::{
        Win32::{
            Foundation::ERROR_HANDLE_EOF,
            Storage::FileSystem::{
                FindClose, FindFirstStreamW, FindStreamInfoStandard, WIN32_FIND_STREAM_DATA,
            },
        },
        core::HSTRING,
    };
    let mut data = WIN32_FIND_STREAM_DATA::default();
    // SAFETY: 名稱與輸出結構在呼叫期間有效，搜尋控制代碼只關閉一次。
    match unsafe {
        FindFirstStreamW(
            &HSTRING::from(dir),
            FindStreamInfoStandard,
            (&raw mut data).cast(),
            None,
        )
    } {
        Err(e) => {
            assert_eq!(e.code(), ERROR_HANDLE_EOF.to_hresult());
            vec![]
        }
        Ok(search) => {
            unsafe { FindClose(search) }.unwrap();
            streams(dir)
        }
    }
}
/// 整棵樹的相對路徑、主內容與全部串流，含頂層資料夾本身。
type Tree = std::collections::BTreeMap<PathBuf, (bool, Vec<(String, i64, Vec<u8>)>)>;
fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, path: &Path, all: &mut Tree) {
        let rel = path.strip_prefix(root).unwrap().to_owned();
        if path.is_dir() {
            all.insert(rel, (true, folder_streams(path)));
            for e in fs::read_dir(path).unwrap() {
                walk(root, &e.unwrap().path(), all)
            }
        } else {
            all.insert(rel, (false, streams(path)));
        }
    }
    let mut all = Tree::new();
    walk(root, root, &mut all);
    all
}
/// 含檔案串流、空資料夾與多層資料夾，所有資料夾都沒有串流。
fn plain_tree(root: &Path) {
    fs::create_dir_all(root.join("子/深層")).unwrap();
    fs::create_dir(root.join("空")).unwrap();
    fs::write(root.join("a.txt"), b"first").unwrap();
    write_streams(&root.join("子/深層/下載.txt"), b"deep", &many()[..3]);
}
const FOLDER_DATA: &str = "資料夾帶有附加資料，已略過並保留來源";
fn full(path: &Path) -> PathBuf {
    let mut p = std::ffi::OsString::from(r"\\?\");
    p.push(path);
    p.into()
}

#[test]
fn folder_streams_are_refused_before_writing() {
    let data: [(&str, &[u8]); 3] = [("note", b"folder"), ("空的", b""), ("中文📎", &[0, 255, 7])];
    for (i, sub) in ["", "子", "子/深層", "空"].into_iter().enumerate() {
        for (name, bytes) in data {
            let (t, file, d) = fixture();
            let (bad, good) = (t.0.join("帶附加資料"), t.0.join("正常"));
            plain_tree(&bad);
            plain_tree(&good);
            let marked: PathBuf = sub
                .split('/')
                .filter(|s| !s.is_empty())
                .fold(bad.clone(), |p, s| p.join(s));
            fs::write(stream(&marked, name), bytes).unwrap();
            assert_eq!(
                folder_streams(&marked),
                [(format!(":{name}:$DATA"), bytes.len() as i64, bytes.to_vec())],
                "資料夾確實帶有串流"
            );
            let before = (tree(&bad), tree(&good));
            let r = run(vec![bad.clone(), good.clone(), file.clone()], &d, |_| true);
            println!("{sub:?} {name}: 目的={:?} {r:?}", names(&d));
            assert_eq!((tree(&bad), tree(&good)), before, "來源不變 {i}");
            assert!(!d.join("帶附加資料").exists(), "{sub:?} {name}");
            assert_eq!(r.failures.len(), 1, "{r:?}");
            assert_eq!(r.failures[0].0, full(&marked));
            assert_eq!(r.failures[0].1.to_string(), FOLDER_DATA);
            assert_eq!((r.created.len(), r.incomplete), (2, 1), "{r:?}");
            assert!(!r.cancelled && !r.possible_partial);
            assert_eq!(tree(&d.join("正常")), before.1, "其他項目完整複製");
            assert_eq!(names(&d).len(), 2);
        }
    }
}

/// 盤點之後才出現的串流。建立複本前發現時整項拒絕，複製途中發現時不得回報完整成功。
#[test]
fn late_folder_streams_are_reported() {
    for (moment, sub) in [(0, ""), (0, "空"), (1, ""), (1, "空")] {
        let (t, file, d) = fixture();
        let bad = t.0.join("樹");
        plain_tree(&bad);
        let marked = if sub.is_empty() {
            bad.clone()
        } else {
            bad.join(sub)
        };
        let mut once = false;
        let r = run(vec![bad.clone(), file.clone()], &d, |p| {
            // 第二種時點以頂層資料夾已建立為準，此時還沒有處理任何子項目。
            if !p.scanning && p.done == moment && !once {
                once = true;
                fs::write(stream(&marked, "late"), b"new").unwrap();
            }
            true
        });
        println!("{moment} {sub:?}: 目的={:?} {r:?}", names(&d));
        assert!(once);
        assert_eq!(
            folder_streams(&marked),
            [(":late:$DATA".into(), 3, b"new".to_vec())]
        );
        assert_eq!(fs::read(bad.join("a.txt")).unwrap(), b"first");
        assert_eq!(r.failures.len(), 1, "{r:?}");
        assert_eq!(r.failures[0].0, full(&marked));
        assert!(r.incomplete > 0);
        assert_eq!(d.join("樹").exists(), moment == 1);
        assert_eq!(r.created.len(), 1 + moment, "{r:?}");
        assert_eq!(fs::read(d.join("a.b.txt")).unwrap(), b"source");
        let expected = if moment == 1 && sub.is_empty() {
            "複製期間資料夾出現附加資料，複本不含這些資料"
        } else {
            FOLDER_DATA
        };
        assert_eq!(r.failures[0].1.to_string(), expected);
        // 尚未開始寫入的子資料夾不建立，其餘內容照常完成。
        if moment == 1 {
            assert_eq!(d.join("樹/空").exists(), sub.is_empty());
            assert_eq!(fs::read(d.join("樹/a.txt")).unwrap(), b"first");
        }
    }
}
#[test]
fn refused_folder_leaves_names_and_cancel_alone() {
    let (t, file, d) = fixture();
    let (bad, good) = (t.0.join("一/樹"), t.0.join("二/樹"));
    plain_tree(&bad);
    plain_tree(&good);
    fs::write(stream(&bad.join("空"), "note"), b"x").unwrap();
    // 同一棵樹內的一般失敗不得蓋過真正的拒絕原因。
    assert!(
        Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", r"一\樹\0", r"二\樹"])
            .current_dir(&t.0)
            .output()
            .unwrap()
            .status
            .success()
    );
    let r = run(vec![bad.clone(), good.clone()], &d, |_| true);
    assert_eq!(r.failures.len(), 1, "{r:?}");
    assert_eq!(r.failures[0].1.to_string(), FOLDER_DATA);
    assert_eq!((r.created.len(), r.incomplete), (1, 1));
    assert_eq!(r.created[0].path, d.join("樹"), "被拒絕的項目不佔用名稱");
    assert_eq!(tree(&d.join("樹")), tree(&good));
    // 目的已有同名項目時照舊詢問，被拒絕的項目不影響既有內容。
    let before = tree(&d);
    let r = run(vec![bad.clone()], &d, |_| true);
    assert_eq!((r.created.len(), r.failures.len()), (0, 1), "{r:?}");
    let r = copy(
        vec![bad.clone()],
        &d,
        &mut Watch(|_: &Progress| true, Choice::Skip),
    );
    assert_eq!(r.failures[0].1.to_string(), "同名，已略過");
    let r = copy(
        vec![file, bad],
        &d,
        &mut Watch(|p: &Progress| p.count == 0, Choice::Keep),
    );
    assert!(
        r.cancelled && r.created.is_empty() && r.failures.is_empty(),
        "{r:?}"
    );
    assert_eq!(tree(&d), before);
}
