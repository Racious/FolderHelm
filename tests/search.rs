//! 跨資料夾搜尋。樣本只建立在 Cargo 的測試專用目錄。

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use folderhelm::{
    entry::{Entry, EntryKind},
    enumerate::{CancelToken, ListError, Summary, enumerate_folder},
    paths::{exact, parse_input, parse_relative},
    search::{search_folder, search_with},
};

/// 工單指定的固定樣本。
fn sample(name: &str) -> PathBuf {
    // 統一分隔符號，才能加上 `\\?\`。
    let temp: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .components()
        .collect();
    let root = temp.join(format!("search {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("dirA")).unwrap();
    fs::create_dir_all(root.join("dirB/深層")).unwrap();
    for file in [
        "note2.TXT",
        "note10.txt",
        "dirA/note2.TXT",
        "dirA/other.bin",
        "dirB/深層/note2.TXT",
    ] {
        fs::write(root.join(file), b"x").unwrap();
    }
    root
}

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

fn search(root: &Path, query: &str) -> (Vec<PathBuf>, Summary) {
    let mut found = Vec::new();
    let summary = search_folder(root, query, &CancelToken::default(), |batch| {
        found.extend(batch.iter().map(Entry::relative_path));
        true
    });
    found.sort();
    (found, summary.unwrap().expect("未取消"))
}

fn paths(list: &[&str]) -> Vec<PathBuf> {
    let mut list: Vec<_> = list
        .iter()
        .map(|path| path.split('/').collect::<PathBuf>())
        .collect();
    list.sort();
    list
}

fn entry(name: &str, kind: EntryKind) -> io::Result<Entry> {
    Ok(Entry::new(name.into(), kind, None, None))
}

#[test]
fn finds_every_level_and_keeps_relative_locations() {
    let root = sample("固定");
    let expected = [
        "note2.TXT",
        "note10.txt",
        "dirA/note2.TXT",
        "dirB/深層/note2.TXT",
    ];
    for query in ["note", "NOTE"] {
        assert_eq!(search(&root, query), (paths(&expected), Summary::default()));
    }
    for path in search(&root, "note").0 {
        assert!(root.join(&path).is_file(), "{}", path.display());
    }
    // 資料夾本身也能搜尋到，深層名稱不分層數。
    assert_eq!(search(&root, "深").0, paths(&["dirB/深層"]));
    assert_eq!(search(&root, "dir").0, paths(&["dirA", "dirB"]));
    assert_eq!(search(&root, "沒有這個"), (vec![], Summary::default()));
}

#[test]
fn never_enters_links() {
    let root = sample("連結");
    let outside = sample("連結外部");
    let _links = [
        Junction::new(root.join("note 連接點"), &outside),
        Junction::new(root.join("dirB/深層/迴圈"), &root),
    ];
    let (found, summary) = search(&root, "note");
    // 連結本身會列出，但不列出它裡面的項目。
    let expected = [
        "note2.TXT",
        "note10.txt",
        "note 連接點",
        "dirA/note2.TXT",
        "dirB/深層/note2.TXT",
    ];
    assert_eq!(found, paths(&expected));
    assert_eq!(summary, Summary::default());
}

#[test]
fn keeps_long_odd_and_non_unicode_names() {
    let root = sample("名稱");
    let long: PathBuf = std::iter::repeat_n("很長的資料夾名稱".repeat(8), 6).collect();
    let mut odd = OsString::from_wide(&[0xD800]);
    odd.push("壞");
    // 一般路徑會去掉結尾的句點與空白，只有完整格式才能建立。
    let exact = PathBuf::from(format!("\\\\?\\{}", root.display()));
    for folder in [&long, Path::new(&odd), Path::new("dirA."), Path::new(".. ")] {
        fs::create_dir_all(exact.join(folder)).unwrap();
        fs::write(exact.join(folder).join("目標"), b"").unwrap();
    }
    assert!(root.join(&long).as_os_str().len() > 260);

    let (found, summary) = search(&root, "目標");
    let mut expected = [
        long.join("目標"),
        Path::new(&odd).join("目標"),
        PathBuf::from("dirA.\\目標"),
        PathBuf::from(".. \\目標"),
    ];
    expected.sort();
    assert_eq!(found, expected);
    assert_eq!(summary, Summary::default());
    fs::remove_dir_all(exact).unwrap();
}

#[test]
fn start_errors_are_reported() {
    let root = sample("起點");
    let link = Junction::new(root.join("連接點"), &root.join("dirA"));
    for (path, expected) in [
        (root.join("不存在"), ListError::NotFound),
        (root.join("note2.TXT"), ListError::NotAFolder),
        (link.0.clone(), ListError::Redirected),
        ("\\\\localhost\\c$".into(), ListError::NotLocal),
        ("相對".into(), ListError::NotLocal),
    ] {
        let result = search_folder(&path, "x", &CancelToken::default(), |_| true);
        assert_eq!(result, Err(expected), "{}", path.display());
    }
}

/// 拒絕存取以注入的錯誤模擬，不更改真實權限。
#[test]
fn unreadable_places_are_counted_and_the_rest_continues() {
    let mut found = Vec::new();
    let summary = search_with(
        "note",
        &CancelToken::default(),
        |batch| {
            found.extend(batch.iter().map(Entry::relative_path));
            true
        },
        |folder| {
            let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
            let items = match folder.to_str().unwrap() {
                "" => vec![
                    entry("拒絕", EntryKind::Folder),
                    entry("損壞", EntryKind::Folder),
                    Err(denied()),
                    entry("正常", EntryKind::Folder),
                    entry("連結", EntryKind::FolderLink),
                ],
                "拒絕" => return Err(ListError::AccessDenied),
                "損壞" => (0..1000).map(|_| Err(denied())).collect(),
                "正常" => vec![entry("note", EntryKind::File)],
                other => panic!("不應開啟 {other}"),
            };
            Ok(items.into_iter())
        },
    );
    let summary = summary.unwrap().unwrap();
    assert_eq!(found, paths(&["正常/note"]));
    assert_eq!(summary.skipped, 1 + 1 + 64);
    assert!(summary.truncated);
}

#[test]
fn stops_when_cancelled_even_without_matches() {
    let root = sample("取消");
    let cancel = CancelToken::default();
    cancel.cancel();
    let result = search_folder(&root, "note", &cancel, |_| panic!("不應送出"));
    assert_eq!(result, Ok(None));

    // 沒有盡頭、也沒有符合項目的來源。
    let cancel = CancelToken::default();
    let mut read = 0;
    let endless = std::iter::from_fn(|| {
        read += 1;
        if read == 500 {
            cancel.cancel();
        }
        Some(entry("其他", EntryKind::File))
    });
    let mut source = Some(endless);
    let result = search_with(
        "note",
        &cancel,
        |_| panic!("不應送出"),
        |_| Ok(source.take().unwrap()),
    );
    assert_eq!(result, Ok(None));
    drop(source);
    assert_eq!(read, 500);

    // 接收端離開。
    let result = search_folder(&root, "note", &CancelToken::default(), |_| false);
    assert_eq!(result, Ok(None));
}

/// 單層列舉的名稱。
fn list(folder: &Path) -> Result<Vec<PathBuf>, ListError> {
    let mut names = Vec::new();
    enumerate_folder(folder, &CancelToken::default(), |batch| {
        names.extend(batch.iter().map(Entry::relative_path));
        true
    })?;
    names.sort();
    Ok(names)
}

/// 名稱只差結尾的句點或空白時，是不同的資料夾。
#[test]
fn neighbours_that_differ_only_at_the_end_stay_apart() {
    let root = sample("相鄰");
    let exact = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let folders = ["art", "art.", "art ", "art..", "nul"];
    for (index, folder) in folders.iter().enumerate() {
        let path = exact.join(folder).join("sub");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(format!("標記{index}")), b"").unwrap();
    }
    for (index, folder) in folders.iter().enumerate() {
        let marker = PathBuf::from(format!("標記{index}"));
        // 一般格式與完整格式都指向同一個位置，單層列舉與搜尋結果也一致。
        for base in [&root, &exact] {
            let path = base.join(folder);
            assert_eq!(list(&path).unwrap(), paths(&["sub"]), "{folder}");
            assert_eq!(list(&path.join("sub")).unwrap(), [marker.clone()]);
            assert_eq!(search(&path, "標記").0, [Path::new("sub").join(&marker)]);
        }
    }
    // 換成連結後仍要拒絕，不得改看相鄰的資料夾。
    let mut link = Junction::new(root.join("連接點"), &root.join("dirB"));
    // 建立連接點的指令不接受結尾的句點，因此建立後才改名。
    fs::rename(&link.0, exact.join("dirA.")).unwrap();
    link.0 = exact.join("dirA.");
    for path in [root.join("dirA."), root.join("dirA.").join("深層")] {
        assert_eq!(list(&path), Err(ListError::Redirected));
        let result = search_folder(&path, "", &CancelToken::default(), |_| true);
        assert_eq!(result, Err(ListError::Redirected));
    }
    fs::remove_dir_all(exact.join("art")).unwrap();
    assert_eq!(list(&root.join("art")), Err(ListError::NotFound));
    assert_eq!(list(&root.join("art.")).unwrap(), paths(&["sub"]));
}

/// 起點先檢查再轉換，不得把有歧義的路徑變成可走訪的位置。
#[test]
fn ambiguous_starting_points_are_rejected() {
    let root = sample("歧義");
    fs::create_dir_all(root.join("prefix")).unwrap();
    fs::create_dir_all(root.join("actual")).unwrap();
    fs::write(root.join("actual").join("note"), b"").unwrap();
    let text = root.to_str().unwrap();
    let parent = root.join("prefix").join("..").join("actual");
    let verbatim = |rest: &str| PathBuf::from(format!("\\\\?\\{text}\\{rest}"));
    for (path, expected) in [
        // 只移除磁碟代號後的第一個反斜線。
        (text.replacen('\\', "", 1).into(), ListError::NotLocal),
        (PathBuf::from(&text[2..]), ListError::NotLocal),
        (PathBuf::from(&text[..2]), ListError::NotLocal),
        (parent.clone(), ListError::NotFound),
        (verbatim("prefix\\..\\actual"), ListError::NotFound),
        (verbatim("prefix\\.\\"), ListError::NotFound),
        // 完整格式中的「/」是名稱的一部分，不是分隔符號。
        (verbatim("prefix/../actual"), ListError::NotFound),
        (verbatim("dirB/深層"), ListError::NotFound),
        (root.join("actual:note"), ListError::NotFound),
        (format!("{text}\\{text}").into(), ListError::NotFound),
    ] {
        let sink = |_| panic!("不應送出 {}", path.display());
        let result = search_folder(&path, "note", &CancelToken::default(), sink);
        assert_eq!(result, Err(expected.clone()), "搜尋 {}", path.display());
        assert_eq!(list(&path), Err(expected), "列舉 {}", path.display());
    }
    // 手動輸入先整理成絕對路徑，因此仍可使用上層符號。
    let parsed = parse_input(parent.as_os_str()).unwrap();
    assert_eq!(search(&parsed, "note").0, paths(&["note"]));
    // 有效的起點：完整格式，以及磁碟根目錄（只列舉一層）。
    assert_eq!(search(&verbatim("actual"), "note").0, paths(&["note"]));
    let drive = &text[..3];
    assert!(list(Path::new(drive)).is_ok());
    assert!(list(Path::new(&format!("\\\\?\\{drive}"))).is_ok());
}

/// 輸入的部分照常整理，起點則原樣保留。只處理文字，不讀取磁碟。
#[test]
fn relative_input_keeps_the_starting_folder() {
    let base = Path::new(r"D:\art.\ 末尾 ");
    for (input, expected) in [
        ("sub", r"D:\art.\ 末尾 \sub"),
        (r"a/b\c", r"D:\art.\ 末尾 \a\b\c"),
        (r".\sub. ", r"D:\art.\ 末尾 \sub"),
        (r"..\x", r"D:\art.\x"),
        (r"a\..\..\x", r"D:\art.\x"),
        (r"..\..\..\..\x", r"D:\x"),
        (".", r"D:\art.\ 末尾 "),
    ] {
        let parsed = parse_relative(base, input.as_ref()).unwrap();
        assert_eq!(parsed.as_os_str(), expected, "{input}");
    }
    // 不得藉由名稱中的磁碟代號離開起點，也不得變成裝置。
    for input in [r"a\c:\x", r"a\c:x", "名稱:串流"] {
        assert!(parse_relative(base, input.as_ref()).is_err(), "{input}");
    }
    let device = parse_relative(base, "nul".as_ref()).unwrap();
    assert!(device == base.join("nul") || exact(&device) == Err(ListError::NotLocal));
}
