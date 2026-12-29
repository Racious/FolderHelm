//! 分頁。以 GPUI 測試平台模擬滑鼠與鍵盤。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use folderhelm::{
    cli::Location,
    listing::{SortColumn, SortOrder},
    ui::{
        self,
        browser::{Browser, Pane, Scope},
    },
};
use gpui::{
    Bounds, Entity, Focusable, Modifiers, Pixels, ScrollDelta, ScrollWheelEvent, TestAppContext,
    VisualTestContext, point, px, size,
};

#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

/// 工單指定的固定樣本。
fn sample(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tabs {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("dirA")).unwrap();
    fs::create_dir_all(root.join("dirB").join("深層")).unwrap();
    for file in [
        "note2.TXT",
        "note10.txt",
        "dirA\\note2.TXT",
        "dirA\\other.bin",
        "dirB\\深層\\note2.TXT",
    ] {
        fs::write(root.join(file), b"x").unwrap();
    }
    root
}

fn open(location: Location, cx: &mut TestAppContext) -> (Entity<Browser>, &mut VisualTestContext) {
    open_with(FakeOpener::new(), location, cx)
}

fn open_with(
    opener: Arc<FakeOpener>,
    location: Location,
    cx: &mut TestAppContext,
) -> (Entity<Browser>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    cx.simulate_resize(size(px(1180.), px(760.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    browser.update(cx, |browser, cx| browser.set_opener(opener, cx));
    (browser, cx)
}

fn folder(path: &Path) -> Location {
    Location::Folder(path.to_path_buf())
}

fn pane(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Entity<Pane> {
    browser.read_with(cx, |browser, _| browser.pane().clone())
}

/// 分頁數量與目前是第幾個。
fn tabs(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> (usize, usize) {
    browser.read_with(cx, |browser, _| (browser.tab_count(), browser.active_tab()))
}

fn selected(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    pane(browser, cx).read_with(cx, |pane, _| pane.selected_path())
}

fn rows(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> Vec<String> {
    pane(browser, cx).read_with(cx, |pane, _| {
        let listing = pane.listing();
        (0..listing.row_count())
            .map(|row| listing.entry_at(row).unwrap().relative_path())
            .map(|path| path.to_str().unwrap().to_owned())
            .collect()
    })
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("畫面上沒有 {selector}"))
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let position = bounds(selector, cx).center();
    cx.simulate_click(position, Modifiers::default());
    cx.run_until_parked();
}

fn keys(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn list_is_focused(browser: &Entity<Browser>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| browser.focus_handle(cx).is_focused(window))
}

const DIRECT: [&str; 4] = ["dirA", "dirB", "note2.TXT", "note10.txt"];

#[gpui::test]
fn each_tab_keeps_its_own_state(cx: &mut TestAppContext) {
    let root = sample("獨立");
    let (browser, cx) = open(folder(&root), cx);
    // 第一頁：進入 dirA，依大小反向排序，搜尋子資料夾並選取 note2.TXT。
    keys("down enter", cx);
    click("sort-size", cx);
    click("sort-size", cx);
    click("scope", cx);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("note2");
    keys("enter down", cx);
    let first = root.join("dirA\\note2.TXT");
    assert_eq!(selected(&browser, cx), Some(first.clone()));

    // 新分頁只沿用位置。
    keys("ctrl-t", cx);
    assert_eq!(tabs(&browser, cx), (2, 1));
    assert!(list_is_focused(&browser, cx));
    pane(&browser, cx).read_with(cx, |pane, cx| {
        assert_eq!(pane.location(), &folder(&root.join("dirA")));
        assert_eq!(pane.listing().column(), SortColumn::Name);
        assert_eq!(pane.listing().order(), SortOrder::Ascending);
        assert_eq!(pane.scope(), Scope::Folder);
        assert!(pane.filter_input().read(cx).text().is_empty());
    });
    assert_eq!(selected(&browser, cx), None);
    keys("alt-left", cx);
    assert_eq!(rows(&browser, cx), ["note2.TXT", "other.bin"], "沒有歷史");

    // 第二頁走到另一個同名檔。
    keys("alt-up", cx);
    for step in ["down enter", "down enter", "down"] {
        keys(step, cx);
    }
    let second = root.join("dirB\\深層\\note2.TXT");
    assert_eq!(selected(&browser, cx), Some(second.clone()));

    keys("ctrl-tab", cx);
    assert_eq!(tabs(&browser, cx), (2, 0));
    assert_eq!(selected(&browser, cx), Some(first.clone()));
    pane(&browser, cx).read_with(cx, |pane, cx| {
        assert_eq!(pane.listing().column(), SortColumn::Size);
        assert_eq!(pane.listing().order(), SortOrder::Descending);
        assert_eq!(pane.scope(), Scope::Subfolders);
        assert_eq!(pane.filter_input().read(cx).text().as_ref(), "note2");
    });
    // 鍵盤操作只影響目前的分頁，歷史各自回復。
    keys("alt-left", cx);
    assert_eq!(rows(&browser, cx).len(), 4);
    keys("ctrl-shift-tab", cx);
    assert_eq!(selected(&browser, cx), Some(second));
    keys("alt-left", cx);
    assert_eq!(selected(&browser, cx), Some(root.join("dirB\\深層")));
    keys("ctrl-tab alt-right", cx);
    assert_eq!(selected(&browser, cx), Some(first));
}

#[gpui::test]
fn mouse_and_keyboard_open_switch_and_close(cx: &mut TestAppContext) {
    let root = sample("操作");
    let opener = FakeOpener::new();
    let (browser, cx) = open_with(opener.clone(), folder(&root), cx);
    // 只有一頁時不能關閉，仍可操作。
    assert!(cx.debug_bounds("close-tab-0").is_none());
    keys("ctrl-w ctrl-tab ctrl-shift-tab", cx);
    assert_eq!(tabs(&browser, cx), (1, 0));
    keys("down", cx);
    assert_eq!(selected(&browser, cx), Some(root.join("dirA")));

    click("new-tab", cx);
    click("new-tab", cx);
    assert_eq!(tabs(&browser, cx), (3, 2));
    // 繞回另一端。
    keys("ctrl-tab", cx);
    assert_eq!(tabs(&browser, cx), (3, 0));
    keys("ctrl-shift-tab", cx);
    assert_eq!(tabs(&browser, cx), (3, 2));

    click("tab-1", cx);
    assert_eq!(tabs(&browser, cx), (3, 1));
    assert!(list_is_focused(&browser, cx));
    // 第二項是資料夾，按 Enter 是進入，不會交給系統開啟。
    keys("down down enter", cx);
    assert_eq!(rows(&browser, cx), ["深層"]);
    assert!(opener.take().is_empty());
    let kept = pane(&browser, cx);
    // 關閉前面的分頁，目前的分頁不變。
    click("close-tab-0", cx);
    assert_eq!(tabs(&browser, cx), (2, 0));
    assert_eq!(pane(&browser, cx), kept);
    // 關閉目前的分頁，由右側遞補；關閉最右側時改到左側。
    keys("ctrl-t ctrl-shift-tab ctrl-w", cx);
    assert_eq!(tabs(&browser, cx), (2, 1));
    keys("ctrl-w", cx);
    assert_eq!(tabs(&browser, cx), (1, 0));
    assert_eq!(pane(&browser, cx), kept);
    assert!(list_is_focused(&browser, cx));
    assert_eq!(rows(&browser, cx), ["深層"]);

    // 焦點在輸入框時也能操作。
    keys("ctrl-l ctrl-t", cx);
    assert_eq!(tabs(&browser, cx), (2, 1));
    keys("ctrl-f ctrl-tab", cx);
    assert_eq!(tabs(&browser, cx), (2, 0));
    assert!(list_is_focused(&browser, cx));
    // 離開時正在編輯的路徑已放棄。
    assert!(cx.debug_bounds("path-bar").is_some());
}

#[gpui::test]
fn unfinished_work_stays_in_its_own_tab(cx: &mut TestAppContext) {
    let root = sample("未完成");
    let (browser, cx) = open(Location::Demo, cx);
    // 示範資料載入中就新增分頁、改變位置，再連續切換。
    let (demo, other) = cx.update(|window, cx| {
        browser.update(cx, |browser, cx| {
            let demo = browser.pane().clone();
            demo.update(cx, |pane, cx| pane.reload(cx));
            browser.open_tab(folder(&root), window, cx);
            for index in [0, 1, 0, 1] {
                browser.activate_tab(index, window, cx);
            }
            (demo, browser.pane().clone())
        })
    });
    cx.run_until_parked();
    assert_eq!(rows(&browser, cx), DIRECT);
    // 背景的分頁繼續完成自己的載入。
    demo.read_with(cx, |pane, _| assert_eq!(pane.listing().total(), 100_000));

    // 載入中就關閉：分頁立即釋放，不影響留下的分頁。
    keys("down", cx);
    let closed = demo.downgrade();
    drop(demo);
    cx.update(|window, cx| {
        browser.update(cx, |browser, cx| {
            closed
                .upgrade()
                .unwrap()
                .update(cx, |pane, cx| pane.reload(cx));
            browser.close_tab(0, window, cx);
        })
    });
    cx.run_until_parked();
    assert!(closed.upgrade().is_none());
    assert_eq!(pane(&browser, cx), other);
    assert_eq!(rows(&browser, cx), DIRECT);
    assert_eq!(selected(&browser, cx), Some(root.join("dirA")));
}

#[gpui::test]
fn scroll_position_is_kept_per_tab(cx: &mut TestAppContext) {
    let (browser, cx) = open(Location::Demo, cx);
    let offset = |browser: &Entity<Browser>, cx: &mut VisualTestContext| {
        pane(browser, cx).read_with(cx, |pane, _| {
            pane.scroll_handle().0.borrow().base_handle.offset().y
        })
    };
    keys("end", cx);
    let bottom = offset(&browser, cx);
    assert!(bottom < px(-1000.));
    keys("ctrl-t", cx);
    assert_eq!(offset(&browser, cx), px(0.));
    keys("ctrl-tab", cx);
    // 十萬列高達數百萬像素，單精度浮點數在此的誤差約 0.25。
    assert!((offset(&browser, cx) - bottom).abs() < px(1.));
    keys("ctrl-tab", cx);
    assert_eq!(offset(&browser, cx), px(0.));
}

#[gpui::test]
fn many_tabs_stay_reachable_in_a_narrow_window(cx: &mut TestAppContext) {
    let root = sample("大量");
    let (browser, cx) = open(folder(&root), cx);
    cx.simulate_resize(size(px(720.), px(420.)));
    for _ in 0..11 {
        keys("ctrl-t", cx);
    }
    assert_eq!(tabs(&browser, cx), (12, 11));
    let visible = |selector, cx: &mut VisualTestContext| {
        let tab = bounds(selector, cx);
        tab.left() >= px(0.) && tab.right() <= bounds("new-tab", cx).left()
    };
    // 新增按鈕一直在畫面內，切換到的分頁也看得見。
    assert!(bounds("new-tab", cx).right() <= px(720.));
    assert!(visible("tab-11", cx));
    keys("ctrl-tab", cx);
    assert!(visible("tab-0", cx));
    assert!(!visible("tab-11", cx));

    // 滾輪能捲到其他分頁，不會被拉回。
    let position = bounds("tab-1", cx).center();
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-5000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(visible("tab-11", cx));
    click("close-tab-10", cx);
    assert_eq!(tabs(&browser, cx), (11, 0));
    click("tab-1", cx);
    // 視窗變窄後，目前的分頁仍看得見。
    cx.simulate_resize(size(px(1180.), px(760.)));
    cx.run_until_parked();
    keys("ctrl-tab ctrl-tab ctrl-tab ctrl-tab", cx);
    assert!(visible("tab-5", cx));
    cx.simulate_resize(size(px(720.), px(420.)));
    cx.run_until_parked();
    assert!(visible("tab-5", cx));
}
