//! 不經 UI 的列舉與清單測試。樣本只建立在 Cargo 的測試專用目錄。

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use folderhelm::{
    demo,
    entry::{Entry, EntryKind, format_size, natural_cmp},
    enumerate::{CancelToken, ListError, Summary, enumerate_folder, send_batches},
    listing::{Listing, SortColumn, SortOrder, Status, Update},
    paths::{check_local, check_local_with, is_local, is_local_device, parse_input},
};

fn sample(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("listing {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("相片 旅")).unwrap();
    fs::write(root.join("a.txt"), b"abc").unwrap();
    fs::write(root.join("日本語.md"), b"").unwrap();
    root
}

/// 測試專用的本機目錄連接點。結束時只移除連接點本身，不碰目標內容。
struct Junction(PathBuf);

impl Junction {
    fn new(link: PathBuf, target: &Path) -> Self {
        let output = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link.as_path(), target])
            .output()
            .unwrap();
        assert!(output.status.success(), "無法建立連接點");
        Self(link)
    }
}

impl Drop for Junction {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn load(listing: &mut Listing, path: &Path) {
    let generation = listing.begin();
    let result = enumerate_folder(path, &CancelToken::default(), |batch| {
        listing.apply(generation, Update::Batch(batch))
    });
    let update = match result {
        Ok(summary) => Update::Finished(summary.expect("未取消")),
        Err(error) => Update::Failed(error),
    };
    assert!(listing.apply(generation, update));
    sort(listing);
}

fn sort(listing: &mut Listing) {
    let result = listing.request_view().compute();
    assert!(listing.apply_view(result));
}

fn file(name: &str) -> Entry {
    Entry::new(name.into(), EntryKind::File, Some(1), None)
}

#[test]
fn lists_sample_and_empty_folder() {
    let root = sample("中文 日本語");
    let mut listing = Listing::default();

    load(&mut listing, &root);
    assert_eq!(listing.names(), ["相片 旅", "a.txt", "日本語.md"]);
    assert_eq!(listing.entry_at(1).unwrap().size, Some(3));
    assert_eq!(listing.entry_at(2).unwrap().size, Some(0));

    listing.set_filter(".MD");
    sort(&mut listing);
    assert_eq!(listing.names(), ["日本語.md"]);
    listing.set_filter("");

    load(&mut listing, &root.join("相片 旅"));
    assert_eq!(listing.total(), 0);
    assert_eq!(listing.status(), &Status::Ready(Summary::default()));

    load(&mut listing, &root);
    assert_eq!(listing.row_count(), 3);
}

#[test]
fn does_not_recurse() {
    let root = sample("單層");
    fs::write(root.join("相片 旅").join("內層.txt"), b"x").unwrap();
    let mut listing = Listing::default();
    load(&mut listing, &root);
    assert_eq!(listing.total(), 3);
}

#[test]
fn opens_long_paths_and_names_that_are_not_unicode() {
    let root = sample("特殊名稱");
    // 落單的代理字元在 NTFS 合法，但無法轉成 UTF-8。
    let odd = OsString::from_wide(&[0xD83D, u16::from(b'x')]);
    let deep = root
        .join(&odd)
        .join("長".repeat(120))
        .join("路".repeat(120));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("底.txt"), b"abc").unwrap();
    assert!(deep.as_os_str().len() > 260);

    // 每一層都用列出的原始檔名往下走。
    let mut listing = Listing::default();
    let mut path = root;
    for _ in 0..3 {
        load(&mut listing, &path);
        let folder = (0..listing.row_count())
            .filter_map(|row| listing.entry_at(row))
            .find(|entry| entry.is_folder() && entry.name != "相片 旅")
            .expect("下一層");
        path.push(&folder.file_name);
    }
    assert_eq!(path, deep);
    load(&mut listing, &path);
    assert_eq!(listing.names(), ["底.txt"]);
}

#[test]
fn reports_errors_and_recovers() {
    let root = sample("錯誤");
    let mut listing = Listing::default();

    load(&mut listing, &root.join("不存在"));
    assert_eq!(listing.status(), &Status::Failed(ListError::NotFound));
    load(&mut listing, &root.join("a.txt"));
    assert_eq!(listing.status(), &Status::Failed(ListError::NotAFolder));
    load(&mut listing, Path::new(r"\\server\share"));
    assert_eq!(listing.status(), &Status::Failed(ListError::NotLocal));

    load(&mut listing, &root);
    assert_eq!(listing.row_count(), 3);
}

#[test]
fn refuses_links_in_any_part_of_the_path() {
    let root = sample("連結");
    let target = root.join("相片 旅");
    fs::create_dir(target.join("內層")).unwrap();
    let link = Junction::new(root.join("連接點"), &target);
    let mut listing = Listing::default();

    for path in [link.0.clone(), link.0.join("內層")] {
        load(&mut listing, &path);
        let Status::Failed(error) = listing.status() else {
            panic!("跟隨了連結：{}", path.display());
        };
        assert!(error.to_string().contains("連結"), "{error}");
    }
    // 含有連結的資料夾仍可瀏覽，連結只列出、不跟隨。
    load(&mut listing, &root);
    assert_eq!(listing.row_count(), 4);
    load(&mut listing, &target);
    assert_eq!(listing.names(), ["內層"]);
}

#[test]
fn late_updates_from_a_do_not_touch_b() {
    let mut listing = Listing::default();
    let a = listing.begin();
    assert!(listing.apply(a, Update::Batch(vec![file("a1")])));
    let stale_view = listing.request_view();

    let b = listing.begin();
    assert!(listing.apply(b, Update::Batch(vec![file("b1"), file("b2")])));
    assert!(!listing.apply(a, Update::Batch(vec![file("a2")])));
    assert!(!listing.apply(a, Update::Failed(ListError::NotFound)));
    assert!(!listing.apply(a, Update::Finished(Summary::default())));
    assert!(!listing.apply_view(stale_view.compute()));

    assert_eq!(listing.names(), ["b1", "b2"]);
    assert_eq!(listing.status(), &Status::Loading);
}

#[test]
fn cancel_stops_enumeration() {
    let cancel = CancelToken::default();
    let mut received = 0;
    let result = send_batches(demo::entries(), &cancel, |batch| {
        received += batch.len();
        cancel.cancel();
        true
    });
    assert_eq!(result, None);
    assert!(received < demo::DEMO_COUNT, "取消後仍收到 {received} 筆");
}

#[test]
fn single_failures_are_counted_and_skipped() {
    let items = vec![
        Ok(file("一")),
        Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        Ok(file("二")),
    ];
    let mut names = Vec::new();
    let summary = send_batches(items.into_iter(), &CancelToken::default(), |batch| {
        names.extend(batch.into_iter().map(|entry| entry.name));
        true
    });
    assert_eq!(names, ["一", "二"]);
    assert_eq!(
        summary,
        Some(Summary {
            skipped: 1,
            truncated: false
        })
    );
}

#[test]
fn endless_failures_stop() {
    let items = std::iter::repeat_with(|| Err(io::Error::from(io::ErrorKind::Other)));
    let summary = send_batches(items, &CancelToken::default(), |_| true).unwrap();
    assert!(summary.truncated);
}

#[test]
fn batches_arriving_during_sort_are_kept() {
    let mut listing = Listing::default();
    let generation = listing.begin();
    listing.apply(generation, Update::Batch(vec![file("b"), file("a")]));
    let request = listing.request_view();
    listing.apply(generation, Update::Batch(vec![file("c")]));
    assert!(listing.apply_view(request.compute()));
    assert_eq!(listing.names(), ["a", "b", "c"]);
}

#[test]
fn sorting_is_natural_and_reversible() {
    let mut listing = Listing::default();
    let generation = listing.begin();
    let mut folder = file("z");
    folder.kind = EntryKind::Folder;
    let batch = vec![file("檔10"), file("檔2"), folder, file("檔02")];
    listing.apply(generation, Update::Batch(batch));
    sort(&mut listing);
    assert_eq!(listing.names(), ["z", "檔02", "檔2", "檔10"]);
    listing.toggle_order();
    sort(&mut listing);
    assert_eq!(listing.names(), ["檔10", "檔2", "檔02", "z"]);

    assert!(natural_cmp("a", "ab").is_lt());
    let huge = "9".repeat(60);
    assert!(natural_cmp("8", &huge).is_lt());
}

#[test]
fn demo_has_exactly_100k_unique_items() {
    let mut listing = Listing::default();
    let generation = listing.begin();
    send_batches(demo::entries(), &CancelToken::default(), |batch| {
        listing.apply(generation, Update::Batch(batch))
    });
    sort(&mut listing);
    assert_eq!(listing.row_count(), 100_000);
    let names: std::collections::HashSet<_> = listing.names().into_iter().collect();
    assert_eq!(names.len(), 100_000);
    assert_eq!(listing.entry_at(99_999).unwrap().name, "示範檔案 99999.zip");
}

#[test]
fn path_input_is_normalised() {
    let parse = |text: &str| parse_input(OsStr::new(text)).unwrap();
    assert_eq!(parse("c:"), Path::new("c:\\"));
    assert_eq!(parse("  \"C:\\相片 旅\" \n"), Path::new("C:\\相片 旅"));
    assert_eq!(parse("C:\\a\\..\\b"), Path::new("C:\\b"));
    assert!(parse_input(OsStr::new("  ")).is_err());

    assert!(is_local(Path::new("C:\\")));
    assert!(!is_local(Path::new(r"\\server\share")));
    assert!(!is_local(Path::new(r"\\?\UNC\server\share")));
    assert!(!is_local(Path::new(r"\\.\PhysicalDrive0")));
    assert!(!is_local(Path::new("relative")));
}

/// 磁碟與檔案系統查詢皆為模擬，不接觸任何網路位置。
#[test]
fn rejects_non_local_paths_without_touching_them() {
    let untouched = |path: &str, local_drive: bool| {
        let mut touched = 0;
        let result = check_local_with(
            Path::new(path),
            |_| local_drive,
            |_| {
                touched += 1;
                Ok(false)
            },
        );
        assert_eq!(result, Err(ListError::NotLocal), "{path}");
        assert_eq!(touched, 0, "{path}");
    };
    // 已對應的網路磁碟。
    untouched("Z:\\資料夾\\檔案", false);
    for path in [
        r"\\server\share\a",
        r"\\?\UNC\server\share\a",
        r"\\.\PhysicalDrive0",
        r"\\?\Volume{0}\a",
        r"C:relative",
        r"\rooted",
        "relative",
    ] {
        untouched(path, true);
    }

    // DRIVE_FIXED 為 3，DRIVE_REMOTE 為 4。
    assert!(is_local_device(r"\Device\HarddiskVolume1", || 3));
    assert!(!is_local_device(
        r"\Device\LanmanRedirector\;Z:0\server\share",
        || 4
    ));
    // subst 磁碟不查詢類型就拒絕。
    for target in [r"\??\UNC\server\share", r"\??\C:\資料夾"] {
        assert!(!is_local_device(target, || panic!("不應查詢磁碟類型")));
    }
}

#[test]
fn checks_every_part_from_the_root_and_stops_at_links() {
    let mut steps = Vec::new();
    let result = check_local_with(
        Path::new(r"C:\甲\連結\乙"),
        |_| true,
        |step| {
            steps.push(step.to_path_buf());
            Ok(step.ends_with("連結"))
        },
    );
    assert_eq!(result, Err(ListError::Redirected));
    // 連結之後的「乙」不得被查詢。
    assert_eq!(steps, [Path::new(r"C:\甲"), Path::new(r"C:\甲\連結")]);

    let denied = |_: &Path| Err(io::Error::from(io::ErrorKind::PermissionDenied));
    let result = check_local_with(Path::new(r"C:\甲"), |_| true, denied);
    assert_eq!(result, Err(ListError::AccessDenied));

    // 名稱中的冒號與上層符號不得把檢查帶離原路徑。
    for path in [r"C:\甲\D:\乙", r"C:\甲\..\乙"] {
        let result = check_local_with(Path::new(path), |_| true, |_| Ok(false));
        assert_eq!(result, Err(ListError::NotFound), "{path}");
    }
    assert_eq!(check_local(Path::new("C:\\")), Ok(()));
    let verbatim = std::env::current_exe().unwrap().canonicalize().unwrap();
    assert!(verbatim.to_str().unwrap().starts_with(r"\\?\"));
    assert_eq!(check_local(&verbatim), Ok(()));
}

#[test]
fn labels_are_readable() {
    assert_eq!(format_size(3), "3 bytes");
    assert_eq!(format_size(1536), "1.5 KB");
    assert_eq!(format_size(u64::MAX), "16384 PB");
    assert_eq!(file("a.txt").type_label(), "TXT 檔案");
    assert_eq!(file(".gitignore").type_label(), "檔案");
    assert_eq!(file("名稱.").type_label(), "檔案");

    let mut dated = file("d");
    dated.modified =
        Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_750_000_000));
    assert_eq!(dated.modified_label().len(), "2025/06/15 23:06".len());
    dated.modified =
        Some(std::time::SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(86_400));
    assert!(dated.modified_label().starts_with("19"));
}

#[test]
fn four_columns_use_raw_values_and_stale_results_do_not_replace_newer_sorts() {
    use std::time::{Duration, UNIX_EPOCH};
    let mut listing = Listing::default();
    let g = listing.begin();
    let mut a = file("photo10.JPG");
    a.size = Some(10000);
    a.modified = Some(UNIX_EPOCH + Duration::from_secs(1));
    let mut b = file("photo2.jpg");
    b.size = Some(1024);
    b.modified = Some(UNIX_EPOCH);
    let mut d = file("z.csv");
    d.size = None;
    let mut e = d.clone();
    e.relative_parent = Some(Path::new("another").into());
    listing.apply(g, Update::Batch(vec![d, b, e, a]));
    let stale = listing.request_view();
    listing.sort_by(SortColumn::Type);
    sort(&mut listing);
    assert!(!listing.apply_view(stale.compute()));
    assert_eq!(
        listing.names(),
        ["z.csv", "z.csv", "photo2.jpg", "photo10.JPG"]
    );
    assert_eq!(
        listing.entry_at(1).unwrap().relative_path(),
        Path::new("another").join("z.csv")
    );
    listing.sort_by(SortColumn::Modified);
    assert_eq!(listing.column(), SortColumn::Modified);
    sort(&mut listing);
    assert_eq!(listing.entry_at(3).unwrap().name, "photo10.JPG");
    listing.sort_by(SortColumn::Size);
    sort(&mut listing);
    assert_eq!(listing.entry_at(2).unwrap().size, Some(1024));
    listing.sort_by(SortColumn::Size);
    sort(&mut listing);
    assert_eq!(listing.order(), SortOrder::Descending);
    assert_eq!(listing.entry_at(0).unwrap().size, Some(10000));
    listing.sort_by(SortColumn::Name);
    sort(&mut listing);
    assert_eq!(
        listing.names(),
        ["photo2.jpg", "photo10.JPG", "z.csv", "z.csv"]
    );
}
