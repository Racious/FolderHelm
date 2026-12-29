//! 以 GPUI 測試平台驅動真正的瀏覽畫面；鍵盤、滑鼠與輸入法事件皆為模擬。

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use folderhelm::{
    cli::{self, Launch, Location},
    entry::{Entry, EntryKind},
    listing::{SortColumn, Update},
    ui::{
        self,
        browser::{Browser, Pane, SelectNext},
        probe::{MARKER, Probe, SAMPLE},
        text_input::{TextInput, TextInputEvent},
    },
};
use gpui::{
    AppContext, Entity, EntityInputHandler, ExternalPaths, FileDropEvent, Focusable, Modifiers,
    TestAppContext, VisualTestContext, point, px, size,
};

#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

fn sample(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("browser {name}"));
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

fn probe_sample(name: &str) -> PathBuf {
    let root = sample(name);
    fs::write(root.join(MARKER), b"").unwrap();
    fs::write(root.join(SAMPLE), b"sample").unwrap();
    root
}

fn open_probe(folder: PathBuf, cx: &mut TestAppContext) -> (Entity<Probe>, &mut VisualTestContext) {
    cx.update(ui::init);
    let (probe, cx) = cx.add_window_view(|window, cx| Probe::new(folder, window, cx));
    cx.simulate_resize(size(px(860.), px(680.)));
    cx.run_until_parked();
    (probe, cx)
}

/// 改寫篩選文字但不等待背景排序，讓畫面停在舊結果。
fn type_filter(browser: &Entity<Pane>, text: &str, cx: &mut VisualTestContext) {
    let input = browser.read_with(cx, |browser, _| browser.filter_input().clone());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            let all = 0..input.text().encode_utf16().count();
            input.replace_text_in_range(Some(all), text, window, cx)
        })
    });
}

/// 開啟主視窗，回傳其中唯一的分頁。
fn open(location: Location, cx: &mut TestAppContext) -> (Entity<Pane>, &mut VisualTestContext) {
    open_with(FakeOpener::new(), location, cx)
}

fn open_with(
    opener: Arc<FakeOpener>,
    location: Location,
    cx: &mut TestAppContext,
) -> (Entity<Pane>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let (browser, cx) = cx.add_window_view(|window, cx| Browser::new(location, window, cx));
    cx.simulate_resize(size(px(1180.), px(760.)));
    cx.run_until_parked();
    let pane = browser.read_with(cx, |browser, _| browser.pane().clone());
    browser.update(cx, |browser, cx| browser.set_opener(opener, cx));
    (pane, cx)
}

fn names(browser: &Entity<Pane>, cx: &mut VisualTestContext) -> Vec<String> {
    browser.read_with(cx, |browser, _| {
        let names = browser.listing().names();
        names.into_iter().map(String::from).collect()
    })
}

fn selected(browser: &Entity<Pane>, cx: &mut VisualTestContext) -> Option<String> {
    browser.read_with(cx, |browser, _| {
        browser.selected_entry().map(|entry| entry.name.clone())
    })
}

fn count(browser: &Entity<Pane>, cx: &mut VisualTestContext) -> String {
    browser.read_with(cx, |browser, _| browser.count_label())
}

#[gpui::test]
fn keyboard_navigation_filter_and_history(cx: &mut TestAppContext) {
    let root = sample("鍵盤");
    let opener = FakeOpener::new();
    let (browser, cx) = open_with(opener.clone(), Location::Folder(root.clone()), cx);
    assert_eq!(names(&browser, cx), ["相片 旅", "a.txt", "日本語.md"]);
    assert_eq!(count(&browser, cx), "3 個項目");

    cx.simulate_keystrokes("down down");
    assert_eq!(selected(&browser, cx).as_deref(), Some("a.txt"));
    // 檔案按 Enter 交給預設程式一次，畫面不離開。
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        opener.take(),
        [root.join("a.txt").components().collect::<PathBuf>()]
    );
    assert_eq!(count(&browser, cx), "3 個項目");

    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "0 個項目");
    cx.simulate_keystrokes("alt-left");
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "3 個項目");
    assert_eq!(selected(&browser, cx).as_deref(), Some("相片 旅"));
    cx.simulate_keystrokes("alt-right");
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "0 個項目");
    cx.simulate_keystrokes("alt-up");
    cx.run_until_parked();
    assert_eq!(selected(&browser, cx).as_deref(), Some("相片 旅"));

    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input(".md");
    cx.run_until_parked();
    assert_eq!(names(&browser, cx), ["日本語.md"]);
    assert_eq!(count(&browser, cx), "1 個項目，共 3 個");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(names(&browser, cx).len(), 3);
}

#[gpui::test]
fn filtered_out_selection_cannot_be_opened(cx: &mut TestAppContext) {
    let root = sample("篩選");
    let opener = FakeOpener::new();
    let (browser, cx) = open_with(opener.clone(), Location::Folder(root.clone()), cx);
    let at_root = |browser: &Entity<Pane>, cx: &mut VisualTestContext| {
        browser.read_with(cx, |browser, _| {
            assert_eq!(browser.location(), &Location::Folder(root.clone()));
        });
    };
    // 進入後返回，使「相片 旅」成為還原的選取。
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-left");
    cx.run_until_parked();
    assert_eq!(selected(&browser, cx).as_deref(), Some("相片 旅"));

    for (filter, rows) in [(".md", 1), ("沒有這個", 0)] {
        cx.simulate_keystrokes("ctrl-f");
        cx.simulate_input(filter);
        cx.run_until_parked();
        assert_eq!(names(&browser, cx).len(), rows);
        assert_eq!(selected(&browser, cx), None);
        cx.simulate_keystrokes("enter enter");
        cx.run_until_parked();
        at_root(&browser, cx);
        assert!(opener.take().is_empty());

        cx.simulate_keystrokes("ctrl-f escape");
        cx.run_until_parked();
        assert_eq!(count(&browser, cx), "3 個項目");
        cx.simulate_keystrokes("home");
        assert_eq!(selected(&browser, cx).as_deref(), Some("相片 旅"));
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "0 個項目");
}

#[gpui::test]
fn selection_is_checked_before_filter_results_arrive(cx: &mut TestAppContext) {
    let root = sample("篩選空窗");
    let (browser, cx) = open(Location::Folder(root), cx);
    cx.simulate_keystrokes("down");
    type_filter(&browser, ".md", cx);
    assert_eq!(names(&browser, cx).len(), 3, "畫面仍是舊結果");
    assert_eq!(selected(&browser, cx), None);
    // 舊結果的第一列已不符合篩選，選它也無效。
    cx.update(|window, cx| window.dispatch_action(Box::new(SelectNext), cx));
    assert_eq!(names(&browser, cx).len(), 3, "畫面仍是舊結果");
    assert_eq!(selected(&browser, cx), None);

    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    assert_eq!(selected(&browser, cx).as_deref(), Some("日本語.md"));
}

#[gpui::test]
fn matching_selection_survives_filter_sort_and_reload(cx: &mut TestAppContext) {
    let root = sample("篩選保留");
    let (browser, cx) = open(Location::Folder(root), cx);
    cx.simulate_keystrokes("end ctrl-f");
    cx.simulate_input(".md");
    cx.run_until_parked();
    let expect = |cx: &mut VisualTestContext| {
        assert_eq!(names(&browser, cx), ["日本語.md"]);
        assert_eq!(selected(&browser, cx).as_deref(), Some("日本語.md"));
    };
    expect(cx);
    browser.update(cx, |browser, cx| browser.sort_by(SortColumn::Name, cx));
    cx.run_until_parked();
    expect(cx);
    cx.simulate_keystrokes("f5");
    cx.run_until_parked();
    expect(cx);
}

#[gpui::test]
fn history_does_not_keep_filtered_out_selection(cx: &mut TestAppContext) {
    let root = sample("篩選歷史");
    let (browser, cx) = open(Location::Folder(root), cx);
    for still_loading in [false, true] {
        cx.simulate_keystrokes("home down");
        assert_eq!(selected(&browser, cx).as_deref(), Some("a.txt"));
        if still_loading {
            browser.update(cx, |browser, cx| browser.reload(cx));
        }
        type_filter(&browser, ".md", cx);
        browser.update(cx, |browser, cx| browser.go_up(cx));
        cx.run_until_parked();
        browser.update(cx, |browser, cx| browser.go_back(cx));
        cx.run_until_parked();
        assert_eq!(count(&browser, cx), "3 個項目");
        assert_eq!(selected(&browser, cx), None, "載入中：{still_loading}");
    }
}

#[gpui::test]
fn path_input_errors_are_recoverable(cx: &mut TestAppContext) {
    let root = sample("路徑");
    let (browser, cx) = open(Location::Folder(root.clone()), cx);

    for bad in ["不存在", "a.txt"] {
        cx.simulate_keystrokes("ctrl-l");
        cx.simulate_input(root.join(bad).to_str().unwrap());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(count(&browser, cx), "無法讀取");
        cx.simulate_keystrokes("alt-left");
        cx.run_until_parked();
        assert_eq!(count(&browser, cx), "3 個項目");
    }
    // 相對路徑以目前資料夾為起點。
    cx.simulate_keystrokes("ctrl-l");
    cx.simulate_input("相片 旅");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    browser.read_with(cx, |browser, _| {
        assert_eq!(browser.location(), &Location::Folder(root.join("相片 旅")));
    });
}

#[gpui::test]
fn rapid_switch_ignores_late_results(cx: &mut TestAppContext) {
    let root = sample("切換");
    let (browser, cx) = open(Location::Demo, cx);
    // Demo 為 A。重新載入後立刻切到 B，不等待背景工作。
    browser.update(cx, |browser, cx| {
        browser.reload(cx);
        browser.navigate(Location::Folder(root.clone()), cx);
    });
    cx.run_until_parked();
    assert_eq!(names(&browser, cx), ["相片 旅", "a.txt", "日本語.md"]);

    // 注入 A 的遲到批次：世代 1、2 都早於 B。
    for stale in [1, 2] {
        let late = Entry::new("遲到.txt".into(), EntryKind::File, Some(1), None);
        let accepted = browser.update(cx, |browser, cx| {
            browser.receive(stale, Update::Batch(vec![late]), cx)
        });
        assert!(!accepted);
    }
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "3 個項目");
}

#[gpui::test]
fn demo_list_is_virtual_and_reaches_the_end(cx: &mut TestAppContext) {
    let (browser, cx) = open(Location::Demo, cx);
    assert_eq!(count(&browser, cx), "100,000 個項目");
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert_eq!(
        selected(&browser, cx).as_deref(),
        Some("示範檔案 99999.zip")
    );
    cx.simulate_keystrokes("pageup home");
    cx.run_until_parked();
    assert_eq!(selected(&browser, cx).as_deref(), Some("示範資料夾 00000"));

    let built = browser.read_with(cx, |browser, _| browser.max_rows_built());
    assert!((1..200).contains(&built), "單次建立 {built} 列");
}

#[gpui::test]
fn sort_toggle_keeps_selection(cx: &mut TestAppContext) {
    let root = sample("排序");
    let (browser, cx) = open(Location::Folder(root), cx);
    cx.simulate_keystrokes("end");
    assert_eq!(selected(&browser, cx).as_deref(), Some("日本語.md"));
    browser.update(cx, |browser, cx| browser.sort_by(SortColumn::Name, cx));
    cx.run_until_parked();
    assert_eq!(names(&browser, cx), ["日本語.md", "a.txt", "相片 旅"]);
    assert_eq!(selected(&browser, cx).as_deref(), Some("日本語.md"));
}

#[gpui::test]
fn repeated_reload_keeps_selection(cx: &mut TestAppContext) {
    let root = sample("重新整理");
    let (browser, cx) = open(Location::Folder(root), cx);
    cx.simulate_keystrokes("end");
    // 第二次重新整理時，第一次尚未載入完成。
    browser.update(cx, |browser, cx| {
        browser.reload(cx);
        browser.reload(cx);
    });
    cx.run_until_parked();
    assert_eq!(selected(&browser, cx).as_deref(), Some("日本語.md"));
}

#[gpui::test]
fn mouse_selects_and_double_click_enters(cx: &mut TestAppContext) {
    let root = sample("滑鼠");
    let (browser, cx) = open(Location::Folder(root), cx);
    let list = browser.read_with(cx, |browser, _| {
        browser.scroll_handle().0.borrow().base_handle.bounds()
    });
    let first_row = list.origin + point(px(80.), px(16.));
    let second_row = list.origin + point(px(80.), px(54.));
    cx.simulate_click(second_row, Modifiers::default());
    assert_eq!(selected(&browser, cx).as_deref(), Some("a.txt"));

    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            position: first_row,
            button: gpui::MouseButton::Left,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: first_row,
            button: gpui::MouseButton::Left,
            click_count,
            ..Default::default()
        });
    }
    cx.run_until_parked();
    assert_eq!(count(&browser, cx), "0 個項目");
}

#[gpui::test]
fn zhuyin_composition_stays_marked_until_committed(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let (input, cx) = cx.add_window_view(|window, cx| {
        let input = TextInput::new("名稱", "", cx);
        window.focus(&input.focus_handle(cx), cx);
        input
    });
    let submitted = cx.new(|_| 0usize);
    cx.update(|_, cx| {
        let submitted = submitted.clone();
        cx.subscribe(&input, move |_, event, cx| {
            if *event == TextInputEvent::Submitted {
                submitted.update(cx, |count, _| *count += 1);
            }
        })
        .detach();
    });
    let compose = |text: &str, cx: &mut VisualTestContext| {
        input.update_in(cx, |input, window, cx| {
            input.replace_and_mark_text_in_range(None, text, None, window, cx)
        });
    };

    input.update(cx, |input, cx| input.set_text("旅😀.txt", cx));
    cx.simulate_keystrokes("home right right");
    for step in ["ㄒ", "ㄒㄧ", "ㄒㄧㄤ", "相"] {
        compose(step, cx);
        input.read_with(cx, |input, _| {
            assert_eq!(input.marked_text(), Some(step));
            assert_eq!(input.text().as_ref(), format!("旅😀{step}.txt"));
        });
    }
    cx.simulate_keystrokes("enter");
    assert_eq!(
        submitted.read_with(cx, |count, _| *count),
        0,
        "組字中不得送出"
    );

    input.update_in(cx, |input, window, cx| {
        input.replace_text_in_range(None, "相", window, cx)
    });
    input.read_with(cx, |input, _| {
        assert_eq!(input.marked_text(), None);
        assert_eq!(input.text().as_ref(), "旅😀相.txt");
    });
    cx.simulate_keystrokes("backspace backspace enter");
    input.read_with(cx, |input, _| assert_eq!(input.text().as_ref(), "旅.txt"));
    assert_eq!(submitted.read_with(cx, |count, _| *count), 1);
}

/// 只驗證 GPUI 收到拖入事件後的處理；真實的 Explorer 拖放需人工測試。
#[gpui::test]
fn probe_accepts_dropped_paths_without_touching_them(cx: &mut TestAppContext) {
    let root = sample("拖入");
    let file = root.join("a.txt");
    let (probe, cx) = open_probe(root, cx);
    assert!(
        !probe.read_with(cx, |probe, _| probe.can_drag_out()),
        "缺標記檔時不得拖出"
    );

    let position = cx.debug_bounds("probe-drop").expect("拖入區").center();
    let paths = ExternalPaths([file.clone()].into_iter().collect());
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    cx.simulate_event(FileDropEvent::Pending { position });
    cx.simulate_event(FileDropEvent::Submit { position });
    let last = probe.read_with(cx, |probe, _| probe.last_record());
    assert!(last.is_some_and(|line| line.contains("拖入 1 項 [\"a.txt\"]")));
    assert_eq!(fs::read(file).unwrap(), b"abc");
}

/// 左鍵不是在拖出區按下時不得啟動 OLE 拖放。真正的拖出需人工測試。
#[gpui::test]
fn probe_ignores_drags_started_elsewhere(cx: &mut TestAppContext) {
    let (probe, cx) = open_probe(probe_sample("拖出"), cx);
    assert!(probe.read_with(cx, |probe, _| probe.can_drag_out()));

    let position = cx.debug_bounds("probe-ole").expect("拖出區").center();
    let before = probe.read_with(cx, |probe, _| probe.last_record());
    cx.simulate_mouse_move(position, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_click(position, Modifiers::default());
    cx.simulate_mouse_move(position, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(probe.read_with(cx, |probe, _| probe.last_record()), before);
}

#[gpui::test]
fn probe_refuses_samples_behind_links(cx: &mut TestAppContext) {
    let root = sample("探測連結");
    let target = root.join("相片 旅");
    let inner = target.join("內層");
    fs::create_dir(&inner).unwrap();
    for folder in [&target, &inner] {
        fs::write(folder.join(MARKER), b"").unwrap();
        fs::write(folder.join(SAMPLE), b"sample").unwrap();
    }
    let link = Junction::new(root.join("連接點"), &target);
    for (folder, allowed) in [
        (inner, true),
        (link.0.clone(), false),
        (link.0.join("內層"), false),
    ] {
        let (probe, cx) = open_probe(folder.clone(), cx);
        let actual = probe.read_with(cx, |probe, _| probe.can_drag_out());
        assert_eq!(actual, allowed, "{}", folder.display());
    }
}

#[gpui::test]
fn probe_needs_regular_marker_and_sample_files(cx: &mut TestAppContext) {
    for broken in [MARKER, SAMPLE] {
        let root = probe_sample("探測缺檔");
        fs::remove_file(root.join(broken)).unwrap();
        let (probe, cx) = open_probe(root.clone(), cx);
        assert!(!probe.read_with(cx, |probe, _| probe.can_drag_out()));
        fs::create_dir(root.join(broken)).unwrap();
        let (probe, cx) = open_probe(root, cx);
        assert!(!probe.read_with(cx, |probe, _| probe.can_drag_out()));
    }
}

/// 檢查在按鍵狀態之前失敗，因此不會進入系統拖放。
#[gpui::test]
fn probe_checks_again_when_a_drag_starts(cx: &mut TestAppContext) {
    for removed in [MARKER, SAMPLE] {
        let root = probe_sample("探測重驗");
        let (probe, cx) = open_probe(root.clone(), cx);
        assert!(probe.read_with(cx, |probe, _| probe.can_drag_out()));
        fs::remove_file(root.join(removed)).unwrap();

        let position = cx.debug_bounds("probe-ole").expect("拖出區").center();
        let none = Modifiers::default();
        cx.simulate_mouse_down(position, gpui::MouseButton::Left, none);
        cx.simulate_mouse_move(position, gpui::MouseButton::Left, none);
        cx.run_until_parked();
        cx.simulate_mouse_up(position, gpui::MouseButton::Left, none);
        assert!(!probe.read_with(cx, |probe, _| probe.can_drag_out()));
        let last = probe.read_with(cx, |probe, _| probe.last_record());
        assert!(last.is_some_and(|line| line.contains("拖出已停用")));
    }
}

#[test]
fn command_line_is_validated() {
    let parse = |args: &[&str]| cli::parse(args.iter().map(Into::into));
    let browse = |location, measure| Ok(Launch::Browse { location, measure });
    let folder = || PathBuf::from("C:\\相片 旅");
    assert_eq!(parse(&["--demo-100k"]), browse(Location::Demo, false));
    assert_eq!(
        parse(&["C:\\相片 旅", "--measure"]),
        browse(Location::Folder(folder()), true)
    );
    assert_eq!(
        parse(&["--probe", "C:\\相片 旅"]),
        Ok(Launch::Probe(folder()))
    );
    assert!(parse(&["--probe"]).is_err());
    assert!(parse(&["--probe", "--demo-100k"]).is_err());
    assert!(parse(&["C:\\a", "C:\\b"]).is_err());
    assert!(parse(&["--unknown"]).is_err());
    assert!(matches!(
        parse(&[]),
        Ok(Launch::Browse {
            location: Location::Folder(_),
            measure: false
        })
    ));
}
