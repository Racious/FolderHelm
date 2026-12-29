use std::{
    cell::{Cell, RefCell},
    io::{self, Read},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Mutex,
};

use super::{
    cache::{Cache, Entry, MAX_ENTRIES},
    decode::{Format, decode, plan},
    windows::{Disk, Facts, Local, read},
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
    let root = std::env::temp_dir().join(format!("folderhelm-thumb-{name}-{}", std::process::id()));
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
        for length in [0, 1, 4, 13, 30, bytes.len() / 2, bytes.len() - 3] {
            let result = thumbnail(&bytes[..length], 64);
            // PNG 的影像資料完整時，缺少最後的結尾仍可顯示。
            if kind != Kind::Png || length < bytes.len() - 3 {
                assert_eq!(result.err(), Some(Failure::Invalid), "{kind:?} {length}");
            }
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

#[test]
fn decoding_memory_is_estimated_from_the_header() {
    const PIXELS: u64 = 40_000_000;
    let png = plan(&png_header(8_000, 5_000)).unwrap();
    assert_eq!(
        (png.format, png.buffers),
        (Format::Png, PIXELS * 4 + (16 << 20))
    );
    // 同一張圖改成漸進式，或改成分多次掃描。
    let base = solid(Kind::Jpeg, 80, 50, RED);
    let find = |marker| {
        let found = base.windows(2).position(|pair| pair == [0xff, marker]);
        found.unwrap()
    };
    let (frame, scan) = (find(0xc0), find(0xda));
    let copies = base.len() as u64 * 2;
    assert_eq!(plan(&base).unwrap().buffers, copies + 4_000 * 4);
    let mut progressive = base.clone();
    progressive[frame + 1] = 0xc2;
    assert_eq!(plan(&progressive).unwrap().buffers, copies + 4_000 * 11);
    let mut scans = base.clone();
    scans[scan + 4] = 1;
    assert_eq!(plan(&scans).unwrap().buffers, copies + 4_000 * 16);
    // 任何通過檢查的檔案，估計值都不超過 1.3 GiB。
    let most = [
        MAX_FILE_BYTES * 2 + PIXELS * (4 + 16),
        (16 << 20) + PIXELS * 8,
        MAX_FILE_BYTES * 2 + PIXELS * 12 + 65_536 * 5 * 2304,
    ];
    assert!(most.iter().all(|&bytes| bytes < 1300 << 20), "{most:?}");
}

#[test]
fn heavy_images_wait_for_each_other_and_can_be_cancelled() {
    let heavy = Arc::new(Mutex::new(()));
    let root = sample("排隊");
    let path = root.join("大.png");
    std::fs::write(&path, png_header(8_000, 5_000)).unwrap();
    let cancel = CancelToken::default();
    let request = Request {
        place: Place::new(&path, 64),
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
    while usage.input.now() == 0 {
        std::thread::yield_now();
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(usage.decoding.peak(), 0, "前一張完成之前不解碼");
    cancel.cancel();
    drop(turn);
    assert_eq!(worker.join().unwrap(), Some(Failure::Cancelled));
    assert_eq!((usage.decoding.peak(), usage.input.now()), (0, 0));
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
