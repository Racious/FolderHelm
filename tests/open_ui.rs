//! 由清單開啟檔案。以 GPUI 測試平台模擬滑鼠與鍵盤，交給系統的部分是替身，不會啟動任何程式。
//! 危險類型的樣本都是空白檔。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use folderhelm::{
    cli::Location,
    listing::SortColumn,
    open::OpenError,
    ui::{
        self,
        browser::{Browser, Pane},
    },
};
use gpui::{
    Entity, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};

#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

fn select(pane: &mut Pane, name: &str, cx: &mut gpui::Context<Pane>) {
    let row = (0..pane.listing().row_count())
        .find(|&row| pane.listing().entry_at(row).unwrap().name == name)
        .unwrap_or_else(|| panic!("清單中沒有 {name}"));
    pane.select_row(row);
    cx.notify();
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
    let root = temp.join(format!("open_ui {name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }
    cx.executor().allow_parking();
    cx.update(ui::init);
    let location = Location::Folder(root.clone());
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    let opener = FakeOpener::new();
    browser.update(cx, |browser, cx| browser.set_opener(opener.clone(), cx));
    cx.simulate_resize(size(px(1180.), px(760.)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    Ui {
        root,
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

    /// 完整的一次按鍵；按鈕在放開時才啟動。
    fn press(&mut self, key: &str) {
        self.key_down(key, false);
        self.cx.run_until_parked();
        self.key_up(key);
    }

    fn key_down(&mut self, key: &str, is_held: bool) {
        self.cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held,
            prefer_character_input: false,
        });
    }

    fn key_up(&mut self, key: &str) {
        self.cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
        self.cx.run_until_parked();
    }

    fn pane(&mut self) -> Entity<Pane> {
        self.browser
            .read_with(self.cx, |browser, _| browser.pane().clone())
    }

    fn update(&mut self, change: impl FnOnce(&mut Pane, &mut gpui::Context<Pane>)) {
        self.pane().update(self.cx, change);
    }

    fn question(&mut self) -> Option<[String; 3]> {
        self.pane().read_with(self.cx, |pane, _| pane.question())
    }

    fn notice(&mut self) -> String {
        self.pane().read_with(self.cx, |pane, _| {
            pane.notice()
                .map(|text| text.to_string())
                .unwrap_or_default()
        })
    }

    fn row(&mut self, row: usize) -> Point<Pixels> {
        let list = self.pane().read_with(self.cx, |pane, _| {
            pane.scroll_handle().0.borrow().base_handle.bounds()
        });
        list.origin + point(px(80.), px(36. * row as f32 + 18.))
    }

    fn click_at(&mut self, position: Point<Pixels>, click_count: usize) {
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
    }

    fn center(&mut self, selector: &'static str) -> Point<Pixels> {
        self.cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("畫面上沒有 {selector}"))
            .center()
    }

    fn click(&mut self, selector: &'static str) {
        let position = self.center(selector);
        self.cx.simulate_click(position, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn list_is_focused(&mut self) -> bool {
        let browser = self.browser.clone();
        self.cx
            .update(|window, cx| browser.focus_handle(cx).is_focused(window))
    }

    /// 交給系統的檔案，相對於樣本資料夾。
    fn launched(&mut self) -> Vec<String> {
        let paths = self.opener.take();
        paths
            .iter()
            .map(|path| path.strip_prefix(&self.root).unwrap().to_str().unwrap())
            .map(String::from)
            .collect()
    }
}

#[gpui::test]
fn enter_and_double_click_open_ordinary_files_once(cx: &mut TestAppContext) {
    let files = ["a.pdf", "中文 資料.txt", "相片 & 100%.png"];
    let mut ui = open("一般", &files, cx);
    for (row, file) in files.iter().enumerate() {
        ui.keys("down");
        assert!(ui.launched().is_empty(), "只移動選取");
        ui.press("enter");
        assert_eq!(ui.launched(), [*file]);

        let position = ui.row(row);
        ui.click_at(position, 1);
        ui.cx.run_until_parked();
        assert!(ui.launched().is_empty(), "單擊只選取");
        ui.click_at(position, 2);
        ui.click_at(position, 3);
        ui.cx.run_until_parked();
        assert_eq!(ui.launched(), [*file]);
        assert!(ui.question().is_none());
        assert_eq!(ui.notice(), "");
    }
    // 其他修飾鍵的 Enter 沒有作用。
    ui.keys("ctrl-enter alt-enter shift-enter");
    assert!(ui.launched().is_empty());
    // 之後新增的分頁同樣可以開啟。
    ui.keys("ctrl-t down");
    ui.press("enter");
    assert_eq!(ui.launched(), [files[0]]);
}

#[gpui::test]
fn holding_enter_or_repeating_before_it_finishes_opens_once(cx: &mut TestAppContext) {
    let mut ui = open("重複", &["a.txt", "b.exe"], cx);
    ui.keys("down");
    ui.key_down("enter", false);
    for _ in 0..5 {
        ui.key_down("enter", true);
        ui.cx.run_until_parked();
    }
    ui.key_up("enter");
    assert_eq!(ui.launched(), ["a.txt"]);

    // 尚未處理完時的其他請求不排入，也不會改變目標。
    let pane = ui.pane();
    ui.cx.update(|window, cx| {
        pane.update(cx, |pane, cx| {
            for _ in 0..3 {
                pane.open_selected(window, cx);
            }
            select(pane, "b.exe", cx);
            pane.open_selected(window, cx);
        });
    });
    ui.cx.run_until_parked();
    assert_eq!(ui.launched(), ["a.txt"]);
    assert!(ui.question().is_none());

    // 按住 Enter 遇到詢問：重複的按鍵與放開都不會同意，也不會關閉詢問。
    ui.key_down("enter", false);
    ui.cx.run_until_parked();
    for _ in 0..5 {
        ui.key_down("enter", true);
        ui.cx.run_until_parked();
    }
    ui.key_up("enter");
    assert!(ui.question().is_some());
    // 停在「仍要開啟」時，按住的 Enter 也無效。
    ui.keys("tab");
    ui.key_down("enter", true);
    ui.key_up("enter");
    assert!(ui.question().is_some());
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn risky_files_open_only_after_consent(cx: &mut TestAppContext) {
    let files = [
        "a.EXE",
        "b.cmd",
        "c.ps1",
        "d.bat",
        "e.js",
        "f.vbs",
        "g.msi",
        "h.lnk",
        "i.url",
        "j.flagged",
        "picture.jpg.ExE",
    ];
    let mut ui = open("確認", &files, cx);
    for file in files {
        ui.keys("down");
        // 取消的四種方式：Esc、預設按鈕、點選取消、切到另一個按鈕再切回。
        for cancel in ["escape", "enter", "click", "tab tab enter"] {
            ui.press("enter");
            let [name, place, kind] = ui.question().expect(file);
            assert_eq!(name, file);
            assert_eq!(Path::new(&place), ui.root);
            let extension = file.rsplit_once('.').unwrap().1.to_uppercase();
            assert!(kind.ends_with(&format!("（.{extension}）")), "{kind}");
            match cancel {
                "click" => ui.click("open-cancel"),
                keys => keys.split(' ').for_each(|key| ui.press(key)),
            }
            assert!(ui.question().is_none(), "{cancel}");
            assert!(ui.launched().is_empty(), "{cancel}");
            assert!(ui.list_is_focused(), "{cancel}");
        }
        // 同意一次只開啟一次。
        ui.press("enter");
        ui.press("tab");
        assert!(ui.launched().is_empty());
        ui.press("enter");
        assert_eq!(ui.launched(), [file]);
        assert!(ui.question().is_none());
        assert!(ui.list_is_focused());
        // 再開一次仍要重新詢問。
        ui.press("enter");
        assert!(ui.question().is_some());
        ui.click("open-approve");
        assert_eq!(ui.launched(), [file]);
    }
}

/// 替身不認為這些類型有風險，因此只靠固定清單詢問。
#[gpui::test]
fn every_script_type_waits_for_consent(cx: &mut TestAppContext) {
    let extensions = [
        "mjs", "cjs", "jsx", "jsxbin", "tsx", "cts", "coffee", "rbw", "plx", "cgi", "phar",
        "phtml", "php3", "php4", "php5", "php7", "php8", "wlua", "luac", "tk", "tbc", "zsh",
        "fish", "ksh", "csh", "tcsh", "nu", "btm", "ahk2", "ah2", "a3x", "r", "jl", "groovy",
        "gvy", "gy", "gsh", "kts", "csx", "fsx", "fsscript", "kix", "rex", "rexx", "awk", "exs",
    ];
    let mut files: Vec<String> = extensions
        .iter()
        .enumerate()
        .map(|(index, extension)| format!("s{index}.{extension}"))
        .collect();
    files.extend(["t.CjS", "照片.png.MJS", ".zsh"].map(String::from));
    let ordinary = ["影片.ts", "影片.mts", "文字.txt", "圖片.png", "文件.pdf"];
    let all: Vec<&str> = files.iter().map(String::as_str).chain(ordinary).collect();
    let mut ui = open("腳本", &all, cx);
    for file in &files {
        ui.update(|pane, cx| select(pane, file, cx));
        for cancel in ["escape", "enter"] {
            ui.press("enter");
            let [name, _, kind] = ui.question().expect(file);
            assert_eq!(name, *file);
            assert!(kind.starts_with("腳本（"), "{kind}");
            assert!(ui.launched().is_empty(), "確認前 {file}");
            ui.press(cancel);
            assert!(ui.question().is_none(), "{file}");
            assert!(ui.launched().is_empty(), "取消後 {file}");
        }
        ui.press("enter");
        ui.press("tab");
        assert!(ui.launched().is_empty(), "確認前 {file}");
        ui.press("enter");
        assert_eq!(ui.launched(), [file.as_str()]);
        assert!(ui.question().is_none(), "{file}");
    }
    for file in ordinary {
        ui.update(|pane, cx| select(pane, file, cx));
        ui.press("enter");
        assert!(ui.question().is_none(), "{file}");
        assert_eq!(ui.launched(), [file]);
    }
}

#[gpui::test]
fn rapid_clicks_and_keys_never_count_as_consent(cx: &mut TestAppContext) {
    let mut ui = open("連點", &["a.exe"], cx);
    let row = ui.row(0);
    for count in [1, 2] {
        ui.click_at(row, count);
        ui.cx.run_until_parked();
    }
    assert!(ui.question().is_some());
    // 同一串連點落在按鈕上。
    let approve = ui.center("open-approve");
    for count in [2, 3, 4] {
        ui.click_at(approve, count);
        ui.cx.run_until_parked();
    }
    assert!(ui.question().is_some());
    // 詢問時，底下的清單收不到點選。
    ui.click_at(row, 1);
    ui.click_at(row, 2);
    assert!(ui.question().is_some());
    // 連按奇數次或偶數次 Enter，都只是在詢問與取消之間切換。
    for _ in 0..7 {
        ui.press("enter");
    }
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn leaving_the_question_open_never_transfers_consent(cx: &mut TestAppContext) {
    let mut ui = open("過期", &["a.exe", "b.exe"], cx);
    ui.keys("down");
    let stale = |ui: &mut Ui, what: &str| {
        ui.cx.run_until_parked();
        assert!(ui.question().is_none(), "{what}");
        ui.press("tab");
        ui.press("enter");
        ui.press("escape");
        assert!(ui.launched().is_empty(), "{what}");
    };
    let ask = |ui: &mut Ui| {
        ui.browser.update_in(ui.cx, |browser, window, cx| {
            window.focus(&browser.focus_handle(cx), cx)
        });
        ui.update(|pane, cx| select(pane, "a.exe", cx));
        ui.press("enter");
        assert_eq!(ui.question().unwrap()[0], "a.exe");
    };
    ask(&mut ui);
    ui.keys("f5");
    assert!(ui.list_is_focused(), "重新整理後仍能操作清單");
    stale(&mut ui, "重新整理");
    ask(&mut ui);
    ui.update(|pane, cx| pane.sort_by(SortColumn::Size, cx));
    stale(&mut ui, "排序");
    ask(&mut ui);
    let filter = ui
        .pane()
        .read_with(ui.cx, |pane, _| pane.filter_input().clone());
    ui.cx.update(|window, cx| {
        filter.update(cx, |input, cx| {
            gpui::EntityInputHandler::replace_text_in_range(input, None, "b", window, cx)
        })
    });
    stale(&mut ui, "篩選");
    ui.keys("ctrl-f escape");
    ask(&mut ui);
    ui.keys("ctrl-t ctrl-shift-tab");
    stale(&mut ui, "切換分頁");
    ask(&mut ui);
    ui.keys("ctrl-w");
    stale(&mut ui, "關閉分頁");

    // 詢問期間選取改變，同意的仍是畫面上顯示的檔案。
    ask(&mut ui);
    ui.update(|pane, cx| select(pane, "b.exe", cx));
    assert_eq!(ui.question().unwrap()[0], "a.exe");
    // 編輯路徑與篩選的快速鍵不會把焦點移出詢問。
    ui.keys("ctrl-f ctrl-l");
    ui.click("open-approve");
    assert_eq!(ui.launched(), ["a.exe"]);
}

#[gpui::test]
fn unfinished_requests_are_dropped(cx: &mut TestAppContext) {
    let mut ui = open("中止", &["a.txt", "b.exe"], cx);
    type Leave = fn(&mut Browser, &mut gpui::Window, &mut gpui::Context<Browser>);
    let leave: [(&str, Leave); 3] = [
        ("重新整理", |browser, _, cx| {
            browser.pane().clone().update(cx, Pane::reload)
        }),
        ("切換分頁", |browser, window, cx| {
            browser.activate_tab(0, window, cx)
        }),
        ("關閉分頁", |browser, window, cx| {
            browser.close_tab(1, window, cx)
        }),
    ];
    for file in ["a.txt", "b.exe"] {
        for (what, leave) in leave {
            ui.keys("ctrl-t");
            ui.update(|pane, cx| select(pane, file, cx));
            // 要求開啟後立刻離開，背景的檢查還沒有結果。
            ui.browser.update_in(ui.cx, |browser, window, cx| {
                let pane = browser.pane().clone();
                pane.update(cx, |pane, cx| pane.open_selected(window, cx));
                leave(browser, window, cx);
            });
            ui.cx.run_until_parked();
            assert!(ui.launched().is_empty(), "{what} {file}");
            assert!(ui.question().is_none(), "{what} {file}");
            ui.browser.update_in(ui.cx, |browser, window, cx| {
                browser.close_tab(1, window, cx)
            });
        }
    }
}

/// 其他地方仍持有分頁時，關閉也要立刻取消，不能等到分頁釋放。
#[gpui::test]
fn closing_a_tab_cancels_requests_while_it_is_still_referenced(cx: &mut TestAppContext) {
    let mut ui = open("持有", &["a.txt", "b.url"], cx);
    // 檢查還沒有結果時，在同一個事件內關閉。
    for file in ["a.txt", "b.url"] {
        ui.keys("ctrl-t");
        ui.update(|pane, cx| select(pane, file, cx));
        let held = ui.pane();
        ui.browser.update_in(ui.cx, |browser, window, cx| {
            held.update(cx, |pane, cx| pane.open_selected(window, cx));
            browser.close_tab(1, window, cx);
        });
        ui.cx.run_until_parked();
        let (question, notice) = held.read_with(ui.cx, |pane, _| {
            (pane.question(), pane.notice().map(ToString::to_string))
        });
        assert_eq!(question, None, "{file}");
        assert_eq!(notice, None, "{file}");
        assert!(ui.launched().is_empty(), "{file}");
    }

    // 詢問中關閉。
    ui.keys("ctrl-t");
    ui.update(|pane, cx| select(pane, "b.url", cx));
    ui.press("enter");
    let held = ui.pane();
    assert!(held.read_with(ui.cx, |pane, _| pane.question()).is_some());
    ui.keys("ctrl-w");
    assert_ne!(ui.pane(), held);
    assert_eq!(held.read_with(ui.cx, |pane, _| pane.question()), None);
    assert!(ui.list_is_focused());
    assert!(ui.launched().is_empty());

    // 最後一頁不能關閉，詢問也因此保留。
    ui.update(|pane, cx| select(pane, "b.url", cx));
    ui.press("enter");
    ui.keys("ctrl-w");
    assert!(ui.question().is_some());
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn files_changed_while_asking_are_not_opened(cx: &mut TestAppContext) {
    let mut ui = open("換檔", &["a.exe", "b.exe"], cx);
    ui.keys("down");
    let path = ui.root.join("a.exe");
    ui.press("enter");
    fs::rename(ui.root.join("b.exe"), &path).unwrap();
    ui.click("open-approve");
    assert_eq!(ui.notice(), "檔案在確認期間有變動，因此沒有開啟：a.exe");
    ui.press("enter");
    fs::remove_file(&path).unwrap();
    ui.click("open-approve");
    assert_eq!(ui.notice(), "找不到檔案，可能已移動或刪除：a.exe");
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn failures_are_shown_and_can_be_retried(cx: &mut TestAppContext) {
    let mut ui = open("錯誤", &["a.txt"], cx);
    ui.keys("down");
    for error in [
        OpenError::NoProgram,
        OpenError::AccessDenied,
        OpenError::Declined,
        OpenError::Other("原因".into()),
    ] {
        ui.opener.fail(error.clone());
        ui.press("enter");
        assert_eq!(ui.launched(), ["a.txt"]);
        assert_eq!(ui.notice(), format!("{error}：a.txt"));
    }
    ui.opener.fail(None);
    ui.press("enter");
    assert_eq!(ui.launched(), ["a.txt"]);
    assert_eq!(ui.notice(), "");
}

#[gpui::test]
fn files_with_the_same_name_open_from_their_own_folder(cx: &mut TestAppContext) {
    let mut ui = open("同名", &["甲\\same.txt", "乙\\same.txt"], cx);
    fs::write(ui.root.join("甲\\same.txt"), vec![0; 10 * 1024]).unwrap();
    fs::write(ui.root.join("乙\\same.txt"), vec![0; 9 * 1024]).unwrap();
    ui.click("scope");
    ui.keys("ctrl-f");
    ui.cx.simulate_input("same");
    ui.cx.run_until_parked();
    ui.press("enter");
    ui.click("sort-size");
    for expected in [
        ["乙\\same.txt", "甲\\same.txt"],
        ["甲\\same.txt", "乙\\same.txt"],
    ] {
        // 點選標題後，焦點在標題上。
        ui.keys("ctrl-f enter home");
        ui.press("enter");
        assert_eq!(ui.launched(), [expected[0]]);
        ui.keys("down");
        ui.press("enter");
        assert_eq!(ui.launched(), [expected[1]]);
        ui.click("sort-size");
    }
}

#[gpui::test]
fn double_click_must_stay_on_the_same_file(cx: &mut TestAppContext) {
    let mut ui = open("兩下", &["a.txt", "b.txt"], cx);
    let first = ui.row(0);
    ui.click_at(first, 1);
    // 兩下之間排序反轉，同一個位置變成另一個檔案。
    ui.update(|pane, cx| pane.sort_by(SortColumn::Name, cx));
    ui.cx.run_until_parked();
    ui.click_at(first, 2);
    ui.cx.run_until_parked();
    assert!(ui.launched().is_empty());
    // 兩下之間重新載入。
    ui.click_at(first, 1);
    ui.keys("f5");
    ui.update(|pane, cx| select(pane, "a.txt", cx));
    ui.click_at(first, 2);
    ui.cx.run_until_parked();
    assert!(ui.launched().is_empty());
}

#[gpui::test]
fn long_and_disguised_names_are_shown_in_full(cx: &mut TestAppContext) {
    let long = format!("{}.exe", "長".repeat(120));
    let mut ui = open("長名", &["cod\u{202e}gpj.exe", &long], cx);
    for (width, height) in [(1180., 760.), (720., 420.)] {
        ui.cx.simulate_resize(size(px(width), px(height)));
        for expected in ["cod[U+202E]gpj.exe", &long] {
            let name = expected.replace("[U+202E]", "\u{202e}");
            ui.update(|pane, cx| select(pane, &name, cx));
            ui.press("enter");
            assert_eq!(ui.question().unwrap()[0], expected);
            let dialog = ui.cx.debug_bounds("open-confirm").unwrap();
            for part in ["open-cancel", "open-approve"] {
                let button = ui.cx.debug_bounds(part).unwrap();
                assert!(dialog.contains(&button.origin), "{part}");
                assert!(dialog.contains(&button.bottom_right()), "{part}");
            }
            assert!(dialog.top() >= px(0.) && dialog.bottom() <= px(height));
            let label = ui.cx.debug_bounds("open-name").unwrap();
            assert!(label.right() <= dialog.right(), "名稱換行而不超出");
            if expected == long {
                assert!(label.size.height >= px(40.), "名稱換行顯示");
            }
            ui.press("escape");
        }
    }
}

#[gpui::test]
fn modes_without_an_opener_only_browse(cx: &mut TestAppContext) {
    let root = open("唯讀", &["a.exe", "b.txt"], cx).root;
    let location = Location::Folder(root);
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    cx.run_until_parked();
    let pane = browser.read_with(cx, |browser, _| browser.pane().clone());
    for _ in 0..2 {
        cx.simulate_keystrokes("down");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        pane.read_with(cx, |pane, _| {
            assert!(pane.question().is_none());
            let notice = pane.notice().unwrap();
            assert_eq!(notice.as_ref(), "這個模式只供瀏覽，不會開啟檔案");
        });
    }
}
