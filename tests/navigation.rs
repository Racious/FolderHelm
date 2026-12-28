//! 路徑列、欄頭與搜尋範圍。以 GPUI 測試平台模擬滑鼠與鍵盤。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use folderhelm::{
    cli::Location,
    entry::{Entry, EntryKind},
    enumerate::Summary,
    listing::{SortColumn, SortOrder, Update},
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
    // 統一分隔符號，才能與畫面上的路徑文字比較。
    let temp: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .components()
        .collect();
    let root = temp.join(format!("navigation {name}"));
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

fn open<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Pane>, &'a mut VisualTestContext) {
    open_with(FakeOpener::new(), folder, cx)
}

fn open_with<'a>(
    opener: Arc<FakeOpener>,
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Pane>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let location = Location::Folder(folder.to_path_buf());
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    cx.simulate_resize(size(px(1180.), px(760.)));
    // 視窗在前景時才會送出失去焦點的事件。
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let pane = browser.read_with(cx, |browser, _| browser.pane().clone());
    browser.update(cx, |browser, cx| browser.set_opener(opener, cx));
    (pane, cx)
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

/// 畫面上的項目，以相對於目前位置的路徑表示。
fn rows(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Vec<String> {
    pane.read_with(cx, |pane, _| {
        let listing = pane.listing();
        (0..listing.row_count())
            .map(|row| listing.entry_at(row).unwrap().relative_path())
            .map(|path| path.to_str().unwrap().to_owned())
            .collect()
    })
}

fn count(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> String {
    pane.read_with(cx, |pane, _| pane.count_label())
}

fn folder(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> PathBuf {
    pane.read_with(cx, |pane, _| match pane.location() {
        Location::Folder(path) => path.clone(),
        Location::Demo => panic!("示範資料"),
    })
}

fn selected(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    pane.read_with(cx, |pane, _| pane.selected_path())
}

fn search(text: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-f ctrl-a");
    cx.simulate_input(text);
    cx.run_until_parked();
}

const DIRECT: [&str; 4] = ["dirA", "dirB", "note2.TXT", "note10.txt"];
const FOUND: [&str; 4] = [
    "note2.TXT",
    "dirA\\note2.TXT",
    "dirB\\深層\\note2.TXT",
    "note10.txt",
];

#[gpui::test]
fn subfolders_are_searched_only_when_chosen(cx: &mut TestAppContext) {
    let root = sample("範圍");
    let (pane, cx) = open(&root, cx);
    assert_eq!(rows(&pane, cx), DIRECT);

    search("note", cx);
    assert_eq!(rows(&pane, cx), ["note2.TXT", "note10.txt"]);
    assert_eq!(count(&pane, cx), "2 個項目，共 4 個");
    click("scope", cx);
    assert_eq!(rows(&pane, cx), FOUND);
    assert_eq!(count(&pane, cx), "找到 4 個項目");
    search("NOTE2", cx);
    assert_eq!(rows(&pane, cx), FOUND[..3]);
    search("沒有這個", cx);
    assert_eq!(count(&pane, cx), "找到 0 個項目");

    // 清除後回到直屬項目，範圍維持不變；空的查詢不讀取子資料夾。
    click("clear-filter", cx);
    assert_eq!(rows(&pane, cx), DIRECT);
    assert_eq!(count(&pane, cx), "4 個項目");
    assert!(cx.debug_bounds("clear-filter").is_none());
    assert_eq!(
        pane.read_with(cx, |pane, _| pane.scope()),
        Scope::Subfolders
    );
    // 清除後可以直接再輸入。
    cx.simulate_input("other");
    cx.run_until_parked();
    assert_eq!(rows(&pane, cx), ["dirA\\other.bin"]);

    // 切回目前資料夾時保留文字；Esc 清除。
    click("scope", cx);
    assert_eq!(count(&pane, cx), "0 個項目，共 4 個");
    keys("ctrl-f escape", cx);
    assert_eq!(rows(&pane, cx), DIRECT);
}

#[gpui::test]
fn results_with_the_same_name_lead_to_their_own_folder(cx: &mut TestAppContext) {
    let root = sample("同名");
    let opener = FakeOpener::new();
    let (pane, cx) = open_with(opener.clone(), &root, cx);
    click("scope", cx);
    search("note2", cx);
    keys("enter", cx);
    for expected in &FOUND[..3] {
        keys("down", cx);
        assert_eq!(selected(&pane, cx), Some(root.join(expected)));
    }
    // 重新整理與換欄排序後，仍是同一個位置的檔案。
    keys("f5", cx);
    assert_eq!(selected(&pane, cx), Some(root.join(FOUND[2])));
    click("sort-size", cx);
    assert_eq!(selected(&pane, cx), Some(root.join(FOUND[2])));
    click("sort-name", cx);
    // 輸入框的第一次 Enter 只回到清單，第二次才開啟選取的檔案。
    let path = selected(&pane, cx).unwrap();
    keys("ctrl-f enter", cx);
    assert!(opener.take().is_empty());
    keys("enter", cx);
    assert_eq!(opener.take(), std::slice::from_ref(&path));
    assert_eq!(folder(&pane, cx), root);
    assert_eq!(selected(&pane, cx), Some(path));
}

#[gpui::test]
fn history_returns_to_the_search(cx: &mut TestAppContext) {
    let root = sample("搜尋歷史");
    let (pane, cx) = open(&root, cx);
    click("scope", cx);
    search("深", cx);
    keys("enter down enter", cx);
    let deep = root.join("dirB").join("深層");
    assert_eq!(folder(&pane, cx), deep);
    assert_eq!(rows(&pane, cx), ["note2.TXT"], "進入後不沿用搜尋文字");

    // 離開期間改變範圍，返回時仍恢復當時的搜尋與選取。
    click("scope", cx);
    keys("alt-left", cx);
    assert_eq!(folder(&pane, cx), root);
    assert_eq!(rows(&pane, cx), ["dirB\\深層"]);
    assert_eq!(selected(&pane, cx), Some(deep.clone()));
    assert_eq!(
        pane.read_with(cx, |pane, _| pane.scope()),
        Scope::Subfolders
    );
    let text = pane.read_with(cx, |pane, cx| pane.filter_input().read(cx).text().clone());
    assert_eq!(text.as_ref(), "深");
    keys("alt-right", cx);
    assert_eq!(folder(&pane, cx), deep);
    // 上一層會選取來時的資料夾，不恢復搜尋。
    keys("alt-up", cx);
    assert_eq!(rows(&pane, cx), ["深層"]);
    assert_eq!(selected(&pane, cx), Some(deep));
}

#[gpui::test]
fn only_the_latest_search_is_shown(cx: &mut TestAppContext) {
    let root = sample("連續輸入");
    let (pane, cx) = open(&root, cx);
    click("scope", cx);
    // 逐字輸入，每次都不等待前一次完成。
    cx.simulate_keystrokes("ctrl-f");
    for text in ["n", "o", "t", "e", "2"] {
        cx.simulate_input(text);
    }
    cx.run_until_parked();
    assert_eq!(rows(&pane, cx), FOUND[..3]);

    // 搜尋尚未完成就清除、切換範圍或離開。
    let late = |pane: &Entity<Pane>, cx: &mut VisualTestContext| {
        // 之前每一次載入的世代都已失效。
        for generation in 1..=8 {
            let entry = Entry::new("遲到note2".into(), EntryKind::File, None, None);
            let update = Update::Batch(vec![entry]);
            assert!(!pane.update(cx, |pane, cx| pane.receive(generation, update, cx)));
        }
    };
    keys("f5 f5 f5", cx);
    pane.update(cx, |pane, cx| {
        pane.reload(cx);
        pane.set_scope(Scope::Folder, cx);
    });
    late(&pane, cx);
    cx.run_until_parked();
    assert_eq!(rows(&pane, cx), ["note2.TXT"]);
    pane.update(cx, |pane, cx| {
        pane.set_scope(Scope::Subfolders, cx);
        pane.navigate(Location::Folder(root.join("dirA")), cx);
    });
    late(&pane, cx);
    cx.run_until_parked();
    assert_eq!(rows(&pane, cx), ["note2.TXT", "other.bin"]);
}

#[gpui::test]
fn every_column_sorts_and_reverses(cx: &mut TestAppContext) {
    let root = sample("排序");
    // 以顯示文字比較時，9 KB 會排在 10 KB 之後。
    fs::write(root.join("note2.TXT"), vec![0; 10 * 1024]).unwrap();
    fs::write(root.join("note10.txt"), vec![0; 9 * 1024]).unwrap();
    fs::write(root.join("a.zip"), b"").unwrap();
    let day = |day: u64| std::time::UNIX_EPOCH + std::time::Duration::from_secs(day * 86_400);
    for (file, time) in [("note2.TXT", 3), ("note10.txt", 1), ("a.zip", 2)] {
        let file = fs::File::options().write(true).open(root.join(file));
        file.unwrap().set_modified(day(time)).unwrap();
    }
    let (pane, cx) = open(&root, cx);
    let state = |pane: &Entity<Pane>, cx: &mut VisualTestContext| {
        pane.read_with(cx, |pane, _| {
            (pane.listing().column(), pane.listing().order())
        })
    };
    // 資料夾的日期由系統決定，因此只比較檔案。
    let files = |pane: &Entity<Pane>, cx: &mut VisualTestContext| {
        let mut rows = rows(pane, cx);
        rows.retain(|name| !name.starts_with("dir"));
        rows
    };
    for (selector, column, ascending) in [
        (
            "sort-size",
            SortColumn::Size,
            ["a.zip", "note10.txt", "note2.TXT"],
        ),
        (
            "sort-modified",
            SortColumn::Modified,
            ["note10.txt", "a.zip", "note2.TXT"],
        ),
        (
            "sort-type",
            SortColumn::Type,
            ["note2.TXT", "note10.txt", "a.zip"],
        ),
        (
            "sort-name",
            SortColumn::Name,
            ["a.zip", "note2.TXT", "note10.txt"],
        ),
    ] {
        click(selector, cx);
        assert_eq!(state(&pane, cx), (column, SortOrder::Ascending));
        assert_eq!(files(&pane, cx), ascending, "{selector}");
        click(selector, cx);
        assert_eq!(state(&pane, cx), (column, SortOrder::Descending));
        let mut reversed = files(&pane, cx);
        reversed.reverse();
        assert_eq!(reversed, ascending, "{selector}");
    }
}

#[gpui::test]
fn every_level_of_the_path_can_be_opened(cx: &mut TestAppContext) {
    let root = sample("各層");
    let deep = root.join("dirB").join("深層");
    let (pane, cx) = open(&deep, cx);
    let levels: Vec<_> = deep.ancestors().collect();
    let selectors: [&'static str; 24] = std::array::from_fn(|index| {
        let name: &'static str = format!("crumb-{index}").leak();
        name
    });
    let last = levels.len() - 1;
    assert!(last < selectors.len());

    // 點選上一層，並選取來時的資料夾。
    click(selectors[last - 2], cx);
    assert_eq!(folder(&pane, cx), root);
    assert_eq!(selected(&pane, cx), Some(root.join("dirB")));
    keys("alt-left", cx);
    assert_eq!(folder(&pane, cx), deep);
    // 目前這一層只重新整理，不新增歷史。
    keys("down", cx);
    click(selectors[last], cx);
    assert_eq!(selected(&pane, cx), Some(deep.join("note2.TXT")));
    keys("alt-right", cx);
    assert_eq!(folder(&pane, cx), root);
    // 磁碟根目錄。只切換位置，不等待列出內容。
    let drive = levels[last].to_path_buf();
    click(selectors[0], cx);
    assert_eq!(folder(&pane, cx), drive);
    assert!(cx.debug_bounds(selectors[1]).is_none());
    // 點選後焦點回到清單。
    let focused = cx.update(|window, cx| pane.focus_handle(cx).is_focused(window));
    assert!(focused);
}

#[gpui::test]
fn the_path_can_still_be_typed(cx: &mut TestAppContext) {
    let root = sample("輸入");
    let (pane, cx) = open(&root, cx);
    let editing = |cx: &mut VisualTestContext| cx.debug_bounds("path-bar").is_none();
    let text = |pane: &Entity<Pane>, cx: &mut VisualTestContext| {
        pane.read_with(cx, |pane, cx| pane.path_input().read(cx).text().to_string())
    };
    assert!(!editing(cx));
    click("edit-path", cx);
    assert!(editing(cx));
    cx.simulate_input("dirA");
    keys("enter", cx);
    assert_eq!(folder(&pane, cx), root.join("dirA"));
    assert!(!editing(cx));

    // 取消、改點其他位置，都放棄輸入到一半的內容。
    for leave in ["escape", "tab"] {
        keys("ctrl-l", cx);
        cx.simulate_input("亂打");
        cx.run_until_parked();
        assert_eq!(text(&pane, cx), "亂打");
        keys(leave, cx);
        assert!(!editing(cx), "{leave}");
        assert_eq!(text(&pane, cx), root.join("dirA").to_str().unwrap());
    }
    // 點選路徑列空白處也能編輯；無效的路徑保留輸入，方便修改。
    // 視窗加寬，專案所在的路徑再長也有空白處。
    cx.simulate_resize(size(px(3000.), px(760.)));
    cx.run_until_parked();
    let bar = bounds("path-bar", cx);
    let blank = point(bounds("edit-path", cx).left() - px(4.), bar.center().y);
    cx.simulate_click(blank, Modifiers::default());
    cx.run_until_parked();
    assert!(editing(cx));
    cx.simulate_input("\"\"");
    keys("enter", cx);
    assert!(editing(cx));
    assert_eq!(folder(&pane, cx), root.join("dirA"));
}

#[gpui::test]
fn narrow_windows_keep_every_control_reachable(cx: &mut TestAppContext) {
    let root = sample("窄窗");
    let long: PathBuf = std::iter::repeat_n("相當長的資料夾名稱".repeat(4), 5).collect();
    let target = root.join(&long);
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("很長的檔名".repeat(30)), b"").unwrap();
    let (pane, cx) = open(&target, cx);
    // 視窗允許的最小尺寸。
    cx.simulate_resize(size(px(720.), px(420.)));
    cx.run_until_parked();

    let controls = [
        "crumb-0",
        "edit-path",
        "clear-filter",
        "scope",
        "sort-name",
        "sort-modified",
        "sort-type",
        "sort-size",
    ];
    search("檔名", cx);
    let boxes = controls.map(|selector| bounds(selector, cx));
    for (index, a) in boxes.iter().enumerate() {
        assert!(
            a.left() >= px(0.) && a.right() <= px(720.),
            "{}",
            controls[index]
        );
        assert!(a.size.width > px(10.), "{}", controls[index]);
        for (other, b) in boxes.iter().enumerate().skip(index + 1) {
            assert!(
                !a.intersects(b),
                "{} 與 {}",
                controls[index],
                controls[other]
            );
        }
    }
    assert_eq!(rows(&pane, cx).len(), 1);

    // 目前這一層看得見，滾動後能點到前面的層級。
    let last: &'static str = format!("crumb-{}", target.ancestors().count() - 1).leak();
    let bar = bounds("path-bar", cx);
    let visible = |cx: &mut VisualTestContext, selector| {
        let item = bounds(selector, cx);
        item.right() > bounds("crumb-0", cx).right() && item.left() < bounds("edit-path", cx).left()
    };
    assert!(visible(cx, last));
    assert!(!visible(cx, "crumb-1"));
    cx.simulate_event(ScrollWheelEvent {
        position: bar.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(5000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(visible(cx, "crumb-1"));
    click("crumb-1", cx);
    assert_eq!(folder(&pane, cx).components().count(), 3);
}

#[gpui::test]
fn empty_loading_and_partial_results_are_distinct(cx: &mut TestAppContext) {
    let root = sample("狀態");
    let empty = root.join("空的");
    fs::create_dir(&empty).unwrap();
    let (pane, cx) = open(&empty, cx);
    assert_eq!(count(&pane, cx), "0 個項目");
    click("scope", cx);
    pane.update(cx, |pane, cx| pane.navigate(Location::Folder(root), cx));
    cx.run_until_parked();
    search("note", cx);
    let searching = pane.update(cx, |pane, cx| {
        pane.reload(cx);
        pane.count_label()
    });
    assert_eq!(searching, "找到 0 個項目，搜尋中…");
    cx.run_until_parked();
    assert_eq!(count(&pane, cx), "找到 4 個項目");

    // 注入部分失敗的結果，不更改真實權限。
    let partial = Summary {
        skipped: 2,
        truncated: true,
    };
    let accepted = (1..20).any(|generation| {
        let update = Update::Finished(partial.clone());
        pane.update(cx, |pane, cx| pane.receive(generation, update, cx))
    });
    assert!(accepted);
    assert_eq!(
        count(&pane, cx),
        "找到 4 個項目，2 個位置無法讀取，清單可能不完整"
    );
}

/// `art` 與 `art.` 是不同的資料夾，一般的 Windows 路徑卻會把後者當成前者。
#[gpui::test]
fn folders_ending_with_a_dot_open_their_own_contents(cx: &mut TestAppContext) {
    let root = sample("尾點");
    let exact = PathBuf::from(format!("\\\\?\\{}", root.display()));
    for (folder, name) in [("art", "plain.txt"), ("art.", "literal.txt")] {
        let sub = exact.join(folder).join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(exact.join(folder).join(name), b"").unwrap();
        fs::write(sub.join(format!("inner-{name}")), b"").unwrap();
    }
    let (art, inner) = (root.join("art."), root.join("art.").join("sub"));
    const ART: [&str; 2] = ["sub", "literal.txt"];
    const INNER: [&str; 1] = ["inner-literal.txt"];
    let (pane, cx) = open(&root, cx);
    let at = |place: &Path, names: &[&str], cx: &mut VisualTestContext| {
        assert_eq!(folder(&pane, cx), place);
        assert_eq!(rows(&pane, cx), names, "{}", place.display());
    };

    // 由搜尋結果進入。
    click("scope", cx);
    search("art.", cx);
    assert_eq!(rows(&pane, cx), ["art."]);
    keys("enter down", cx);
    assert_eq!(selected(&pane, cx), Some(art.clone()));
    keys("enter", cx);
    at(&art, &ART, cx);
    keys("f5", cx);
    at(&art, &ART, cx);
    // 尾點位於中間層。
    keys("down", cx);
    keys("enter", cx);
    at(&inner, &INNER, cx);
    keys("f5", cx);
    at(&inner, &INNER, cx);
    // 上一層、歷史與路徑列。
    keys("alt-up", cx);
    at(&art, &ART, cx);
    assert_eq!(selected(&pane, cx), Some(inner.clone()));
    keys("alt-left", cx);
    at(&inner, &INNER, cx);
    let crumb: &'static str = format!("crumb-{}", art.ancestors().count() - 1).leak();
    click(crumb, cx);
    at(&art, &ART, cx);

    // 手動輸入相對路徑，也以目前真正的位置為起點。
    for (text, place, names) in [
        ("sub", &inner, &INNER[..]),
        ("..", &art, &ART[..]),
        ("sub\\..\\.\\\"sub\"", &inner, &INNER[..]),
    ] {
        keys("ctrl-l", cx);
        cx.simulate_input(text);
        keys("enter", cx);
        at(place, names, cx);
    }
    keys("ctrl-l", cx);
    cx.simulate_input("..\\..\\art\\sub");
    keys("enter", cx);
    at(&root.join("art").join("sub"), &["inner-plain.txt"], cx);

    // 同名的 sub，第二筆位於 art. 之內。
    pane.update(cx, |pane, cx| {
        pane.navigate(Location::Folder(root.clone()), cx)
    });
    cx.run_until_parked();
    search("sub", cx);
    assert_eq!(rows(&pane, cx), ["art\\sub", "art.\\sub"]);
    keys("enter down down", cx);
    keys("enter", cx);
    at(&inner, &INNER, cx);
    // 返回後恢復原本的搜尋與選取。
    keys("alt-left", cx);
    assert_eq!(rows(&pane, cx), ["art\\sub", "art.\\sub"]);
    assert_eq!(selected(&pane, cx), Some(inner));
}
