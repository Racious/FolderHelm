use std::{
    cell::{Cell, RefCell},
    io::{self, Read},
    mem,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Mutex,
    thread::JoinHandle,
    time::{Duration, Instant},
};

use super::{
    cache::{Cache, Entry, MAX_ENTRIES},
    decode::{Format, decode, plan},
    windows::{Disk, Facts, Local, listed_attributes, read, walk},
    *,
};

#[path = "../../tests/support/thumbnails.rs"]
mod samples;
use samples::*;

const DIRECTORY: u32 = 0x10;
const OFFLINE: u32 = 0x1000;
const REPARSE: u32 = 0x400;
const RECALL_ON_OPEN: u32 = 0x4_0000;
const RECALL_ON_READ: u32 = 0x40_0000;

// ---- 讀取 ----

/// 記錄開啟與讀取次數的磁碟。
struct FakeDisk {
    before: Result<u32, Failure>,
    after: u32,
    on_disk: bool,
    opened_as: PathBuf,
    /// 第一次與之後查詢到的版本。
    versions: [Version; 2],
    contents: Vec<u8>,
    asked: Cell<usize>,
    log: Rc<RefCell<Vec<&'static str>>>,
}

struct FakeFile(io::Cursor<Vec<u8>>, Rc<RefCell<Vec<&'static str>>>);

impl Read for FakeFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.1.borrow_mut().push("read");
        self.0.read(buffer)
    }
}

const FAKE: &str = r"\\?\C:\圖\a.png";

impl FakeDisk {
    fn new(contents: &[u8]) -> Self {
        let version = Version {
            size: contents.len() as u64,
            ..Default::default()
        };
        Self {
            before: Ok(0x20),
            after: 0x20,
            on_disk: true,
            opened_as: FAKE.into(),
            versions: [version; 2],
            contents: contents.to_vec(),
            asked: Cell::new(0),
            log: Rc::default(),
        }
    }

    fn read(&self, known: Option<Version>) -> Result<Option<(Version, Vec<u8>)>, Failure> {
        read(
            self,
            Path::new(r"C:\圖\a.png"),
            known,
            &CancelToken::default(),
        )
    }

    fn log(&self) -> Vec<&'static str> {
        self.log.borrow().clone()
    }
}

impl Disk for FakeDisk {
    type File = FakeFile;

    fn attributes(&self, path: &Path) -> Result<u32, Failure> {
        assert_eq!(path, Path::new(FAKE), "檢查與開啟使用同一個完整格式的路徑");
        self.before
    }

    fn open(&self, path: &Path) -> Result<FakeFile, Failure> {
        assert_eq!(path, Path::new(FAKE));
        self.log.borrow_mut().push("open");
        Ok(FakeFile(
            io::Cursor::new(self.contents.clone()),
            self.log.clone(),
        ))
    }

    fn facts(&self, _: &FakeFile) -> Result<Facts, Failure> {
        let asked = self.asked.replace(self.asked.get() + 1);
        Ok(Facts {
            attributes: self.after,
            on_disk: self.on_disk,
            path: self.opened_as.clone(),
            version: self.versions[asked.min(1)],
        })
    }
}

#[test]
fn refused_items_are_never_read() {
    let refused = [DIRECTORY, OFFLINE, REPARSE, RECALL_ON_OPEN, RECALL_ON_READ];
    for attribute in refused {
        let mut disk = FakeDisk::new(b"content");
        disk.before = Ok(0x20 | attribute);
        assert_eq!(disk.read(None).err(), Some(Failure::NotLocalFile));
        assert!(disk.log().is_empty(), "{attribute:#x} 不應開啟");

        // 檢查之後才換成不允許的項目：開啟了，但不讀取內容。
        let mut disk = FakeDisk::new(b"content");
        disk.after = 0x20 | attribute;
        assert_eq!(disk.read(None).err(), Some(Failure::NotLocalFile));
        assert_eq!(disk.log(), ["open"], "{attribute:#x}");
    }
    // 網路位置、映射磁碟與沒有權限，都在開啟之前結束。
    for failure in [Failure::NotLocalFile, Failure::Unreadable] {
        let mut disk = FakeDisk::new(b"content");
        disk.before = Err(failure);
        assert_eq!(disk.read(None).err(), Some(failure));
        assert!(disk.log().is_empty());
    }
    let disk = FakeDisk::new(b"content");
    let network = Path::new(r"\\server\share\a.png");
    let result = read(&disk, network, None, &CancelToken::default());
    assert_eq!(result.err(), Some(Failure::NotLocalFile));
    assert!(disk.log().is_empty());

    let mut disk = FakeDisk::new(b"content");
    disk.on_disk = false;
    assert_eq!(disk.read(None).err(), Some(Failure::NotLocalFile));
    assert_eq!(disk.log(), ["open"]);
    for elsewhere in [
        r"\\?\D:\圖\a.png",
        r"\\?\UNC\server\share\a.png",
        r"\\?\C:\圖\b.png",
    ] {
        let mut disk = FakeDisk::new(b"content");
        disk.opened_as = elsewhere.into();
        assert_eq!(disk.read(None).err(), Some(Failure::NotLocalFile));
        assert_eq!(disk.log(), ["open"]);
    }
}

#[test]
fn checking_stops_at_the_first_refused_folder() {
    const DEVICE: u32 = 0x40;
    const STEPS: [&str; 4] = [
        r"\\?\C:\圖",
        r"\\?\C:\圖\深",
        r"\\?\C:\圖\深\層",
        r"\\?\C:\圖\深\層\a.png",
    ];
    // 第 `at` 層得到 `answer`，回傳結果與查詢過的位置。
    let check = |at: usize, answer: fn(u32) -> io::Result<u32>, attribute: u32| {
        let mut asked = Vec::new();
        let result = walk(
            Path::new(STEPS[3]),
            |_| true,
            |step| {
                asked.push(step.to_path_buf());
                if asked.len() == at + 1 {
                    answer(attribute)
                } else {
                    Ok(if asked.len() == 4 { 0x20 } else { DIRECTORY })
                }
            },
        );
        assert_eq!(
            asked,
            STEPS[..asked.len()]
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        );
        (result, asked.len())
    };
    for at in 0..4 {
        for attribute in [DEVICE, REPARSE, OFFLINE, RECALL_ON_OPEN, RECALL_ON_READ] {
            // 不論是不是資料夾，都在這一層停下。
            for kind in [DIRECTORY, 0x20] {
                let result = check(at, Ok, kind | attribute);
                assert_eq!(
                    result,
                    (Err(Failure::NotLocalFile), at + 1),
                    "{attribute:#x}"
                );
            }
        }
        for error in [2, 3, 5, 32, 1920] {
            let result = check(
                at,
                |code| Err(io::Error::from_raw_os_error(code as i32)),
                error,
            );
            assert_eq!(result, (Err(Failure::NotLocalFile), at + 1), "{error}");
        }
    }
    assert_eq!(check(9, Ok, 0), (Ok(0x20), 4));
    // 最後一層是資料夾時由讀取端拒絕。
    assert_eq!(check(3, Ok, DIRECTORY), (Ok(DIRECTORY), 4));

    // 磁碟不在本機、不是磁碟路徑，或只有磁碟根目錄時，不查詢任何項目或沒有檔案。
    let never = |_: &Path| -> io::Result<u32> { panic!("不應查詢") };
    for (path, local) in [
        (STEPS[3], false),
        (r"\\server\share\a.png", true),
        (r"\\?\UNC\server\share\a.png", true),
        (r"\\.\C:\a.png", true),
        (r"C:a.png", true),
        (r"C:\", true),
    ] {
        let result = walk(Path::new(path), |_| local, never);
        assert_eq!(result, Err(Failure::NotLocalFile), "{path}");
    }
}

#[test]
fn reading_is_bounded_and_notices_changes() {
    let disk = FakeDisk::new(b"content");
    let (version, bytes) = disk.read(None).unwrap().unwrap();
    assert_eq!((bytes.as_slice(), version.size), (&b"content"[..], 7));
    // 大小寫不同仍是同一個位置。
    let mut disk = FakeDisk::new(b"content");
    disk.opened_as = r"\\?\c:\圖\A.PNG".into();
    assert!(disk.read(None).unwrap().is_some());
    // 版本相同時不讀取內容。
    let disk = FakeDisk::new(b"content");
    assert!(disk.read(Some(version)).unwrap().is_none());
    assert_eq!(disk.log(), ["open"]);

    // 開啟後變長或變短，或讀取期間改寫。
    for length in [6, 8, 7] {
        let mut disk = FakeDisk::new(&vec![1; length]);
        disk.versions = [version, version];
        if length == 7 {
            disk.versions[1].changed += 1;
        }
        assert_eq!(disk.read(None).err(), Some(Failure::Changed), "{length}");
    }
    // 宣告的大小超過上限時，一個位元組都不讀。
    for (size, expected) in [
        (MAX_FILE_BYTES, Failure::Changed),
        (MAX_FILE_BYTES + 1, Failure::TooLarge),
        (u64::MAX, Failure::TooLarge),
    ] {
        let mut disk = FakeDisk::new(b"content");
        disk.versions = [Version { size, ..version }; 2];
        assert_eq!(disk.read(None).err(), Some(expected));
        assert_eq!(disk.log().len() > 1, expected == Failure::Changed);
    }
    let cancel = CancelToken::default();
    cancel.cancel();
    let disk = FakeDisk::new(b"content");
    let result = read(&disk, Path::new(r"C:\圖\a.png"), None, &cancel);
    assert_eq!(result.err(), Some(Failure::Cancelled));
    assert_eq!(disk.log(), ["open"]);
}

fn sample(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("tmp")
        .join(format!("thumbnail {name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn real_files_are_read_and_released() {
    let root = sample("讀取");
    let long = root.join("長".repeat(120)).join("名".repeat(120));
    let exact = crate::paths::exact(&long).unwrap();
    std::fs::create_dir_all(&exact).unwrap();
    for path in [root.join("相片 & 100%.PNG"), long.join("e\u{301} 😀.png")] {
        let exact = crate::paths::exact(&path).unwrap();
        std::fs::write(&exact, b"first").unwrap();
        let read = |known| read(&Local, &path, known, &CancelToken::default());
        let (version, bytes) = read(None).unwrap().unwrap();
        assert_eq!(bytes, b"first");
        assert_ne!((version.volume, version.file), (0, 0));
        assert!(read(Some(version)).unwrap().is_none());

        // 長度、修改時間都相同的覆寫，仍看得出不同。
        let written = std::fs::metadata(&exact).unwrap().modified().unwrap();
        wait_for_file_clock(&root);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&exact)
            .unwrap();
        io::Write::write_all(&mut &file, b"other").unwrap();
        file.set_modified(written).unwrap();
        drop(file);
        let (changed, bytes) = read(Some(version)).unwrap().unwrap();
        assert_eq!(bytes, b"other");
        assert_eq!(
            (changed.size, changed.written),
            (version.size, version.written)
        );

        // 讀取期間仍可改名與刪除。
        let file = Local.open(&exact).unwrap();
        let moved = exact.with_file_name("改名.png");
        std::fs::rename(&exact, &moved).unwrap();
        std::fs::remove_file(&moved).unwrap();
        drop(file);
        assert_eq!(read(None).err(), Some(Failure::NotLocalFile));
    }
    // 實體檔剛好在大小上限，以及多一個位元組。
    let big = root.join("大小.png");
    for (size, expected) in [
        (MAX_FILE_BYTES, None),
        (MAX_FILE_BYTES + 1, Some(Failure::TooLarge)),
    ] {
        std::fs::File::create(&big).unwrap().set_len(size).unwrap();
        let result = read(&Local, &big, None, &CancelToken::default());
        assert_eq!(result.err(), expected, "{size}");
    }
    // 其他程式獨占時安靜失敗。
    let locked = root.join("獨占.png");
    let mut options = std::fs::OpenOptions::new();
    std::os::windows::fs::OpenOptionsExt::share_mode(options.write(true).create(true), 0);
    let holder = options.open(&locked).unwrap();
    let result = read(&Local, &locked, None, &CancelToken::default());
    assert_eq!(result.err(), Some(Failure::Unreadable));
    drop(holder);
    let folder = root.join("資料夾.png");
    std::fs::create_dir(&folder).unwrap();
    let result = read(&Local, &folder, None, &CancelToken::default());
    assert_eq!(result.err(), Some(Failure::NotLocalFile));
    std::fs::remove_dir_all(crate::paths::exact(&root).unwrap()).unwrap();
}

#[test]
fn files_behind_a_junction_are_not_read() {
    let root = sample("掛接");
    let real = root.join("實際");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("a.png"), b"content").unwrap();
    let link = root.join("掛接點");
    let made = std::process::Command::new("cmd")
        .args(["/d", "/c", "mklink", "/j"])
        .args([&link, &real])
        .output()
        .unwrap();
    assert!(made.status.success());
    let path = link.join("a.png");
    let result = read(&Local, &path, None, &CancelToken::default());
    assert_eq!(result.err(), Some(Failure::NotLocalFile));
    // 即使略過開啟前的檢查，開啟後的位置也會不同。
    let exact = crate::paths::exact(&path).unwrap();
    let facts = Local.facts(&Local.open(&exact).unwrap()).unwrap();
    assert_eq!(
        facts.path,
        crate::paths::exact(&real.join("a.png")).unwrap()
    );
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn folders_marked_as_offline_are_not_entered() {
    use ::windows::{
        Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW},
        core::HSTRING,
    };
    let root = sample("離線");
    let folder = root.join("上層");
    let deep = folder.join("下層");
    std::fs::create_dir_all(&deep).unwrap();
    let path = deep.join("a.png");
    std::fs::write(&path, b"content").unwrap();
    let mark = |path: &Path, attributes| {
        let path = HSTRING::from(path.as_os_str());
        // SAFETY: `path` 以 NUL 結尾，且在呼叫期間存活。
        unsafe { SetFileAttributesW(&path, FILE_FLAGS_AND_ATTRIBUTES(attributes)) }.unwrap();
    };
    let read = || read(&Local, &path, None, &CancelToken::default()).map(|found| found.is_some());
    assert_eq!(read(), Ok(true));
    // 磁碟上真的帶有離線屬性的資料夾與檔案；內容仍在本機，不涉及雲端。
    for (marked, kind) in [(&folder, DIRECTORY), (&deep, DIRECTORY), (&path, 0x20)] {
        mark(marked, kind | OFFLINE);
        let attributes = listed_attributes(&crate::paths::exact(marked).unwrap()).unwrap();
        assert_eq!(attributes & OFFLINE, OFFLINE);
        assert_eq!(read(), Err(Failure::NotLocalFile), "{marked:?}");
        mark(marked, kind);
        assert_eq!(read(), Ok(true));
    }
    // 名稱中的萬用字元不會比對到其他檔案。
    for name in ["*.png", "?.png", "a.<", "a\"png", ">.png"] {
        assert!(listed_attributes(&deep.join(name)).is_err(), "{name}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

// ---- 解碼 ----

fn thumbnail(bytes: &[u8], frame: u32) -> Result<Pixels, Failure> {
    decode(bytes, &plan(bytes)?, frame)
}

fn pixel(pixels: &Pixels, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * pixels.width + x) * 4) as usize;
    let [blue, green, red, alpha] = pixels.bgra[at..at + 4].try_into().unwrap();
    [red, green, blue, alpha]
}

fn assert_near(actual: [u8; 4], expected: [u8; 4], what: &str) {
    let near = actual
        .iter()
        .zip(expected)
        .all(|(&a, b)| a.abs_diff(b) <= 6);
    assert!(near, "{what}：{actual:?}，應為 {expected:?}");
}

#[test]
fn images_fit_the_frame_without_distortion() {
    for kind in Kind::ALL {
        let bytes = kind.encode(800, 400, CORNERS, 1);
        for (frame, size) in [
            (64, (64, 32)),
            (128, (128, 64)),
            (192, (192, 96)),
            (256, (256, 128)),
        ] {
            let pixels = thumbnail(&bytes, frame).unwrap();
            assert_eq!((pixels.width, pixels.height), size, "{kind:?}");
            assert_eq!(pixels.bgra.len(), pixels.bgra.capacity());
            let (right, bottom) = (size.0 - 1, size.1 - 1);
            for (index, (x, y)) in [(0, 0), (right, 0), (0, bottom), (right, bottom)]
                .into_iter()
                .enumerate()
            {
                assert_near(
                    pixel(&pixels, x, y),
                    CORNERS[index],
                    &format!("{kind:?} {frame}"),
                );
            }
        }
    }
    assert_eq!(fit(400, 800, 128), (64, 128));
    assert_eq!(fit(16_384, 1, 128), (128, 1));
    assert_eq!(fit(1, 1, 64), (64, 64));
    assert_eq!(fit(333, 500, 80), (53, 80));
    // 比邊框小的圖片放大到同樣的框內，顏色不外溢。
    let pixels = thumbnail(&solid(Kind::Png, 3, 2, RED), 64).unwrap();
    assert_eq!((pixels.width, pixels.height), (64, 43));
    assert!(pixels.bgra.chunks(4).all(|pixel| pixel == [0, 0, 255, 255]));
    let pixels = thumbnail(&LOSSY_WEBP, 32).unwrap();
    assert_eq!((pixels.width, pixels.height), (32, 16));
    assert_near(pixel(&pixels, 2, 8), RED, "有損 WebP 左側");
    assert_near(pixel(&pixels, 29, 8), BLUE, "有損 WebP 右側");
}

#[test]
fn orientation_marks_turn_and_mirror_the_image() {
    // 轉正後左上、右上、左下、右下原本所在的角落。
    let expected = [
        (1, [0, 1, 2, 3]),
        (2, [1, 0, 3, 2]),
        (3, [3, 2, 1, 0]),
        (4, [2, 3, 0, 1]),
        (5, [0, 2, 1, 3]),
        (6, [2, 0, 3, 1]),
        (7, [3, 1, 2, 0]),
        (8, [1, 3, 0, 2]),
        // 無效的標記照原樣顯示。
        (9, [0, 1, 2, 3]),
    ];
    for kind in Kind::ALL {
        for (mark, corners) in expected {
            let pixels = thumbnail(&kind.encode(800, 400, CORNERS, mark), 128).unwrap();
            let turned = (5..=8).contains(&mark);
            let size = if turned { (64, 128) } else { (128, 64) };
            assert_eq!((pixels.width, pixels.height), size, "{kind:?} {mark}");
            let (right, bottom) = (size.0 - 1, size.1 - 1);
            for ((x, y), corner) in [(0, 0), (right, 0), (0, bottom), (right, bottom)]
                .into_iter()
                .zip(corners)
            {
                let what = format!("{kind:?} 標記 {mark} ({x}, {y})");
                assert_near(pixel(&pixels, x, y), CORNERS[corner], &what);
            }
        }
    }
}

#[test]
fn transparency_is_kept_without_colored_edges() {
    let half = [255, 0, 0, 128];
    // 看不見的部分帶有綠色，縮小後不能混進邊緣。
    let hidden = [0, 255, 0, 0];
    for kind in [Kind::Png, Kind::WebP] {
        let pixels = thumbnail(&solid(kind, 300, 90, CLEAR), 64).unwrap();
        assert!(pixels.bgra.iter().all(|&byte| byte == 0), "{kind:?} 全透明");
        let pixels = thumbnail(&solid(kind, 300, 90, half), 64).unwrap();
        assert!(pixels.bgra.chunks(4).all(|pixel| pixel == [0, 0, 255, 128]));
        let bytes = kind.encode(101, 101, [half, hidden, half, hidden], 1);
        let pixels = thumbnail(&bytes, 64).unwrap();
        for x in 0..64 {
            let [red, green, blue, alpha] = pixel(&pixels, x, 32);
            assert_eq!((green, blue), (0, 0), "{kind:?} {x}");
            assert!(alpha == 0 || red == 255);
        }
        assert_eq!(pixel(&pixels, 63, 0), CLEAR);
    }
}

#[test]
fn deep_and_gray_images_are_supported() {
    use image::{ExtendedColorType as Color, ImageEncoder, codecs::png::PngEncoder};
    let deep = |values: &[u16]| {
        let row = values.iter().flat_map(|value| value.to_ne_bytes());
        row.collect::<Vec<u8>>().repeat(16)
    };
    let cases = [
        ([200].repeat(16), Color::L8, [200, 200, 200, 255]),
        ([200, 90].repeat(16), Color::La8, [200, 200, 200, 90]),
        ([1, 2, 3].repeat(16), Color::Rgb8, [1, 2, 3, 255]),
        (deep(&[51_400]), Color::L16, [200, 200, 200, 255]),
        (deep(&[51_400, 23_130]), Color::La16, [200, 200, 200, 90]),
        (deep(&[257, 514, 771]), Color::Rgb16, [1, 2, 3, 255]),
        (
            deep(&[65_535, 0, 771, 65_535]),
            Color::Rgba16,
            [255, 0, 3, 255],
        ),
    ];
    for (data, color, expected) in cases {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(&data, 4, 4, color)
            .unwrap();
        for frame in [2, 4, 9] {
            let pixels = thumbnail(&bytes, frame).unwrap();
            assert_eq!(pixel(&pixels, 1, 1), expected, "{color:?} {frame}");
        }
    }
}

#[test]
fn damaged_and_animated_files_have_no_thumbnail() {
    for kind in Kind::ALL {
        let bytes = kind.encode(800, 400, CORNERS, 1);
        let half = bytes.len() / 2;
        for length in [0, 1, 4, 13, 30, half, bytes.len() - 12] {
            let result = thumbnail(&bytes[..length], 64);
            assert_eq!(result.err(), Some(Failure::Invalid), "{kind:?} {length}");
        }
        // 檔案最後少 3 個位元組。PNG 此時只缺結尾區塊的檢查碼，影像資料完整，仍可顯示；
        // 少 12 個位元組則整個結尾區塊都不在，視為不完整。JPEG 與 WebP 一律視為不完整。
        let result = thumbnail(&bytes[..bytes.len() - 3], 64);
        if kind == Kind::Png {
            assert_eq!(result, thumbnail(&bytes, 64));
            assert_eq!(result.unwrap().width, 64);
        } else {
            assert_eq!(result.err(), Some(Failure::Invalid), "{kind:?}");
        }
    }
    for other in [
        &b"plain text"[..],
        b"GIF89a\x01\0\x01\0",
        b"BM\0\0\0\0",
        b"<svg/>",
    ] {
        assert_eq!(plan(other).err(), Some(Failure::Invalid));
    }
    let png = solid(Kind::Png, 8, 8, RED);
    assert_eq!(thumbnail(&apng(&png), 64).err(), Some(Failure::Animated));
    let canvas = webp_canvas(0b10, 8, 8);
    assert_eq!(
        plan(&webp(&[(b"VP8X", &canvas)])).err(),
        Some(Failure::Animated)
    );
    let canvas = webp_canvas(0, 8, 8);
    let frames = webp(&[(b"VP8X", &canvas), (b"ANMF", &[0; 40])]);
    assert_eq!(plan(&frames).err(), Some(Failure::Animated));
}

#[test]
fn dimensions_are_checked_before_decoding() {
    for (size, expected) in [
        ((0, 1), Err(Failure::Invalid)),
        ((1, 0), Err(Failure::Invalid)),
        ((1, 1), Ok(())),
        ((16_384, 1), Ok(())),
        ((1, 16_384), Ok(())),
        ((16_385, 1), Err(Failure::TooLarge)),
        ((1, 16_385), Err(Failure::TooLarge)),
        ((8_000, 5_000), Ok(())),
        ((40_000, 1_000), Err(Failure::TooLarge)),
        ((8_000, 5_001), Err(Failure::TooLarge)),
        ((u32::MAX, u32::MAX), Err(Failure::TooLarge)),
    ] {
        assert_eq!(check_size(size.0, size.1), expected, "{size:?}");
        assert_eq!(plan(&png_header(size.0, size.1)).map(|_| ()), expected);
    }
    // 直接改寫真圖檔頭中的尺寸。
    let mut jpeg = solid(Kind::Jpeg, 8, 8, RED);
    let frame = jpeg
        .windows(2)
        .position(|pair| pair == [0xff, 0xc0])
        .unwrap();
    jpeg[frame + 5..frame + 9].copy_from_slice(&[0xff; 4]);
    assert_eq!(plan(&jpeg).err(), Some(Failure::TooLarge));
    jpeg[frame + 5..frame + 7].copy_from_slice(&[0, 0]);
    assert_eq!(plan(&jpeg).err(), Some(Failure::Invalid));
    let huge = webp(&[(b"VP8X", &webp_canvas(0, 1 << 24, 1 << 24))]);
    assert_eq!(plan(&huge).err(), Some(Failure::Invalid), "沒有影像資料");

    // 解碼器會依這些宣告直接配置記憶體，因此先拒絕。
    let lossy = &LOSSY_WEBP[20..];
    let canvas = webp_canvas(0, 8, 8);
    let mismatched = webp(&[(b"VP8X", &canvas), (b"VP8 ", lossy)]);
    assert_eq!(plan(&mismatched).err(), Some(Failure::Invalid));
    let canvas = webp_canvas(0, 32, 16);
    let mut forged = webp(&[(b"VP8X", &canvas), (b"VP8 ", lossy), (b"EXIF", &[0; 8])]);
    assert!(plan(&forged).is_ok());
    let length = forged.len();
    forged[length - 12..length - 8].copy_from_slice(&[0xf0, 0xff, 0xff, 0xff]);
    assert_eq!(plan(&forged).err(), Some(Failure::Invalid));
}

/// 只有檔頭與結尾的 JPEG。`samples` 是各成分的取樣倍率，`scanned` 是第一次掃描的成分數。
fn jpeg_header(marker: u8, size: (u16, u16), samples: &[u8], scanned: u8) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xd8, 0xff, marker];
    bytes.extend((8 + 3 * samples.len() as u16).to_be_bytes());
    bytes.push(8);
    bytes.extend(size.1.to_be_bytes());
    bytes.extend(size.0.to_be_bytes());
    bytes.push(samples.len() as u8);
    for (index, sample) in (1..).zip(samples) {
        bytes.extend([index, *sample, 0]);
    }
    bytes.extend([0xff, 0xda]);
    bytes.extend((6 + 2 * u16::from(scanned)).to_be_bytes());
    bytes.push(scanned);
    bytes.extend((1..=scanned).flat_map(|index| [index, 0]));
    bytes.extend([0, 63, 0, 0xff, 0xd9]);
    bytes
}

/// 全黑、但宣告 `groups` 組霍夫曼表的無損 WebP 影像區塊。
fn grouped_image(width: u32, height: u32, groups: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut used = 0;
    let mut put = |value: u32, count: u32| {
        for bit in 0..count {
            if used % 8 == 0 {
                bytes.push(0);
            }
            *bytes.last_mut().unwrap() |= ((value >> bit & 1) as u8) << (used % 8);
            used += 1;
        }
    };
    put(0x2f, 8);
    put(width - 1, 14);
    put(height - 1, 14);
    // 有透明度、版本 0、無轉換、無快取；分組圖每格 4 像素、無快取。
    for (value, count) in [(1, 1), (0, 3), (0, 1), (0, 1), (1, 1), (0, 3), (0, 1)] {
        put(value, count);
    }
    // 只有一個符號的編碼；分組圖整張都是最後一組。
    let last = groups - 1;
    for symbol in [last & 255, last >> 8, 0, 0, 0] {
        put(0b101, 3);
        put(symbol, 8);
    }
    for _ in 0..groups * 5 {
        put(0b101, 3);
        put(0, 8);
    }
    bytes
}

const LIMIT: u64 = 1 << 30;

#[test]
fn decoding_memory_is_estimated_from_the_header() {
    const PIXELS: u64 = 40_000_000;
    const METADATA: u64 = 16 << 20;
    let mut png = png_header(8_000, 5_000);
    let found = plan(&png).unwrap();
    assert_eq!(
        (found.format, found.buffers),
        (Format::Png, PIXELS * 4 + METADATA)
    );
    png[24] = 16;
    assert_eq!(plan(&png).unwrap().buffers, PIXELS * 8 + METADATA);

    // 最大尺寸的 JPEG，扣除與內容長度、寬度有關的部分後，每個像素需要的位元組。
    let buffers = |marker, samples: &[u8], scanned| {
        let bytes = jpeg_header(marker, (8_000, 5_000), samples, scanned);
        let found = plan(&bytes).unwrap();
        assert_eq!((found.format, found.size), (Format::Jpeg, (8_000, 5_000)));
        assert!(found.buffers <= LIMIT);
        found.buffers - bytes.len() as u64 * 4 - 8_000 * 1024
    };
    let full = [0x11; 4];
    assert_eq!(buffers(0xc0, &full[..3], 3), PIXELS * 4);
    assert_eq!(
        buffers(0xc2, &full[..3], 1),
        PIXELS * 4 + PIXELS * 3 * 17 / 8
    );
    assert_eq!(buffers(0xc0, &full[..3], 1), PIXELS * (4 + 12));
    assert_eq!(buffers(0xc0, &full, 1), PIXELS * (4 + 16));
    // 彩度只有四分之一。高度補滿到 16 的倍數。
    assert_eq!(
        buffers(0xc0, &[0x22, 0x11, 0x11], 1),
        PIXELS * 4 + 8_000 * 5_008 * 6
    );
    // 細長的圖片，係數依補滿後的高度計算。
    let thin = jpeg_header(0xc2, (16_384, 1), &[0x14], 1);
    let expected = 16_384 * 32 * 17 / 8 + 16_384 * 4 + 16_384 * 1024 + thin.len() as u64 * 4;
    assert_eq!(plan(&thin).unwrap().buffers, expected);

    // 有損 WebP 另帶壓縮的透明度，以及最大的無損 WebP。
    let canvas = webp_canvas(0x10, 8_000, 5_000);
    let mut lossy = LOSSY_WEBP[20..].to_vec();
    lossy[6..10].copy_from_slice(&[0x40, 0x1f, 0x88, 0x13]);
    let mut alpha = vec![1];
    alpha.extend(&grouped_image(1, 1, 2_600)[5..]);
    for chunks in [
        &[(b"VP8X", &canvas[..]), (b"ALPH", &alpha), (b"VP8 ", &lossy)][..],
        &[(b"VP8L", &grouped_image(8_000, 5_000, 2_600))],
    ] {
        let found = plan(&webp(chunks)).unwrap();
        assert_eq!((found.format, found.size), (Format::WebP, (8_000, 5_000)));
        assert!((PIXELS * 9..LIMIT).contains(&found.buffers), "{found:?}");
    }
}

#[test]
fn implausible_headers_are_refused_before_decoding() {
    let size = (8_000, 5_000);
    let full = [0x11; 12];
    assert!(plan(&jpeg_header(0xc0, size, &full[..3], 3)).is_ok());
    // 成分數、取樣倍率與掃描的成分數不合理。
    for (samples, scanned) in [
        (&full[..], 3),
        (&full[..5], 3),
        (&[], 1),
        (&full[..3], 0),
        (&full[..3], 4),
        (&[0x31], 1),
        (&[0x81], 1),
        (&[0x01], 1),
        (&[0x10], 1),
        (&[0x15], 1),
    ] {
        let bytes = jpeg_header(0xc0, size, samples, scanned);
        let what = format!("{samples:x?} {scanned}");
        assert_eq!(plan(&bytes).err(), Some(Failure::Invalid), "{what}");
    }
    let valid = jpeg_header(0xc0, size, &full[..3], 3);
    // 宣告的長度與成分數不符。
    for (at, value) in [(5, 18), (5, 1), (4, 0xff), (24, 13), (24, 200)] {
        let mut bytes = valid.clone();
        bytes[at] = value;
        assert_eq!(plan(&bytes).err(), Some(Failure::Invalid), "{at} {value}");
    }
    // 尺寸不同的第二個檔頭，或解碼器會有不同解讀的標記。
    let small = jpeg_header(0xc0, (8, 8), &full[..1], 1);
    for extra in [
        &small[2..15],
        &[0xff, 0x00, 0, 2],
        &[0xff, 0x01, 0, 2],
        &[0xff, 0xd0, 0, 2],
        &[0xff, 0xd8, 0, 2],
        &[0xff, 0xc9, 0, 2],
        &[0xff, 0xe0, 0, 1],
        &[0xff, 0xe0, 0xff, 0xff],
    ] {
        let bytes = [&valid[..2], extra, &valid[2..]].concat();
        assert_eq!(plan(&bytes).err(), Some(Failure::Invalid), "{extra:x?}");
    }
    // 補位與其他描述資料可以略過。
    let bytes = [
        &valid[..2],
        &[0xff, 0xff, 0xff, 0xfe, 0, 4, 1, 2],
        &valid[2..],
    ]
    .concat();
    assert_eq!(plan(&bytes).unwrap().size, (8_000, 5_000));

    // 影像與透明度重複時，解碼器只用其中之一，不能各自累計，也不能猜是哪一個。
    let canvas = webp_canvas(0x10, 32, 16);
    let canvas = (b"VP8X", &canvas[..]);
    let lossy = (b"VP8 ", &LOSSY_WEBP[20..]);
    let lossless = grouped_image(32, 16, 1);
    let lossless = (b"VP8L", &lossless[..]);
    let alpha = (b"ALPH", &[0; 513][..]);
    for valid in [
        &[lossy][..],
        &[lossless],
        &[canvas, alpha, lossy],
        &[canvas, lossless],
    ] {
        assert!(plan(&webp(valid)).is_ok(), "{valid:?}");
    }
    for repeated in [
        &[lossy, lossy][..],
        &[lossless, lossless],
        &[lossy, lossless],
        &[canvas, lossy, lossy],
        &[canvas, lossless, lossy],
        &[canvas, canvas, lossy],
        &[canvas, alpha, alpha, lossy],
        &[lossy, canvas],
        &[alpha, lossy],
    ] {
        let kinds: Vec<_> = repeated.iter().map(|chunk| chunk.0).collect();
        let result = plan(&webp(repeated));
        assert_eq!(result.err(), Some(Failure::Invalid), "{kinds:?}");
    }
}

#[test]
fn lossless_webp_tables_are_counted() {
    // 解碼器與估計對組數的理解一致：真的解得出來，而且每組的估計相同。
    let make = |groups| webp(&[(b"VP8L", &grouped_image(64, 64, groups))]);
    let buffers = |groups| {
        let bytes = make(groups);
        plan(&bytes).unwrap().buffers - bytes.len() as u64
    };
    let each = buffers(2) - buffers(1);
    assert!(each > 5 * 2048);
    for groups in [1, 2, 255, 256, 257, 3_000] {
        assert_eq!(buffers(groups), buffers(1) + each * u64::from(groups - 1));
        let pixels = thumbnail(&make(groups), 32).unwrap();
        assert_eq!((pixels.width, pixels.height), (32, 32));
    }
    // 不到 500 KB、64×64 的檔案就能要求解碼器配置 65,536 組。
    let bytes = make(65_536);
    assert!(bytes.len() < 500_000);
    assert_eq!(plan(&bytes).err(), Some(Failure::TooLarge));
    // 在得知組數之前或之後中斷。
    let image = grouped_image(64, 64, 300);
    for length in [5, 6, 9, 12, 20, 400] {
        let bytes = webp(&[(b"VP8L", &image[..length])]);
        assert_eq!(plan(&bytes).is_err(), length <= 12, "{length}");
        assert_eq!(thumbnail(&bytes, 32).err(), Some(Failure::Invalid));
    }
}

/// 估計在保護解碼器中止的範圍之外執行，遇到任何內容都不能中止。
#[test]
fn estimates_survive_damaged_files() {
    let mut files: Vec<_> = Kind::ALL
        .iter()
        .map(|kind| kind.encode(40, 30, CORNERS, 1))
        .collect();
    files.push(LOSSY_WEBP.to_vec());
    files.push(webp(&[(b"VP8L", &grouped_image(64, 64, 40))]));
    files.push(jpeg_header(0xc2, (100, 100), &[0x22, 0x11, 0x11], 3));
    let mut state = 1u64;
    let mut random = |limit: usize| {
        state = (state.wrapping_mul(6_364_136_223_846_793_005)).wrapping_add(1);
        (state >> 33) as usize % limit
    };
    for file in &files {
        assert!(plan(file).is_ok());
        for _ in 0..4_000 {
            let mut bytes = file.clone();
            for _ in 0..1 + random(4) {
                // 多數落在決定解讀方式的開頭。
                let end = if random(3) == 0 { bytes.len() } else { 80 };
                let at = random(end.min(bytes.len()));
                bytes[at] = random(256) as u8;
            }
            if random(8) == 0 {
                bytes.truncate(random(bytes.len()));
            }
            if let Ok(plan) = plan(&bytes) {
                assert!(plan.buffers <= LIMIT);
                assert_eq!(check_size(plan.size.0, plan.size.1), Ok(()));
            }
        }
    }
}

/// 等到 `ready` 成立。工作先結束或超過時間時回傳原因，不會一直等下去。
fn wait_for<T>(
    worker: &JoinHandle<T>,
    limit: Duration,
    ready: impl Fn() -> bool,
) -> Result<(), &'static str> {
    let started = Instant::now();
    while !ready() {
        // 先確認結束，再看一次條件，才不會漏掉結束前剛成立的情況。
        if worker.is_finished() {
            return if ready() {
                Ok(())
            } else {
                Err("工作已結束")
            };
        }
        if started.elapsed() > limit {
            return Err("等候逾時");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

#[test]
fn heavy_images_wait_for_each_other_and_can_be_cancelled() {
    const LIMIT: Duration = Duration::from_secs(30);
    let heavy = Arc::new(Mutex::new(()));
    let root = sample("排隊");
    let path = root.join("大.png");
    std::fs::write(&path, png_header(8_000, 5_000)).unwrap();
    // 前一張圖片還沒完成時開始處理 `path`，等到 `ready` 成立再取消。
    // 不論等候的結果，都先取消、釋放並等工作結束，才回傳供檢查。
    let run = |path: &Path, limit, ready: fn(&Usage) -> bool| {
        let cancel = CancelToken::default();
        let request = Request {
            place: Place::new(path, 64),
            known: None,
            cancel: cancel.clone(),
            usage: Arc::default(),
        };
        let usage = request.usage.clone();
        let turn = heavy.lock().unwrap();
        let worker = std::thread::spawn({
            let heavy = heavy.clone();
            move || load(&Local, &request, &heavy).err()
        });
        let waited = wait_for(&worker, limit, || ready(&usage));
        if waited.is_ok() {
            // 給錯誤的實作一點時間提早開始解碼。
            std::thread::sleep(Duration::from_millis(50));
        }
        let early = usage.decoding.peak();
        cancel.cancel();
        drop(turn);
        let failure = worker.join().expect("工作不應中止");
        assert_eq!(early, 0, "前一張完成之前不解碼");
        assert_eq!((usage.decoding.peak(), usage.input.now()), (0, 0));
        assert!(heavy.try_lock().is_ok(), "不遺留鎖定");
        (waited, failure)
    };
    let holding = |usage: &Usage| usage.input.now() > 0;
    let cancelled = Some(Failure::Cancelled);
    assert_eq!(run(&path, LIMIT, holding), (Ok(()), cancelled));
    // 讀檔失敗時工作直接結束，不會等不存在的進度。
    let missing = Some(Failure::NotLocalFile);
    let result = run(&root.join("沒有.png"), LIMIT, holding);
    assert_eq!(result, (Err("工作已結束"), missing));
    // 條件一直不成立時，到了時間就停止並收尾。
    let result = run(&path, Duration::from_millis(100), |_| false);
    assert_eq!(result, (Err("等候逾時"), cancelled));
    std::fs::remove_dir_all(root).unwrap();
}

// ---- 調度與快取 ----

fn place(name: &str) -> Place {
    Place::new(Path::new(name), 4)
}

fn want(name: &str, fresh: u64, visible: bool) -> Want {
    Want {
        place: place(name),
        fresh,
        forced: 0,
        visible,
    }
}

fn wants<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<Want> {
    names.into_iter().map(|name| want(name, 0, true)).collect()
}

fn loader(cache_bytes: usize) -> Loader<&'static str> {
    Loader::new(Limits {
        cache_bytes,
        ..Default::default()
    })
}

fn image(name: &'static str) -> Result<Finished<&'static str>, Failure> {
    Ok(Finished::Image(Version::default(), name, 64))
}

fn name(job: &Job) -> String {
    job.request.place.path.to_string_lossy().into_owned()
}

fn cached(loader: &Loader<&'static str>, name: &str) -> Option<&'static str> {
    loader.image(&place(name), 0, 0).copied()
}

#[test]
fn work_is_limited_and_visible_items_come_first() {
    let mut loader = loader(1 << 20);
    let names: Vec<String> = (0..200).map(|index| format!("{index:03}")).collect();
    let list = |visible: usize| -> Vec<Want> {
        let items = names.iter().enumerate();
        items
            .map(|(index, name)| want(name, 0, index < visible))
            .collect()
    };
    loader.demand(1, list(150));
    assert_eq!(loader.stats().waiting, 64);
    let mut done = Vec::new();
    let mut jobs = Vec::new();
    loop {
        while let Some(job) = loader.next_job() {
            jobs.push(job);
        }
        assert!(loader.stats().running <= 2 && loader.stats().waiting <= 64);
        if jobs.is_empty() {
            break;
        }
        let job = jobs.remove(0);
        done.push(name(&job));
        assert_eq!(loader.finish(job.id, image("x")), [1]);
        // 每次完成都會重新繪製，並再次提出需求。
        loader.demand(1, list(150));
    }
    assert_eq!(done, names, "超過等候上限的項目最後也會補上，可見的在前");
    let stats = loader.stats();
    assert_eq!((stats.running_peak, stats.waiting_peak), (2, 64));
    assert_eq!((stats.decoded, stats.misses, stats.hits), (200, 200, 0));
    // 離開後再回來，直接使用快取。
    loader.demand(1, Vec::new());
    loader.demand(1, list(10));
    assert!(loader.next_job().is_none());
    assert_eq!(loader.stats().hits, 200);

    // 滿載時，新的可見項目擠掉預取。
    let mut loader = self::loader(1 << 20);
    loader.demand(1, list(0));
    loader.demand(2, wants(["new"]));
    assert_eq!(loader.stats().waiting, 64);
    assert_eq!(name(&loader.next_job().unwrap()), "new");
}

#[test]
fn tabs_share_work_and_cancel_independently() {
    let mut loader = loader(1 << 20);
    loader.demand(1, wants(["a", "b", "c"]));
    let a = loader.next_job().unwrap();
    loader.demand(2, wants(["a", "c"]));
    let b = loader.next_job().unwrap();
    assert_eq!((name(&a).as_str(), name(&b).as_str()), ("a", "b"));
    assert_eq!(loader.stats().waiting, 1, "同一張只排一次");
    // 第一個分頁離開：只有它需要的 b 取消。
    loader.demand(1, Vec::new());
    assert!(!a.request.cancel.is_cancelled());
    assert!(b.request.cancel.is_cancelled());
    assert_eq!(loader.stats().waiting, 1);
    // 已取消的工作仍佔用名額，完成後丟棄。
    assert!(loader.next_job().is_none());
    assert!(loader.finish(b.id, image("late")).is_empty());
    assert_eq!((cached(&loader, "b"), loader.stats().discarded), (None, 1));
    assert_eq!(loader.finish(a.id, image("A")), [2]);
    assert_eq!(cached(&loader, "a"), Some("A"));
    // 重複的回覆不再處理。
    assert!(loader.finish(a.id, image("again")).is_empty());
    assert_eq!(cached(&loader, "a"), Some("A"));
    // 取消後又需要時重新讀取，不沿用被取消的工作。
    let c = loader.next_job().unwrap();
    loader.demand(2, Vec::new());
    loader.demand(2, wants(["c"]));
    let again = loader.next_job().unwrap();
    assert_eq!((name(&c), name(&again)), ("c".into(), "c".into()));
    assert_eq!(loader.finish(again.id, image("new")), [2]);
    assert!(loader.finish(c.id, image("old")).is_empty());
    assert_eq!(cached(&loader, "c"), Some("new"));
}

#[test]
fn reloading_rejects_everything_read_before() {
    let mut loader = loader(1 << 20);
    loader.demand(1, wants(["a"]));
    let old = loader.next_job().unwrap();
    // 重新整理後，進行中的舊工作即使仍有其他分頁需要，也不能滿足新的需求。
    loader.demand(2, wants(["a"]));
    let stamp = loader.stamp();
    let again = Want {
        forced: stamp,
        ..want("a", stamp, true)
    };
    loader.demand(1, vec![again.clone()]);
    let new = loader.next_job().unwrap();
    assert_eq!(new.request.known, None, "必須重新讀取內容");
    assert_eq!(loader.finish(new.id, image("new")), [1]);
    assert_eq!(loader.finish(old.id, image("old")), [2]);
    assert_eq!(loader.image(&place("a"), stamp, stamp), Some(&"new"));
    assert_eq!(cached(&loader, "a"), Some("new"), "較舊的結果不能覆蓋");

    // 只是再次進入資料夾時，先核對檔案；沒有變動就不解碼。
    let entered = loader.stamp();
    assert_eq!(loader.image(&place("a"), entered, 0), None);
    loader.demand(1, vec![want("a", entered, true)]);
    let check = loader.next_job().unwrap();
    assert_eq!(check.request.known, Some(Version::default()));
    loader.finish(check.id, Ok(Finished::Unchanged));
    assert_eq!(loader.image(&place("a"), entered, 0), Some(&"new"));
    // 核對中的工作可能沿用舊內容，因此不能滿足強制重讀。
    let entered = loader.stamp();
    loader.demand(1, vec![want("a", entered, true)]);
    let check = loader.next_job().unwrap();
    let stamp = loader.stamp();
    loader.demand(
        2,
        vec![Want {
            forced: stamp,
            ..want("a", 0, true)
        }],
    );
    assert_eq!(loader.next_job().unwrap().request.known, None);
    assert_eq!(loader.finish(check.id, Ok(Finished::Unchanged)), [1]);
    assert_eq!(loader.image(&place("a"), 0, stamp), None);
}

/// 「a」已有一次讀取的內容；第一個分頁強制重讀，第二個分頁較晚開始核對舊內容。
fn reread_and_check() -> (Loader<&'static str>, Job, Job, [Want; 2]) {
    let version = |file| Version {
        file,
        ..Default::default()
    };
    let mut loader = loader(1 << 20);
    loader.demand(1, wants(["a"]));
    let first = loader.next_job().unwrap();
    loader.finish(first.id, Ok(Finished::Image(version(1), "A", 64)));
    let stamp = loader.stamp();
    let forced = Want {
        forced: stamp,
        ..want("a", stamp, true)
    };
    loader.demand(1, vec![forced.clone()]);
    let reread = loader.next_job().unwrap();
    assert_eq!(reread.request.known, None);
    let entered = want("a", loader.stamp(), true);
    loader.demand(2, vec![entered.clone()]);
    let check = loader.next_job().unwrap();
    assert_eq!(check.request.known, Some(version(1)));
    (loader, reread, check, [forced, entered])
}

fn shown(loader: &Loader<&'static str>, want: &Want) -> Option<&'static str> {
    loader.image(&want.place, want.fresh, want.forced).copied()
}

#[test]
fn an_unchanged_file_only_confirms_what_was_checked() {
    let other = || {
        let version = Version {
            file: 2,
            ..Default::default()
        };
        Ok(Finished::Image(version, "B", 64))
    };
    // 核對期間換成另一次讀取的內容，或換成失敗紀錄：核對的是舊內容，不能替它擔保。
    for outcome in [other(), Err(Failure::Changed)] {
        let expected = outcome.is_ok().then_some("B");
        let (mut loader, reread, check, [forced, entered]) = reread_and_check();
        assert_eq!(loader.finish(reread.id, outcome), [1]);
        assert_eq!(loader.finish(check.id, Ok(Finished::Unchanged)), [2]);
        assert_eq!(shown(&loader, &entered), None);
        assert_eq!(shown(&loader, &forced), expected);
        assert_eq!(loader.stats().reused, 0);
        // 重新繪製後再確認一次就能補齊，不會反覆。
        loader.demand(2, vec![entered.clone()]);
        let again = loader.next_job().unwrap();
        assert_eq!(again.request.known.is_some(), expected.is_some());
        let result = expected.map_or_else(other, |_| Ok(Finished::Unchanged));
        assert_eq!(loader.finish(again.id, result), [2]);
        assert_eq!(shown(&loader, &entered), Some("B"));
        loader.demand(2, vec![entered]);
        assert!(loader.next_job().is_none());
    }

    // 反過來先完成核對：舊內容經過確認，較早開始的重讀不能覆蓋，但也不能拿舊內容充數。
    let (mut loader, reread, check, [forced, entered]) = reread_and_check();
    assert_eq!(loader.finish(check.id, Ok(Finished::Unchanged)), [2]);
    assert_eq!(shown(&loader, &entered), Some("A"));
    assert_eq!(loader.finish(reread.id, other()), [1]);
    assert_eq!(shown(&loader, &entered), Some("A"));
    assert_eq!(shown(&loader, &forced), None);
    loader.demand(1, vec![forced.clone()]);
    let again = loader.next_job().unwrap();
    assert_eq!(again.request.known, None);
    loader.finish(again.id, other());
    assert_eq!(shown(&loader, &forced), Some("B"));
    assert_eq!(shown(&loader, &entered), Some("B"));

    // 強制重讀的分頁離開後，它的結果丟棄；核對的內容沒有換過，仍可確認。
    let (mut loader, reread, check, [_, entered]) = reread_and_check();
    loader.demand(1, Vec::new());
    assert!(loader.finish(reread.id, other()).is_empty());
    assert_eq!(loader.finish(check.id, Ok(Finished::Unchanged)), [2]);
    assert_eq!(shown(&loader, &entered), Some("A"));
    // 核對的分頁離開後，它的結果不影響換上的內容。
    let (mut loader, reread, check, [forced, entered]) = reread_and_check();
    loader.demand(2, Vec::new());
    loader.finish(reread.id, other());
    assert!(loader.finish(check.id, Ok(Finished::Unchanged)).is_empty());
    assert_eq!(shown(&loader, &forced), Some("B"));
    assert_eq!(shown(&loader, &entered), None);
}

#[test]
fn entries_dropped_during_a_check_are_read_again() {
    // 容量只放得下一張。
    let mut loader = loader(64 + 256 + 1);
    loader.demand(1, wants(["a"]));
    let first = loader.next_job().unwrap();
    loader.finish(first.id, image("A"));
    let entered = want("a", loader.stamp(), true);
    loader.demand(1, vec![entered.clone()]);
    let check = loader.next_job().unwrap();
    assert!(check.request.known.is_some());
    loader.demand(2, wants(["b"]));
    let other = loader.next_job().unwrap();
    loader.finish(other.id, image("B"));
    assert_eq!(cached(&loader, "a"), None);
    assert_eq!(loader.finish(check.id, Ok(Finished::Unchanged)), [1]);
    assert_eq!(cached(&loader, "a"), None);
    loader.demand(1, vec![entered.clone()]);
    let again = loader.next_job().unwrap();
    assert_eq!(again.request.known, None);
    loader.finish(again.id, image("A"));
    assert_eq!(shown(&loader, &entered), Some("A"));
}

type Outcome = Result<Finished<u64>, Failure>;

/// 檔案不斷改變、多個分頁以任意順序重新載入與離開時，畫出的內容都不早於各自要求的時間點，
/// 而且停下後都會補齊。
#[test]
fn any_order_of_results_only_shows_current_contents() {
    const NAMES: [&str; 3] = ["a", "b", "c"];
    for seed in 0..2000u64 {
        let mut state = seed + 1;
        let mut random = move |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) % limit
        };
        // 檔案越少，越常同時處理同一個。
        let count = 1 + seed % 3;
        // 三個分頁各看不同的兩張，卻只放得下兩張，會互相淘汰。
        let crowded = seed % 6 == 5;
        let capacity = if crowded { 2 * 321 } else { 1 << 20 };
        let mut loader = Loader::<u64>::new(Limits {
            cache_bytes: capacity,
            ..Default::default()
        });
        // 每個檔案目前的版本，以及各版本最後還存在的時間點；0 表示目前仍是。
        let mut files = [0u64, 1, 2];
        let mut before = files;
        let mut gone = vec![0u64; 3];
        let mut panes = [(0u64, 0u64, false); 3];
        let mut jobs: Vec<(Job, usize, Option<Outcome>)> = Vec::new();
        let observe = |known: Option<Version>, current: u64| {
            let version = Version {
                file: current.into(),
                ..Default::default()
            };
            if known == Some(version) {
                Finished::Unchanged
            } else {
                Finished::Image(version, current, 64)
            }
        };
        for step in 0..260 {
            let settling = step >= 200;
            let choice = if settling { 9 } else { random(10) };
            let pane = random(3) as usize;
            let changed = random(count) as usize;
            match choice {
                // 檔案換成新的內容，或換回上一個檔案。
                0..=2 => {
                    gone[files[changed] as usize] = loader.stamp();
                    let next = if choice == 0 {
                        gone.push(0);
                        gone.len() as u64 - 1
                    } else {
                        before[changed]
                    };
                    before[changed] = mem::replace(&mut files[changed], next);
                    gone[next as usize] = 0;
                }
                // 重新載入，其中一半強制重讀。
                3 | 4 => {
                    let now = loader.stamp();
                    let forced = if random(2) == 0 { now } else { panes[pane].1 };
                    panes[pane] = (now, forced, true);
                }
                5 => panes[pane].2 = random(4) != 0,
                // 進行中的工作讀到此刻的內容，稍後才送回。
                6..=8 if !jobs.is_empty() => {
                    let index = random(jobs.len() as u64) as usize;
                    let (job, file, result) = &mut jobs[index];
                    let failed = random(6) == 0;
                    *result = Some(if failed {
                        Err(Failure::Changed)
                    } else {
                        Ok(observe(job.request.known, files[*file]))
                    });
                }
                9 if !jobs.is_empty() => {
                    let index = random(jobs.len() as u64) as usize;
                    let (job, file, result) = jobs.swap_remove(index);
                    let result =
                        result.unwrap_or_else(|| Ok(observe(job.request.known, files[file])));
                    loader.finish(job.id, result);
                }
                _ => {}
            }
            // 停下後重新載入一次，之後只處理工作。容量不足時只留一個分頁。
            if step == 200 {
                for (index, pane) in panes.iter_mut().enumerate() {
                    *pane = (loader.stamp(), pane.1, index == 0 || !crowded);
                }
            }
            for (owner, &(fresh, forced, open)) in panes.iter().enumerate() {
                let skipped = if crowded { NAMES[owner] } else { "" };
                let names = NAMES[..count as usize].iter();
                let list = names.filter(|&&name| name != skipped).map(|name| Want {
                    forced,
                    ..want(name, fresh, true)
                });
                let list: Vec<_> = if open { list.collect() } else { Vec::new() };
                for item in &list {
                    if let Some(&version) = loader.image(&item.place, fresh, forced) {
                        let until = gone[version as usize];
                        assert!(
                            until == 0 || until >= fresh.max(forced),
                            "{seed} {step}：畫出 {until} 之後已不存在的版本，要求 {fresh} {forced}"
                        );
                        let file = NAMES.iter().position(|&name| place(name) == item.place);
                        assert!(!settling || step < 259 || version == files[file.unwrap()]);
                    } else {
                        assert!(step < 259, "{seed}：停下後沒有補齊");
                    }
                }
                loader.demand(owner as u64, list);
            }
            while let Some(job) = loader.next_job() {
                let file = NAMES
                    .iter()
                    .position(|&name| place(name) == job.request.place);
                jobs.push((job, file.unwrap(), None));
            }
        }
        assert!(jobs.is_empty() && loader.stats().waiting == 0);
    }
}

#[test]
fn failures_are_remembered_until_the_next_check() {
    let mut loader = loader(1 << 20);
    loader.demand(1, wants(["bad"]));
    let job = loader.next_job().unwrap();
    loader.finish(job.id, Err(Failure::Invalid));
    for _ in 0..10 {
        loader.demand(1, wants(["bad"]));
        assert!(loader.next_job().is_none(), "重新繪製不重試");
    }
    assert_eq!(cached(&loader, "bad"), None);
    let stamp = loader.stamp();
    loader.demand(1, vec![want("bad", stamp, true)]);
    assert_eq!(loader.next_job().unwrap().request.known, None);
    assert_eq!(loader.stats().failed, 1);
}

#[test]
fn the_cache_drops_the_least_recently_used() {
    let entry = |size| Entry {
        image: Some((Version::default(), ())),
        size,
        checked: 1,
        read: 1,
    };
    // 每筆另計 256 與一個字元的路徑。
    let mut cache = Cache::new(3 * (256 + 1 + 100));
    for name in ["a", "b", "c"] {
        cache.insert(place(name), entry(100));
    }
    assert_eq!((cache.bytes(), cache.evicted()), (cache.limit(), 0));
    cache.touch(&place("a"));
    cache.insert(place("d"), entry(100));
    let left = |cache: &Cache<()>| {
        ["a", "b", "c", "d", "e"]
            .into_iter()
            .filter(|name| cache.get(&place(name)).is_some())
            .collect::<String>()
    };
    assert_eq!((left(&cache).as_str(), cache.evicted()), ("acd", 1));
    // 取代同一筆不會重複計算。
    cache.insert(place("a"), entry(100));
    assert_eq!(
        (left(&cache).as_str(), cache.bytes()),
        ("acd", cache.limit())
    );
    cache.insert(place("e"), entry(101));
    assert_eq!(left(&cache), "ae");
    // 單一項目就超過上限時不保留。
    cache.insert(place("e"), entry(10_000));
    assert_eq!(
        (left(&cache).as_str(), cache.bytes(), cache.len()),
        ("", 0, 0)
    );

    let mut cache = Cache::new(usize::MAX);
    for index in 0..MAX_ENTRIES + 10 {
        cache.insert(place(&index.to_string()), entry(0));
    }
    assert_eq!((cache.len(), cache.evicted()), (MAX_ENTRIES, 10));
}

#[test]
fn demand_never_exceeds_what_the_cache_can_hold() {
    // 每筆最多 64＋256＋2 位元組，容量 1000 只接受前三張。否則放不下的會互相淘汰，永遠讀不完。
    let mut loader = loader(1000);
    let names: Vec<String> = (0..30).map(|index| format!("{index:02}")).collect();
    loader.demand(1, wants(names.iter().map(String::as_str)));
    assert_eq!(loader.stats().waiting, 3);
    while let Some(job) = loader.next_job() {
        loader.finish(job.id, image("x"));
        assert!(loader.stats().cached_bytes <= 1000);
    }
    assert_eq!((loader.stats().cached, loader.stats().evicted), (3, 0));
    loader.demand(1, wants(names.iter().map(String::as_str)));
    assert!(loader.next_job().is_none(), "再次繪製時不重複讀取");
}

#[test]
fn preview_scales_after_orientation_and_keeps_source_metadata() {
    let root = sample("preview");
    let path = root.join("sample.jpg");
    let system = System::default();
    let load = |frames| {
        futures::executor::block_on(system.preview(PreviewRequest {
            path: path.clone(),
            frames,
            cancel: CancelToken::default(),
        }))
    };
    let frames = [(1280, 720), (0, 0)];
    for (input, mark, original, expected) in [
        ((1600, 400), 1, (1600, 400), (1280, 320)),
        ((400, 1600), 1, (400, 1600), (180, 720)),
        ((3, 2), 1, (3, 2), (3, 2)),
        ((1, 16384), 1, (1, 16384), (1, 720)),
        ((16384, 1), 1, (16384, 1), (1280, 1)),
        ((1600, 400), 6, (400, 1600), (180, 720)),
    ] {
        let data = Kind::Png.encode(input.0, input.1, CORNERS, mark);
        std::fs::write(&path, &data).unwrap();
        let image = load(frames).unwrap();
        assert_eq!(image.original, original);
        assert_eq!(image.bytes, data.len() as u64);
        assert_eq!((image.pixels.width, image.pixels.height), expected);
        if mark == 6 {
            assert_eq!(pixel(&image.pixels, 0, 0), BLUE);
        }
    }
    let rotated = Kind::Jpeg.encode(800, 400, CORNERS, 6);
    std::fs::write(&path, rotated).unwrap();
    let image = load([(200, 600), (800, 100)]).unwrap();
    assert_eq!(image.original, (400, 800));
    assert_eq!((image.pixels.width, image.pixels.height), (200, 400));
    let moved = root.join("moved");
    std::fs::rename(&path, &moved).unwrap();
    std::fs::remove_file(moved).unwrap();
    assert!(load(frames).is_err());
    for data in [
        vec![1, 2, 3],
        png_header(MAX_SIDE + 1, 1),
        webp(&[(b"VP8X", &webp_canvas(2, 20, 20)), (b"ANIM", &[0; 6])]),
    ] {
        std::fs::write(&path, data).unwrap();
        assert!(load(frames).is_err());
    }
    std::fs::remove_dir_all(root).unwrap();
}
