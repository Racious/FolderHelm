//! 全部使用系統暫存目錄內自建的資料。兩端位於同一個真實 NTFS 磁碟區，
//! 「不同磁碟區」以 `Qualified::simulated` 模擬，其餘讀寫皆為實際檔案。
use super::*;
use std::{cell::RefCell, collections::BTreeMap, process::Command, sync::mpsc, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Fault {
    Flush,
    Read,
    Short,
    Cloud,
    /// 最後確認時無法再取得控制代碼。
    Exhausted,
}
thread_local! {
    static FAULT: RefCell<Option<(Fault, String)>> = const { RefCell::new(None) };
}
/// 名稱以指定文字結尾的項目才會觸發。
pub(super) fn fault(path: &Path, kind: Fault) -> bool {
    FAULT.with_borrow(|f| {
        f.as_ref()
            .is_some_and(|(k, name)| *k == kind && path.to_string_lossy().ends_with(name.as_str()))
    })
}
fn with_fault<T>(kind: Fault, name: &str, run: impl FnOnce() -> T) -> T {
    FAULT.set(Some((kind, name.into())));
    let result = run();
    FAULT.set(None);
    result
}

/// 走到這裡代表測試會動到回收筒，直接失敗。
struct NoBin;
impl Recycler for NoBin {
    fn check_size(&self, _: &Item, _: u64) -> Result<()> {
        unreachable!()
    }
    fn inspect(&self, _: &Path, _: bool) -> Result<Item> {
        unreachable!()
    }
    fn notify(&self) {
        unreachable!()
    }
    fn recycle_checked(&self, _: &Item, _: &mut dyn FnMut(&File) -> Result<()>) -> Result<Receipt> {
        unreachable!()
    }
    fn restore(&self, _: &Receipt) -> Result<Item> {
        unreachable!()
    }
}

struct Go<F>(F);
impl<F: FnMut(&Progress) -> bool> Monitor for Go<F> {
    fn proceed(&mut self, p: &Progress) -> bool {
        (self.0)(p)
    }
    fn conflict(&mut self, _: &Path) -> Choice {
        Choice::Skip
    }
}

struct Case(PathBuf);
impl Case {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "folderhelm-verify-{:032x}",
            GUID::new().unwrap().to_u128()
        ));
        for dir in ["from", "to"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        Self(root)
    }
    fn from(&self, p: &str) -> PathBuf {
        self.0.join("from").join(p)
    }
    fn to(&self, p: &str) -> PathBuf {
        self.0.join("to").join(p)
    }
    /// 使用正式的盤點與寫入流程，停在回收來源之前。
    fn copy_with(&self, name: &str, proceed: impl FnMut(&Progress) -> bool) -> Result<Copied> {
        let mut go = Go(proceed);
        let mut work = Work {
            bin: Some(&NoBin),
            same_volume: |_, _| false,
            moving: true,
            monitor: &mut go,
            progress: Progress {
                scanning: true,
                ..Default::default()
            },
            report: Report::default(),
            stop: false,
            success: 0,
            problem: None,
            space: None,
            full: false,
        };
        let dest = local(&self.0.join("to"))?;
        let held = parents(&dest)?;
        let plans = work.plan(vec![self.from(name)], &dest, &held)?;
        let (mut node, to) = plans.into_iter().next().ok_or(UNFINISHED)?;
        work.progress.scanning = false;
        let prior = work.report.failures.len();
        if let Err(e) = work.write(&mut node, &to, Some(&mut SourceParents::default())) {
            work.write_failure(&node.path, &to, e);
        }
        let stop = work.stop;
        Copied::accept(&node, &to, &work.report, prior, stop)
    }
    fn copy(&self, name: &str) -> Copied {
        self.copy_with(name, |_| true).unwrap()
    }
    /// 現有的複製流程會拒絕帶具名串流的檔案，因此複製後才在兩端各自寫入真實串流，
    /// 並保留修改時間，等同完整複製後的狀態。
    fn streams(&self, name: &str, stream: &str, data: &[u8]) {
        for path in [self.from(name), self.to(name)] {
            keeping_time(&path, || fs::write(ads(&path, stream), data).unwrap());
        }
    }
    fn volumes(&self) -> Qualified {
        let dir = |p| open(&self.0.join(p), 0).unwrap();
        Qualified::simulated(&dir("from"), &dir("to"))
    }
    /// 只取證據，隨即釋放保護。
    fn verify(&self, copied: &Copied) -> Located<Evidence> {
        verify(copied, &self.volumes(), &mut |_| true).map(|(evidence, _)| evidence)
    }
    fn refused(&self, copied: &Copied) -> Error {
        self.verify(copied).unwrap_err().1
    }
    /// 兩端全部項目的內容、串流、屬性與修改時間。
    fn picture(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, all: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for e in fs::read_dir(dir).unwrap() {
                let path = e.unwrap().path();
                let m = fs::symlink_metadata(&path).unwrap();
                let mut seen = m.file_attributes().to_le_bytes().to_vec();
                seen.extend(m.last_write_time().to_le_bytes());
                let file = open(&path, 0).unwrap();
                for (name, _) in list_streams(&file).unwrap() {
                    seen.extend(name.to_string_lossy().as_bytes());
                    seen.extend(fs::read(stream_path(&path, &name)).unwrap());
                }
                if m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
                    walk(&path, all);
                }
                all.insert(path, seen);
            }
        }
        let mut all = BTreeMap::new();
        walk(&self.0, &mut all);
        all
    }
}
impl Drop for Case {
    fn drop(&mut self) {
        let result = fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            result.unwrap()
        }
    }
}

fn set_attrs(path: &Path, attrs: FILE_FLAGS_AND_ATTRIBUTES) {
    unsafe { SetFileAttributesW(&HSTRING::from(path), attrs) }.unwrap()
}
/// 執行變更後把修改時間改回原值。
fn keeping_time(path: &Path, change: impl FnOnce()) {
    let time = fs::metadata(path).unwrap().modified().unwrap();
    change();
    let f = OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(time).unwrap();
    drop(f);
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), time);
}
fn flip(path: &Path, at: usize) {
    keeping_time(path, || {
        let mut data = fs::read(path).unwrap();
        data[at] ^= 1;
        let f = OpenOptions::new().write(true).open(path).unwrap();
        assert_eq!(f.seek_write(&data[at..=at], at as u64).unwrap(), 1);
    })
}
/// 不能用 `join("a:s")`，單一字母加冒號會被當成磁碟代號而離開測試資料夾。
fn ads(path: &Path, name: &str) -> PathBuf {
    stream_path(path, &format!(":{name}").into())
}
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}
fn junction(link: &Path, to: &Path) {
    let out = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([link, to])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// 空檔、唯讀、隱藏、中文與表情、多層、空目錄、非磁區倍數、具名串流。
fn sample(case: &Case) -> Copied {
    let root = case.from("項目📁");
    fs::create_dir_all(root.join("第一層").join("第二層")).unwrap();
    fs::create_dir(root.join("空目錄")).unwrap();
    for (name, len) in [
        ("空檔.txt", 0),
        ("一位元組", 1),
        ("磁區減一", 511),
        ("磁區加一", 4097),
        ("剛好一段", CHUNK),
        ("跨段🎉.bin", CHUNK * 2 + 777),
    ] {
        fs::write(root.join(name), pattern(len)).unwrap();
    }
    let deep = root.join("第一層").join("第二層").join("深處.txt");
    fs::write(&deep, pattern(9000)).unwrap();
    fs::write(root.join("唯讀隱藏"), "內容").unwrap();
    fs::write(root.join("帶串流"), "內容").unwrap();
    set_attrs(&root.join("空目錄"), FILE_ATTRIBUTE_HIDDEN);
    set_attrs(
        &root.join("唯讀隱藏"),
        FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN,
    );
    let copied = case.copy("項目📁");
    for (name, stream, data) in [
        ("空檔.txt", "空串流", vec![]),
        ("帶串流", "Zone.Identifier", pattern(26)),
        ("帶串流", "大串流", pattern(CHUNK + 5)),
        ("跨段🎉.bin", "Zone.Identifier", b"[ZoneTransfer]".to_vec()),
    ] {
        case.streams(&format!(r"項目📁\{name}"), stream, &data);
    }
    // 帶串流的檔案同樣要能唯讀。
    for path in [case.from(r"項目📁\帶串流"), case.to(r"項目📁\帶串流")] {
        set_attrs(&path, FILE_ATTRIBUTE_READONLY);
    }
    copied
}

#[test]
fn matching_tree_yields_evidence() {
    let case = Case::new();
    let copied = sample(&case);
    let before = case.picture();
    let mut seen: Vec<Status> = vec![];
    let (evidence, protection) = verify(&copied, &case.volumes(), &mut |s| {
        seen.push(s.clone());
        true
    })
    .unwrap();
    assert_eq!(case.picture(), before, "內容、屬性與修改時間都不變");

    let expected = (1 + 511 + 4097 + CHUNK + CHUNK * 2 + 777 + 9000 + "內容".len() * 2) as u64
        + (26 + CHUNK + 5 + 14) as u64;
    let last = seen.last().unwrap();
    assert_eq!((last.bytes, last.total), (expected, expected));
    assert_eq!(last.confirmed, expected);
    assert_eq!(last.count, 9);
    for stage in [Stage::Flushing, Stage::Comparing, Stage::Confirming] {
        assert!(seen.iter().any(|s| s.stage == stage));
    }
    assert!(seen.windows(2).all(|w| w[0].bytes <= w[1].bytes));
    // 全部寫入磁碟之後才開始比對。
    let first = seen.iter().position(|s| s.stage == Stage::Comparing);
    let flushed = seen.iter().rposition(|s| s.stage == Stage::Flushing);
    assert!(flushed < first);

    let children = evidence.root.children.as_ref().unwrap();
    let (_, hidden) = children.iter().find(|(n, _)| n == "帶串流").unwrap();
    let names: Vec<_> = hidden
        .streams
        .iter()
        .map(|(n, s)| (n.to_str().unwrap(), *s))
        .collect();
    assert_eq!(
        names,
        [
            ("::$DATA", 6),
            (":Zone.Identifier:$DATA", 26),
            (":大串流:$DATA", CHUNK as u64 + 5)
        ]
    );
    // 仍持有保護時也能重驗。
    drop(evidence.recheck(&mut |_| true).unwrap());
    drop(protection);
    drop(evidence.recheck(&mut |_| true).unwrap());
}

#[test]
fn single_file_and_empty_folder() {
    let case = Case::new();
    fs::write(case.from("單檔.txt"), "abc").unwrap();
    fs::create_dir(case.from("空")).unwrap();
    for name in ["單檔.txt", "空"] {
        let copied = case.copy(name);
        let evidence = case.verify(&copied).unwrap();
        drop(evidence.recheck(&mut |_| true).unwrap());
    }
}

#[test]
fn one_changed_byte_with_restored_time_is_found() {
    for len in [1, 4097, CHUNK + 777] {
        for at in [0, len - 1] {
            for change_source in [false, true] {
                let case = Case::new();
                fs::write(case.from("a"), pattern(len)).unwrap();
                let copied = case.copy("a");
                let path = if change_source {
                    case.from("a")
                } else {
                    case.to("a")
                };
                flip(&path, at);
                let before = case.picture();
                assert_eq!(case.refused(&copied), CONTENT, "{len} {at} {change_source}");
                assert_eq!(case.picture(), before);
            }
        }
    }
}

#[test]
fn stream_differences_are_found() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 5] = [
        ("缺漏", |p| {
            fs::remove_file(ads(p, "Zone.Identifier")).unwrap()
        }),
        ("內容", |p| {
            fs::write(ads(p, "Zone.Identifier"), "ZoneId=4").unwrap()
        }),
        ("大小", |p| {
            fs::write(ads(p, "Zone.Identifier"), "ZoneId").unwrap()
        }),
        ("多出", |p| fs::write(ads(p, "extra"), "").unwrap()),
        ("名稱", |p| {
            fs::remove_file(ads(p, "Zone.Identifier")).unwrap();
            fs::write(ads(p, "Zone.Identifie2"), "ZoneId=3").unwrap();
        }),
    ];
    for (what, change) in changes {
        for side in ["from", "to"] {
            let case = Case::new();
            fs::write(case.from("a"), "main").unwrap();
            let copied = case.copy("a");
            case.streams("a", "Zone.Identifier", b"ZoneId=3");
            let path = case.0.join(side).join("a");
            keeping_time(&path, || change(&path));
            assert_eq!(case.refused(&copied), STREAMS, "{what} {side}");
        }
    }
}

#[test]
fn folder_streams_and_listing_are_refused() {
    type Change = fn(&Path);
    let changes: [(Error, Change); 6] = [
        (FOLDER_DATA, |d| fs::write(ads(d, "note"), "x").unwrap()),
        (FOLDER_DATA, |d| {
            fs::write(ads(&d.join("sub"), "note"), "").unwrap()
        }),
        (LISTING, |d| fs::write(d.join("new"), "").unwrap()),
        (LISTING, |d| fs::remove_file(d.join("a")).unwrap()),
        (LISTING, |d| fs::rename(d.join("a"), d.join("A")).unwrap()),
        (Error::Changed, |d| {
            fs::remove_file(d.join("a")).unwrap();
            fs::create_dir(d.join("a")).unwrap();
        }),
    ];
    for (i, (expected, change)) in changes.into_iter().enumerate() {
        for side in ["from", "to"] {
            let case = Case::new();
            fs::create_dir_all(case.from("d").join("sub")).unwrap();
            fs::write(case.from("d").join("a"), "x").unwrap();
            let copied = case.copy("d");
            change(&case.0.join(side).join("d"));
            assert_eq!(case.refused(&copied), expected, "{i} {side}");
        }
    }
    // 複製前就有的資料夾串流不會被複製，同樣拒絕。
    // 正式流程會更早拒絕，這裡略過該檢查，單獨確認這一層仍會攔下。
    let case = Case::new();
    fs::create_dir(case.from("d")).unwrap();
    fs::write(ads(&case.from("d"), "note"), "x").unwrap();
    let copied = probe(|_, _| Answer::Empty, || case.copy("d"));
    assert_eq!(case.refused(&copied), FOLDER_DATA);
    // 不略過時，正式流程不交出複本，也不在目的建立資料夾。
    let case = Case::new();
    fs::create_dir(case.from("d")).unwrap();
    fs::write(ads(&case.from("d"), "note"), "x").unwrap();
    assert_eq!(case.copy_with("d", |_| true).err(), Some(UNFINISHED));
    assert!(!case.to("d").exists());
    assert_eq!(fs::read(ads(&case.from("d"), "note")).unwrap(), b"x");
}

#[test]
fn folder_data_is_never_assumed_absent() {
    let named = |names: &[(&str, u64)]| {
        Listed::Streams(names.iter().map(|(n, s)| ((*n).into(), *s)).collect())
    };
    // 名單可信時以名單為準，不受磁碟旗標影響。
    for supported in [Some(true), Some(false), None] {
        for (listed, found) in [
            (named(&[]), false),
            (named(&[(MAIN, 0)]), false),
            (named(&[(MAIN, 1)]), true),
            (named(&[(":a:$DATA", 0)]), true),
            (named(&[(MAIN, 0), (":中📎:$DATA", 9)]), true),
        ] {
            assert_eq!(has_data(listed, || supported), Ok(found));
        }
        // 查詢失敗而沒有名單時，只接受磁碟明確表示不支援。
        for error in [Error::Denied, Error::Unconfirmed] {
            let expected = if supported == Some(false) {
                Ok(false)
            } else {
                Err(UNKNOWN_DATA)
            };
            assert_eq!(has_data(Listed::Failed(error), || supported), expected);
        }
        // 有名單卻不可信時，磁碟是否支援都無法確認。
        for bad in [
            Listed::Broken(Error::Unconfirmed),
            named(&[("", 0)]),
            named(&[(":a", 0)]),
            named(&[(":a:$DATA", 0), ("a:$DATA", 0)]),
        ] {
            assert_eq!(has_data(bad, || supported), Err(UNKNOWN_DATA));
        }
    }
    // 真實 NTFS 資料夾回報支援，而且沒有串流時是可信的空名單。
    let case = Case::new();
    let dir = open(&case.0, 0).unwrap();
    assert_eq!(named_streams(&dir), Some(true));
    assert_eq!(query_streams(&dir), Listed::Streams(vec![]));
    // 空裝置不是檔案，系統真的無法列舉，屬於沒有名單。
    let device = File::open("NUL").unwrap();
    let answer = query_streams(&device);
    assert!(matches!(answer, Listed::Failed(_)), "{answer:?}");
    // 系統表示還有更多內容時，不得歸為沒有名單。
    use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA};
    assert!(matches!(
        unanswered(ERROR_MORE_DATA.into()),
        Listed::Broken(_)
    ));
    assert!(matches!(
        unanswered(ERROR_INVALID_PARAMETER.into()),
        Listed::Failed(_)
    ));
}

#[test]
fn incomplete_copies_are_not_accepted() {
    let unfinished = |r: Result<Copied>| assert_eq!(r.err(), Some(UNFINISHED));
    // 內部連接點被略過，指向的內容不變。
    let case = Case::new();
    let outside = case.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "keep").unwrap();
    fs::create_dir(case.from("d")).unwrap();
    junction(&case.from("d").join("link"), &outside);
    unfinished(case.copy_with("d", |_| true));
    fs::remove_dir(case.from("d").join("link")).unwrap();
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");

    // 單一檔案使用中。
    let case = Case::new();
    fs::create_dir(case.from("d")).unwrap();
    fs::write(case.from("d").join("a"), "a").unwrap();
    fs::write(case.from("d").join("b"), "b").unwrap();
    let busy = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(case.from("d").join("b"));
    unfinished(case.copy_with("d", |_| true));
    drop(busy);

    // 帶有離線屬性，視為僅存於雲端。
    set_attrs(&case.from("d").join("b"), FILE_ATTRIBUTE_OFFLINE);
    fs::remove_dir_all(case.to("d")).unwrap();
    unfinished(case.copy_with("d", |_| true));
    set_attrs(&case.from("d").join("b"), FILE_ATTRIBUTE_NORMAL);

    // 同名略過，以及寫入途中取消。
    unfinished(case.copy_with("d", |_| true));
    fs::remove_dir_all(case.to("d")).unwrap();
    unfinished(case.copy_with("d", |p| p.scanning || p.done < 2));
}

#[test]
fn redirected_or_remote_items_are_refused() {
    for side in ["from", "to"] {
        let case = Case::new();
        fs::create_dir_all(case.from("d").join("sub")).unwrap();
        fs::write(case.from("d").join("a"), "x").unwrap();
        let copied = case.copy("d");
        let dir = case.0.join(side).join("d");
        let outside = case.0.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::remove_dir(dir.join("sub")).unwrap();
        junction(&dir.join("sub"), &outside);
        assert_eq!(case.refused(&copied), Error::Link);
        fs::remove_dir(dir.join("sub")).unwrap();
    }
    let case = Case::new();
    fs::write(case.from("a"), "x").unwrap();
    let copied = case.copy("a");
    for side in ["from", "to"] {
        let name = format!(r"{side}\a");
        assert_eq!(
            with_fault(Fault::Cloud, &name, || case.refused(&copied)),
            REMOTE
        );
        // 實際設定離線屬性。
        let path = case.0.join(side).join("a");
        set_attrs(&path, FILE_ATTRIBUTE_OFFLINE);
        assert_eq!(case.refused(&copied), REMOTE);
        set_attrs(&path, FILE_ATTRIBUTE_NORMAL);
    }
    case.verify(&copied).unwrap();
}

#[test]
fn flush_and_read_failures_are_refused() {
    let case = Case::new();
    fs::write(case.from("a"), pattern(CHUNK + 9)).unwrap();
    let copied = case.copy("a");
    case.streams("a", "s", b"stream");
    set_attrs(&case.to("a"), FILE_ATTRIBUTE_READONLY);
    let before = case.picture();
    let names = [r"from\a", r"to\a", r"from\a:s:$DATA", r"to\a:s:$DATA"];
    for name in names {
        for kind in [Fault::Flush, Fault::Read, Fault::Short] {
            let result = with_fault(kind, name, || case.verify(&copied));
            if kind == Fault::Flush && name.starts_with("from") {
                // 來源不需要寫入磁碟，因此不會觸發。
                result.unwrap();
                continue;
            }
            let (path, error) = result.unwrap_err();
            assert_eq!(error == SHORT, kind == Fault::Short, "{kind:?} {name}");
            assert_eq!(path.file_name().unwrap(), "a");
            assert_eq!(case.picture(), before, "{kind:?} {name}");
        }
    }
    // 清除唯讀後無法取得寫入權，屬性仍須還原。
    let reader = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(case.to("a"));
    assert_eq!(case.refused(&copied), Error::Busy);
    assert_eq!(case.picture(), before);
    drop(reader);
    case.verify(&copied).unwrap();
}

#[test]
fn cancel_at_every_step_yields_nothing() {
    let case = Case::new();
    fs::create_dir(case.from("d")).unwrap();
    fs::write(case.from("d").join("a"), pattern(CHUNK * 2 + 1)).unwrap();
    fs::write(case.from("d").join("b"), "b").unwrap();
    let copied = case.copy("d");
    let before = case.picture();
    let mut stages = vec![];
    for limit in 0.. {
        let mut left = limit;
        let mut last = None;
        let result = verify(&copied, &case.volumes(), &mut |s| {
            last = Some(s.stage);
            left -= 1;
            left >= 0
        });
        assert_eq!(case.picture(), before);
        match result {
            Ok(_) => break,
            Err((_, e)) => assert_eq!(e, CANCEL),
        }
        stages.push(last.unwrap());
    }
    for stage in [Stage::Flushing, Stage::Comparing, Stage::Confirming] {
        assert!(stages.contains(&stage));
    }
}

#[test]
fn paused_comparison_keeps_the_files_locked_and_resumes() {
    let case = Case::new();
    fs::write(case.from("a"), pattern(CHUNK * 2)).unwrap();
    let copied = case.copy("a");
    case.streams("a", "s", b"s");
    let (paused, wait) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    std::thread::scope(|scope| {
        let paths = [case.from("a"), case.to("a")];
        scope.spawn(move || {
            wait.recv_timeout(Duration::from_secs(30)).unwrap();
            for path in paths {
                for p in [path.clone(), ads(&path, "s")] {
                    let e = OpenOptions::new().write(true).open(p).unwrap_err();
                    assert_eq!(e.raw_os_error(), Some(32));
                }
                assert!(fs::remove_file(&path).is_err());
                assert!(fs::rename(&path, path.with_file_name("b")).is_err());
            }
            resume.send(()).unwrap();
        });
        let mut once = true;
        let result = verify(&copied, &case.volumes(), &mut |s| {
            if once && s.bytes > 0 {
                once = false;
                paused.send(()).unwrap();
                resumed.recv_timeout(Duration::from_secs(30)).unwrap();
            }
            true
        });
        drop(result.unwrap());
        assert!(!once);
    });
}

#[test]
fn changes_after_comparison_are_found() {
    type Change = fn(&Path);
    // a 已比對並釋放，輪到 z 時才變動 a。
    let changes: [(Error, Change); 5] = [
        (Error::Changed, |d| flip(&d.join("a"), 0)),
        (Error::Changed, |d| {
            let old = fs::read(d.join("a")).unwrap();
            fs::rename(d.join("a"), d.join("tmp")).unwrap();
            fs::write(d.join("a"), old).unwrap();
            fs::remove_file(d.join("tmp")).unwrap();
        }),
        (Error::Changed, |d| {
            keeping_time(&d.join("a"), || {
                fs::write(ads(&d.join("a"), "s"), "new").unwrap()
            })
        }),
        (LISTING, |d| fs::write(d.join("later"), "").unwrap()),
        (Error::Missing, |d| fs::remove_file(d.join("a")).unwrap()),
    ];
    for (i, (expected, change)) in changes.into_iter().enumerate() {
        for side in ["from", "to"] {
            for late in [false, true] {
                let case = Case::new();
                fs::create_dir(case.from("d")).unwrap();
                fs::write(case.from("d").join("a"), "aaaa").unwrap();
                fs::write(case.from("d").join("z"), "zzzz").unwrap();
                let copied = case.copy("d");
                let dir = case.0.join(side).join("d");
                let error = if late {
                    // 已取得證據，刪除前重驗才發現。
                    let evidence = case.verify(&copied).unwrap();
                    change(&dir);
                    evidence.recheck(&mut |_| true).unwrap_err().1
                } else {
                    let mut once = true;
                    let result = verify(&copied, &case.volumes(), &mut |s| {
                        if once && s.stage == Stage::Comparing && s.name == "z" {
                            once = false;
                            change(&dir);
                        }
                        true
                    });
                    assert!(!once);
                    result.unwrap_err().1
                };
                assert_eq!(error, expected, "{i} {side} {late}");
            }
        }
    }
}

#[test]
fn wrong_volume_or_active_writer_is_refused() {
    let case = Case::new();
    fs::write(case.from("a"), "x").unwrap();
    let copied = case.copy("a");
    let right = case.volumes();
    for (source, target) in [
        (right.source ^ 1, right.target),
        (right.source, right.target ^ 1),
    ] {
        let wrong = Qualified { source, target };
        let error = verify(&copied, &wrong, &mut |_| true).unwrap_err().1;
        assert_eq!(error, Error::Unconfirmed);
    }
    for side in ["from", "to"] {
        let writer = OpenOptions::new()
            .write(true)
            .open(case.0.join(side).join("a"))
            .unwrap();
        assert_eq!(case.refused(&copied), Error::Busy);
        drop(writer);
    }
    case.verify(&copied).unwrap();
}

/// 模擬讀取，不建立大檔。
#[test]
fn offsets_beyond_four_gib() {
    const FOUR_GIB: u64 = 1 << 32;
    let size = FOUR_GIB + CHUNK as u64 + 513;
    let mut buffers = Buffers::new();
    let mut run = |bad: Option<u64>, end: u64| {
        let reader = |bad: Option<u64>| {
            move |at: u64, buf: &mut [u8]| {
                let n = end.saturating_sub(at).min(buf.len() as u64) as usize;
                // 只有前後兩段需要內容，其餘維持 0。
                if let Some(i) = bad
                    .and_then(|b| b.checked_sub(at))
                    .filter(|i| *i < n as u64)
                {
                    buf[i as usize] = 1;
                }
                Ok(n)
            }
        };
        let mut total = 0;
        let result = same(
            size,
            reader(None),
            reader(bad),
            |n| {
                total += n;
                Ok(())
            },
            &mut buffers,
        );
        for b in [&mut buffers.0, &mut buffers.1] {
            bytes(b).fill(0);
        }
        (result, total)
    };
    assert_eq!(run(None, size), (Ok(()), size));
    assert_eq!(
        run(Some(size - 1), size),
        (Err(CONTENT), FOUR_GIB + CHUNK as u64)
    );
    assert_eq!(run(Some(FOUR_GIB), size), (Err(CONTENT), FOUR_GIB));
    // 比預期短或長都不算讀取完整。
    assert_eq!(run(None, size - 1).0, Err(SHORT));
    assert_eq!(run(None, size + 1).0, Err(SHORT));
}

#[test]
fn malformed_system_answers_are_refused() {
    for ok in [512, 4096] {
        assert_eq!(check_sector(ok), Ok(()));
    }
    for bad in [0, 520, 8192] {
        assert_eq!(check_sector(bad), Err(SECTOR));
    }
    let entry = |next: u32, len: u32, size: i64, name: &str| {
        let mut b = next.to_le_bytes().to_vec();
        b.extend(len.to_le_bytes());
        b.extend(size.to_le_bytes());
        b.extend(0i64.to_le_bytes());
        b.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        b
    };
    assert_eq!(
        parse_streams(&entry(0, 14, 5 << 32, MAIN)),
        Some(vec![(MAIN.into(), 5 << 32)])
    );
    for bad in [
        entry(0, 200, 1, MAIN),
        entry(0, 14, -1, MAIN),
        entry(4096, 14, 1, MAIN),
        vec![0; 7],
    ] {
        assert_eq!(parse_streams(&bad), None);
    }
}

/// 依序寫入一筆記錄：位置、下一筆位移、宣告的名稱長度、大小、實際寫入的名稱。
type Raw<'a> = (usize, u32, u32, i64, &'a str);
/// 與系統回覆相同的清零緩衝區。
fn raw(records: &[Raw]) -> Vec<u8> {
    let mut b = vec![0; 4096];
    for &(at, next, len, size, name) in records {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        b[at..at + 4].copy_from_slice(&next.to_le_bytes());
        b[at + 4..at + 8].copy_from_slice(&len.to_le_bytes());
        b[at + 8..at + 16].copy_from_slice(&size.to_le_bytes());
        b[at + 24..at + 24 + name.len()].copy_from_slice(&name);
    }
    b
}
/// 從原始回覆解析後再判定，不以既定的名單取代任何一步。
#[test]
fn raw_folder_answers_must_be_trusted() {
    let main = (0, 0, 14, 0, MAIN);
    let mut odd = raw(&[(0, 0, 15, 0, MAIN)]);
    odd[38] = 0x41;
    let parsed: [(&str, Vec<u8>, bool); 4] = [
        ("單一空主串流", raw(&[main]), false),
        ("非空主串流", raw(&[(0, 0, 14, 1, MAIN)]), true),
        ("零長具名", raw(&[(0, 0, 16, 0, ":a:$DATA")]), true),
        (
            "主串流與零長具名",
            raw(&[(0, 40, 14, 0, MAIN), (40, 0, 16, 0, ":a:$DATA")]),
            true,
        ),
    ];
    let untrusted = [
        ("名稱長度為奇數", odd),
        (
            "具名的長度為奇數",
            raw(&[(0, 40, 14, 0, MAIN), (40, 0, 17, 0, ":a:$DATA")]),
        ),
        ("長度只有一個位元組", raw(&[(0, 0, 1, 0, MAIN)])),
        ("名稱長度為零", raw(&[(0, 0, 0, 0, MAIN)])),
        ("名稱超出緩衝區", raw(&[(0, 0, 4074, 0, MAIN)])),
        ("大小為負", raw(&[(0, 0, 14, -1, MAIN)])),
        ("下一筆落在標頭內", raw(&[(0, 8, 14, 0, MAIN)])),
        (
            "下一筆與名稱重疊",
            raw(&[(0, 40, 24, 0, ":abcdef:$DAT"), (40, 0, 14, 0, MAIN)]),
        ),
        (
            "下一筆未對齊",
            raw(&[(0, 42, 14, 0, MAIN), (42, 0, 14, 0, MAIN)]),
        ),
        ("下一筆超出緩衝區", raw(&[(0, 4096, 14, 0, MAIN)])),
        (
            "重複的空主串流",
            raw(&[(0, 40, 14, 0, MAIN), (40, 0, 14, 0, MAIN)]),
        ),
        (
            "兩筆緊鄰，重複主串流不掩蓋具名",
            raw(&[
                (0, 40, 16, 0, ":a:$DATA"),
                (40, 40, 14, 0, MAIN),
                (80, 0, 14, 0, MAIN),
            ]),
        ),
        (
            "有效具名在前，損壞在後",
            raw(&[(0, 40, 16, 0, ":a:$DATA"), (40, 0, 15, 0, MAIN)]),
        ),
        (
            "損壞在前，有效具名在後",
            raw(&[(0, 40, 15, 0, MAIN), (40, 0, 16, 0, ":a:$DATA")]),
        ),
    ];
    let mut wrong = vec![];
    // 重複由分類判斷，其餘在解析時就整份拒絕。
    for (what, bytes) in &untrusted {
        let listed = parse_streams(bytes);
        if listed.is_some() != what.contains("重複") {
            wrong.push(format!("解析 {what}: {listed:?}"));
        }
    }
    for supported in [Some(true), None, Some(false)] {
        let mut check = |what: &str, bytes: &[u8], expected: Result<bool>| {
            let found = has_data(read_streams(bytes), || supported);
            println!("{supported:?} {what}: {found:?}，預期 {expected:?}");
            if found != expected {
                wrong.push(format!("{supported:?} {what}: {found:?}"));
            }
        };
        for (what, bytes, expected) in &parsed {
            check(what, bytes, Ok(*expected));
        }
        for (what, bytes) in &untrusted {
            // 系統回報了名單卻無法相信，磁碟是否支援都不能當成沒有。
            check(what, bytes, Err(UNKNOWN_DATA));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// 改寫一個位元組並還原修改時間。被鎖住時不更動任何內容。
fn try_flip(path: &Path) -> io::Result<()> {
    let f = OpenOptions::new().read(true).write(true).open(path)?;
    let time = f.metadata()?.modified()?;
    let mut byte = [0];
    f.seek_read(&mut byte, 0)?;
    byte[0] ^= 1;
    f.seek_write(&byte, 0)?;
    f.set_modified(time)
}

/// d/a（含串流 s）、d/m/b、d/z，依此順序確認。
fn ordered() -> (Case, Copied) {
    let case = Case::new();
    fs::create_dir_all(case.from("d").join("m")).unwrap();
    for name in ["a", r"m\b", "z"] {
        fs::write(case.from("d").join(name), "abcd").unwrap();
    }
    let copied = case.copy("d");
    case.streams(r"d\a", "s", b"ZoneId=3");
    (case, copied)
}

/// 經由 verify 或 recheck 進入最後確認，輪到 z 時執行 `act`。
fn during_confirmation(
    case: &Case,
    copied: &Copied,
    recheck: bool,
    act: &mut dyn FnMut(),
) -> Result<()> {
    let evidence = recheck.then(|| case.verify(copied).unwrap());
    let mut calls = 0;
    let mut tick = |s: &Status| {
        if s.stage == Stage::Confirming && s.name == "z" {
            calls += 1;
            // 之後的回呼是同一檔案的位元組進度。
            if calls == 1 {
                act();
            }
        }
        true
    };
    let result = match &evidence {
        Some(e) => e.recheck(&mut tick).map(|_| ()),
        None => verify(copied, &case.volumes(), &mut tick).map(|_| ()),
    };
    assert!(calls > 0, "必須在最後確認途中觸發");
    result.map_err(|(_, e)| e)
}
fn four_ways(mut run: impl FnMut(bool, &str)) {
    for recheck in [false, true] {
        for side in ["from", "to"] {
            run(recheck, side);
        }
    }
}

/// F1：第一個檔案確認後，輪到下一個檔案時改寫第一個。
#[test]
fn rewriting_a_confirmed_file_is_never_accepted() {
    let mut unsafe_cases = vec![];
    four_ways(|recheck, side| {
        for name in ["a", "a:s", r"m\b"] {
            let (case, copied) = ordered();
            let path = PathBuf::from(format!(r"{}\{name}", case.0.join(side).join("d").display()));
            let before = case.picture();
            let mut change = None;
            let result = during_confirmation(&case, &copied, recheck, &mut || {
                change = Some(try_flip(&path));
            });
            let same = case.picture() == before;
            println!("recheck={recheck} {side} {name}: {result:?} change={change:?} same={same}");
            // 改寫被拒且內容一致，或核對失敗，兩者至少成立一項。
            if result.is_ok() && !(change.unwrap().is_err() && same) {
                unsafe_cases.push(format!("recheck={recheck} {side} {name}"));
            }
        }
    });
    assert!(
        unsafe_cases.is_empty(),
        "核可了已變動的內容：{unsafe_cases:?}"
    );
}

#[test]
fn confirmed_items_cannot_be_replaced_or_removed() {
    type Change = fn(&Path) -> io::Result<()>;
    let changes: [(&str, Change); 5] = [
        ("刪除檔案", |d| fs::remove_file(d.join("a"))),
        ("替換檔案", |d| fs::rename(d.join("a"), d.join("old"))),
        ("覆蓋檔案", |d| {
            // 新檔放在兩端之外，不影響核對範圍。
            let new = d.parent().unwrap().with_file_name("new");
            fs::write(&new, "abcd")?;
            let result = fs::rename(&new, d.join("a"));
            fs::remove_file(new)?;
            result
        }),
        ("刪除串流", |d| fs::remove_file(ads(&d.join("a"), "s"))),
        ("替換子資料夾", |d| {
            fs::rename(d.join("m"), d.join("old"))
        }),
    ];
    four_ways(|recheck, side| {
        for (what, change) in &changes {
            let (case, copied) = ordered();
            let dir = case.0.join(side).join("d");
            let before = case.picture();
            let mut done = None;
            let result = during_confirmation(&case, &copied, recheck, &mut || {
                done = Some(change(&dir));
            });
            let what = format!("{what} recheck={recheck} {side}");
            assert!(done.unwrap().is_err(), "{what}");
            assert_eq!(result, Ok(()), "{what}");
            assert_eq!(case.picture(), before, "{what}");
        }
    });
}

/// 系統不會阻擋的變動，必須在交付前發現。
#[test]
fn additions_during_confirmation_are_refused() {
    type Change = fn(&Path);
    let changes: [(&str, Error, Change); 8] = [
        ("頂層新增", LISTING, |d| {
            fs::write(d.join("new"), "").unwrap()
        }),
        ("已確認的子資料夾新增", LISTING, |d| {
            fs::write(d.join("m").join("new"), "").unwrap()
        }),
        ("檔案新增串流", Error::Changed, |d| {
            keeping_time(&d.join("z"), || {
                fs::write(ads(&d.join("z"), "n"), "").unwrap()
            })
        }),
        ("已確認的檔案新增串流", Error::Changed, |d| {
            fs::write(ads(&d.join("a"), "n"), "").unwrap()
        }),
        ("頂層新增串流", FOLDER_DATA, |d| {
            fs::write(ads(d, "n"), "").unwrap()
        }),
        ("子資料夾新增串流", FOLDER_DATA, |d| {
            fs::write(ads(&d.join("m"), "n"), "").unwrap()
        }),
        ("已確認的檔案改屬性", Error::Changed, |d| {
            set_attrs(&d.join("a"), FILE_ATTRIBUTE_HIDDEN)
        }),
        ("尚未確認的檔案改寫", Error::Changed, |d| {
            try_flip(&d.join("z")).unwrap()
        }),
    ];
    four_ways(|recheck, side| {
        for (what, expected, change) in &changes {
            let (case, copied) = ordered();
            let dir = case.0.join(side).join("d");
            let result = during_confirmation(&case, &copied, recheck, &mut || change(&dir));
            assert_eq!(
                result.as_ref(),
                Err(expected),
                "{what} recheck={recheck} {side}"
            );
        }
    });
}

/// 兩端每個檔案與串流是否都能取得寫入及刪除權，資料夾能否改名。
fn unlocked(case: &Case) -> bool {
    ["from", "to"].iter().all(|side| {
        let dir = case.0.join(side).join("d");
        let files = [
            dir.join("a"),
            ads(&dir.join("a"), "s"),
            dir.join(r"m\b"),
            dir.join("z"),
        ];
        files.iter().all(|p| {
            OpenOptions::new()
                .access_mode(FILE_GENERIC_WRITE.0 | DELETE.0)
                .open(p)
                .is_ok()
        }) && [dir.join("m"), dir].iter().all(|p| {
            let away = p.with_file_name("away");
            fs::rename(p, &away)
                .and_then(|_| fs::rename(&away, p))
                .is_ok()
        })
    })
}

#[test]
fn protection_lasts_until_it_is_dropped() {
    let (case, copied) = ordered();
    let (evidence, first) = verify(&copied, &case.volumes(), &mut |_| true).unwrap();
    let before = case.picture();
    let locked = || {
        for side in ["from", "to"] {
            let dir = case.0.join(side).join("d");
            for p in [
                dir.join("a"),
                ads(&dir.join("a"), "s"),
                dir.join(r"m\b"),
                dir.join("z"),
            ] {
                assert_eq!(try_flip(&p).unwrap_err().raw_os_error(), Some(32));
                assert!(fs::remove_file(&p).is_err());
            }
            for p in [dir.join("m"), dir.clone(), case.0.join(side)] {
                assert!(fs::rename(&p, p.with_file_name("away")).is_err());
            }
        }
    };
    locked();
    // 重驗交出的保護與前一份重疊，中間沒有空檔。
    let second = evidence.recheck(&mut |_| true).unwrap();
    drop(first);
    locked();
    assert_eq!(case.picture(), before);
    drop(second);
    assert!(unlocked(&case));
}

#[test]
fn failure_or_cancel_during_confirmation_releases_everything() {
    // 無法再取得控制代碼：兩個入口、兩端，第一個與最後一個檔案。
    four_ways(|recheck, side| {
        for name in ["a", r"m\b", "z"] {
            let (case, copied) = ordered();
            let evidence = recheck.then(|| case.verify(&copied).unwrap());
            let before = case.picture();
            let full = format!(r"{side}\d\{name}");
            let error = with_fault(Fault::Exhausted, &full, || match &evidence {
                Some(e) => e.recheck(&mut |_| true).unwrap_err(),
                None => verify(&copied, &case.volumes(), &mut |_| true).unwrap_err(),
            });
            assert!(error.0.ends_with(&full), "{error:?}");
            assert!(matches!(error.1, Error::Other(_)), "{error:?}");
            assert_eq!(case.picture(), before);
            assert!(unlocked(&case), "recheck={recheck} {full}");
        }
    });
    // 在最後確認的每一個回呼點取消。
    for recheck in [false, true] {
        let (case, copied) = ordered();
        let evidence = recheck.then(|| case.verify(&copied).unwrap());
        let mut stopped = 0;
        for stop in 0.. {
            let mut left = stop;
            let mut tick = |s: &Status| {
                if s.stage != Stage::Confirming {
                    return true;
                }
                left -= 1;
                left >= 0
            };
            let result = match &evidence {
                Some(e) => e.recheck(&mut tick).map(|_| ()),
                None => verify(&copied, &case.volumes(), &mut tick).map(|_| ()),
            };
            assert!(unlocked(&case), "recheck={recheck} {stop}");
            match result {
                Ok(()) => break,
                Err((_, e)) => assert_eq!(e, CANCEL, "{stop}"),
            }
            stopped += 1;
        }
        // 五個項目各一次，另有四個非空串流的位元組進度。
        assert_eq!(stopped, 9);
        case.verify(&copied).unwrap();
    }
}

/// 控制代碼已關閉，只留下可寫入的記憶體對應。
struct Mapped(windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS);
impl Mapped {
    fn new(path: &Path) -> Self {
        use windows::Win32::{Foundation::CloseHandle, System::Memory::*};
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        // SAFETY: 對應整個自建檔案，對應本身會保留到 Drop。
        unsafe {
            let map =
                CreateFileMappingW(HANDLE(f.as_raw_handle()), None, PAGE_READWRITE, 0, 0, None)
                    .unwrap();
            let view = MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, 0);
            CloseHandle(map).unwrap();
            assert!(!view.Value.is_null());
            Self(view)
        }
    }
}
impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: 由 new 取得，只解除一次。
        let _ = unsafe { windows::Win32::System::Memory::UnmapViewOfFile(self.0) };
    }
}

#[test]
fn writable_mappings_are_refused() {
    let (case, copied) = ordered();
    let evidence = case.verify(&copied).unwrap();
    for side in ["from", "to"] {
        let a = case.0.join(side).join("d").join("a");
        for path in [a.clone(), ads(&a, "s")] {
            let mapped = Mapped::new(&path);
            assert_eq!(case.refused(&copied), Error::Busy, "{path:?}");
            let error = evidence.recheck(&mut |_| true).unwrap_err().1;
            assert_eq!(error, Error::Busy, "{path:?}");
            drop(mapped);
        }
    }
    drop(evidence.recheck(&mut |_| true).unwrap());
}

/// 比對後未受保護的空檔，以記憶體對應改寫並立即解除。修改時間與 ChangeTime 可能都不變。
#[test]
fn mapped_writes_before_confirmation_are_found() {
    four_ways(|recheck, side| {
        for (name, expected) in [("a", CONTENT), ("a:s", STREAMS)] {
            let (case, copied) = ordered();
            let path = PathBuf::from(format!(r"{}\{name}", case.0.join(side).join("d").display()));
            let write = || {
                let mapped = Mapped::new(&path);
                // SAFETY: 對應涵蓋整個非空檔案，且仍有效。
                unsafe { *mapped.0.Value.cast::<u8>() ^= 1 };
            };
            let error = if recheck {
                let evidence = case.verify(&copied).unwrap();
                write();
                evidence.recheck(&mut |_| true).unwrap_err().1
            } else {
                let mut once = true;
                let result = verify(&copied, &case.volumes(), &mut |s| {
                    if once && s.stage == Stage::Comparing && s.name == "z" {
                        once = false;
                        write();
                    }
                    true
                });
                assert!(!once);
                result.unwrap_err().1
            };
            // 系統若已更新時間，會先以 Changed 拒絕。
            assert!(
                error == expected || error == Error::Changed,
                "recheck={recheck} {side} {name} {error:?}"
            );
            assert!(unlocked(&case));
        }
    });
}

const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3";

/// 複製之前就帶有串流，經正式寫入後直接核對，途中不補寫任何串流。
#[test]
fn streams_copied_by_the_real_path_pass_verification() {
    let case = Case::new();
    let single = case.from("download.txt");
    let inner = case.from("d").join("sub").join("空主檔");
    fs::create_dir_all(inner.parent().unwrap()).unwrap();
    fs::write(&single, "content").unwrap();
    fs::write(&inner, "").unwrap();
    for path in [&single, &inner] {
        fs::write(ads(path, "Zone.Identifier"), ZONE).unwrap();
        fs::write(ads(path, "大串流"), pattern(CHUNK * 2 + 7)).unwrap();
    }
    set_attrs(&single, FILE_ATTRIBUTE_READONLY);
    for (name, size) in [("download.txt", 7), ("d", 0)] {
        let copied = case.copy(name);
        let before = case.picture();
        let mut total = 0;
        let (evidence, protection) = verify(&copied, &case.volumes(), &mut |s| {
            total = s.total;
            true
        })
        .unwrap();
        assert_eq!(total, (size + ZONE.len() + CHUNK * 2 + 7) as u64);
        drop(protection);
        drop(evidence.recheck(&mut |_| true).unwrap());
        assert_eq!(case.picture(), before);
    }
    for path in [
        case.to("download.txt"),
        case.to("d").join("sub").join("空主檔"),
    ] {
        assert_eq!(fs::read(ads(&path, "Zone.Identifier")).unwrap(), ZONE);
    }
}

/// 注入：指定串流的控制代碼換成另一個檔案，或無法取得。其餘皆為實際複製。
#[test]
fn unconfirmed_stream_handles_abort_the_copy() {
    let zone = "Zone.Identifier";
    let every = [
        (1, Handle::Source),
        (1, Handle::Destination),
        (2, Handle::Source),
        (2, Handle::Destination),
        (2, Handle::Readable),
        (3, Handle::Source),
        (3, Handle::Destination),
        (3, Handle::Readable),
    ];
    for (stream, handle) in every {
        for swap in [false, true] {
            let what = format!("#{stream} {handle:?} swap={swap}");
            let case = Case::new();
            // 替身的內容、串流、大小與修改時間都和來源相同，只有身分不同。
            let decoy = case.0.join("decoy");
            fs::write(case.from("a"), "same").unwrap();
            let time = fs::metadata(case.from("a")).unwrap().modified().unwrap();
            for path in [case.from("a"), decoy.clone()] {
                fs::write(&path, "same").unwrap();
                fs::write(ads(&path, zone), ZONE).unwrap();
                fs::write(ads(&path, "second"), "2").unwrap();
                let f = OpenOptions::new().write(true).open(&path).unwrap();
                f.set_modified(time).unwrap();
            }
            let before = case.picture();
            let held = swap.then(|| open(&decoy, 0).unwrap());
            SUBSTITUTE.set(Some((stream, handle, held)));
            let mut go = Go(|_: &Progress| true);
            let report = copy(vec![case.from("a")], &case.0.join("to"), &mut go);
            SUBSTITUTE.set(None);

            assert!(report.created.is_empty(), "{what}");
            let expected = if swap { Error::Changed } else { Error::Denied };
            assert_eq!(report.failures.len(), 1, "{what}");
            assert_eq!(report.failures[0].1, expected, "{what}");
            let after = case.picture();
            let left: Vec<_> = fs::read_dir(case.0.join("to"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            // CopyFile2 取消時自行清除暫存檔，程式確認已不存在，因此不提醒。
            assert!(
                left.is_empty() && !report.possible_partial,
                "{what} {left:?}"
            );
            // 來源與替身不變。目的資料夾只有時間會因暫存檔而改變。
            let keep = |mut p: BTreeMap<PathBuf, Vec<u8>>| {
                p.remove(&case.0.join("to"));
                p
            };
            assert_eq!(keep(after), keep(before), "{what}");
        }
    }
}

/// 注入：沒有具名串流時，主內容的身分只在複製完成後才能發現不符。
/// 不能確認暫存檔就是自己寫入的，因此不更名也不刪除。
#[test]
fn an_unconfirmed_partial_is_kept_and_reported() {
    let case = Case::new();
    let decoy = case.0.join("decoy");
    fs::write(case.from("a"), "same").unwrap();
    fs::write(&decoy, "same").unwrap();
    SUBSTITUTE.set(Some((
        1,
        Handle::Destination,
        Some(open(&decoy, 0).unwrap()),
    )));
    let mut go = Go(|_: &Progress| true);
    let report = copy(vec![case.from("a")], &case.0.join("to"), &mut go);
    SUBSTITUTE.set(None);
    assert!(report.created.is_empty() && report.possible_partial);
    let left: Vec<_> = fs::read_dir(case.0.join("to"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].extension().unwrap(), "partial");
    assert_eq!(fs::read(&decoy).unwrap(), b"same");
    assert_eq!(fs::read(case.from("a")).unwrap(), b"same");
}
