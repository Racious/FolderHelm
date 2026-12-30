//! 透過 GPUI 的實際事件分派與測試視窗驗證選單。
use folderhelm::{
    cli::Location,
    ui::{
        self,
        browser::{Browser, Pane},
    },
};
use gpui::{
    Bounds, Entity, Focusable, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    ScrollDelta, ScrollWheelEvent, TestAppContext, VisualTestContext, point, px, size,
};
use std::{fs, path::PathBuf, sync::Arc};
#[path = "support/open.rs"]
mod support;
use support::FakeOpener;

struct Ui<'a> {
    cx: &'a mut VisualTestContext,
    browser: Entity<Browser>,
    root: PathBuf,
    opener: Arc<FakeOpener>,
}

impl Drop for Ui<'_> {
    fn drop(&mut self) {
        if !self.root.as_os_str().is_empty() {
            fs::remove_dir_all(&self.root).unwrap()
        }
    }
}

fn start(location: Location, cx: &mut TestAppContext) -> Ui<'_> {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let (browser, cx) = cx.add_window_view(|w, cx| Browser::new(location, w, cx));
    let opener = FakeOpener::new();
    browser.update(cx, |browser, cx| browser.set_opener(opener.clone(), cx));
    cx.simulate_resize(size(px(800.), px(550.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    Ui {
        cx,
        browser,
        root: PathBuf::new(),
        opener,
    }
}

fn folder<'a>(name: &str, files: &[&str], cx: &'a mut TestAppContext) -> Ui<'a> {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("folderhelm-menu-{}-{name}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"test").unwrap();
    }
    let mut ui = start(Location::Folder(root.clone()), cx);
    ui.root = root;
    ui
}
impl Ui<'_> {
    fn pane(&mut self) -> Entity<Pane> {
        self.browser.read_with(self.cx, |b, _| b.pane().clone())
    }
    fn read<R>(&mut self, f: impl FnOnce(&Pane) -> R) -> R {
        self.pane().read_with(self.cx, |p, _| f(p))
    }
    fn list(&mut self) -> Bounds<Pixels> {
        self.read(|p| p.scroll_handle().0.borrow().base_handle.bounds())
    }
    fn bounds(&mut self, id: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
    }
    fn right(&mut self, position: Point<Pixels>) {
        self.cx.simulate_event(MouseDownEvent {
            button: MouseButton::Right,
            position,
            click_count: 1,
            ..Default::default()
        });
        self.cx.simulate_event(MouseUpEvent {
            button: MouseButton::Right,
            position,
            click_count: 1,
            ..Default::default()
        });
        self.cx.run_until_parked()
    }
    fn keys(&mut self, keys: &str) {
        for k in keys.split(' ') {
            self.press(k, 0);
        }
    }
    fn closed(&mut self) {
        assert!(self.cx.debug_bounds("context-menu").is_none());
    }
    fn focused(&mut self) {
        assert!(
            self.cx
                .update(|w, cx| self.browser.focus_handle(cx).is_focused(w))
        )
    }
    fn click(&mut self, pos: Point<Pixels>) {
        self.cx.simulate_click(pos, Modifiers::default());
        self.cx.run_until_parked()
    }
}

#[gpui::test]
fn fits_at_all_edges_and_closes_on_outside_click(cx: &mut TestAppContext) {
    let mut ui = folder("empty", &[], cx);
    let b = ui.list();
    for x in [b.left() + px(2.), b.right() - px(15.)] {
        for y in [b.top() + px(2.), b.bottom() - px(2.)] {
            ui.right(point(x, y));
            for _ in 0..2 {
                let m = ui.bounds("context-menu");
                assert!(
                    m.left() >= px(0.)
                        && m.top() >= px(0.)
                        && m.right() <= px(800.)
                        && m.bottom() <= px(550.),
                    "{m:?}"
                );
                ui.keys("home down down right");
            }
            ui.bounds("context-action-5");
            ui.click(b.center());
            ui.closed();
            ui.focused();
        }
    }
}

#[gpui::test]
fn keyboard_navigation_and_dismissal(cx: &mut TestAppContext) {
    let mut ui = folder("keys", &[], cx);
    ui.keys("menu home down enter");
    assert!(ui.opener.take().is_empty());
    ui.bounds("context-back");
    ui.keys("end up left down right");
    ui.bounds("context-action-5");
    ui.keys("escape");
    ui.bounds("context-menu");
    assert!(ui.cx.debug_bounds("context-back").is_none());
    ui.keys("escape");
    ui.closed();
    ui.focused();
    for key in ["tab", "shift-tab", "escape"] {
        ui.keys("shift-f10");
        ui.bounds("context-menu");
        ui.keys(key);
        ui.closed();
        ui.focused();
    }
    ui.keys("menu");
    let pos = ui.list().bottom_right() - point(px(30.), px(15.));
    ui.cx.simulate_event(ScrollWheelEvent {
        position: pos,
        delta: ScrollDelta::Lines(point(0., -3.)),
        ..Default::default()
    });
    ui.cx.run_until_parked();
    ui.closed();
    ui.focused();
}

use folderhelm::{listing::SortColumn, ui::browser::ViewMode};
impl Ui<'_> {
    fn mode(&mut self, m: ViewMode) {
        self.pane().update(self.cx, |p, cx| p.set_mode(m, cx));
        self.cx.run_until_parked();
    }
    fn item(&mut self, i: usize) -> Point<Pixels> {
        self.bounds(["item-0", "item-1", "item-2"][i]).center()
    }
    fn right_item(&mut self, i: usize) {
        let pos = self.item(i);
        self.right(pos);
        self.bounds("context-menu");
    }
    fn search(&mut self) {
        let scope = self.bounds("scope").center();
        self.click(scope);
        self.keys("ctrl-f");
        self.cx.simulate_input("731");
        self.cx.run_until_parked();
        assert_eq!(self.read(|p| p.listing().row_count()), 2);
    }
}

#[gpui::test]
fn same_names_in_every_view(cx: &mut TestAppContext) {
    let mut ui = folder("search", &["A/check731.txt", "B/check731.txt"], cx);
    ui.search();
    for mode in ViewMode::ALL {
        ui.mode(mode);
        for (i, dir) in ["A", "B"].into_iter().enumerate() {
            ui.right_item(i);
            assert_eq!(
                ui.read(Pane::selected_path),
                Some(ui.root.join(dir).join("check731.txt")),
                "{mode:?}"
            );
            ui.keys("down down enter");
            let path = ui.root.join(dir).join("check731.txt");
            assert_eq!(ui.clipboard(), path.to_str().unwrap());
            ui.keys("menu down enter");
            assert_eq!(ui.opener.revealed(), [path.clone()]);
            ui.keys("menu enter");
            assert_eq!(ui.opener.take(), [path]);
            ui.focused();
        }
    }
}

#[gpui::test]
fn right_click_retargets_and_left_only_dismisses(cx: &mut TestAppContext) {
    let mut ui = folder("retarget", &["a.txt", "b.txt"], cx);
    ui.right_item(1);
    let a = ui.item(0);
    ui.click(a);
    ui.closed();
    assert_eq!(ui.read(Pane::selected_path), Some(ui.root.join("b.txt")));
    ui.focused();
    ui.right_item(1);
    ui.right_item(0);
    assert_eq!(ui.read(Pane::selected_path), Some(ui.root.join("a.txt")));
    ui.keys("escape");
    ui.click(a);
    assert!(ui.opener.take().is_empty());
    ui.mode(ViewMode::MediumIcons);
    ui.right_item(0);
    let b = ui.list();
    ui.right(point(b.right() - px(24.), b.top() + px(44.)));
    assert!(ui.read(Pane::selected_path).is_none());
    ui.keys("home down down right");
    ui.bounds("context-action-5");
}

#[gpui::test]
fn changes_and_tabs_invalidate(cx: &mut TestAppContext) {
    let mut ui = folder("changes", &["a.txt", "b.txt"], cx);
    ui.right_item(0);
    ui.mode(ViewMode::List);
    ui.closed();
    ui.focused();
    ui.right_item(0);
    ui.pane()
        .update(ui.cx, |p, cx| p.sort_by(SortColumn::Name, cx));
    ui.cx.run_until_parked();
    ui.closed();
    ui.right_item(1);
    ui.keys("f5");
    ui.closed();
    ui.right_item(0);
    ui.keys("ctrl-f");
    ui.cx.simulate_input("a");
    ui.cx.run_until_parked();
    ui.closed();
    ui.right_item(0);
    ui.keys("ctrl-t");
    ui.closed();
    ui.keys("ctrl-tab");
    ui.closed();
    ui.right_item(0);
    ui.keys("ctrl-w");
    ui.closed();
    assert!(ui.opener.take().is_empty());
}

#[gpui::test]
fn demo_keyboard_reveals_offscreen_selection(cx: &mut TestAppContext) {
    let mut ui = start(Location::Demo, cx);
    assert_eq!(ui.read(|p| p.listing().row_count()), 100_000);
    ui.keys("home");
    let pos = ui.list().center();
    ui.cx.simulate_event(ScrollWheelEvent {
        position: pos,
        delta: ScrollDelta::Lines(point(0., -100.)),
        ..Default::default()
    });
    ui.cx.run_until_parked();
    assert!(ui.cx.debug_bounds("item-0").is_none());
    ui.keys("menu");
    ui.bounds("context-menu");
    let item = ui.item(0);
    assert!(ui.list().contains(&item));
    ui.keys("enter");
    assert!(ui.opener.take().is_empty());
    ui.keys("escape");
    ui.focused();
}

impl Ui<'_> {
    fn clipboard(&mut self) -> String {
        self.cx.update(|_, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap_or_default()
        })
    }
    fn action(&mut self, id: &'static str) {
        let pos = self.bounds(id).center();
        self.click(pos);
        self.closed();
        self.focused();
    }
}

#[gpui::test]
fn commands_for_folder(cx: &mut TestAppContext) {
    let name = "中文 空格 & %TEMP%,e\u{301}😀";
    let mut ui = folder("folder", &[&format!("{name}/child.txt")], cx);
    let path = ui.root.join(name);
    ui.right_item(0);
    ui.action("context-action-4");
    assert_eq!(ui.clipboard(), name);
    ui.keys("menu");
    ui.action("context-action-3");
    assert_eq!(ui.clipboard(), path.to_str().unwrap());
    ui.keys("menu");
    ui.action("context-action-2");
    assert_eq!(ui.opener.revealed(), [path.clone()]);
    ui.keys("menu");
    ui.action("context-action-1");
    assert_eq!(ui.browser.read_with(ui.cx, |b, _| b.tab_count()), 2);
    assert_eq!(
        ui.read(|p| p.location().clone()),
        Location::Folder(path.clone())
    );
    ui.keys("ctrl-tab");
    assert_eq!(
        ui.read(|p| p.location().clone()),
        Location::Folder(ui.root.clone())
    );
    ui.right_item(0);
    ui.action("context-action-0");
    assert_eq!(ui.read(|p| p.location().clone()), Location::Folder(path));
    assert!(ui.opener.take().is_empty());
}

#[gpui::test]
fn blank_commands(cx: &mut TestAppContext) {
    let mut ui = folder("blank", &[], cx);
    ui.keys("menu end enter");
    assert_eq!(ui.clipboard(), ui.root.to_str().unwrap());
    ui.keys("menu down right end enter");
    assert_eq!(ui.read(|p| p.listing().column()), SortColumn::Size);
    ui.keys("menu down down enter end enter");
    assert_eq!(ui.read(Pane::mode), ViewMode::ALL[5]);
    fs::write(ui.root.join("one"), b"").unwrap();
    ui.keys("menu enter");
    ui.focused();
    assert_eq!(ui.read(|p| p.listing().row_count()), 1);
}

#[gpui::test]
fn dangerous_file(cx: &mut TestAppContext) {
    let mut ui = folder("danger", &["script.cmd", "test.exe"], cx);
    for i in 0..2 {
        ui.right_item(i);
        ui.keys("enter");
        assert!(ui.read(Pane::question).is_some());
        let pos = ui.item(i);
        ui.right(pos);
        ui.keys("menu shift-f10");
        ui.closed();
        assert!(ui.read(Pane::question).is_some());
        ui.press("enter", 0);
        assert!(ui.read(Pane::question).is_none());
        assert!(ui.opener.take().is_empty());
        ui.focused();
    }
}

#[gpui::test]
fn removed_or_renamed(cx: &mut TestAppContext) {
    let mut ui = folder("removed", &["a.txt", "b.txt"], cx);
    let file = ui.root.join("a.txt");
    for rename in [true, false] {
        for command in ["enter", "down enter"] {
            ui.right_item(0);
            let other = ui.root.join("moved");
            if rename {
                fs::rename(&file, &other).unwrap();
            } else {
                fs::remove_file(&file).unwrap();
            }
            ui.keys(command);
            assert!(ui.read(|p| p.notice().unwrap().contains("找不到")));
            assert!(ui.opener.take().is_empty() && ui.opener.revealed().is_empty());
            if rename {
                fs::rename(&other, &file).unwrap();
            } else {
                fs::write(&file, b"").unwrap();
            }
        }
    }
}

#[gpui::test]
fn long_and_non_unicode(cx: &mut TestAppContext) {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let mut ui = folder("text", &[], cx);
    let invalid = OsString::from_wide(&[0xd800, 65]);
    let long = format!("{}.txt", "文".repeat(220));
    for name in [OsString::from(&long), invalid] {
        let path = ui.root.join(&name);
        fs::write(&path, b"").unwrap();
        ui.keys("f5");
        ui.right_item(0);
        let previous = ui.clipboard();
        ui.keys("end enter");
        if let Some(name) = name.to_str() {
            assert_eq!(ui.clipboard(), name);
        } else {
            assert_eq!(ui.clipboard(), previous);
            assert!(ui.read(|p| p.notice().unwrap().contains("Unicode")));
        }
        ui.keys("menu down down enter");
        if let Some(s) = path.to_str() {
            assert!(s.encode_utf16().count() > 260);
            assert_eq!(ui.clipboard(), s);
            for key in ["menu enter", "menu down enter"] {
                ui.keys(key);
                assert!(ui.read(|p| p.notice().unwrap().contains("太長")));
            }
            assert!(ui.opener.take().is_empty() && ui.opener.revealed().is_empty());
        } else {
            assert_eq!(ui.clipboard(), previous);
            assert!(ui.read(|p| p.notice().unwrap().contains("Unicode")));
        }
        fs::remove_file(path).unwrap();
    }
}

#[gpui::test]
fn special_name_and_failure(cx: &mut TestAppContext) {
    let name = "中文 空格 & %TEMP%,e\u{301}😀.txt";
    let mut ui = folder("special", &[name], cx);
    ui.right_item(0);
    ui.action("context-action-3");
    assert_eq!(ui.clipboard(), name);
    ui.keys("menu down down enter");
    assert_eq!(ui.clipboard(), ui.root.join(name).to_str().unwrap());
    ui.opener.fail(folderhelm::open::OpenError::AccessDenied);
    ui.keys("menu down enter");
    assert_eq!(ui.opener.revealed(), [ui.root.join(name)]);
    assert!(ui.read(|p| p.notice().unwrap().contains("無法在檔案總管中顯示")));
}

#[gpui::test]
fn frozen_target_and_cancellation(cx: &mut TestAppContext) {
    let mut ui = folder("cancel", &["a.txt", "b.txt"], cx);
    ui.right_item(0);
    ui.pane().update(ui.cx, |p, cx| {
        p.select_row(1);
        cx.notify()
    });
    ui.cx.run_until_parked();
    assert_eq!(ui.read(Pane::selected_path), Some(ui.root.join("b.txt")));
    ui.keys("enter");
    assert_eq!(ui.opener.take(), [ui.root.join("a.txt")]);
    ui.keys("ctrl-t");
    for close in [false, true] {
        ui.right_item(0);
        ui.keys("down");
        let pane = ui.pane();
        ui.cx.update(|w, cx| {
            w.dispatch_event(
                gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("enter").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            // 同一事件迴圈內放開並離開分頁，不讓背景工作先執行。
            w.dispatch_event(
                gpui::PlatformInput::KeyUp(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("enter").unwrap(),
                }),
                cx,
            );
            assert!(pane.read(cx).notice().unwrap().contains("定位"));
            ui.browser.update(cx, |b, cx| {
                if close {
                    b.close_tab(0, w, cx)
                } else {
                    b.activate_tab(0, w, cx)
                }
            });
            assert!(pane.read(cx).notice().is_none());
        });
        ui.cx.run_until_parked();
        assert!(ui.opener.revealed().is_empty());
    }
}

impl Ui<'_> {
    fn press(&mut self, key: &str, repeats: usize) {
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        for i in 0..=repeats {
            self.cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: i != 0,
                prefer_character_input: false,
            });
            self.cx.run_until_parked();
        }
        self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        self.cx.run_until_parked();
    }

    fn state(&mut self) -> (SortColumn, folderhelm::listing::SortOrder, ViewMode) {
        self.read(|p| (p.listing().column(), p.listing().order(), p.mode()))
    }
}

#[gpui::test]
fn activation_sort_matrix(cx: &mut TestAppContext) {
    use folderhelm::listing::SortOrder::{Ascending, Descending};
    let mut ui = folder("orders", &[], cx);
    let mut failures = Vec::new();
    for column in [
        SortColumn::Name,
        SortColumn::Modified,
        SortColumn::Type,
        SortColumn::Size,
    ] {
        for order in [Ascending, Descending] {
            if ui.state() != (column, order, ViewMode::Details) {
                ui.pane().update(ui.cx, |p, cx| p.sort_by(column, cx));
                ui.cx.run_until_parked();
            }
            assert_eq!(ui.state(), (column, order, ViewMode::Details));
            ui.keys("menu down");
            ui.press("enter", 0);
            if ui.cx.debug_bounds("context-back").is_none()
                || ui.state() != (column, order, ViewMode::Details)
            {
                failures.push((column, order, ui.state()));
                if ui.cx.debug_bounds("context-menu").is_some() {
                    ui.keys("escape escape");
                }
                continue;
            }
            ui.press("enter", 0);
            ui.closed();
            ui.focused();
            assert_eq!(ui.state(), (column, order.toggled(), ViewMode::Details));
        }
    }
    assert!(failures.is_empty(), "子選單關閉或狀態改變：{failures:?}");
}

#[gpui::test]
fn activation_view_matrix(cx: &mut TestAppContext) {
    let mut ui = folder("modes", &[], cx);
    let mut failures = Vec::new();
    for mode in ViewMode::ALL {
        ui.mode(mode);
        let before = ui.state();
        ui.keys("menu down down");
        ui.press("enter", 0);
        if ui.cx.debug_bounds("context-back").is_none() || ui.state() != before {
            failures.push(mode);
            if ui.cx.debug_bounds("context-menu").is_some() {
                ui.keys("escape escape");
            }
            continue;
        }
        // 從目前選項移動一格，才可分辨第二次 Enter 確實有套用。
        let (key, next) = if mode == ViewMode::ExtraLargeIcons {
            ("up", ViewMode::LargeIcons)
        } else {
            ("down", ViewMode::ALL[mode.index() + 1])
        };
        ui.press(key, 0);
        assert_eq!(ui.state(), before);
        ui.press("enter", 0);
        ui.closed();
        ui.focused();
        assert_eq!(ui.state(), (before.0, before.1, next));
    }
    assert!(failures.is_empty(), "子選單關閉或狀態改變：{failures:?}");
}

#[gpui::test]
fn activation_repeat_space_mouse_and_back(cx: &mut TestAppContext) {
    let mut ui = folder("repeat", &[], cx);
    ui.pane()
        .update(ui.cx, |p, cx| p.sort_by(SortColumn::Modified, cx));
    ui.cx.run_until_parked();
    for key in ["space", "mouse", "enter"] {
        let (column, order, mode) = ui.state();
        ui.keys("menu down");
        for back in [true, false] {
            if key == "mouse" {
                let pos = ui.bounds("context-action-1").center();
                ui.click(pos);
            } else {
                ui.press(key, 4);
            }
            assert_eq!(ui.state(), (column, order, mode));
            let pos = ui.bounds("context-back").center();
            if back {
                ui.click(pos);
                assert!(ui.cx.debug_bounds("context-back").is_none());
                ui.bounds("context-menu");
            }
        }
        if key == "mouse" {
            ui.action("context-action-1");
        } else {
            ui.press(key, 4);
        }
        ui.closed();
        ui.focused();
        assert_eq!(ui.state(), (column, order.toggled(), mode));
    }
}

#[gpui::test]
fn activation_disabled_and_single_launch(cx: &mut TestAppContext) {
    let mut ui = folder("once", &["one.txt"], cx);
    for key in ["space", "mouse", "enter"] {
        ui.right_item(0);
        if key == "mouse" {
            ui.action("context-action-0");
        } else {
            ui.press(key, 3);
        }
        ui.closed();
        assert_eq!(ui.opener.take(), [ui.root.join("one.txt")]);
    }
    ui.pane()
        .update(ui.cx, |p, cx| p.navigate(Location::Demo, cx));
    ui.cx.run_until_parked();
    ui.keys("menu end");
    for key in ["enter", "space"] {
        ui.press(key, 3);
        ui.bounds("context-menu");
    }
    ui.keys("escape");
    ui.focused();
}

#[gpui::test]
fn multi_copy(cx: &mut TestAppContext) {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let long = format!("{}.txt", "文".repeat(220));
    let mut ui = folder("multi", &["a 中文, 😀.txt", &long, "z/child"], cx);
    ui.keys("home shift-end");
    assert_eq!(
        ui.read(Pane::selection_label).unwrap(),
        "已選取 3 個項目（1 個資料夾、2 個檔案）　檔案共 8 bytes"
    );
    let names = ui.read(|p| {
        p.listing()
            .names()
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    });
    let paths = names
        .iter()
        .map(|n| ui.root.join(n).to_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(paths.iter().any(|p| p.encode_utf16().count() > 260));
    ui.right_item(1);
    assert_eq!(ui.read(Pane::selection_count), 3);
    assert!(ui.cx.debug_bounds("context-action-2").is_none());
    ui.action("context-action-0");
    assert_eq!(ui.clipboard(), paths.join("\r\n"));
    ui.keys("menu");
    ui.action("context-action-1");
    let before = names.join("\r\n");
    assert_eq!(ui.clipboard(), before);
    let invalid = ui.root.join(OsString::from_wide(&[0xd800, 65]));
    fs::write(&invalid, []).unwrap();
    ui.keys("f5 ctrl-a");
    for keys in ["menu enter", "menu end enter"] {
        ui.keys(keys);
        assert_eq!(ui.clipboard(), before);
        assert!(ui.read(|p| p.notice().unwrap().contains("Unicode")));
    }
    ui.keys("home shift-down");
    ui.right_item(2);
    assert_eq!(ui.read(Pane::selection_count), 1);
    assert!(ui.opener.take().is_empty() && ui.opener.revealed().is_empty());
}
