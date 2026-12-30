//! 六種檢視。以 GPUI 測試平台模擬滑鼠、滾輪與鍵盤，開檔部分是替身。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use folderhelm::{
    cli::Location,
    entry::{Entry, EntryKind},
    listing::{SortColumn, SortOrder},
    ui::{
        self,
        browser::{Browser, FileIcon, Layout, Pane, ViewMode, moved, split_name},
    },
};
use gpui::{
    Bounds, Entity, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollWheelEvent, TestAppContext, VisualTestContext, point, px, size,
};

#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

/// 剛好排成 `columns` 欄的排列。
fn grid(columns: usize) -> Layout {
    (1..4000)
        .map(|width| Layout::new(ViewMode::LargeIcons, px(width as f32), false))
        .find(|layout| layout.columns == columns)
        .unwrap()
}

#[test]
fn modes_step_without_wrapping() {
    assert_eq!(ViewMode::default(), ViewMode::Details);
    let labels = ViewMode::ALL.map(ViewMode::label);
    assert_eq!(
        labels,
        ["詳細資料", "清單", "小圖示", "中圖示", "大圖示", "特大圖示"]
    );
    for (index, mode) in ViewMode::ALL.into_iter().enumerate() {
        assert_eq!(mode.index(), index);
        assert_eq!(mode.stepped(1).index(), (index + 1).min(5));
        assert_eq!(mode.stepped(-1).index(), index.saturating_sub(1));
    }
    let frames = ViewMode::ALL.map(|mode| f32::from(mode.frame()));
    assert_eq!(frames, [20., 18., 25., 64., 128., 192.]);
}

#[test]
fn grid_positions_match_the_expected_values() {
    let four = grid(4);
    assert_eq!(four.row_count(0), 0);
    assert_eq!(four.items_in(0, 0), 0..0);
    assert_eq!((four.row_count(1), four.position(0)), (1, (0, 0)));
    assert_eq!(four.row_count(10), 3);
    assert_eq!(four.items_in(1, 10), 4..8);
    assert_eq!(four.items_in(2, 10), 8..10);
    assert_eq!(moved(Some(6), 4, 10), Some(9));
    assert_eq!(moved(Some(6), 1, 10), Some(7));
    assert_eq!(moved(Some(1), -4, 10), Some(0));
    assert_eq!(moved(Some(9), 1, 10), Some(9));
    assert_eq!(moved(None, 1, 0), None);
    assert_eq!(moved(None, 1, 3), Some(0));
    assert_eq!(moved(None, -1, 3), Some(2));
    assert_eq!(grid(2).position(6), (3, 0));
    assert_eq!(four.row_count(100_000), 25_000);
    assert_eq!(four.items_in(24_999, 100_000), 99_996..100_000);
}

#[test]
fn columns_follow_the_width_and_never_reach_zero() {
    for (mode, minimum) in [
        (ViewMode::SmallIcons, 205.),
        (ViewMode::MediumIcons, 116.),
        (ViewMode::LargeIcons, 181.),
        (ViewMode::ExtraLargeIcons, 262.),
    ] {
        let mut previous = 1;
        for width in 0..2600 {
            let layout = Layout::new(mode, px(width as f32), false);
            assert!(layout.columns >= previous, "{mode:?} {width}");
            previous = layout.columns;
            // 只有一欄時，格子可以比最小寬度窄。
            assert!(layout.columns == 1 || layout.cell.width >= px(minimum - 0.01));
            let used =
                layout.cell.width * layout.columns as f32 + px(8.) * (layout.columns - 1) as f32;
            assert!(used <= px((width as f32).max(1.)), "{mode:?} {width}");
        }
        assert!(previous > 5);
    }
    for mode in [ViewMode::Details, ViewMode::List] {
        assert_eq!(Layout::new(mode, px(2600.), false).columns, 1);
    }
    // 1280 寬的視窗扣除左側導覽 202。
    let sample = Layout::new(ViewMode::LargeIcons, px(1280. - 202.), false);
    assert_eq!(sample.columns, 5);
}

#[test]
fn scrolling_math_keeps_items_in_place() {
    let four = grid(4);
    // 大圖示：上方留白 16、格高 178、空隙 8。
    let (stride, top, cell) = (four.stride, px(16.), px(178.));
    assert_eq!((stride, four.cell.height), (px(186.), cell));
    assert_eq!(four.first_row(px(0.)), 0);
    // 第 2 列看得見最後 1 像素；完全離開或落在空隙時，換成第 3 列。
    let end = top + stride * 2. + cell;
    assert_eq!(four.first_row(end - px(1.)), 2);
    assert_eq!(four.first_row(end), 3);
    assert_eq!(four.first_row(end + px(4.)), 3);
    assert_eq!(four.first_row(top + stride * 3.), 3);
    let height = px(400.);
    assert!(four.shows(0, top + cell - px(1.), height));
    assert!(!four.shows(0, top + cell, height));
    // 第 2 列的頂端在 388。
    assert!(four.shows(8, px(0.), height));
    assert!(four.shows(8, px(0.), px(389.)));
    assert!(!four.shows(8, px(0.), px(388.)));
    // 項目 6 由第 1 列換到第 3 列，與畫面頂端的距離不變。
    let two = grid(2);
    let distance = four.distance(6, px(30.));
    assert_eq!(distance, top + stride - px(30.));
    let scrolled = two.scroll_keeping(6, distance);
    assert_eq!(scrolled, stride * 2. + px(30.));
    assert_eq!(two.distance(6, scrolled), distance);
    assert_eq!(two.scroll_keeping(0, px(50.)), px(0.));
    // 置頂時，前一列不留在畫面上。
    assert_eq!(two.scroll_to_first(1), px(0.));
    let scrolled = two.scroll_to_first(6);
    assert_eq!((scrolled, two.first_row(scrolled)), (top + stride * 3., 3));
}

struct Ui<'a> {
    root: PathBuf,
    opener: Arc<FakeOpener>,
    browser: Entity<Browser>,
    cx: &'a mut VisualTestContext,
}

/// 建立只含 `files` 的資料夾並開啟。
fn open<'a>(name: &str, files: &[&str], cx: &'a mut TestAppContext) -> Ui<'a> {
    let temp: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .components()
        .collect();
    let root = temp.join(format!("views {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    let mut ui = start(Location::Folder(root.clone()), cx);
    ui.root = root;
    ui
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
        root: PathBuf::new(),
        opener,
        browser,
        cx,
    }
}

impl Ui<'_> {
    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.cx.run_until_parked();
        }
    }

    fn pane(&mut self) -> Entity<Pane> {
        self.browser
            .read_with(self.cx, |browser, _| browser.pane().clone())
    }

    fn read<R>(&mut self, read: impl FnOnce(&Pane) -> R) -> R {
        self.pane().read_with(self.cx, |pane, _| read(pane))
    }

    fn set_mode(&mut self, mode: ViewMode) {
        self.pane()
            .update(self.cx, |pane, cx| pane.set_mode(mode, cx));
        self.cx.run_until_parked();
    }

    fn mode(&mut self) -> ViewMode {
        self.read(Pane::mode)
    }

    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("畫面上沒有 {selector}"))
    }

    /// 第 `index` 個項目的某個部分。
    fn part(&mut self, name: &str, index: usize) -> Option<Bounds<Pixels>> {
        self.cx.debug_bounds(format!("{name}-{index}").leak())
    }

    fn item(&mut self, index: usize) -> Bounds<Pixels> {
        self.part("item", index)
            .unwrap_or_else(|| panic!("畫面上沒有第 {index} 項"))
    }

    fn list(&mut self) -> Bounds<Pixels> {
        self.read(|pane| pane.scroll_handle().0.borrow().base_handle.bounds())
    }

    fn layout(&mut self) -> Layout {
        self.read(|pane| pane.drawn_layout().unwrap())
    }

    fn click_at(&mut self, position: Point<Pixels>) {
        self.cx.simulate_click(position, Modifiers::default());
        self.cx.run_until_parked();
    }

    /// 一串連點中的第 `click_count` 下。
    fn click_count(&mut self, position: Point<Pixels>, click_count: usize) {
        self.cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        self.cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        self.cx.run_until_parked();
    }

    /// 完整的一次按鍵；按鈕在放開時才啟動。
    fn press(&mut self, key: &str) {
        let keystroke = Keystroke::parse(key).unwrap();
        self.cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        self.cx.run_until_parked();
        self.cx.simulate_event(KeyUpEvent { keystroke });
        self.cx.run_until_parked();
    }

    fn wheel_at(&mut self, position: Point<Pixels>, lines: f32, control: bool) {
        self.cx.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Lines(point(0., lines)),
            modifiers: Modifiers {
                control,
                ..Default::default()
            },
            ..Default::default()
        });
        self.cx.run_until_parked();
    }

    /// 在清單上轉動滾輪；一格為三行。
    fn wheel(&mut self, lines: f32, control: bool) {
        let position = self.list().center();
        self.wheel_at(position, lines, control);
    }

    fn scrolled(&mut self) -> Pixels {
        self.read(|pane| -pane.scroll_handle().0.borrow().base_handle.offset().y)
    }

    fn select(&mut self, item: usize) {
        self.pane().update(self.cx, |pane, cx| {
            pane.select_row(item);
            cx.notify();
        });
        self.cx.run_until_parked();
    }

    fn selected_item(&mut self) -> Option<usize> {
        self.read(|pane| {
            let path = pane.selected_entry()?.relative_path();
            let listing = pane.listing();
            (0..listing.row_count())
                .find(|&item| listing.entry_at(item).unwrap().relative_path() == path)
        })
    }

    /// 直接捲動到指定距離。
    fn scroll_to(&mut self, distance: Pixels) {
        let handle = self.read(|pane| pane.scroll_handle().0.borrow().base_handle.clone());
        handle.set_offset(point(px(0.), -distance));
        self.pane().update(self.cx, |_, cx| cx.notify());
        self.cx.run_until_parked();
    }

    /// 畫面上看得見的項目，依實際繪製的格子判斷，不使用程式的計算。
    fn visible_items(&mut self) -> Vec<usize> {
        let (list, rows) = (self.list(), self.read(Pane::built_rows));
        let columns = self.layout().columns;
        (rows.start * columns..rows.end * columns)
            .filter(|&item| {
                self.part("item", item).is_some_and(|area| {
                    area.bottom() > list.top() + px(0.5) && area.top() < list.bottom() - px(0.5)
                })
            })
            .collect()
    }

    fn first_visible(&mut self) -> usize {
        self.visible_items()[0]
    }

    fn assert_visible(&mut self, item: usize, what: &str) {
        let (area, list) = (self.item(item), self.list());
        let mode = self.mode();
        if area.size.height + px(24.) > list.size.height {
            // 清單比一格還矮時，圖示與名稱仍完整可見。
            let icon = self.part("icon", item).unwrap().center().y;
            let name = self.part("name", item).unwrap();
            assert!(icon - px(48.) >= list.top(), "{what} {mode:?}");
            assert!(name.bottom() <= list.bottom(), "{what} {mode:?}");
            return;
        }
        assert!(
            area.top() >= list.top() - px(1.) && area.bottom() <= list.bottom() + px(1.),
            "{what} {mode:?} {area:?} {list:?}"
        );
    }

    /// 交給系統的檔案，相對於樣本資料夾。
    fn launched(&mut self) -> Vec<PathBuf> {
        let paths = self.opener.take();
        paths
            .iter()
            .map(|path| path.strip_prefix(&self.root).unwrap().to_path_buf())
            .collect()
    }

    fn click(&mut self, selector: &'static str) {
        let position = self.bounds(selector).center();
        self.click_at(position);
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
    }

    fn list_is_focused(&mut self) -> bool {
        let browser = self.browser.clone();
        self.cx
            .update(|window, cx| browser.focus_handle(cx).is_focused(window))
    }

    /// 滑桿的圓點與目前的檢視一致。
    fn assert_slider(&mut self, mode: ViewMode) {
        assert_eq!(self.mode(), mode);
        let track = self.bounds("view-slider");
        let thumb = self.bounds("slider-thumb").center().x - track.left();
        let expected = px(6. + 17.6 * mode.index() as f32);
        assert!((thumb - expected).abs() < px(0.5), "{mode:?} {thumb:?}");
    }

    fn selected(&mut self) -> Option<String> {
        self.read(|pane| pane.selected_entry().map(|entry| entry.name.clone()))
    }
}

fn numbered(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("{index:03}.txt")).collect()
}

fn open_numbered<'a>(name: &str, count: usize, cx: &'a mut TestAppContext) -> Ui<'a> {
    let files = numbered(count);
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    open(name, &files, cx)
}

#[gpui::test]
fn each_tab_keeps_its_mode_without_reading_again(cx: &mut TestAppContext) {
    let mut ui = open_numbered("分頁", 27, cx);
    fs::create_dir(ui.root.join("子")).unwrap();
    ui.keys("f5 down down");
    assert_eq!(ui.selected().as_deref(), Some("000.txt"));
    let before = ui.read(|pane| (pane.timings().started, pane.listing().total()));
    for mode in ViewMode::ALL.into_iter().chain([ViewMode::LargeIcons]) {
        ui.set_mode(mode);
        assert_eq!(ui.selected().as_deref(), Some("000.txt"));
        let after = ui.read(|pane| (pane.timings().started, pane.listing().total()));
        assert_eq!(after, before, "切換檢視不重新讀取");
    }

    // 進入子資料夾、上一頁與下一頁都維持同一種檢視。
    ui.keys("home enter");
    assert_eq!(ui.read(|pane| pane.listing().total()), 0);
    assert_eq!(ui.mode(), ViewMode::LargeIcons);
    ui.keys("alt-left");
    assert_eq!(ui.mode(), ViewMode::LargeIcons);
    ui.keys("alt-right");
    assert_eq!(ui.mode(), ViewMode::LargeIcons);

    ui.keys("ctrl-t");
    assert_eq!(ui.mode(), ViewMode::Details, "新分頁由詳細資料開始");
    ui.set_mode(ViewMode::List);
    ui.keys("ctrl-tab");
    assert_eq!(ui.mode(), ViewMode::LargeIcons);
    ui.keys("ctrl-tab");
    assert_eq!(ui.mode(), ViewMode::List);
    ui.keys("ctrl-w ctrl-t");
    assert_eq!(ui.mode(), ViewMode::Details, "關閉後不保留");
}

const MODE_BUTTONS: [&str; 6] = ["mode-0", "mode-1", "mode-2", "mode-3", "mode-4", "mode-5"];
const SORT_CHOICES: [&str; 4] = ["sort-by-0", "sort-by-1", "sort-by-2", "sort-by-3"];

#[gpui::test]
fn every_control_changes_the_same_mode(cx: &mut TestAppContext) {
    let mut ui = open_numbered("控制項", 3, cx);
    ui.assert_slider(ViewMode::Details);
    for (button, mode) in MODE_BUTTONS.into_iter().zip(ViewMode::ALL).rev() {
        ui.click(button);
        ui.assert_slider(mode);
        assert!(ui.list_is_focused(), "點選後可直接用方向鍵");
    }
    // 加減按鈕逐級移動，到兩端後再按沒有作用。
    for index in [1, 2, 3, 4, 5, 5, 5] {
        ui.click("zoom-in");
        ui.assert_slider(ViewMode::ALL[index]);
    }
    for index in [4, 3, 2, 1, 0, 0] {
        ui.click("zoom-out");
        ui.assert_slider(ViewMode::ALL[index]);
    }
    // 滑桿：點選、拖曳，放開後不再跟隨滑鼠。
    let track = ui.bounds("view-slider");
    let stop = |index: usize| {
        point(
            track.left() + px(6. + 17.6 * index as f32),
            track.center().y,
        )
    };
    let none = Modifiers::default();
    for index in [3, 5, 0] {
        ui.click_at(stop(index));
        ui.assert_slider(ViewMode::ALL[index]);
    }
    ui.cx.simulate_mouse_down(stop(0), MouseButton::Left, none);
    for (x, index) in [(stop(2).x, 2), (px(5000.), 5), (px(0.), 0), (stop(4).x, 4)] {
        let position = point(x, px(300.));
        ui.cx.simulate_mouse_move(position, MouseButton::Left, none);
        ui.cx.run_until_parked();
        ui.assert_slider(ViewMode::ALL[index]);
    }
    ui.cx
        .simulate_mouse_up(point(px(900.), px(300.)), MouseButton::Left, none);
    ui.cx.simulate_mouse_move(stop(1), None, none);
    ui.assert_slider(ViewMode::LargeIcons);
    // 在視窗外放開時收不到事件，回來後也不再跟隨。
    ui.cx.simulate_mouse_down(stop(4), MouseButton::Left, none);
    ui.cx.simulate_mouse_move(stop(1), None, none);
    ui.cx.simulate_mouse_move(stop(0), MouseButton::Left, none);
    ui.assert_slider(ViewMode::LargeIcons);
}

#[gpui::test]
fn controls_work_from_the_keyboard(cx: &mut TestAppContext) {
    let mut ui = open_numbered("鍵盤控制", 3, cx);
    // 由清單往後，依序是縮小（停用時略過）、滑桿、放大。
    ui.keys("tab");
    for (key, index) in [
        ("right", 1),
        ("up", 2),
        ("left", 1),
        ("end", 5),
        ("right", 5),
        ("down", 4),
        ("home", 0),
        ("left", 0),
    ] {
        ui.keys(key);
        ui.assert_slider(ViewMode::ALL[index]);
        assert_eq!(ui.selected(), None, "方向鍵不移動清單的選取");
    }
}

#[gpui::test]
fn sorting_is_available_in_every_mode(cx: &mut TestAppContext) {
    let mut ui = open("排序", &["b.txt", "c.md", "a.zip"], cx);
    for (file, bytes, day) in [("b.txt", 30, 2), ("c.md", 10, 3), ("a.zip", 20, 1)] {
        let path = ui.root.join(file);
        fs::write(&path, vec![0; bytes]).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(day * 86_400);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }
    ui.keys("f5");
    let expected = [
        (SortColumn::Name, ["a.zip", "b.txt", "c.md"]),
        (SortColumn::Modified, ["a.zip", "b.txt", "c.md"]),
        (SortColumn::Type, ["c.md", "b.txt", "a.zip"]),
        (SortColumn::Size, ["c.md", "a.zip", "b.txt"]),
    ];
    let state = |ui: &mut Ui| {
        ui.read(|pane| {
            let names = pane.listing().names().into_iter().map(String::from);
            let names: Vec<_> = names.collect();
            (pane.listing().column(), pane.listing().order(), names)
        })
    };
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        for (choice, (column, names)) in SORT_CHOICES.into_iter().zip(expected).rev() {
            ui.click("sort-menu");
            ui.click(choice);
            assert!(ui.cx.debug_bounds("sort-by-0").is_none());
            assert_eq!(
                state(&mut ui),
                (
                    column,
                    SortOrder::Ascending,
                    names.map(String::from).to_vec()
                )
            );
            // 選同一欄不會反向。
            ui.click("sort-menu");
            ui.click(choice);
            assert_eq!(state(&mut ui).1, SortOrder::Ascending);
            ui.click("sort-order");
            let mut reversed = names.map(String::from).to_vec();
            reversed.reverse();
            assert_eq!(state(&mut ui), (column, SortOrder::Descending, reversed));
            ui.click("sort-order");
        }
    }
    // 只有詳細資料有欄位標題。
    assert!(ui.cx.debug_bounds("sort-name").is_none());
    ui.click("mode-0");
    ui.click("sort-size");
    assert_eq!(state(&mut ui).0, SortColumn::Size);
}

#[gpui::test]
fn the_sort_menu_closes_without_side_effects(cx: &mut TestAppContext) {
    let mut ui = open_numbered("選單", 5, cx);
    let is_open = |ui: &mut Ui| ui.cx.debug_bounds("sort-by-0").is_some();
    let sorted = |ui: &mut Ui| ui.read(|pane| (pane.listing().column(), pane.listing().order()));
    let original = sorted(&mut ui);
    // 鍵盤選擇；選單內的方向鍵不移動清單。
    ui.click("sort-menu");
    ui.keys("down down down up escape");
    assert!(!is_open(&mut ui));
    assert_eq!(sorted(&mut ui), original);
    assert_eq!(ui.selected(), None);
    // 點選其他位置只關閉選單，不會選取底下的項目。
    let below = ui.read(|pane| pane.scroll_handle().0.borrow().base_handle.bounds());
    ui.click("sort-menu");
    ui.click_at(below.origin + point(px(80.), px(18.)));
    assert!(!is_open(&mut ui));
    assert_eq!(ui.selected(), None);
    // 焦點移往別處、切換分頁都會關閉。
    for key in ["ctrl-f", "ctrl-l", "tab", "ctrl-t"] {
        ui.click("sort-menu");
        assert!(is_open(&mut ui));
        ui.keys(key);
        assert!(!is_open(&mut ui), "{key}");
    }
    ui.keys("ctrl-tab");
    assert!(!is_open(&mut ui));
}

#[gpui::test]
fn the_frame_fits_every_window_width(cx: &mut TestAppContext) {
    let mut ui = open("外框", &["名稱.txt"], cx);
    ui.keys("down");
    for (width, sidebar) in [
        (1280., Some(202.)),
        (1050., Some(165.)),
        (801., Some(165.)),
        (800., None),
        (720., None),
    ] {
        ui.resize(width, 420.);
        let actual = ui.cx.debug_bounds("sidebar").map(|area| area.size.width);
        assert_eq!(actual, sidebar.map(px), "{width}");
        let controls = MODE_BUTTONS.into_iter().chain([
            "brand",
            "tab-0",
            "new-tab",
            "scope",
            "edit-path",
            "sort-order",
            "sort-menu",
            "thumbnails",
            "mode-name",
            "zoom-out",
            "view-slider",
            "zoom-in",
        ]);
        let boxes: Vec<_> = controls.map(|name| (name, ui.bounds(name))).collect();
        for (index, (name, area)) in boxes.iter().enumerate() {
            assert!(
                area.left() >= px(0.) && area.right() <= px(width),
                "{width} {name}"
            );
            assert!(area.bottom() <= px(420.), "{width} {name}");
            for (other, another) in &boxes[index + 1..] {
                assert!(!area.intersects(another), "{width} {name} 與 {other}");
            }
        }
        for name in ["mode-5", "sort-order", "zoom-in"] {
            ui.click(name);
        }
        ui.click("mode-0");
    }
    let label = ui.read(|pane| pane.selection_label());
    assert_eq!(label.as_deref(), Some("名稱.txt　TXT 檔案　0 bytes"));
}

#[test]
fn icons_follow_the_kind_and_extension() {
    let file = |name: &str| FileIcon::of(&Entry::new(name.into(), EntryKind::File, None, None));
    for (expected, names) in [
        (FileIcon::Image, &["a.JPG", "相片.png", "b.webp"][..]),
        (FileIcon::Text, &["a.txt", "說明.MD", "c.docx"]),
        (FileIcon::Sheet, &["a.xlsx", "b.csv"]),
        (FileIcon::Pdf, &["a.PDF"]),
        (FileIcon::Archive, &["a.zip", "b.tar.gz", "c.7z"]),
        (FileIcon::Program, &["a.exe", "相片.jpg.ExE", "c.msi"]),
        (FileIcon::Script, &["a.ps1", "b.mjs", "c.PY"]),
        (FileIcon::Shortcut, &["a.lnk", "b.url"]),
        (FileIcon::Unknown, &["a", "b.", ".png", "c.xyz", "zip", ""]),
    ] {
        for name in names {
            assert_eq!(file(name), expected, "{name}");
        }
    }
    let of = |kind| FileIcon::of(&Entry::new("a.zip".into(), kind, None, None));
    assert_eq!(of(EntryKind::Folder), FileIcon::Folder);
    assert_eq!(of(EntryKind::FolderLink), FileIcon::Folder);
    assert_eq!(of(EntryKind::FileLink), FileIcon::Shortcut);
}

#[test]
fn extensions_are_split_from_the_name() {
    for (name, expected) in [
        ("相片.jpeg", ("相片", ".jpeg")),
        ("a.tar.gz", ("a.tar", ".gz")),
        ("沒有副檔名", ("沒有副檔名", "")),
        (".gitignore", (".gitignore", "")),
        ("結尾.", ("結尾.", "")),
        (
            "第 1. 這不是副檔名而是句子",
            ("第 1. 這不是副檔名而是句子", ""),
        ),
        ("檔案.中文", ("檔案", ".中文")),
        ("a.abcdefghijkl", ("a", ".abcdefghijkl")),
        ("程式.c++", ("程式", ".c++")),
        ("a.été", ("a", ".été")),
        ("句點後全形空白.　內容", ("句點後全形空白.　內容", "")),
        ("", ("", "")),
    ] {
        assert_eq!(split_name(name), expected);
    }
}

#[gpui::test]
fn every_mode_is_laid_out_like_the_design(cx: &mut TestAppContext) {
    let mut ui = open_numbered("版面", 27, cx);
    for (mode, columns) in ViewMode::ALL.into_iter().zip([1, 1, 4, 8, 5, 3]) {
        ui.set_mode(mode);
        let layout = ui.layout();
        assert_eq!(layout.columns, columns, "{mode:?}");
        let list = ui.list();
        // 計算用的寬度就是清單實際的寬度。
        assert_eq!(Layout::new(mode, list.size.width, false), layout);
        let first = ui.item(0);
        assert_eq!(first.size.height, layout.cell.height);
        for index in 0..columns {
            let item = ui.item(index);
            assert_eq!(item.top(), first.top(), "{mode:?} {index}");
            assert!((item.size.width - layout.cell.width).abs() < px(0.5));
            assert!(item.left() >= list.left() && item.right() <= list.right() - px(12.));
            if index > 0 {
                let gap = item.left() - ui.item(index - 1).right();
                assert!((gap - px(8.)).abs() < px(0.5), "{mode:?} {gap:?}");
            }
        }
        let below = ui.item(columns);
        assert_eq!(below.left(), first.left());
        assert_eq!(below.top() - first.top(), layout.stride);

        let icon = ui.part("icon", 0).unwrap();
        let name = ui.part("name", 0).unwrap();
        assert_eq!(icon.size, size(mode.frame(), mode.frame()));
        assert!(first.contains(&icon.origin) && first.contains(&name.bottom_right()));
        if mode.index() >= 3 {
            assert!(name.top() >= icon.bottom(), "圖示在上、名稱在下");
            assert!((icon.center().x - first.center().x).abs() < px(1.));
        } else {
            assert!(name.left() >= icon.right(), "圖示在左、名稱在右");
        }
        assert_eq!(ui.cx.debug_bounds("sort-name").is_some(), mode.index() == 0);
    }
    // 視窗再窄也至少一欄，內容不超出清單。
    ui.set_mode(ViewMode::ExtraLargeIcons);
    ui.resize(260., 420.);
    assert_eq!(ui.layout().columns, 1);
    assert!(ui.item(0).right() <= ui.list().right());
}

#[gpui::test]
fn long_names_keep_their_extension(cx: &mut TestAppContext) {
    let long = format!("{}.jpeg", "很長的中文檔名".repeat(16));
    let plain = "沒有副檔名的長名稱".repeat(12);
    let mut ui = open("長名", &[&long, &plain], cx);
    let row = |ui: &mut Ui, name: &str| {
        ui.read(|pane| pane.listing().names().iter().position(|&n| n == name))
            .unwrap()
    };
    let (long, plain) = (row(&mut ui, &long), row(&mut ui, &plain));
    for width in [1280., 720.] {
        ui.resize(width, 720.);
        for mode in ViewMode::ALL {
            ui.set_mode(mode);
            for index in [long, plain] {
                let item = ui.item(index);
                let name = ui.part("name", index).unwrap();
                assert!(name.left() >= item.left() && name.right() <= item.right());
                assert_eq!(name.size.height, px(20.), "{mode:?} 不換行");
            }
            let extension = ui.part("extension", long).unwrap();
            assert!(extension.size.width > px(10.));
            assert!(extension.right() <= ui.item(long).right(), "{mode:?}");
            assert!(ui.part("extension", plain).is_none());
        }
    }
}

#[gpui::test]
fn only_visible_rows_are_built(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        for item in [0, 50_000, 99_999] {
            ui.pane().update(ui.cx, |pane, cx| {
                pane.select_row(item);
                cx.notify();
            });
            ui.cx.run_until_parked();
            let layout = ui.layout();
            let height = ui.list().size.height;
            let built = ui.read(Pane::built_rows);
            let visible = (height / layout.stride).ceil() as usize + 1;
            assert!(built.contains(&layout.position(item).0), "{mode:?} {item}");
            assert!((1..=visible).contains(&built.len()), "{mode:?} {built:?}");
            assert!(built.end <= layout.row_count(100_000));
            // 選取的項目完整出現在清單內。
            let (area, list) = (ui.item(item), ui.list());
            assert!(area.top() >= list.top() - px(1.), "{mode:?} {item}");
            assert!(area.bottom() <= list.bottom() + px(1.), "{mode:?} {item}");
        }
    }
    let most = ui.read(Pane::max_rows_built);
    assert!(most < 40, "單次最多建立 {most} 列");
}

#[gpui::test]
fn empty_folders_and_searches_have_no_items(cx: &mut TestAppContext) {
    let mut ui = open("空白", &["a\\x.txt"], cx);
    let keys = "down up left right pageup pagedown home end enter";
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        ui.keys("ctrl-f");
        ui.cx.simulate_input("沒有這個");
        ui.cx.run_until_parked();
        ui.keys("enter");
        ui.keys(keys);
        assert_eq!(ui.read(|pane| pane.listing().row_count()), 0);
        assert!(ui.part("item", 0).is_none());
        assert_eq!(ui.selected(), None);
        ui.keys("ctrl-f escape");
        assert_eq!(ui.read(|pane| pane.listing().row_count()), 1);
    }
    fs::remove_file(ui.root.join("a\\x.txt")).unwrap();
    ui.keys("home enter");
    assert_eq!(ui.read(|pane| pane.count_label()), "0 個項目");
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        ui.keys(keys);
        assert!(ui.part("item", 0).is_none());
    }
    assert!(ui.opener.take().is_empty());
}

#[gpui::test]
fn search_results_show_where_they_are(cx: &mut TestAppContext) {
    let mut ui = open("來源", &["a\\x.txt", "b\\x.txt"], cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("x");
    ui.cx.run_until_parked();
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        for index in [0, 1] {
            let place = ui.part("place", index).expect("所在位置");
            let (item, name) = (ui.item(index), ui.part("name", index).unwrap());
            assert!(place.size.width > px(0.), "{mode:?}");
            assert!(place.bottom() <= item.bottom() && name.top() >= item.top());
        }
    }
    ui.keys("ctrl-f escape");
    assert!(ui.part("place", 0).is_none());
}

#[gpui::test]
fn control_wheel_zooms_and_plain_wheel_scrolls(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    // 往前轉放大，到兩端停止；同一個事件不捲動清單。
    for index in [1, 2, 3, 4, 5, 5, 5] {
        ui.wheel(3., true);
        ui.assert_slider(ViewMode::ALL[index]);
        assert_eq!(ui.scrolled(), px(0.));
    }
    for index in [4, 3, 2, 1, 0, 0, 0] {
        ui.wheel(-3., true);
        ui.assert_slider(ViewMode::ALL[index]);
        assert_eq!(ui.scrolled(), px(0.));
    }
    // 不按 Ctrl 只捲動。
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        let before = ui.scrolled();
        ui.wheel(-3., false);
        assert!(ui.scrolled() > before, "{mode:?}");
        assert_eq!(ui.mode(), mode);
        ui.wheel(300., false);
        assert_eq!(ui.scrolled(), px(0.));
    }
    // 觸控板的小段累積滿一行才算一級；改變方向重新累積。
    ui.set_mode(ViewMode::MediumIcons);
    for _ in 0..3 {
        ui.wheel(0.25, true);
        assert_eq!(ui.mode(), ViewMode::MediumIcons);
    }
    ui.wheel(-0.5, true);
    ui.wheel(0.75, true);
    assert_eq!(ui.mode(), ViewMode::MediumIcons);
    ui.wheel(0.25, true);
    assert_eq!(ui.mode(), ViewMode::LargeIcons);
    // 清單以外的位置不切換；詳細資料的標題列屬於清單。
    for outside in ["sidebar", "mode-3", "view-slider", "brand"] {
        let position = ui.bounds(outside).center();
        ui.wheel_at(position, 3., true);
        assert_eq!(ui.mode(), ViewMode::LargeIcons, "{outside}");
    }
    ui.set_mode(ViewMode::Details);
    let header = ui.bounds("sort-name").center();
    ui.wheel_at(header, 3., true);
    assert_eq!(ui.mode(), ViewMode::List);
}

#[gpui::test]
fn zooming_does_not_interrupt_typing(cx: &mut TestAppContext) {
    let mut ui = open_numbered("輸入中", 12, cx);
    ui.keys("ctrl-l");
    ui.cx.simulate_input("打到一半");
    ui.wheel(3., true);
    assert_eq!(ui.mode(), ViewMode::List);
    ui.cx.simulate_input("再打");
    let path = ui.pane().read_with(ui.cx, |pane, cx| {
        pane.path_input().read(cx).text().to_string()
    });
    assert_eq!(path, "打到一半再打");
    ui.keys("escape ctrl-f");
    ui.cx.simulate_input("00");
    ui.cx.run_until_parked();
    ui.wheel(3., true);
    ui.cx.simulate_input("1");
    ui.cx.run_until_parked();
    assert_eq!(ui.read(|pane| pane.listing().names().join(",")), "001.txt");
    // 輸入框中的方向鍵移動游標，不移動選取。
    ui.keys("left right down up");
    assert_eq!(ui.selected(), None);
}

#[gpui::test]
fn arrows_follow_the_columns(cx: &mut TestAppContext) {
    let mut ui = open_numbered("方向", 27, cx);
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        let columns = ui.layout().columns;
        ui.select(1);
        for (key, expected) in [
            ("down", 1 + columns),
            ("right", 2 + columns),
            ("up", 2),
            ("left", 1),
            ("left", 0),
            ("left", 0),
            ("up", 0),
            ("end", 26),
            ("right", 26),
            ("down", 26),
            ("home", 0),
        ] {
            ui.keys(key);
            assert_eq!(ui.selected_item(), Some(expected), "{mode:?} {key}");
            ui.assert_visible(expected, key);
        }
        if mode == ViewMode::ExtraLargeIcons {
            // 視窗最小時，每一步仍看得見完整的圖示與名稱。
            ui.resize(720., 420.);
            for (key, expected) in [("down", 2), ("down", 4), ("up", 2), ("up", 0)] {
                ui.keys(key);
                assert_eq!(ui.selected_item(), Some(expected));
                ui.assert_visible(expected, key);
            }
            ui.resize(1280., 720.);
        }
        // 換頁落在同一欄，並停在最後一項。
        ui.keys("pagedown");
        let paged = ui.selected_item().unwrap();
        assert!(paged == 26 || paged.is_multiple_of(columns), "{mode:?}");
        assert!(paged >= columns);
        ui.keys("pageup");
        assert!(ui.selected_item().unwrap() < paged);
    }
    // 最後一列不滿時，向下停在最後一項。
    ui.set_mode(ViewMode::LargeIcons);
    ui.select(24);
    ui.keys("down");
    assert_eq!(ui.selected_item(), Some(26));
}

#[gpui::test]
fn a_visible_selection_stays_visible(cx: &mut TestAppContext) {
    let mut ui = open_numbered("保留選取", 27, cx);
    ui.select(1);
    for mode in ViewMode::ALL
        .into_iter()
        .chain(ViewMode::ALL.into_iter().rev())
    {
        ui.set_mode(mode);
        assert_eq!(ui.read(|pane| pane.listing().row_count()), 27);
        assert_eq!(ui.selected_item(), Some(1));
        ui.assert_visible(1, "切換檢視");
    }
    // 大量項目的中段，逐級切換並反覆調整寬度與高度。
    let mut ui = start(Location::Demo, ui.cx);
    ui.select(54_321);
    let sizes = [
        (1280., 720.),
        (720., 420.),
        (760., 420.),
        (900., 500.),
        (1700., 900.),
    ];
    for mode in ViewMode::ALL
        .into_iter()
        .chain(ViewMode::ALL.into_iter().rev())
    {
        ui.set_mode(mode);
        ui.assert_visible(54_321, "切換檢視");
        for (width, height) in sizes {
            ui.resize(width, height);
            assert_eq!(ui.selected_item(), Some(54_321));
            ui.assert_visible(54_321, "調整視窗");
        }
    }
}

#[gpui::test]
fn the_first_visible_item_anchors_other_changes(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    ui.set_mode(ViewMode::LargeIcons);
    // 選取在畫面外時，以畫面上的首個項目為準，不跳回選取。
    ui.select(3);
    // 上方留白 16，第 2000 列的格子剛好貼齊頂端。
    let far = ui.layout().stride * 2000. + px(16.);
    ui.scroll_to(far);
    let anchor = ui.first_visible();
    assert_eq!(anchor, 10_000);
    for _ in 0..5 {
        for width in [1100., 930., 720., 1010., 1500., 1280.] {
            ui.resize(width, 720.);
            let (first, columns) = (ui.first_visible(), ui.layout().columns);
            assert!((first..first + columns).contains(&anchor), "{width}");
        }
        assert_eq!(ui.first_visible(), anchor, "反覆調整後沒有偏移");
    }
    for mode in ViewMode::ALL.into_iter().rev() {
        ui.set_mode(mode);
        let (first, columns) = (ui.first_visible(), ui.layout().columns);
        assert!((first..first + columns).contains(&anchor), "{mode:?}");
    }
    assert_eq!(ui.selected_item(), Some(3));
    // 捲動後，改以新的位置為準。
    ui.set_mode(ViewMode::Details);
    ui.wheel(-30., false);
    let moved = ui.first_visible();
    assert!(moved > anchor);
    ui.set_mode(ViewMode::MediumIcons);
    let (first, columns) = (ui.first_visible(), ui.layout().columns);
    assert!((first..first + columns).contains(&moved));
}

#[gpui::test]
fn the_right_file_opens_from_every_mode(cx: &mut TestAppContext) {
    let mut ui = open("同名", &["a\\x.txt", "b\\x.txt"], cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("x");
    ui.cx.run_until_parked();
    let expected = [PathBuf::from("b\\x.txt")];
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        let position = ui.item(1).center();
        ui.click_count(position, 1);
        assert_eq!(ui.read(Pane::selected_path), Some(ui.root.join("b\\x.txt")));
        assert!(ui.launched().is_empty(), "{mode:?} 單擊");
        ui.press("enter");
        assert_eq!(ui.launched(), expected, "{mode:?} Enter");
        ui.select(0);
        for count in [1, 2, 3] {
            ui.click_count(position, count);
        }
        assert_eq!(ui.launched(), expected, "{mode:?} 雙擊");
    }
}

#[gpui::test]
fn clicks_never_carry_over_to_another_item(cx: &mut TestAppContext) {
    let mut ui = open_numbered("誤擊", 12, cx);
    type Change = fn(&mut Ui);
    let changes: [(&str, Change); 7] = [
        ("重排", |ui| ui.click("sort-order")),
        ("換欄", |ui| {
            ui.pane()
                .update(ui.cx, |pane, cx| pane.sort_by(SortColumn::Size, cx));
            ui.cx.run_until_parked();
        }),
        ("重新整理", |ui| ui.keys("f5")),
        ("切換檢視", |ui| {
            let largest = ui.mode() == ViewMode::ExtraLargeIcons;
            ui.wheel(if largest { -3. } else { 3. }, true)
        }),
        ("調整寬度", |ui| ui.resize(1100., 720.)),
        ("切換分頁", |ui| ui.keys("ctrl-t ctrl-tab")),
        ("移動選取再回來", |ui| ui.keys("right left")),
    ];
    for mode in ViewMode::ALL {
        for (what, change) in changes {
            ui.resize(1280., 720.);
            ui.set_mode(mode);
            let position = ui.item(1).center();
            ui.click_count(position, 1);
            change(&mut ui);
            ui.click_count(position, 2);
            assert!(ui.launched().is_empty(), "{mode:?} {what}");
            // 重新點兩下仍可開啟。項目可能已移到別處。
            ui.select(1);
            let position = ui.item(1).center();
            ui.click_count(position, 1);
            let target = ui.selected().unwrap();
            ui.click_count(position, 2);
            assert_eq!(ui.launched(), [PathBuf::from(target)], "{mode:?} {what}");
        }
        while ui
            .browser
            .read_with(ui.cx, |browser, _| browser.tab_count())
            > 1
        {
            ui.browser.update_in(ui.cx, |browser, window, cx| {
                browser.close_tab(1, window, cx)
            });
        }
    }
    // 點選空白處取消選取。
    ui.set_mode(ViewMode::LargeIcons);
    let position = ui.item(1).center();
    ui.click_at(position);
    assert!(ui.selected().is_some());
    let blank = ui.list().bottom_right() - point(px(40.), px(20.));
    ui.click_at(blank);
    assert_eq!(ui.selected(), None);
}

#[gpui::test]
fn a_question_isolates_everything_below(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..60).map(|index| format!("{index:03}.exe")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut ui = open("確認隔離", &names, cx);
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        let position = ui.item(1).center();
        let targets: Vec<_> = [
            "mode-0",
            "mode-5",
            "sort-order",
            "sort-menu",
            "zoom-in",
            "zoom-out",
            "view-slider",
        ]
        .into_iter()
        .filter_map(|name| ui.cx.debug_bounds(name))
        .map(|area| area.center())
        .chain([position])
        .collect();
        for count in [1, 2] {
            ui.click_count(position, count);
        }
        let asked = ui.read(Pane::question).expect("詢問");
        assert_eq!(asked[0], "001.exe");
        let state = |ui: &mut Ui| {
            let scrolled = ui.scrolled();
            ui.read(|pane| {
                (
                    pane.mode(),
                    pane.listing().column(),
                    pane.listing().order(),
                    pane.selected_path(),
                    pane.question(),
                    scrolled,
                )
            })
        };
        let before = state(&mut ui);
        for control in [true, false] {
            for lines in [-3., 3.] {
                ui.wheel_at(position, lines, control);
            }
        }
        let dialog = ui.bounds("open-confirm");
        for target in targets {
            if !dialog.contains(&target) {
                ui.click_at(target);
            }
        }
        ui.keys("down right left up home end pagedown");
        ui.pane()
            .update(ui.cx, |pane, cx| pane.set_mode(mode.stepped(1), cx));
        assert_eq!(state(&mut ui), before, "{mode:?}");

        // 取消後，同一串連點的後續不會再次要求開啟。
        ui.click("open-cancel");
        for count in [2, 3, 4] {
            ui.click_count(position, count);
        }
        assert!(ui.read(Pane::question).is_none(), "{mode:?}");
        assert!(ui.launched().is_empty());
        // 同意才開啟，而且只有一次。
        ui.press("enter");
        ui.click("open-approve");
        assert_eq!(ui.launched(), [PathBuf::from("001.exe")]);
    }
}

/// 檢查檔案期間仍可操作，詢問出現時須放開進行中的選單與拖曳。
#[gpui::test]
fn a_question_ends_menus_and_drags(cx: &mut TestAppContext) {
    let mut ui = open("詢問插入", &["a.exe"], cx);
    ui.select(0);
    let ask = |ui: &mut Ui| {
        let pane = ui.pane();
        ui.cx
            .update(|window, cx| pane.update(cx, |pane, cx| pane.open_selected(window, cx)));
    };
    ui.click("sort-menu");
    ask(&mut ui);
    ui.cx.run_until_parked();
    assert!(ui.read(Pane::question).is_some());
    assert!(ui.cx.debug_bounds("sort-by-0").is_none());
    ui.press("escape");

    let track = ui.bounds("view-slider");
    let none = Modifiers::default();
    let start = point(track.left() + px(6.), track.center().y);
    ui.cx.simulate_mouse_down(start, MouseButton::Left, none);
    ask(&mut ui);
    ui.cx.run_until_parked();
    assert!(ui.read(Pane::question).is_some());
    ui.cx
        .simulate_mouse_move(track.bottom_right(), MouseButton::Left, none);
    ui.press("escape");
    ui.cx
        .simulate_mouse_move(track.center(), MouseButton::Left, none);
    assert_eq!(ui.mode(), ViewMode::Details);
    assert!(ui.launched().is_empty());
}

/// 審計的第一個反例：選取在底界外，不能因為換檢視而跳過去。
#[gpui::test]
fn a_selection_below_the_edge_is_not_visible(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    ui.set_mode(ViewMode::LargeIcons);
    assert_eq!(ui.layout().columns, 5);
    ui.select(15);
    ui.scroll_to(px(26.));
    // 第 15 項沒有建立，由上一列推得它在底界外 14 像素。
    assert!(ui.part("item", 15).is_none());
    let expected_top = ui.item(10).top() + (ui.item(5).top() - ui.item(0).top());
    assert_eq!(expected_top - ui.list().bottom(), px(14.));
    assert_eq!(ui.first_visible(), 0);
    ui.set_mode(ViewMode::ExtraLargeIcons);
    assert_eq!(ui.first_visible(), 0);
    assert_eq!(ui.selected_item(), Some(15));
}

/// 審計的第二個反例：只剩 8 像素的選取仍算可見。
#[gpui::test]
fn a_selection_barely_inside_the_edge_is_visible(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    ui.set_mode(ViewMode::LargeIcons);
    ui.select(0);
    ui.scroll_to(px(186.));
    assert_eq!(ui.item(0).bottom() - ui.list().top(), px(8.));
    ui.set_mode(ViewMode::Details);
    assert_eq!(ui.first_visible(), 0);
    ui.assert_visible(0, "切換檢視");
}

/// 由任一檢視、任一捲動位置換到其他檢視，都以實際看得見的格子為準。
fn check_rearranging(ui: &mut Ui, select: bool) {
    for from in ViewMode::ALL {
        for to in ViewMode::ALL.into_iter().filter(|&to| to != from) {
            ui.set_mode(from);
            // 先捲開再回到頂端，不沿用前一輪的基準。
            ui.scroll_to(px(999.));
            ui.scroll_to(px(0.));
            let layout = ui.layout();
            let (first, height) = (ui.item(0), ui.list().size.height);
            let pad = first.top() - ui.list().top();
            // 第 2 列的格子剛好在頂端與底端的界線內外，以及落在空隙中。
            let row = pad + layout.stride * 2.;
            let gap = layout.stride - first.size.height;
            let item = layout.columns * 2;
            let distances = [
                px(0.),
                row - px(1.),
                row,
                row + first.size.height - px(1.),
                row + first.size.height + gap / 2.,
                row + first.size.height + gap + px(1.),
                (row - height + px(2.)).max(px(0.)),
                (row - height - px(2.)).max(px(0.)),
            ];
            // 最後兩種是底端的界線，只影響選取。
            let count = if select { distances.len() } else { 6 };
            for &distance in &distances[..count] {
                ui.set_mode(from);
                if select {
                    ui.select(item);
                }
                ui.scroll_to(distance);
                let visible = ui.visible_items();
                let kept = if select && visible.contains(&item) {
                    item
                } else {
                    visible[0]
                };
                ui.set_mode(to);
                let what = format!("{from:?} 到 {to:?}，捲動 {distance:?}");
                ui.assert_visible(kept, &what);
                if !select || kept != item {
                    let (first, columns) = (ui.first_visible(), ui.layout().columns);
                    assert!(
                        (first..first + columns).contains(&kept),
                        "{what} {first} {kept}"
                    );
                }
            }
        }
    }
}

#[gpui::test]
fn rearranging_keeps_the_first_visible_cell(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    check_rearranging(&mut ui, false);
}

#[gpui::test]
fn rearranging_keeps_a_selection_only_if_visible(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    check_rearranging(&mut ui, true);
}

/// 搜尋結果的格子較高，判斷方式相同。
#[gpui::test]
fn search_results_are_rearranged_the_same_way(cx: &mut TestAppContext) {
    let mut ui = open_numbered("搜尋排列", 400, cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("txt");
    ui.cx.run_until_parked();
    assert_eq!(ui.read(|pane| pane.listing().row_count()), 400);
    assert!(ui.part("place", 0).is_some());
    check_rearranging(&mut ui, true);
}

#[gpui::test]
fn the_end_of_the_list_stays_put(cx: &mut TestAppContext) {
    for mode in ViewMode::ALL {
        let mut ui = start(Location::Demo, cx);
        ui.set_mode(mode);
        ui.scroll_to(px(9_999_999.));
        assert!(ui.visible_items().contains(&99_999), "{mode:?}");
        let anchor = ui.first_visible();
        for _ in 0..3 {
            for width in [1100., 720., 1500., 1280.] {
                ui.resize(width, 720.);
                assert!(ui.visible_items().contains(&anchor), "{mode:?} {width}");
            }
        }
        for other in ViewMode::ALL {
            ui.set_mode(other);
            assert!(
                ui.visible_items().contains(&anchor),
                "{mode:?} 到 {other:?}"
            );
        }
    }
    // 換排列後全部放得下時，回到頂端。
    let mut ui = open_numbered("放得下", 27, cx);
    ui.set_mode(ViewMode::ExtraLargeIcons);
    ui.scroll_to(px(9_999.));
    assert!(ui.first_visible() > 0);
    ui.set_mode(ViewMode::SmallIcons);
    assert_eq!(ui.scrolled(), px(0.));
    assert_eq!(ui.visible_items().len(), 27);
}

/// 樣稿的名稱字級，依檢視的順序。
const NAME_TEXT: [f32; 6] = [14., 14., 14., 13., 13., 13.];

/// 測試平台每個 UTF-16 單位為 0.6 字寬，排版時進位到整數。
fn text_width(text: &str, size: f32) -> Pixels {
    px((text.encode_utf16().count() as f32 * size * 0.6).ceil())
}

#[gpui::test]
fn extensions_of_any_script_stay_visible(cx: &mut TestAppContext) {
    let stem = "測試".repeat(36);
    let names = [".中文", ".c++", ".abcdefghijkl"].map(|extension| format!("{stem}{extension}"));
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut ui = open("各種副檔名", &refs, cx);
    for width in [1280., 720.] {
        ui.resize(width, 720.);
        for mode in ViewMode::ALL {
            ui.set_mode(mode);
            for index in 0..names.len() {
                let full = ui.read(|pane| pane.listing().names()[index].to_owned());
                let extension = &full[full.rfind('.').unwrap()..];
                let (item, name) = (ui.item(index), ui.part("name", index).unwrap());
                let area = ui
                    .part("extension", index)
                    .unwrap_or_else(|| panic!("{mode:?} 沒有保留 {extension}"));
                let expected = text_width(extension, NAME_TEXT[mode.index()]);
                assert!(
                    (area.size.width - expected).abs() < px(1.),
                    "{mode:?} {extension} {width} {:?} {expected:?}",
                    area.size.width
                );
                assert!(area.left() >= name.left() && area.right() <= name.right() + px(0.5));
                assert!(name.left() >= item.left() && name.right() <= item.right());
                ui.select(index);
                let label = ui.read(|pane| pane.selection_label().unwrap());
                assert!(label.starts_with(&full), "底列為全名");
                assert!(ui.cx.debug_bounds("selection").is_some());
            }
        }
    }
    // 開啟的仍是原本的檔案。
    let index = ui
        .read(|pane| {
            let names = pane.listing().names();
            names.iter().position(|name| name.ends_with(".中文"))
        })
        .unwrap();
    ui.select(index);
    let list = ui.pane();
    ui.cx
        .update(|window, cx| window.focus(&list.focus_handle(cx), cx));
    ui.press("enter");
    assert_eq!(ui.launched(), [PathBuf::from(&names[0])]);
}

#[gpui::test]
fn oversized_extensions_stay_inside_the_cell(cx: &mut TestAppContext) {
    let long = format!("主檔名.{}", "過長的副檔名".repeat(16));
    let folder = format!("1.{}", "資料夾名稱中的句點".repeat(10));
    let mut ui = open("過寬", &[&long, &format!("{folder}\\x.txt")], cx);
    for (width, height) in [(1280., 720.), (720., 720.), (400., 720.)] {
        ui.resize(width, height);
        for mode in ViewMode::ALL {
            ui.set_mode(mode);
            // 資料夾沒有副檔名，排在檔案之前。
            assert!(ui.part("extension", 0).is_none(), "{mode:?}");
            for index in [0, 1] {
                let (item, name) = (ui.item(index), ui.part("name", index).unwrap());
                assert!(name.left() >= item.left() && name.right() <= item.right());
                assert_eq!(name.size.height, px(20.), "{mode:?} 不換行");
            }
            let (name, stem) = (ui.part("name", 1).unwrap(), ui.part("stem", 1).unwrap());
            let extension = ui.part("extension", 1).unwrap();
            assert!(extension.right() <= name.right() + px(0.5), "{mode:?}");
            assert!(extension.size.width > px(10.), "{mode:?}");
            assert!(stem.size.width > px(10.), "主檔名仍看得見 {mode:?}");
        }
    }
    ui.select(1);
    let label = ui.read(|pane| pane.selection_label().unwrap());
    assert!(label.starts_with(&long));
}

/// 反覆換排列時沿用同一個基準，使用者捲動過就重新決定。
#[gpui::test]
fn scrolling_away_and_back_forgets_the_anchor(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    ui.set_mode(ViewMode::ExtraLargeIcons);
    ui.scroll_to(px(16. + 250.));
    assert_eq!(ui.first_visible(), 3);
    // 第 3 項在小圖示的第一列；沒有捲動時，換回去仍是同一列。
    ui.set_mode(ViewMode::SmallIcons);
    assert_eq!(ui.scrolled(), px(0.));
    ui.set_mode(ViewMode::ExtraLargeIcons);
    assert_eq!(ui.first_visible(), 3);
    ui.set_mode(ViewMode::SmallIcons);
    ui.wheel(-3., false);
    assert!(ui.scrolled() > px(0.));
    ui.wheel(30., false);
    assert_eq!(ui.scrolled(), px(0.));
    ui.set_mode(ViewMode::Details);
    assert_eq!(ui.first_visible(), 0);
}

#[gpui::test]
fn names_use_the_text_size_of_the_design(cx: &mut TestAppContext) {
    let mut ui = open("字級", &["ab.abcdefghi", "資料夾\\x.txt"], cx);
    // 副檔名 10 個單位，文字寬度為 84 與 78。單精度的 84 略大於整數，外框進位成 85。
    let expected = [85., 85., 85., 78., 78., 78.];
    // 主檔名 ab 與資料夾名稱各為 2、3 個單位。
    let stems = [17., 17., 17., 16., 16., 16.];
    let folders = [26., 26., 26., 24., 24., 24.];
    let mut measured = [[px(0.); 6]; 3];
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        assert!(ui.part("extension", 0).is_none(), "資料夾沒有副檔名");
        let parts = [("extension", 1), ("stem", 1), ("stem", 0)];
        for (row, (part, index)) in parts.into_iter().enumerate() {
            measured[row][mode.index()] = ui.part(part, index).unwrap().size.width;
        }
        assert_eq!(ui.part("name", 1).unwrap().size.height, px(20.));
    }
    assert_eq!(measured, [expected, stems, folders].map(|row| row.map(px)));
}

#[gpui::test]
fn extensions_are_measured_at_the_size_they_are_drawn(cx: &mut TestAppContext) {
    // 1280 寬時，名稱欄在小圖示為 199，在中圖示為 103.75。
    let stem = "主".repeat(40);
    let name = |units: usize| format!("{stem}.{}", "x".repeat(units - 1));
    let names = [name(13), name(23), name(24)];
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut ui = open("量測", &refs, cx);
    let width = |ui: &mut Ui, units: usize| {
        let full = name(units);
        let index = ui
            .read(|pane| pane.listing().names().iter().position(|&n| n == full))
            .unwrap();
        let (item, name) = (ui.item(index), ui.part("name", index).unwrap());
        assert!(name.left() >= item.left() && name.right() <= item.right());
        assert!(ui.part("stem", index).unwrap().size.width > px(0.));
        ui.part("extension", index).unwrap().size.width
    };
    // 14px：23 個單位為 194，放得下；24 個為 202，放不下，留 40 給主檔名。
    ui.set_mode(ViewMode::SmallIcons);
    assert_eq!(width(&mut ui, 23), px(194.));
    let limited = width(&mut ui, 24);
    assert!(limited > px(140.) && limited <= px(159.), "{limited:?}");
    // 13px：13 個單位為 102，放得下；若以 14px 量測則為 110，會被截斷。
    ui.set_mode(ViewMode::MediumIcons);
    assert_eq!(width(&mut ui, 13), px(102.));
    let limited = width(&mut ui, 23);
    assert!(limited > px(45.) && limited <= px(63.75), "{limited:?}");
}

/// 字級只影響名稱，搜尋來源維持 11px。
#[gpui::test]
fn the_place_keeps_its_own_text_size(cx: &mut TestAppContext) {
    let mut ui = open(
        "來源字級",
        &["abcdefghi\\很長.中文", "abcdefghi\\y.txt"],
        cx,
    );
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("中文");
    ui.cx.run_until_parked();
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        let place = ui.part("place", 0).unwrap();
        assert_eq!(place.size.height, px(16.), "{mode:?}");
        // 9 個單位，比名稱寬，因此就是來源文字本身的寬度。
        assert_eq!(place.size.width, text_width("abcdefghi", 11.), "{mode:?}");
        let extension = ui.part("extension", 0).unwrap().size.width;
        assert_eq!(extension, text_width(".中文", NAME_TEXT[mode.index()]));
    }
}

/// 滑鼠事件；左鍵是否按住由 `held` 決定。
fn moved_to(position: Point<Pixels>, held: bool) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: held.then_some(MouseButton::Left),
        ..Default::default()
    })
}

fn pressed_at(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count: 1,
        ..Default::default()
    })
}

fn released_at(position: Point<Pixels>) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        position,
        button: MouseButton::Left,
        click_count: 1,
        ..Default::default()
    })
}

impl Ui<'_> {
    /// 滑桿第 `index` 級的中心。
    fn stop(&mut self, index: usize) -> Point<Pixels> {
        let track = self.bounds("view-slider");
        point(
            track.left() + px(6. + 17.6 * index as f32),
            track.center().y,
        )
    }

    /// 依序送出事件，傳回每個事件之後的檢視。
    ///
    /// 測試平台在每次更新結束時就重繪，Windows 則可能先收到好幾個事件才重繪。
    /// `redraw` 為假時全部在同一次更新中送出，重現後者。
    fn send(&mut self, events: Vec<PlatformInput>, redraw: bool) -> Vec<usize> {
        let pane = self.pane();
        if redraw {
            return events
                .into_iter()
                .flat_map(|event| self.send(vec![event], false))
                .collect();
        }
        let modes = self.cx.update(|window, cx| {
            events
                .into_iter()
                .map(|event| {
                    window.dispatch_event(event, cx);
                    pane.read(cx).mode().index()
                })
                .collect()
        });
        self.cx.run_until_parked();
        modes
    }

    /// 由 `from` 按住，依序移到 `through` 各級再放開；放開前就要逐次生效。
    fn check_drag(&mut self, from: usize, through: &[usize], redraw: bool) {
        self.set_mode(ViewMode::ALL[from]);
        let last = *through.last().unwrap();
        let mut events = vec![pressed_at(self.stop(from))];
        for &index in through {
            events.push(moved_to(self.stop(index), true));
        }
        events.push(released_at(self.stop(last)));
        // 放開後不再跟隨，不論有沒有按著左鍵。
        for held in [true, false, true] {
            events.push(moved_to(self.stop(5 - last), held));
        }
        let expected: Vec<usize> = std::iter::once(from)
            .chain(through.iter().copied())
            .chain([last; 4])
            .collect();
        assert_eq!(self.send(events, redraw), expected, "重繪 {redraw}");
        self.assert_slider(ViewMode::ALL[last]);
    }
}

/// 實機上，按下後的移動與放開可能在下一次重繪之前就送達。
#[gpui::test]
fn dragging_does_not_wait_for_the_next_frame(cx: &mut TestAppContext) {
    let mut ui = open_numbered("未重繪拖曳", 3, cx);
    ui.check_drag(3, &[2, 1, 0], false);
    ui.check_drag(0, &[1, 2, 3, 4, 5], false);
    ui.check_drag(3, &[0], false);
}

/// 重繪之前就放開，之後的移動不能當成拖曳。
#[gpui::test]
fn releasing_before_the_next_frame_ends_the_drag(cx: &mut TestAppContext) {
    let mut ui = open_numbered("未重繪放開", 3, cx);
    ui.set_mode(ViewMode::MediumIcons);
    let (start, end) = (ui.stop(3), ui.stop(5));
    ui.send(vec![pressed_at(start), released_at(start)], false);
    assert_eq!(ui.send(vec![moved_to(end, true)], true), [3]);
    ui.check_drag(3, &[2, 1, 0], true);
}

#[gpui::test]
fn dragging_follows_every_step_across_frames(cx: &mut TestAppContext) {
    let mut ui = open_numbered("逐幀拖曳", 3, cx);
    ui.check_drag(3, &[2, 1, 0], true);
    ui.check_drag(0, &[1, 2, 3, 4, 5], true);
    // 移動沒有跨級，畫面不必重繪，拖曳仍要持續。
    ui.set_mode(ViewMode::MediumIcons);
    let start = ui.stop(3);
    let mut events = vec![pressed_at(start)];
    events.extend((0..=53).map(|x| moved_to(start - point(px(x as f32), px(0.)), true)));
    let modes = ui.send(events, true);
    assert_eq!((modes[0], modes[54]), (3, 0));
    assert!(modes.windows(2).all(|pair| pair[0] - pair[1] <= 1));
    ui.send(vec![released_at(point(px(1.), px(1.)))], true);
    ui.assert_slider(ViewMode::Details);
}

#[gpui::test]
fn dragging_past_the_ends_and_outside_the_window(cx: &mut TestAppContext) {
    let mut ui = open_numbered("越界拖曳", 3, cx);
    for redraw in [false, true] {
        ui.set_mode(ViewMode::MediumIcons);
        let track = ui.bounds("view-slider");
        let left = point(track.left() - px(30.), px(300.));
        let right = point(track.right() + px(30.), px(300.));
        let outside = point(px(-400.), px(-400.));
        let start = ui.stop(3);
        let events = vec![
            pressed_at(start),
            moved_to(left, true),
            moved_to(right, true),
            moved_to(outside, true),
            released_at(outside),
            moved_to(right, true),
        ];
        assert_eq!(ui.send(events, redraw), [3, 0, 5, 0, 0, 0], "{redraw}");
        // 在視窗外放開而收不到事件，回來時左鍵已放開。
        let (start, end) = (ui.stop(0), ui.stop(4));
        let events = vec![pressed_at(start), moved_to(end, false), moved_to(end, true)];
        assert_eq!(ui.send(events, redraw), [0, 0, 0], "{redraw}");
        ui.check_drag(3, &[2, 1, 0], redraw);
    }
}

/// 實機失敗時的狀態：子資料夾搜尋有兩筆同名檔案，選取 A 的那一筆。
#[gpui::test]
fn dragging_keeps_search_results_and_the_selection(cx: &mut TestAppContext) {
    let mut ui = open("搜尋拖曳", &["A\\check731.txt", "B\\check731.txt"], cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("731");
    ui.cx.run_until_parked();
    let chosen = |ui: &mut Ui| {
        ui.read(|pane| {
            let path = pane.selected_entry().map(|entry| entry.relative_path());
            (pane.listing().row_count(), path)
        })
    };
    let expected = (2, Some(PathBuf::from("A\\check731.txt")));
    for (width, height) in [(1183., 791.), (779., 545.)] {
        ui.resize(width, height);
        ui.set_mode(ViewMode::MediumIcons);
        ui.click("item-0");
        assert_eq!(chosen(&mut ui), expected);
        for redraw in [false, true] {
            ui.check_drag(3, &[2, 1, 0], redraw);
            assert_eq!(chosen(&mut ui), expected, "{width} {redraw}");
            assert!(ui.list_is_focused());
        }
        ui.wheel(3., true);
        ui.assert_slider(ViewMode::List);
        assert_eq!(chosen(&mut ui), expected);
    }
}

/// 拖曳中切換分頁：不影響另一個分頁，回來後另外按下也不會接續。
#[gpui::test]
fn dragging_stays_in_its_own_tab(cx: &mut TestAppContext) {
    let mut ui = open_numbered("分頁拖曳", 3, cx);
    ui.keys("ctrl-t");
    ui.set_mode(ViewMode::MediumIcons);
    let (start, end) = (ui.stop(3), ui.stop(1));
    ui.send(vec![pressed_at(start), moved_to(end, true)], true);
    assert_eq!(ui.mode(), ViewMode::List);
    ui.keys("ctrl-tab");
    let events = vec![moved_to(start, true), released_at(start)];
    assert_eq!(ui.send(events, true), [0, 0]);
    ui.keys("ctrl-tab");
    let blank = ui.list().bottom_right() - point(px(40.), px(20.));
    let events = vec![pressed_at(blank), moved_to(start, true), released_at(start)];
    assert_eq!(ui.send(events, true), [1, 1, 1]);
}

impl Ui<'_> {
    fn picked(&mut self) -> Vec<usize> {
        self.read(|p| {
            (0..p.listing().row_count())
                .filter(|&r| p.is_selected(p.listing().entry_index_at(r).unwrap()))
                .collect()
        })
    }
    fn modified_click(
        &mut self,
        position: Point<Pixels>,
        control: bool,
        shift: bool,
        click_count: usize,
    ) {
        self.cx.simulate_event(MouseDownEvent {
            position,
            button: MouseButton::Left,
            modifiers: Modifiers {
                control,
                shift,
                ..Default::default()
            },
            click_count,
            ..Default::default()
        });
        self.cx.simulate_event(MouseUpEvent {
            position,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        self.cx.run_until_parked();
    }
}

#[gpui::test]
fn multi_input(cx: &mut TestAppContext) {
    let mut ui = open_numbered("multi-input", 80, cx);
    for mode in ViewMode::ALL {
        ui.keys("home");
        ui.set_mode(mode);
        let a = ui.item(0).center();
        let b = ui.item(2).center();
        ui.click_at(a);
        ui.modified_click(b, true, false, 1);
        assert_eq!(ui.picked(), [0, 2]);
        assert_eq!(ui.selected(), None);
        ui.modified_click(a, false, true, 1);
        assert_eq!(ui.picked(), [0, 1, 2]);
        ui.modified_click(a, true, false, 1);
        ui.modified_click(b, true, true, 1);
        assert_eq!(ui.picked(), [0, 1, 2]);
        ui.modified_click(b, true, false, 2);
        ui.modified_click(b, false, true, 2);
        assert!(ui.launched().is_empty());
        let n = ui.layout().columns;
        ui.keys("home shift-down");
        assert_eq!(ui.picked(), (0..=n).collect::<Vec<_>>());
        ui.keys("shift-up");
        assert_eq!(ui.picked(), [0]);
        let blank = ui.list().origin + point(px(2.), px(6.));
        for (ctrl, shift) in [(true, false), (false, true)] {
            ui.modified_click(blank, ctrl, shift, 1);
            assert_eq!(ui.picked(), [0]);
        }
        ui.click_at(blank);
        assert_eq!(ui.read(Pane::focused_row), None);
        assert!(ui.picked().is_empty());
    }
    ui.keys("home ctrl-right");
    assert_eq!(ui.picked(), [0]);
    assert_eq!(ui.read(Pane::focused_row), Some(1));
    ui.press("space");
    assert_eq!(ui.picked(), [0, 1]);
    ui.press("ctrl-space");
    assert_eq!(ui.picked(), [0]);
    ui.keys("shift-end");
    assert_eq!(ui.picked(), (1..80).collect::<Vec<_>>());
    ui.keys("shift-home");
    assert_eq!(ui.picked(), [0, 1]);
    ui.keys("shift-pagedown");
    assert!(ui.picked().len() > 2);
    ui.keys("shift-pageup");
    assert_eq!(ui.picked(), [0, 1]);
    ui.keys("ctrl-end ctrl-pageup ctrl-pagedown ctrl-home");
    assert_eq!(ui.picked(), [0, 1]);
    ui.keys("ctrl-a");
    assert_eq!(ui.picked().len(), 80);
    ui.keys("home ctrl-l ctrl-a");
    assert_eq!(ui.picked(), [0]);
    ui.keys("escape ctrl-f ctrl-a");
    assert_eq!(ui.picked(), [0]);
}

#[gpui::test]
fn multi_restore(cx: &mut TestAppContext) {
    let mut ui = open_numbered("multi-restore", 5, cx);
    ui.keys("home shift-end ctrl-t ctrl-tab");
    ui.set_mode(ViewMode::List);
    assert_eq!(ui.picked().len(), 5);
    ui.pane()
        .update(ui.cx, |p, cx| p.sort_by(SortColumn::Name, cx));
    ui.cx.run_until_parked();
    assert_eq!(ui.picked().len(), 5);
    fs::remove_file(ui.root.join("001.txt")).unwrap();
    fs::rename(ui.root.join("002.txt"), ui.root.join("008.txt")).unwrap();
    fs::write(ui.root.join("009.txt"), []).unwrap();
    ui.pane().update(ui.cx, |p, cx| {
        p.reload(cx);
        p.reload(cx);
    });
    ui.cx.run_until_parked();
    assert_eq!(ui.picked(), [2, 3, 4]);
    ui.keys("ctrl-f");
    ui.cx.simulate_input("004");
    ui.cx.run_until_parked();
    assert_eq!(ui.selected().as_deref(), Some("004.txt"));
    ui.keys("escape");
    assert_eq!(ui.selected().as_deref(), Some("004.txt"));
    ui.keys("home shift-down ctrl-down");
    let focused = ui.read(Pane::focused_row).unwrap();
    ui.keys("alt-up alt-left");
    assert_eq!(ui.picked(), [focused]);
}

#[gpui::test]
fn multi_search_paths(cx: &mut TestAppContext) {
    let mut ui = open("multi-search", &["a/x.txt", "b/x.txt", "c/x.txt"], cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("x");
    ui.cx.run_until_parked();
    ui.keys("enter home shift-down");
    let paths = |ui: &mut Ui<'_>| {
        ui.read(|p| {
            let l = p.listing();
            (0..l.row_count())
                .filter(|&r| p.is_selected(l.entry_index_at(r).unwrap()))
                .map(|r| l.entry_at(r).unwrap().relative_path())
                .collect::<std::collections::HashSet<_>>()
        })
    };
    let before = paths(&mut ui);
    assert_eq!(before.len(), 2);
    ui.keys("f5");
    assert_eq!(paths(&mut ui), before);
}

#[gpui::test]
fn multi_enter(cx: &mut TestAppContext) {
    let mut ui = open_numbered("multi-enter", 2, cx);
    ui.keys("ctrl-a");
    ui.press("enter");
    assert_eq!(
        ui.read(|p| p.notice().unwrap().to_string()),
        "已選取 2 個項目，請只選取一項再開啟"
    );
    assert!(ui.launched().is_empty());
    ui.keys("home");
    ui.press("enter");
    assert_eq!(ui.launched(), [PathBuf::from("000.txt")]);
}

impl Ui<'_> {
    fn start_frame(&mut self, first: usize, last: usize, control: bool, shift: bool) {
        let start = point(self.list().left() + px(2.), self.item(first).center().y);
        let end = self.item(last).center();
        let mut down = pressed_at(start);
        if let PlatformInput::MouseDown(ref mut e) = down {
            e.modifiers.control = control;
            e.modifiers.shift = shift;
        }
        self.send(vec![down, moved_to(end, true)], false);
        assert!(self.read(Pane::marquee_active));
    }
}

#[gpui::test]
fn frame_modes(cx: &mut TestAppContext) {
    let mut ui = open_numbered("frames", 40, cx);
    for mode in ViewMode::ALL {
        ui.set_mode(mode);
        ui.keys("home");
        let n = ui.layout().columns;
        let a = point(ui.list().left() + px(2.), ui.item(0).center().y);
        let b = ui.item(n * 2 - 1).center();
        ui.send(
            vec![pressed_at(a), moved_to(b, true), released_at(b)],
            false,
        );
        assert_eq!(ui.picked(), (0..n * 2).collect::<Vec<_>>(), "{mode:?}");
        assert_eq!(ui.read(Pane::focused_row), Some(0));
        for part in ["name", "icon"] {
            let p = ui.part(part, 0).unwrap().center();
            ui.send(vec![pressed_at(p), moved_to(b, true)], false);
            assert!(!ui.read(Pane::marquee_active), "{mode:?} {part}");
            ui.send(vec![released_at(b)], false);
        }
        if n > 1 {
            let edge = ui.item(0).right() + px(4.);
            let gap = point(edge, a.y);
            let end = point(edge, b.y);
            ui.send(
                vec![pressed_at(gap), moved_to(end, true), released_at(end)],
                true,
            );
            assert!(ui.picked().is_empty());
        }
    }
}

#[gpui::test]
fn frame_scroll(cx: &mut TestAppContext) {
    let clock = cx.executor().clone();
    let mut ui = open_numbered("frame-scroll", 120, cx);
    ui.scroll_to(px(180.));
    let first = ui.first_visible() + 1;
    ui.start_frame(first, first + 2, false, false);
    let b = ui.list();
    let out = point(b.center().x, b.bottom() + px(300.));
    ui.send(vec![moved_to(out, true)], true);
    let initial = ui.scrolled();
    for _ in 0..12 {
        clock.advance_clock(std::time::Duration::from_millis(20));
        ui.cx.run_until_parked();
    }
    assert!(ui.scrolled() > initial + px(120.));
    assert!(ui.first_visible() > first);
    assert_eq!(ui.picked().first(), Some(&first));
    let at = ui.scrolled();
    ui.wheel_at(b.center(), -3., true);
    assert_eq!(ui.mode(), ViewMode::Details);
    assert!(ui.scrolled() > at);
    ui.send(vec![released_at(out)], false);
    assert!(!ui.read(Pane::marquee_active));
    let picked = ui.picked();
    ui.send(vec![moved_to(b.center(), true)], false);
    assert_eq!(ui.picked(), picked);
}

#[gpui::test]
fn frame_changes(cx: &mut TestAppContext) {
    let mut ui = open_numbered("frame-changes", 50, cx);
    ui.keys("home shift-down");
    ui.start_frame(1, 4, true, false);
    assert_eq!(ui.picked(), [0, 2, 3, 4]);
    let end = ui.item(2).center();
    ui.send(vec![moved_to(end, true)], true);
    assert_eq!(ui.picked(), [0, 2]);
    ui.keys("escape");
    assert_eq!(ui.picked(), [0, 1]);
    ui.send(vec![released_at(end)], false);
    ui.start_frame(5, 3, false, true);
    assert_eq!(ui.picked(), [0, 1, 3, 4, 5]);
    assert_eq!(ui.read(Pane::focused_row), Some(5));
    ui.send(vec![released_at(end)], true);
    let row = ui.item(3);
    for x in [300., 150., 38.] {
        let a = point(row.right() - px(x), row.center().y);
        let b = a + point(px(10.), px(0.));
        ui.send(vec![pressed_at(a), moved_to(b, true)], true);
        assert!(ui.read(Pane::marquee_active));
        ui.send(vec![released_at(b)], true);
        assert_eq!(ui.picked(), [3]);
    }
    for keys in ["f5", "ctrl-t ctrl-tab", "ctrl-f a", "ctrl-t ctrl-w"] {
        ui.start_frame(1, 3, false, false);
        ui.keys(keys);
        assert!(!ui.read(Pane::marquee_active));
        ui.keys("escape");
    }
    ui.start_frame(1, 3, false, false);
    ui.pane()
        .update(ui.cx, |p, cx| p.sort_by(SortColumn::Name, cx));
    ui.cx.run_until_parked();
    assert!(!ui.read(Pane::marquee_active));
    ui.keys("home");
    ui.start_frame(1, 3, false, false);
    ui.resize(1100., 700.);
    assert!(!ui.read(Pane::marquee_active));
    ui.start_frame(1, 3, false, false);
    ui.set_mode(ViewMode::List);
    assert!(!ui.read(Pane::marquee_active));
    ui.start_frame(1, 3, false, false);
    ui.cx
        .simulate_mouse_down(end, MouseButton::Right, Modifiers::default());
    assert!(!ui.read(Pane::marquee_active));
}

#[gpui::test]
fn frame_question(cx: &mut TestAppContext) {
    let mut ui = open("frame-question", &["x.exe"], cx);
    ui.start_frame(0, 0, false, false);
    let p = ui.pane();
    ui.cx
        .update(|w, cx| p.update(cx, |p, cx| p.open_selected(w, cx)));
    ui.cx.run_until_parked();
    assert!(ui.read(Pane::question).is_some());
    assert!(!ui.read(Pane::marquee_active));
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn frame_controls(cx: &mut TestAppContext) {
    let mut ui = open_numbered("frame-controls", 3, cx);
    ui.set_mode(ViewMode::LargeIcons);
    let a = ui.item(2).center() + point(px(150.), px(0.));
    let b = a + point(px(8.), px(9.));
    ui.send(vec![pressed_at(a), moved_to(b, true), released_at(b)], true);
    assert!(ui.picked().is_empty());
    let edge = ui.list().top_right() + point(-px(3.), px(5.));
    ui.send(vec![pressed_at(edge), moved_to(b, true)], true);
    assert!(!ui.read(Pane::marquee_active));
    ui.send(vec![released_at(b)], true);
    ui.set_mode(ViewMode::Details);
    let pos = ui.item(0).center();
    ui.send(
        vec![pressed_at(pos), moved_to(pos + point(px(4.), px(0.)), true)],
        false,
    );
    assert!(!ui.read(Pane::marquee_active));
    ui.send(vec![released_at(pos)], false);
    assert_eq!(ui.picked(), [0]);
    ui.start_frame(0, 2, false, false);
    ui.cx.deactivate_window();
    ui.cx.run_until_parked();
    assert!(!ui.read(Pane::marquee_active));
    assert_eq!(ui.picked(), [0, 1, 2]);
}

#[gpui::test]
fn frame_search_label(cx: &mut TestAppContext) {
    let mut ui = open("frame-place", &["a/x.txt", "b/x.txt"], cx);
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("x");
    ui.cx.run_until_parked();
    let a = ui.part("place", 0).unwrap().center();
    let b = ui.item(1).center();
    ui.send(vec![pressed_at(a), moved_to(b, true)], true);
    assert!(!ui.read(Pane::marquee_active));
}

#[gpui::test]
fn frame_close_active_and_top(cx: &mut TestAppContext) {
    let clock = cx.executor().clone();
    let mut ui = open_numbered("frame-top", 60, cx);
    ui.keys("ctrl-t");
    ui.scroll_to(px(180.));
    let first = ui.first_visible() + 1;
    ui.start_frame(first, first + 2, false, false);
    let top = ui.list().origin + point(px(150.), -px(10.));
    ui.send(vec![moved_to(top, true)], true);
    for _ in 0..12 {
        clock.advance_clock(std::time::Duration::from_millis(20));
        ui.cx.run_until_parked();
    }
    assert_eq!(ui.scrolled(), px(0.));
    assert_eq!(ui.picked().first(), Some(&0));
    let old = ui.pane();
    ui.keys("ctrl-w");
    assert!(!old.read_with(ui.cx, |p, _| p.marquee_active()));
    assert!(ui.picked().is_empty());
}

#[gpui::test]
fn regression_ctrl_shift_without_origin(cx: &mut TestAppContext) {
    let mut ui = open_numbered("r2-range", 6, cx);
    let blank = ui.list().origin + point(px(2.), px(8.));
    ui.click_at(blank);
    ui.keys("ctrl-a");
    assert_eq!(ui.picked(), [0, 1, 2, 3, 4, 5]);
    assert_eq!(ui.read(Pane::focused_row), None);
    let target = ui.item(3).center();
    ui.modified_click(target, true, true, 1);
    assert_eq!(ui.picked(), [0, 1, 2, 4, 5]);
    assert_eq!(ui.read(Pane::focused_row), Some(3));
    ui.keys("ctrl-home shift-end");
    assert_eq!(ui.picked(), [3, 4, 5]);
}

fn click_across_sort(ui: &mut Ui<'_>, pos: Point<Pixels>) {
    ui.keys("home");
    assert_eq!(ui.picked(), [0]);
    let names = |ui: &mut Ui<'_>| ui.read(|p| p.listing().names().join(","));
    let before = names(ui);
    ui.send(vec![pressed_at(pos)], true);
    ui.pane()
        .update(ui.cx, |p, cx| p.sort_by(SortColumn::Size, cx));
    ui.cx.run_until_parked();
    assert_eq!(ui.read(|p| p.listing().column()), SortColumn::Size);
    assert!(ui.read(|p| p.timings().sorted.is_some()));
    assert_eq!(names(ui), before);
    ui.send(vec![released_at(pos)], true);
}

#[gpui::test]
fn regression_date_click_across_sort(cx: &mut TestAppContext) {
    let mut ui = open_numbered("r2-date", 6, cx);
    let row = ui.item(3);
    click_across_sort(&mut ui, point(row.right() - px(300.), row.center().y));
    assert_eq!(ui.picked(), [3]);
}

#[gpui::test]
fn regression_blank_click_across_sort(cx: &mut TestAppContext) {
    let mut ui = open_numbered("r2-blank", 6, cx);
    let blank = ui.list().origin + point(px(2.), px(8.));
    click_across_sort(&mut ui, blank);
    assert_eq!(ui.picked(), Vec::<usize>::new());
}
