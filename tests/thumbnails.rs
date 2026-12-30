//! 縮圖在畫面上的行為。圖片由程式產生；競態以可控制完成順序的來源替身驗證。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use folderhelm::{
    cli::Location,
    listing::SortColumn,
    thumbnail::{Failure, Limits, Loaded, Pixels as Image, Request, Source, Stats, Version, fit},
    ui::{
        self,
        browser::{Browser, Pane, Scope, Thumbnails, ViewMode},
    },
};
use futures::{FutureExt, channel::oneshot, future::BoxFuture};
use gpui::{
    Bounds, Entity, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Pixels, RenderImage,
    TestAppContext, VisualTestContext, point, px, size,
};

#[path = "support/open.rs"]
mod open;
#[path = "support/thumbnails.rs"]
#[allow(dead_code, reason = "部分樣本只用於單元測試")]
mod samples;
use open::FakeOpener;
use samples::*;

const LARGE: ViewMode = ViewMode::LargeIcons;

struct Ui<'a> {
    browser: Entity<Browser>,
    opener: Arc<FakeOpener>,
    cx: &'a mut VisualTestContext,
}

fn folder(name: &str) -> PathBuf {
    let temp: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .components()
        .collect();
    let root = temp.join(format!("thumbnails {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn start(location: Location, cx: &mut TestAppContext) -> Ui<'_> {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    let opener = FakeOpener::new();
    browser.update(cx, |browser, cx| browser.set_opener(opener.clone(), cx));
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    Ui {
        browser,
        opener,
        cx,
    }
}

fn start_folder<'a>(root: &Path, cx: &'a mut TestAppContext) -> Ui<'a> {
    start(Location::Folder(root.into()), cx)
}

/// 一張已畫出的縮圖：項目、影像中央的紅綠藍與透明度、影像、位置。
struct Shown {
    item: usize,
    color: [u8; 4],
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
}

impl Shown {
    fn size(&self) -> (i32, i32) {
        let size = self.image.size(0);
        (size.width.0, size.height.0)
    }

    fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let at = ((y * self.size().0 + x) * 4) as usize;
        let bytes = &self.image.as_bytes(0).unwrap()[at..at + 4];
        [bytes[2], bytes[1], bytes[0], bytes[3]]
    }
}

impl Ui<'_> {
    fn pane(&mut self) -> Entity<Pane> {
        self.browser
            .read_with(self.cx, |browser, _| browser.pane().clone())
    }

    fn read<R>(&mut self, read: impl FnOnce(&Pane) -> R) -> R {
        self.pane().read_with(self.cx, |pane, _| read(pane))
    }

    fn update(&mut self, update: impl FnOnce(&mut Pane, &mut gpui::Context<Pane>)) {
        self.pane().update(self.cx, update);
        self.cx.run_until_parked();
    }

    fn set_mode(&mut self, mode: ViewMode) {
        self.update(|pane, cx| pane.set_mode(mode, cx));
    }

    fn redraw(&mut self) {
        self.update(|_, cx| cx.notify());
    }

    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.cx.run_until_parked();
        }
    }

    fn click(&mut self, selector: &'static str) {
        let position = self.bounds(selector).center();
        self.cx.simulate_click(position, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("畫面上沒有 {selector}"))
    }

    fn part(&mut self, name: &str, item: usize) -> Bounds<Pixels> {
        self.bounds(format!("{name}-{item}").leak())
    }

    fn stats(&mut self) -> Stats {
        self.cx.update(|_, cx| cx.global::<Thumbnails>().stats())
    }

    fn item(&mut self, name: &str) -> usize {
        self.read(|pane| {
            let listing = pane.listing();
            let mut rows = 0..listing.row_count();
            rows.find(|&row| listing.entry_at(row).unwrap().relative_path() == Path::new(name))
                .unwrap_or_else(|| panic!("清單中沒有 {name}"))
        })
    }

    /// 上一幀實際畫出的縮圖，並確認都在自己的圖示框正中央。
    fn shown(&mut self) -> Vec<Shown> {
        let drawn = self
            .browser
            .read_with(self.cx, |browser, _| browser.drawn_thumbnails().to_vec());
        let columns = self.read(|pane| pane.drawn_layout().unwrap().columns);
        let rows = self.read(Pane::built_rows);
        let count = self.read(|pane| pane.listing().row_count());
        let items = rows.start * columns..(rows.end * columns).min(count);
        let frames: Vec<_> = items.map(|item| (item, self.part("icon", item))).collect();
        drawn
            .into_iter()
            .map(|drawn| {
                let center = drawn.bounds.center();
                let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(0.5);
                let (item, frame) = frames
                    .iter()
                    .find(|(_, frame)| frame.contains(&center))
                    .expect("縮圖不在任何圖示框內");
                assert!(near(center.x, frame.center().x) && near(center.y, frame.center().y));
                assert!(drawn.bounds.size.width <= frame.size.width);
                assert!(drawn.bounds.size.height <= frame.size.height);
                let mut shown = Shown {
                    item: *item,
                    color: [0; 4],
                    image: drawn.image,
                    bounds: drawn.bounds,
                };
                shown.color = shown.pixel(shown.size().0 / 2, shown.size().1 / 2);
                shown
            })
            .collect()
    }

    fn colors(&mut self) -> Vec<(usize, [u8; 4])> {
        let shown = self.shown();
        shown
            .iter()
            .map(|shown| (shown.item, shown.color))
            .collect()
    }

    fn scroll_to(&mut self, distance: f32) {
        let handle = self.read(|pane| pane.scroll_handle().0.borrow().base_handle.clone());
        handle.set_offset(point(px(0.), px(-distance)));
        self.redraw();
    }
}

// ---- 真實檔案 ----

#[gpui::test]
fn pictures_replace_the_icon_in_the_larger_modes(cx: &mut TestAppContext) {
    let root = folder("三種格式");
    for (name, kind) in [
        ("相片 é😀.JPG", Kind::Jpeg),
        ("b.jpeg", Kind::Jpeg),
        ("c.PnG", Kind::Png),
        ("d.webp", Kind::WebP),
    ] {
        write(&root.join(name), &kind.encode(800, 400, CORNERS, 1));
    }
    write(
        &root.join("轉向.jpg"),
        &Kind::Jpeg.encode(800, 400, CORNERS, 6),
    );
    let good = solid(Kind::Png, 90, 90, RED);
    // 沒有縮圖的項目都維持原圖示。
    write(&root.join("動態.png"), &apng(&good));
    write(&root.join("截斷.png"), &good[..good.len() / 2]);
    write(&root.join("文字.jpg"), b"not a picture");
    write(&root.join("空的.webp"), b"");
    write(&root.join("過大.png"), &png_header(16_385, 1));
    write(&root.join("圖.gif"), &good);
    write(&root.join("圖.txt"), &good);
    fs::create_dir(root.join("資料夾.png")).unwrap();

    let mut ui = start_folder(&root, cx);
    for mode in &ViewMode::ALL[..3] {
        ui.set_mode(*mode);
        assert!(ui.shown().is_empty());
        assert_eq!(ui.stats(), Stats::default(), "{mode:?} 不讀取檔案");
    }
    // 測試平台的倍率固定為 2。
    for (mode, side) in [
        (ViewMode::MediumIcons, 128),
        (LARGE, 256),
        (ViewMode::ExtraLargeIcons, 384),
    ] {
        ui.set_mode(mode);
        for (name, turned) in [
            ("相片 é😀.JPG", false),
            ("b.jpeg", false),
            ("c.PnG", false),
            ("d.webp", false),
            ("轉向.jpg", true),
        ] {
            let item = ui.item(name);
            if mode == ViewMode::ExtraLargeIcons {
                ui.update(|pane, cx| {
                    pane.select_row(item);
                    cx.notify();
                });
            }
            let shown = ui.shown();
            let shown = shown
                .iter()
                .find(|shown| shown.item == item)
                .unwrap_or_else(|| panic!("{mode:?} 沒有 {name} 的縮圖"));
            let (size, corners) = if turned {
                ((side / 2, side), [BLUE, RED, WHITE, GREEN])
            } else {
                ((side, side / 2), CORNERS)
            };
            assert_eq!(shown.size(), size, "{mode:?} {name}");
            // 一個影像像素對一個螢幕像素。
            let width = f32::from(shown.bounds.size.width) * 2.;
            let left = f32::from(shown.bounds.left()) * 2.;
            assert!((width - size.0 as f32).abs() < 0.01);
            assert!((left - left.round()).abs() < 0.01, "{left}");
            let (right, bottom) = (size.0 - 1, size.1 - 1);
            for ((x, y), expected) in [(0, 0), (right, 0), (0, bottom), (right, bottom)]
                .into_iter()
                .zip(corners)
            {
                let actual = shown.pixel(x, y);
                let near = actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 6);
                assert!(near, "{mode:?} {name} ({x}, {y})：{actual:?}");
            }
        }
    }
    ui.set_mode(ViewMode::MediumIcons);
    assert_eq!(ui.shown().len(), 5, "其餘項目維持原圖示");
}

#[gpui::test]
fn thumbnails_never_move_the_layout_or_the_selection(cx: &mut TestAppContext) {
    let root = folder("版面");
    for index in 0..40 {
        let bytes = solid(Kind::Png, 10 + index, 30, RED);
        write(&root.join(format!("{index:02}.png")), &bytes);
    }
    let mut ui = start_folder(&root, cx);
    ui.update(|pane, cx| pane.set_thumbnails(false, cx));
    ui.set_mode(LARGE);
    ui.update(|pane, cx| {
        pane.select_row(6);
        cx.notify();
    });
    let measure = |ui: &mut Ui| -> Vec<_> {
        (0..10)
            .flat_map(|item| ["item", "icon", "name"].map(|part| ui.part(part, item)))
            .collect()
    };
    let before = measure(&mut ui);
    assert!(ui.shown().is_empty());
    assert_eq!(ui.stats().misses, 0, "關閉時不排入工作");
    ui.update(|pane, cx| pane.set_thumbnails(true, cx));
    assert!(ui.shown().len() >= 10);
    assert_eq!(measure(&mut ui), before);
    // 選取、焦點與開檔照常。
    assert_eq!(
        ui.read(|pane| pane.selected_path()),
        Some(root.join("06.png"))
    );
    let focus = ui.pane().read_with(ui.cx, |pane, cx| pane.focus_handle(cx));
    assert!(ui.cx.update(|window, _| focus.is_focused(window)));
    ui.keys("right enter");
    let opened = ui.opener.take();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].ends_with("07.png"));
}

#[gpui::test]
fn the_switch_belongs_to_the_tab(cx: &mut TestAppContext) {
    let root = folder("開關");
    write(&root.join("a.png"), &solid(Kind::Png, 9, 9, RED));
    write(&root.join("sub/b.png"), &solid(Kind::Png, 9, 9, BLUE));
    let mut ui = start_folder(&root, cx);
    assert!(ui.read(Pane::thumbnails), "初始為開");
    ui.set_mode(LARGE);
    assert_eq!(ui.shown().len(), 1);
    ui.click("thumbnails");
    assert!(!ui.read(Pane::thumbnails));
    assert!(ui.shown().is_empty(), "關閉後立即撤下");
    // 前往其他位置仍保持關閉。
    ui.update(|pane, cx| pane.navigate(Location::Folder(root.join("sub")), cx));
    assert!(ui.shown().is_empty() && !ui.read(Pane::thumbnails));
    // 新分頁有自己的狀態。
    ui.keys("ctrl-t");
    ui.set_mode(LARGE);
    assert_eq!(ui.colors(), [(0, BLUE)]);
    ui.keys("ctrl-tab");
    assert!(ui.shown().is_empty() && !ui.read(Pane::thumbnails));
    // 由清單往前，依序是排序選單、排序方向、縮圖。以鍵盤操作時焦點留在開關。
    ui.keys("shift-tab shift-tab shift-tab");
    for expected in [true, false, true] {
        for down in [true, false] {
            let keystroke = Keystroke::parse("space").unwrap();
            if down {
                ui.cx.simulate_event(KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                });
            } else {
                ui.cx.simulate_event(KeyUpEvent { keystroke });
            }
            ui.cx.run_until_parked();
        }
        assert_eq!(ui.read(Pane::thumbnails), expected);
        assert_eq!(ui.shown().len(), usize::from(expected));
    }
}

#[gpui::test]
fn the_controls_fit_narrow_windows(cx: &mut TestAppContext) {
    let root = folder("窄窗");
    for index in 0..60 {
        let bytes = solid(Kind::Png, 40, 20 + index, RED);
        write(&root.join(format!("{index:02}.png")), &bytes);
    }
    let mut ui = start_folder(&root, cx);
    for (width, height) in [(1183., 791.), (779., 545.), (720., 420.)] {
        ui.cx.simulate_resize(size(px(width), px(height)));
        ui.cx.run_until_parked();
        for mode in ViewMode::ALL {
            ui.set_mode(mode);
            let names = [
                "mode-0",
                "mode-1",
                "mode-2",
                "mode-3",
                "mode-4",
                "mode-5",
                "thumbnails",
                "previews",
                "sort-order",
                "sort-menu",
                "view-slider",
            ];
            let areas = names.map(|name| ui.bounds(name));
            for (index, area) in areas.iter().enumerate() {
                assert!(area.left() >= px(0.) && area.right() <= px(width));
                for (other, another) in areas.iter().enumerate().skip(index + 1) {
                    let (a, b) = (names[index], names[other]);
                    assert!(!area.intersects(another), "{width} {mode:?} {a} 與 {b}");
                }
            }
            let shown = ui.shown();
            assert_eq!(shown.is_empty(), mode.index() < 3, "{width} {mode:?}");
            assert!(shown.iter().all(|shown| shown.color == RED));
        }
        // 開關在任何寬度都按得到。
        ui.click("thumbnails");
        assert!(ui.shown().is_empty());
        ui.click("thumbnails");
        assert!(!ui.shown().is_empty());
    }
}

#[gpui::test]
fn reloading_never_shows_the_old_contents(cx: &mut TestAppContext) {
    let root = folder("覆寫");
    // 尺寸相同時，兩種顏色的無壓縮差異不影響長度；不足的以尾端補齊。
    let (mut red, mut green) = (
        solid(Kind::Png, 64, 64, RED),
        solid(Kind::Png, 64, 64, GREEN),
    );
    let length = red.len().max(green.len());
    red.resize(length, 0);
    green.resize(length, 0);
    let path = root.join("a.png");
    write(&path, &red);
    write(&root.join("壞.png"), b"broken");
    let mut ui = start_folder(&root, cx);
    ui.set_mode(LARGE);
    let item = ui.item("a.png");
    assert_eq!(ui.colors(), [(item, RED)]);
    let first = ui.stats();
    assert_eq!((first.decoded, first.failed), (1, 1));
    // 重新繪製不重讀，也不重試失敗的檔案。
    for _ in 0..5 {
        ui.redraw();
    }
    let again = ui.stats();
    assert_eq!((again.decoded, again.failed), (1, 1));

    let written = fs::metadata(&path).unwrap().modified().unwrap();
    wait_for_file_clock(&root);
    fs::write(&path, &green).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(written).unwrap();
    drop(file);
    write(&root.join("壞.png"), &solid(Kind::Png, 8, 8, BLUE));
    ui.pane().update(ui.cx, Pane::reload);
    ui.browser.update(ui.cx, |browser, _| {
        let drawn = browser.drawn_thumbnails();
        assert!(drawn.len() <= 1, "尚未重繪時只有上一幀");
    });
    // 逐步執行，每一幀都不能出現舊的紅色。
    let mut frames = 0;
    while ui.cx.executor().tick() {
        ui.cx.update(|window, _| window.refresh());
        if ui.read(|pane| pane.listing().row_count()) > 0
            && ui.read(|pane| pane.timings().sorted.is_some())
        {
            assert!(ui.shown().iter().all(|shown| shown.color != RED));
            frames += 1;
        }
    }
    assert!(frames > 0);
    let bad = ui.item("壞.png");
    let mut colors = ui.colors();
    colors.sort();
    let mut expected = [(item, GREEN), (bad, BLUE)];
    expected.sort();
    assert_eq!(colors, expected);

    // 移走後維持原圖示；檔案沒有被佔用。
    fs::rename(&path, root.join("搬走.bin")).unwrap();
    ui.redraw();
    ui.keys("f5");
    assert_eq!(ui.shown().len(), 1);
}

#[gpui::test]
fn tabs_reuse_the_same_picture(cx: &mut TestAppContext) {
    let root = folder("兩頁");
    write(&root.join("a.png"), &solid(Kind::Png, 64, 64, RED));
    let mut ui = start_folder(&root, cx);
    ui.set_mode(LARGE);
    ui.keys("ctrl-t");
    ui.set_mode(LARGE);
    assert_eq!(ui.colors(), [(0, RED)]);
    for _ in 0..4 {
        ui.keys("ctrl-tab");
        assert_eq!(ui.colors(), [(0, RED)]);
    }
    let stats = ui.stats();
    assert_eq!((stats.decoded, stats.reused), (1, 1), "第二頁只核對檔案");
}

#[gpui::test]
fn demo_items_are_never_read(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    for mode in &ViewMode::ALL[3..] {
        ui.set_mode(*mode);
        assert!(ui.shown().is_empty());
        let (rows, columns) = ui.read(|pane| {
            let columns = pane.drawn_layout().unwrap().columns;
            (pane.built_rows().len(), columns)
        });
        assert!(rows * columns < 200, "{mode:?} {rows}×{columns}");
    }
    assert_eq!(ui.stats(), Stats::default());
}

// ---- 競態 ----

struct Call {
    request: Request,
    reply: oneshot::Sender<Result<Loaded, Failure>>,
}

/// 每次讀取都等測試指定結果，因此可以任意調換完成順序。
#[derive(Default)]
struct FakeSource {
    calls: Mutex<Vec<Call>>,
    /// 目前的內容世代，混入顏色中。
    epoch: Mutex<u8>,
}

/// 由檔案與世代決定的顏色，不同檔案幾乎不會相同。
fn color_of(path: &Path, epoch: u8) -> [u8; 4] {
    let bytes = path.as_os_str().as_encoded_bytes();
    let hash = bytes.iter().fold(0x811c_9dc5_u32, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    [(hash >> 16) as u8, (hash >> 8) as u8, epoch, 255]
}

impl FakeSource {
    fn waiting(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn take(&self, index: usize) -> Call {
        self.calls.lock().unwrap().remove(index)
    }
}

impl Call {
    fn path(&self) -> &Path {
        Path::new(&self.request.place.path)
    }

    /// 內容在讀取開始時就已決定，與完成的時間無關。
    fn finish(self, epoch: u8) {
        let [red, green, blue, alpha] = color_of(self.path(), epoch);
        let (width, height) = fit(800, 400, self.request.place.frame);
        let pixels = [blue, green, red, alpha].repeat((width * height) as usize);
        let image = Image {
            width,
            height,
            bgra: pixels,
        };
        let version = Version {
            written: epoch.into(),
            ..Default::default()
        };
        let result = if self.request.known == Some(version) {
            Loaded::Unchanged
        } else {
            Loaded::Image(version, image)
        };
        let _ = self.reply.send(Ok(result));
    }
}

impl Source for FakeSource {
    fn load(&self, request: Request) -> BoxFuture<'static, Result<Loaded, Failure>> {
        let (reply, result) = oneshot::channel();
        self.calls.lock().unwrap().push(Call { request, reply });
        async move { result.await.unwrap_or(Err(Failure::Cancelled)) }.boxed()
    }
}

fn start_fake<'a>(
    root: &Path,
    limits: Limits,
    cx: &'a mut TestAppContext,
) -> (Ui<'a>, Arc<FakeSource>) {
    let source = Arc::new(FakeSource::default());
    let shared = source.clone();
    cx.update(|cx| cx.set_global(Thumbnails::new(shared, limits)));
    (start_folder(root, cx), source)
}

impl Ui<'_> {
    /// 完成第 `index` 件工作。
    fn finish(&mut self, source: &FakeSource, index: usize) {
        source.take(index).finish(*source.epoch.lock().unwrap());
        self.cx.run_until_parked();
    }

    fn finish_all(&mut self, source: &FakeSource) {
        while source.waiting() > 0 {
            let last = source.waiting() - 1;
            self.finish(source, last);
        }
    }

    /// 每張縮圖都屬於所在的項目，尺寸符合目前的檢視。
    fn assert_right(&mut self, epoch: u8, what: &str) -> usize {
        let frame = self.read(|pane| f32::from(pane.mode().frame()) as i32 * 2);
        let shown = self.shown();
        for shown in &shown {
            let path = self.read(|pane| {
                let Location::Folder(folder) = pane.location() else {
                    unreachable!()
                };
                folder.join(pane.listing().entry_at(shown.item).unwrap().relative_path())
            });
            assert_eq!(shown.color, color_of(&path, epoch), "{what} {path:?}");
            assert_eq!(shown.size(), (frame, frame / 2), "{what}");
        }
        shown.len()
    }
}

#[gpui::test]
fn same_names_in_different_folders_are_told_apart(cx: &mut TestAppContext) {
    let root = folder("同名");
    for place in ["A", "B"] {
        write(&root.join(place).join("check731.png"), b"");
        write(&root.join(place).join("其他.png"), b"");
    }
    let (mut ui, source) = start_fake(&root, Limits::default(), cx);
    ui.set_mode(LARGE);
    ui.update(|pane, cx| pane.set_scope(Scope::Subfolders, cx));
    ui.keys("ctrl-f");
    ui.cx.simulate_input("731");
    ui.cx.run_until_parked();
    assert_eq!(ui.read(|pane| pane.listing().row_count()), 2);
    assert_eq!(source.waiting(), 2);
    // 後開始的先完成；紅色屬於 A，藍色屬於 B。
    for index in [1, 0] {
        let call = source.take(index);
        let color = if call.path().starts_with(root.join("A")) {
            [0, 0, 255, 255]
        } else {
            assert!(call.path().starts_with(root.join("B")));
            [255, 0, 0, 255]
        };
        let pixels = Image {
            width: 256,
            height: 128,
            bgra: color.repeat(256 * 128),
        };
        let version = Version::default();
        assert!(call.reply.send(Ok(Loaded::Image(version, pixels))).is_ok());
        ui.cx.run_until_parked();
        for (item, color) in ui.colors() {
            let parent = ui.read(|pane| {
                let entry = pane.listing().entry_at(item).unwrap();
                entry.relative_path().parent().unwrap().to_owned()
            });
            let expected = if parent == Path::new("A") { RED } else { BLUE };
            assert_eq!(color, expected, "{parent:?}");
        }
    }
    assert_eq!(ui.shown().len(), 2);
    // 選取與開檔對應到同一個來源。
    for (place, item) in [
        ("A", ui.item("A/check731.png")),
        ("B", ui.item("B/check731.png")),
    ] {
        ui.update(|pane, cx| {
            pane.select_row(item);
            cx.notify();
        });
        let selected = ui.read(|pane| pane.selected_path());
        assert_eq!(selected, Some(root.join(place).join("check731.png")));
    }
}

#[gpui::test]
fn late_results_are_never_shown(cx: &mut TestAppContext) {
    let root = folder("遲到");
    for index in 0..300 {
        write(&root.join(format!("{index:03}.png")), b"");
    }
    for index in 0..5 {
        write(&root.join("sub").join(format!("{index:03}.png")), b"");
    }
    let sub = root.join("sub");
    type Step = (&'static str, bool, Box<dyn Fn(&mut Ui)>);
    let pane = |action: fn(&mut Pane, &mut gpui::Context<Pane>)| -> Box<dyn Fn(&mut Ui)> {
        Box::new(move |ui| ui.update(action))
    };
    let enter = sub.clone();
    // 名稱、進行中的工作是否都該取消、動作。
    let steps: [Step; 8] = [
        ("捲動", true, Box::new(|ui| ui.scroll_to(9_000.))),
        (
            "排序",
            true,
            pane(|pane, cx| pane.sort_by(SortColumn::Name, cx)),
        ),
        (
            "縮放",
            true,
            pane(|pane, cx| pane.set_mode(ViewMode::ExtraLargeIcons, cx)),
        ),
        (
            "詳細資料",
            true,
            pane(|pane, cx| pane.set_mode(ViewMode::Details, cx)),
        ),
        (
            "關閉縮圖",
            true,
            pane(|pane, cx| pane.set_thumbnails(false, cx)),
        ),
        ("重新整理", true, pane(Pane::reload)),
        (
            "換資料夾",
            true,
            Box::new(move |ui| {
                let target = Location::Folder(enter.clone());
                ui.update(|pane, cx| pane.navigate(target, cx));
            }),
        ),
        ("切換分頁", true, Box::new(|ui| ui.keys("ctrl-tab"))),
    ];
    let (mut ui, source) = start_fake(&root, Limits::default(), cx);
    ui.keys("ctrl-t ctrl-tab");
    for (name, cancels, step) in steps {
        // 每次都由全新的內容開始。
        *source.epoch.lock().unwrap() += 1;
        let epoch = *source.epoch.lock().unwrap();
        ui.update(|pane, cx| {
            pane.set_thumbnails(true, cx);
            pane.set_mode(LARGE, cx);
            pane.navigate(Location::Folder(root.clone()), cx);
            pane.reload(cx);
        });
        ui.scroll_to(0.);
        ui.finish_all(&source);
        ui.update(Pane::reload);
        assert_eq!(source.waiting(), 2, "{name}");
        assert_eq!(ui.shown().len(), 0, "{name}");
        let discarded = ui.stats().discarded;
        step(&mut ui);
        let old = [source.take(0), source.take(0)];
        assert!(
            old.iter()
                .all(|call| call.request.cancel.is_cancelled() == cancels),
            "{name}"
        );
        for call in old.into_iter().rev() {
            // 內容帶著不可能的世代，出現在畫面上就會被發現。
            call.finish(200);
            ui.cx.run_until_parked();
            assert_eq!(ui.assert_right(epoch, name), 0, "{name}");
        }
        assert_eq!(ui.stats().discarded, discarded + 2, "{name}");
        ui.finish_all(&source);
        ui.assert_right(epoch, name);
    }

    // 關閉分頁：剩下的分頁不受影響。
    ui.update(|pane, cx| {
        pane.set_mode(LARGE, cx);
        pane.reload(cx);
    });
    let old = [source.take(0), source.take(0)];
    ui.keys("ctrl-w");
    assert!(old.iter().all(|call| call.request.cancel.is_cancelled()));
    old.into_iter().for_each(|call| call.finish(200));
    ui.cx.run_until_parked();
    ui.set_mode(LARGE);
    ui.finish_all(&source);
    let epoch = *source.epoch.lock().unwrap();
    ui.assert_right(epoch, "關閉分頁");
}

/// 固定種子的亂數，結果可重現。
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[gpui::test]
fn random_use_never_shows_the_wrong_picture(cx: &mut TestAppContext) {
    let root = folder("隨機");
    for place in ["", "一", "二"] {
        for index in 0..70 {
            write(&root.join(place).join(format!("{index:03}.png")), b"");
        }
    }
    // 容量只夠約三十張大圖示，過程中不斷淘汰。
    let limits = Limits {
        cache_bytes: 4 << 20,
        ..Default::default()
    };
    let (mut ui, source) = start_fake(&root, limits, cx);
    let mut random = Random(0x2026_1229);
    let mut seen = 0;
    for step in 0..200 {
        let what = format!("第 {step} 步");
        match random.below(16) {
            0 => {
                let mode = ViewMode::ALL[2 + random.below(4)];
                ui.set_mode(mode);
            }
            1 => {
                let place = ["", "一", "二"][random.below(3)];
                let target = Location::Folder(root.join(place).components().collect());
                ui.update(|pane, cx| pane.navigate(target, cx));
            }
            2 => ui.scroll_to(random.below(8_000) as f32),
            3 => ui.update(|pane, cx| pane.sort_by(SortColumn::Name, cx)),
            4 => {
                let on = random.below(3) > 0;
                ui.update(|pane, cx| pane.set_thumbnails(on, cx));
            }
            5 => ui.keys("ctrl-tab"),
            6 if ui
                .browser
                .read_with(ui.cx, |browser, _| browser.tab_count())
                < 3 =>
            {
                ui.keys("ctrl-t");
            }
            7 => ui.keys("ctrl-w"),
            8 => ui.update(Pane::go_back),
            9 => ui.update(Pane::reload),
            _ => {
                for _ in 0..random.below(20) {
                    if source.waiting() > 0 {
                        let index = random.below(source.waiting());
                        ui.finish(&source, index);
                    }
                }
            }
        }
        seen += ui.assert_right(0, &what);
        let stats = ui.stats();
        assert!(stats.running <= 2 && stats.waiting <= 64, "{what}");
        assert!(stats.cached_bytes <= limits.cache_bytes, "{what}");
        assert_eq!(source.waiting(), stats.running, "{what}");
    }
    assert!(seen > 300, "只看到 {seen} 張");
    let stats = ui.stats();
    assert!(stats.evicted > 0 && stats.discarded > 0 && stats.hits > 0);
    // 靜止後，畫面上的項目全部補齊，也不再有工作。
    ui.update(|pane, cx| {
        pane.set_thumbnails(true, cx);
        pane.set_mode(LARGE, cx);
    });
    ui.finish_all(&source);
    let visible = ui.read(|pane| pane.built_rows().len() * pane.drawn_layout().unwrap().columns);
    assert_eq!(ui.assert_right(0, "靜止"), visible);
    ui.redraw();
    assert_eq!(source.waiting(), 0);
}

#[gpui::test]
fn textures_are_released_and_loaded_again(cx: &mut TestAppContext) {
    let root = folder("貼圖");
    for index in 0..300 {
        write(&root.join(format!("{index:03}.png")), b"");
    }
    let limits = Limits {
        cache_bytes: 5 << 20,
        ..Default::default()
    };
    let (mut ui, source) = start_fake(&root, limits, cx);
    ui.set_mode(LARGE);
    ui.finish_all(&source);
    let first = ui.shown();
    let on_gpu = |ui: &mut Ui, shown: &[Shown]| {
        ui.cx.update(|window, _| {
            let loaded = shown.iter();
            loaded
                .filter(|shown| window.has_image_atlas_entry(&shown.image))
                .count()
        })
    };
    assert_eq!(on_gpu(&mut ui, &first), first.len());
    let used = ui
        .browser
        .read_with(ui.cx, |browser, _| browser.texture_use());
    assert_eq!((used.count, used.released), (first.len(), 0));
    assert_eq!(used.bytes, first.len() * 256 * 128 * 4);

    let mut most = 0;
    for distance in (0..10).map(|step| step as f32 * 900.) {
        ui.scroll_to(distance);
        ui.finish_all(&source);
        let used = ui
            .browser
            .read_with(ui.cx, |browser, _| browser.texture_use());
        most = most.max(used.count);
        ui.assert_right(0, "捲動");
    }
    assert!(most <= 25, "只保留畫面上的貼圖：{most}");
    assert_eq!(on_gpu(&mut ui, &first), 0, "離開畫面後釋放");
    let stats = ui.stats();
    assert!(stats.evicted > 0 && stats.cached_bytes_peak <= limits.cache_bytes);

    // 已淘汰的重新讀取；仍在快取中的重新上傳。
    ui.scroll_to(0.);
    assert!(source.waiting() > 0);
    ui.finish_all(&source);
    let again = ui.shown();
    assert_eq!(again.len(), first.len());
    assert_eq!(on_gpu(&mut ui, &again), again.len());
    // 關閉、換檢視與切換分頁都釋放。
    ui.click("thumbnails");
    assert_eq!(on_gpu(&mut ui, &again), 0);
    ui.click("thumbnails");
    let shown = ui.shown();
    assert_eq!(on_gpu(&mut ui, &shown), first.len());
    ui.keys("ctrl-t");
    assert_eq!(on_gpu(&mut ui, &shown), 0);
    let used = ui
        .browser
        .read_with(ui.cx, |browser, _| browser.texture_use());
    assert_eq!((used.count, used.bytes), (0, 0));
}
