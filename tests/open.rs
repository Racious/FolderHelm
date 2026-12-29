//! 開啟檔案前的檢查。一律使用替身，不會啟動任何程式；危險類型的樣本都是空白檔。

use std::{
    ffi::{OsStr, OsString},
    fs,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
};

use folderhelm::{
    enumerate::CancelToken,
    open::{OpenError, Risk, Target, extension, visible},
};

#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

fn sample(name: &str) -> PathBuf {
    let temp: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .components()
        .collect();
    let root = temp.join(format!("open {name}"));
    // 結尾有句點的名稱只能以完整格式刪除。
    let _ = fs::remove_dir_all(exact(&root));
    fs::create_dir_all(&root).unwrap();
    root
}

fn exact(path: &Path) -> PathBuf {
    let mut text = OsString::from("\\\\?\\");
    text.push(path);
    text.into()
}

fn prepare(path: &Path) -> Result<Target, OpenError> {
    Target::prepare(path, &*FakeOpener::new())
}

fn rejected(path: &Path) -> OpenError {
    match prepare(path) {
        Ok(target) => panic!("不應接受 {}", target.path().display()),
        Err(error) => error,
    }
}

#[test]
fn ordinary_files_are_handed_over_once_with_their_path() {
    let root = sample("一般");
    let fake = FakeOpener::new();
    let unpaired = OsString::from_wide(&[0x61, 0xd800, 0x2e, 0x74, 0x78, 0x74]);
    for name in [
        "相片 & 100%.png",
        "中文 資料.txt",
        "a.pdf",
        "沒有副檔名",
        "%TEMP%.txt",
        " 開頭空白.txt",
        "a^b;c,d=e'f(g).txt",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([unpaired])
    {
        let path = root.join(&name);
        fs::write(&path, b"").unwrap();
        // 一般格式與完整格式得到相同的路徑。
        for given in [path.clone(), exact(&path)] {
            let target = Target::prepare(&given, &*fake).unwrap();
            assert_eq!(target.risk(), None, "{name:?}");
            target.open(&*fake, &CancelToken::default()).unwrap();
            assert_eq!(fake.take(), std::slice::from_ref(&path));
        }
    }
}

#[test]
fn unsuitable_targets_are_rejected() {
    let root = sample("拒絕");
    fs::write(root.join("a.txt"), b"").unwrap();
    fs::create_dir_all(root.join("目標")).unwrap();
    fs::write(root.join("目標").join("b.txt"), b"").unwrap();

    assert_eq!(rejected(&root.join("沒有.txt")), OpenError::NotFound);
    assert_eq!(rejected(&root), OpenError::NotAFile);
    assert_eq!(rejected(Path::new("C:\\")), OpenError::NotAFile);
    for path in [
        "a.txt",
        "C:a.txt",
        "\\a.txt",
        "\\\\server\\share\\a.txt",
        "\\\\?\\UNC\\server\\share\\a.txt",
        "\\\\.\\nul",
        "",
    ] {
        assert_eq!(rejected(Path::new(path)), OpenError::NotLocal, "{path}");
    }
    for path in ["a.txt:資料流", "目標\\..\\a.txt", "a.txt::$DATA"] {
        assert_eq!(rejected(&root.join(path)), OpenError::NotFound, "{path}");
    }

    let link = root.join("連接點");
    let output = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &root.join("目標")])
        .output()
        .unwrap();
    assert!(output.status.success(), "無法建立連接點");
    let results = [rejected(&link), rejected(&link.join("b.txt"))];
    fs::remove_dir(&link).unwrap();
    assert_eq!(results, [OpenError::Redirected, OpenError::Redirected]);
}

/// 系統會解讀成其他項目的名稱一律拒絕，即使旁邊沒有相鄰的檔案。
#[test]
fn names_windows_would_change_are_rejected() {
    let root = sample("歧義");
    for name in [
        "note.txt",
        "note.txt.",
        "note.txt ",
        "孤立.",
        "nul",
        "CON.txt",
        "com1",
        "Lpt9.log",
    ] {
        fs::write(exact(&root).join(name), b"").unwrap();
    }
    for folder in ["art", "art.", "art "] {
        fs::create_dir_all(exact(&root).join(folder)).unwrap();
        fs::write(exact(&root).join(folder).join("a.txt"), b"").unwrap();
    }
    for name in [
        "note.txt.",
        "note.txt ",
        "孤立.",
        "nul",
        "CON.txt",
        "com1",
        "Lpt9.log",
        "art.\\a.txt",
        "art \\a.txt",
    ] {
        assert_eq!(rejected(&root.join(name)), OpenError::Ambiguous, "{name}");
        assert_eq!(rejected(&exact(&root).join(name)), OpenError::Ambiguous);
    }
    for name in ["note.txt", "art\\a.txt"] {
        assert_eq!(prepare(&root.join(name)).unwrap().path(), root.join(name));
    }
    // 只是名稱相近的不受影響。
    for name in ["console.txt", "com10.txt", "nul1", ".nul"] {
        fs::write(root.join(name), b"").unwrap();
        assert!(prepare(&root.join(name)).is_ok(), "{name}");
    }

    let mut long = exact(&root);
    for _ in 0..3 {
        long.push("長".repeat(80));
    }
    fs::create_dir_all(&long).unwrap();
    fs::write(long.join("a.txt"), b"").unwrap();
    assert_eq!(rejected(&long.join("a.txt")), OpenError::TooLong);
}

#[test]
fn the_same_file_must_still_be_there() {
    let root = sample("替換");
    let path = root.join("a.exe");
    let fake = FakeOpener::new();
    let changes: [(&str, &dyn Fn(), OpenError); 5] = [
        (
            "刪除",
            &|| fs::remove_file(&path).unwrap(),
            OpenError::NotFound,
        ),
        (
            "換成另一個檔案",
            &|| {
                fs::write(root.join("b.exe"), b"old").unwrap();
                fs::rename(root.join("b.exe"), &path).unwrap();
            },
            OpenError::Changed,
        ),
        (
            "原地改寫",
            &|| fs::write(&path, b"longer").unwrap(),
            OpenError::Changed,
        ),
        (
            "同樣大小的改寫",
            &|| {
                let file = fs::File::options().write(true).open(&path).unwrap();
                let time = file.metadata().unwrap().modified().unwrap();
                file.set_modified(time + std::time::Duration::from_secs(2))
                    .unwrap();
            },
            OpenError::Changed,
        ),
        (
            "換成資料夾",
            &|| {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            },
            OpenError::NotAFile,
        ),
    ];
    for (what, change, expected) in changes {
        fs::write(&path, b"old").unwrap();
        let target = Target::prepare(&path, &*fake).unwrap();
        change();
        let result = target.open(&*fake, &CancelToken::default());
        assert_eq!(result, Err(expected), "{what}");
        assert!(fake.take().is_empty(), "{what}");
    }
}

#[test]
fn cancelled_requests_launch_nothing_and_failures_are_reported() {
    let root = sample("結果");
    let path = root.join("a.txt");
    fs::write(&path, b"").unwrap();
    let fake = FakeOpener::new();
    let cancel = CancelToken::default();
    let target = Target::prepare(&path, &*fake).unwrap();
    cancel.cancel();
    assert_eq!(target.open(&*fake, &cancel), Ok(()));
    assert!(fake.take().is_empty());

    fake.fail(OpenError::NoProgram);
    let target = Target::prepare(&path, &*fake).unwrap();
    let result = target.open(&*fake, &CancelToken::default());
    assert_eq!(result, Err(OpenError::NoProgram));
    assert_eq!(fake.take().len(), 1);
}

#[test]
fn risky_types_are_recognised_by_name() {
    let risk = |name: &str| Risk::of(name.as_ref(), |_| false);
    for (names, expected) in [
        (
            &[
                "a.EXE",
                "picture.jpg.ExE",
                ".exe",
                "a.com",
                "b.scr",
                "c.cpl",
                "d.msc",
                "e.hta",
            ][..],
            Some(Risk::Program),
        ),
        (
            &["a.cmd", "a.bat", "a.PS1", "a.js", "a.vbs", "a.wsf", "a.py"],
            Some(Risk::Script),
        ),
        (
            &["a.msi", "a.msix", "a.AppInstaller"],
            Some(Risk::Installer),
        ),
        (&["a.lnk", "a.URL", "照片.png.lnk"], Some(Risk::Shortcut)),
        (&["a.reg", "a.inf"], Some(Risk::Settings)),
        (
            &["a.{20D04FE0-3AEA-1069-A2D8-08002B30309D}"],
            Some(Risk::Flagged),
        ),
        // 看起來是圖片，實際是執行檔。
        (&["相片\u{202e}gnp.exe"], Some(Risk::Program)),
        (
            &[
                "exe",
                "a.txt",
                "a.png",
                "a.pdf",
                "a.exe.txt",
                "a.",
                "沒有",
                "a.executable",
            ],
            None,
        ),
    ] {
        for name in names {
            assert_eq!(risk(name), expected, "{name}");
        }
    }
    // 固定清單以外的，依系統的判斷。
    let ask = |answer| Risk::of("a.b.New".as_ref(), |ext| ext == ".New" && answer);
    assert_eq!(ask(true), Some(Risk::Flagged));
    assert_eq!(ask(false), None);
    // 系統認為安全時，固定清單仍要詢問。
    assert_eq!(Risk::of("a.lnk".as_ref(), |_| false), Some(Risk::Shortcut));
}

/// 系統不認為有風險，仍須先詢問的腳本類型。
const SCRIPTS: &[&str] = &[
    "mjs", "cjs", "jsx", "jsxbin", "tsx", "cts", "coffee", "rbw", "plx", "cgi", "phar", "phtml",
    "php3", "php4", "php5", "php7", "php8", "wlua", "luac", "tk", "tbc", "zsh", "fish", "ksh",
    "csh", "tcsh", "nu", "btm", "ahk2", "ah2", "a3x", "r", "jl", "groovy", "gvy", "gy", "gsh",
    "kts", "csx", "fsx", "fsscript", "kix", "rex", "rexx", "awk", "exs",
];

#[test]
fn scripts_are_recognised_even_if_windows_calls_them_safe() {
    let risk = |name: &str| Risk::of(name.as_ref(), |_| false);
    for extension in SCRIPTS {
        let upper = extension.to_uppercase();
        let mixed = format!("{}{}", &upper[..1], &extension[1..]);
        for name in [
            format!("a.{extension}"),
            format!("a.{upper}"),
            format!("a.{mixed}"),
            format!("照片.png.{extension}"),
            format!(".{extension}"),
        ] {
            assert_eq!(risk(&name), Some(Risk::Script), "{name}");
        }
        // 只看最後一個副檔名。
        assert_eq!(risk(&format!("a.{extension}.txt")), None);
        assert_eq!(risk(extension), None);
    }
    assert_eq!(risk("a.CjS"), Some(Risk::Script));
    // 後綴另有常見用途，或通常不單獨執行的，不一律詢問。
    for name in ["a.ts", "a.mts", "a.m", "a.pm", "a.sql", "a.html", "a.svg"] {
        assert_eq!(risk(name), None, "{name}");
    }
}

#[test]
fn names_are_shown_without_disguise() {
    for (name, expected) in [
        ("相片 & 100%.png", "相片 & 100%.png"),
        ("cod\u{202e}gpj.exe", "cod[U+202E]gpj.exe"),
        ("a\u{200b}\u{feff}.exe", "a[U+200B][U+FEFF].exe"),
        ("a\u{1}b", "a[U+0001]b"),
        ("😀.exe", "😀.exe"),
    ] {
        assert_eq!(visible(name.as_ref()), expected);
    }
    let unpaired = OsString::from_wide(&[0x61, 0xd800, 0x2e, 0x65]);
    assert_eq!(visible(&unpaired), "a[U+D800].e");
    assert_eq!(extension(&unpaired).as_deref(), Some(OsStr::new(".e")));
}
