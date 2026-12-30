//! GPUI 測試視窗，只有本次建立的暫存目錄接上檔案操作。
use folderhelm::{
    cli::Location,
    file_ops::Local,
    ui::{
        self,
        browser::{Browser, Pane, ViewMode},
    },
};
use gpui::{
    Entity, EntityInputHandler, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext,
    VisualTestContext, px, size,
};
use std::{fs, path::PathBuf, sync::Arc};

struct Ui<'a> {
    root: PathBuf,
    b: Entity<Browser>,
    cx: &'a mut VisualTestContext,
}
impl Drop for Ui<'_> {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap()
    }
}
fn open<'a>(cx: &'a mut TestAppContext, files: &[&str]) -> Ui<'a> {
    let root = std::env::temp_dir().join(format!(
        "folderhelm-ui-{:032x}",
        windows::core::GUID::new().unwrap().to_u128()
    ));
    fs::create_dir(&root).unwrap();
    for f in files {
        let path = root.join(f);
        if f.ends_with('/') {
            fs::create_dir_all(path).unwrap()
        } else {
            fs::write(path, "original").unwrap()
        }
    }
    cx.executor().allow_parking();
    cx.update(ui::init);
    let (b, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Folder(root.clone()), w, cx));
    b.update(cx, |b, cx| b.set_file_ops(Arc::new(Local), cx));
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    Ui { root, b, cx }
}
impl Ui<'_> {
    fn pane(&mut self) -> Entity<Pane> {
        self.b.read_with(self.cx, |b, _| b.pane().clone())
    }
    fn keys(&mut self, s: &str) {
        for key in s.split_whitespace() {
            self.cx.simulate_keystrokes(key);
            self.cx.run_until_parked()
        }
    }
    fn press(&mut self, s: &str, held: bool) {
        let key = Keystroke::parse(s).unwrap();
        self.cx.simulate_event(KeyDownEvent {
            keystroke: key.clone(),
            is_held: held,
            prefer_character_input: false,
        });
        self.cx.run_until_parked();
        self.cx.simulate_event(KeyUpEvent { keystroke: key });
        self.cx.run_until_parked()
    }
    fn text(&mut self) -> Option<String> {
        self.pane().read_with(self.cx, |p, cx| {
            p.rename_input().map(|i| i.read(cx).text().to_string())
        })
    }
    fn notice(&mut self) -> String {
        self.pane().read_with(self.cx, |p, _| {
            p.notice().map(ToString::to_string).unwrap_or_default()
        })
    }
    fn input(&mut self, s: &str) {
        self.cx.simulate_input(s);
        self.cx.run_until_parked()
    }
    fn asking(&mut self) -> bool {
        self.cx.debug_bounds("open-confirm").is_some()
    }
    fn click(&mut self, s: &'static str) {
        let pos = self.cx.debug_bounds(s).unwrap().center();
        self.cx.simulate_click(pos, Modifiers::default());
        self.cx.run_until_parked()
    }
}

#[gpui::test]
fn six_modes(cx: &mut TestAppContext) {
    let mut u = open(cx, &["旅😀.tar.txt"]);
    for (n, mode) in ViewMode::ALL.into_iter().enumerate() {
        u.pane().update(u.cx, |p, cx| p.set_mode(mode, cx));
        u.keys("home f2");
        u.input(&format!("中文😀{n}"));
        let name = format!("中文😀{n}.txt");
        assert_eq!(u.text(), Some(name.clone()), "{mode:?} {}", u.notice());
        u.keys("enter");
        assert!(u.root.join(&name).exists(), "{}", u.notice());
    }
}
#[gpui::test]
fn selection_and_extension(cx: &mut TestAppContext) {
    let mut u = open(cx, &[".gitignore", "a.b/"]);
    u.keys("home f2");
    u.input("abc");
    assert_eq!(u.text().unwrap(), "abc");
    u.keys("escape end f2");
    u.input("file");
    assert_eq!(u.text().unwrap(), "file");
    u.keys("ctrl-a");
    u.input("file.ext");
    u.keys("enter");
    assert!(u.asking());
    u.press("enter", true);
    assert!(u.asking());
    u.press("enter", false);
    assert!(!u.asking());
    assert_eq!(u.text().unwrap(), "file.ext");
    u.keys("enter escape");
    assert_eq!(u.text().unwrap(), "file.ext");
    u.keys("enter tab");
    u.press("enter", false);
    assert!(u.root.join("file.ext").exists(), "{}", u.notice());
    u.keys("f2 ctrl-a");
    u.input("file.EXT");
    u.keys("enter");
    assert!(!u.asking());
    assert!(u.root.join("file.EXT").exists());
    u.keys("f2 ctrl-a");
    u.input("file");
    u.keys("enter");
    assert!(u.asking());
}
#[gpui::test]
fn ime_and_cancel(cx: &mut TestAppContext) {
    let mut u = open(cx, &["old"]);
    u.keys("home f2");
    let editor = u
        .pane()
        .read_with(u.cx, |p, _| p.rename_input().unwrap().clone());
    editor.update_in(u.cx, |i, w, cx| {
        i.replace_and_mark_text_in_range(None, "組字", None, w, cx)
    });
    u.keys("enter escape ctrl-z ctrl-y f2 ctrl-shift-n");
    assert_eq!(u.text().unwrap(), "組字");
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 1);
    u.cx.deactivate_window();
    u.cx.run_until_parked();
    assert_eq!(u.text().unwrap(), "組字");
    u.cx.update(|w, _| w.activate_window());
    u.keys("f5");
    assert!(u.text().is_none());
    u.keys("home f2");
    u.input("new");
    u.pane().update(u.cx, |p, cx| {
        p.sort_by(folderhelm::listing::SortColumn::Name, cx)
    });
    u.cx.run_until_parked();
    assert!(u.text().is_none());
    u.keys("home f2");
    u.input("new");
    u.pane()
        .update(u.cx, |p, cx| p.set_mode(ViewMode::List, cx));
    u.cx.run_until_parked();
    assert!(u.text().is_none());
    u.keys("home f2 ctrl-f");
    u.input("o");
    assert!(u.text().is_none());
    assert!(u.root.join("old").exists());
}
#[gpui::test]
fn blur_and_collision(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    for name in ["b", "a?", "a.ext"] {
        u.keys("home f2");
        u.input(name);
        u.keys("enter");
        assert_eq!(u.text().unwrap(), name);
        if u.asking() {
            u.keys("escape")
        }
        u.click("icon-1");
        assert!(u.text().is_none());
        assert!(!u.notice().is_empty());
        assert!(u.root.join("a").exists());
    }
    u.keys("home f2");
    u.input("c");
    u.click("icon-1");
    assert!(u.root.join("c").exists(), "{}", u.notice());
}
#[gpui::test]
fn external_change(cx: &mut TestAppContext) {
    let mut u = open(cx, &[]);
    for asking in [true, false] {
        for mode in 0..3 {
            let path = u.root.join("a.txt");
            fs::write(&path, "old").unwrap();
            u.keys("f5 home f2 ctrl-a");
            let new = if asking { "z.exe" } else { "z.txt" };
            u.input(new);
            if asking {
                u.keys("enter tab");
                assert!(u.asking())
            }
            match mode {
                0 => fs::remove_file(&path).unwrap(),
                1 => fs::rename(&path, u.root.join(format!("moved{asking}"))).unwrap(),
                _ => {
                    fs::rename(&path, u.root.join(format!("replaced{asking}"))).unwrap();
                    fs::write(&path, "replacement").unwrap()
                }
            }
            u.press("enter", false);
            assert!(!u.root.join(new).exists());
            assert!(!u.notice().is_empty(), "mode={mode}");
            if mode == 2 {
                assert_eq!(fs::read_to_string(&path).unwrap(), "replacement")
            }
        }
    }
}

#[gpui::test]
fn virtual_scroll_and_navigation(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a/"]);
    for n in 0..80 {
        fs::write(u.root.join(format!("b{n}")), "").unwrap()
    }
    u.keys("f5 home f2");
    u.input("edited");
    let h = u.pane().read_with(u.cx, |p, _| {
        p.scroll_handle().0.borrow().base_handle.clone()
    });
    for y in [-1500., 0.] {
        h.set_offset(gpui::point(px(0.), px(y)));
        u.pane().update(u.cx, |_, cx| cx.notify());
        u.cx.run_until_parked();
        assert_eq!(u.cx.debug_bounds("item-0").is_some(), y == 0.);
        assert_eq!(u.text().unwrap(), "edited");
    }
    let p = u.pane();
    u.b.update_in(u.cx, |b, w, cx| {
        b.open_tab(Location::Folder(u.root.clone()), w, cx)
    });
    u.cx.run_until_parked();
    assert!(p.read_with(u.cx, |p, _| p.rename_input().is_none()));
    u.keys("home f2");
    u.input("other");
    u.pane().update(u.cx, |p, cx| {
        p.navigate(Location::Folder(u.root.join("a")), cx)
    });
    u.cx.run_until_parked();
    assert!(u.text().is_none());
    assert!(u.root.join("a").is_dir());
}

impl Ui<'_> {
    fn dispatch(&mut self, key: &str) {
        self.cx.update(|w, cx| {
            w.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
        });
    }
    fn list(&mut self) -> gpui::Bounds<gpui::Pixels> {
        self.pane().read_with(self.cx, |p, _| {
            p.scroll_handle().0.borrow().base_handle.bounds()
        })
    }
    fn right(&mut self, pos: gpui::Point<gpui::Pixels>) {
        self.cx.simulate_event(gpui::MouseDownEvent {
            position: pos,
            button: gpui::MouseButton::Right,
            click_count: 1,
            ..Default::default()
        });
        self.cx.simulate_event(gpui::MouseUpEvent {
            position: pos,
            button: gpui::MouseButton::Right,
            click_count: 1,
            ..Default::default()
        });
    }
}
#[gpui::test]
fn commands_create_and_replay(cx: &mut TestAppContext) {
    let mut u = open(cx, &["新增資料夾", "only"]);
    u.keys("ctrl-z");
    assert!(u.notice().contains("沒有可復原"));
    u.keys("ctrl-y");
    assert!(u.notice().contains("沒有可重做"));
    u.keys("ctrl-f");
    u.input("only");
    u.keys("ctrl-shift-n f2 ctrl-z ctrl-y enter");
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 2);
    u.dispatch("f5");
    u.dispatch("ctrl-shift-n");
    u.dispatch("ctrl-shift-n");
    assert!(u.notice().contains("進行中"), "{}", u.notice());
    u.cx.run_until_parked();
    assert_eq!(u.text().unwrap(), "新增資料夾 (2)");
    assert!(u.notice().contains("建立"));
    assert!(
        u.pane()
            .read_with(u.cx, |p, _| p.listing().filter().is_empty())
    );
    u.input("final");
    u.keys("enter");
    assert!(u.notice().contains("Ctrl+Z"));
    let path = u.root.join("final");
    assert!(path.is_dir());
    u.press("ctrl-z", true);
    assert!(path.exists());
    u.keys("ctrl-z");
    assert!(!path.exists());
    assert!(u.notice().contains("已復原"));
    u.press("ctrl-y", true);
    assert!(!path.exists());
    u.keys("ctrl-y");
    assert!(path.exists());
    assert!(u.notice().contains("已重做"));
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 3);
}
#[gpui::test]
fn commands_menu_and_keys(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    u.keys("home");
    u.press("f2", true);
    assert!(u.text().is_none());
    u.press("ctrl-shift-n", true);
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 2);
    let pos = u.cx.debug_bounds("icon-0").unwrap().center();
    u.right(pos);
    u.keys("f2 ctrl-shift-n");
    assert!(u.text().is_none());
    u.click("context-action-2");
    assert_eq!(u.text().unwrap(), "a");
    u.input("c");
    u.keys("enter");
    assert!(u.root.join("c").exists());
    u.keys("ctrl-z");
    assert!(u.root.join("a").exists());
    assert!(u.notice().contains("『c』"));
    u.keys("ctrl-y");
    assert!(u.root.join("c").exists());
    u.keys("ctrl-a f2");
    assert!(u.notice().contains("一個"));
    assert!(u.text().is_none());
    u.keys("shift-f10");
    assert!(u.cx.debug_bounds("context-action-2").is_none());
    u.keys("escape");
    let pos = u.list().center();
    u.right(pos);
    u.click("context-action-0");
    assert_eq!(u.text().unwrap(), "新增資料夾");
    u.keys("escape");
    assert!(u.root.join("新增資料夾").is_dir());
    u.keys("home shift-f10");
    u.click("context-action-3");
    assert_eq!(u.text().unwrap(), "新增資料夾");
    u.keys("escape ctrl-l ctrl-shift-n f2 ctrl-z ctrl-y escape");
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 3);
}

#[gpui::test]
fn commands_guard(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a"]);
    let pos = u.list().center();
    u.cx.simulate_event(gpui::MouseDownEvent {
        position: pos,
        button: gpui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    u.cx.simulate_event(gpui::MouseMoveEvent {
        position: pos + gpui::point(px(40.), px(40.)),
        pressed_button: Some(gpui::MouseButton::Left),
        ..Default::default()
    });
    assert!(u.pane().read_with(u.cx, |p, _| p.marquee_active()));
    u.keys("ctrl-shift-n f2 ctrl-z ctrl-y");
    u.cx.simulate_event(gpui::MouseUpEvent {
        position: pos,
        button: gpui::MouseButton::Left,
        ..Default::default()
    });
    u.keys("home f2");
    u.input("b.exe");
    u.keys("enter ctrl-z ctrl-y ctrl-shift-n f2");
    assert!(u.asking());
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 1);
}
#[gpui::test]
fn commands_close_in_flight(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a"]);
    u.b.update_in(u.cx, |b, w, cx| {
        b.open_tab(Location::Folder(u.root.clone()), w, cx)
    });
    u.cx.run_until_parked();
    u.keys("home f2");
    u.input("after");
    u.dispatch("enter");
    assert!(u.root.join("a").exists());
    u.b.update_in(u.cx, |b, w, cx| b.close_tab(1, w, cx));
    u.cx.run_until_parked();
    assert!(u.root.join("after").exists());
    u.keys("ctrl-z");
    assert!(u.root.join("a").exists(), "{}", u.notice());
}

#[gpui::test]
fn commands_disconnected(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a"]);
    let (other, cx) =
        u.cx.add_window_view(|w, cx| Browser::new(Location::Folder(u.root.clone()), w, cx));
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-n shift-f10");
    assert!(
        cx.debug_bounds("context-action-3").is_some()
            && cx.debug_bounds("context-action-4").is_none()
    );
    cx.simulate_keystrokes("escape home f2 shift-f10");
    assert!(
        cx.debug_bounds("context-action-3").is_some()
            && cx.debug_bounds("context-action-4").is_none()
    );
    assert!(other.read_with(cx, |b, cx| b.pane().read(cx).rename_input().is_none()));
    assert_eq!(fs::read_dir(&u.root).unwrap().count(), 1);
    u.keys("home f2 enter ctrl-z");
    assert!(u.notice().contains("沒有可復原"));
}

impl Ui<'_> {
    fn tab(&mut self, path: &str) -> Entity<Pane> {
        self.b.update_in(self.cx, |b, w, cx| {
            b.open_tab(Location::Folder(self.root.join(path)), w, cx)
        });
        self.cx.run_until_parked();
        self.pane()
    }
    fn at(&mut self, n: usize) {
        self.b
            .update_in(self.cx, |b, w, cx| b.activate_tab(n, w, cx));
        self.cx.run_until_parked()
    }
    fn nav(&mut self, path: &str) {
        self.pane().update(self.cx, |p, cx| {
            p.navigate(Location::Folder(self.root.join(path)), cx)
        });
        self.cx.run_until_parked();
    }
    fn location(&mut self, p: &Entity<Pane>, s: &str) {
        assert_eq!(
            p.read_with(self.cx, |p, _| p.location().clone()),
            Location::Folder(self.root.join(s))
        )
    }
    fn selected(&mut self, p: &Entity<Pane>, s: &str) {
        assert_eq!(
            p.read_with(self.cx, |p, _| p.selected_path()),
            Some(self.root.join(s))
        )
    }
    fn search(&mut self, s: &str) {
        self.click("scope");
        self.keys("ctrl-f");
        self.input(s);
        self.keys("enter")
    }
}
#[gpui::test]
fn sync_folders_and_visits(cx: &mut TestAppContext) {
    let mut u = open(cx, &["foo/inner/deep/", "foo2/", "z"]);
    let parent = u.pane();
    let inner = u.tab("foo/inner/deep");
    let near = u.tab("foo2");
    let history = u.tab("foo/inner");
    u.nav("foo2");
    u.nav("foo/inner/deep");
    u.keys("alt-left");
    let same = u.tab("");
    u.keys("end");
    u.at(0);
    u.keys("home f2");
    u.input("bar");
    u.keys("enter");
    u.selected(&parent, "bar");
    u.location(&inner, "bar/inner/deep");
    u.location(&near, "foo2");
    u.selected(&same, "z");
    assert!(same.read_with(u.cx, |p, _| p.listing().names().contains(&"bar")));
    u.at(3);
    u.keys("alt-right");
    u.location(&history, "bar/inner/deep");
    u.keys("alt-left alt-left");
    u.location(&history, "bar/inner");
    u.keys("ctrl-z");
    u.location(&history, "foo/inner");
    u.location(&inner, "foo/inner/deep");
    u.at(1);
    u.keys("ctrl-y");
    u.location(&history, "bar/inner");
    u.location(&inner, "bar/inner/deep");
    u.location(&near, "foo2");
    u.keys("alt-up");
    u.location(&inner, "bar/inner");
}
#[gpui::test]
fn sync_search(cx: &mut TestAppContext) {
    let mut u = open(cx, &["sub/", "sub/hit.txt", "sub/other"]);
    let search = u.pane();
    u.search("hit");
    u.keys("ctrl-shift-n");
    assert!(u.notice().contains("搜尋結果"));
    assert!(!u.root.join("新增資料夾").exists());
    let pos = u.list().center();
    u.right(pos);
    assert!(u.cx.debug_bounds("context-action-4").is_none());
    u.keys("escape");
    let peer = u.tab("sub");
    u.keys("end");
    u.at(0);
    u.keys("home f2");
    u.input("hit2");
    u.keys("enter");
    u.selected(&search, "sub/hit2.txt");
    u.selected(&peer, "sub/other");
    u.at(1);
    u.keys("home f2");
    u.input("miss");
    u.keys("enter");
    assert_eq!(search.read_with(u.cx, |p, _| p.listing().row_count()), 0);
    u.keys("ctrl-z");
    assert_eq!(search.read_with(u.cx, |p, _| p.listing().row_count()), 1);
    u.keys("ctrl-y");
    assert_eq!(search.read_with(u.cx, |p, _| p.listing().row_count()), 0);
}
#[gpui::test]
fn sync_no_jump_and_scroll(cx: &mut TestAppContext) {
    let mut u = open(cx, &["sub/", "a"]);
    for n in 0..80 {
        fs::write(u.root.join(format!("b{n}")), b"").unwrap()
    }
    let source = u.pane();
    let peer = u.tab("");
    u.at(0);
    u.keys("home down f2");
    u.input("zzz");
    u.keys("enter");
    u.selected(&source, "zzz");
    let list = u.list();
    assert!(list.contains(&u.cx.debug_bounds("item-81").unwrap().center()));
    u.keys("f2");
    u.input("new");
    u.dispatch("enter");
    u.nav("sub");
    u.location(&source, "sub");
    assert!(peer.read_with(u.cx, |p, _| p.listing().names().contains(&"new")));
    u.keys("ctrl-z");
    u.location(&source, "sub");
    assert!(u.root.join("zzz").exists());
    u.keys("ctrl-y");
    u.location(&source, "sub");
    assert!(u.root.join("new").exists());
}

impl Ui<'_> {
    fn assert_list_focus(&mut self) {
        use gpui::Focusable;
        let pane = self.pane();
        self.cx
            .update(|w, cx| assert!(pane.focus_handle(cx).is_focused(w)));
    }
}
#[gpui::test]
fn r2_tab_exits_edit(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    for key in ["tab", "shift-tab"] {
        for (value, reason) in [("a?", "符號"), ("b", "同名"), ("a.exe", "副檔名")] {
            u.keys("home f2");
            u.input(value);
            u.keys(key);
            assert!(u.text().is_none(), "{key} {value}");
            assert!(!u.asking());
            u.assert_list_focus();
            assert!(u.notice().contains(reason), "{}", u.notice());
            assert!(u.root.join("a").is_file());
        }
        u.keys("home f2");
        u.input("aa");
        u.keys(key);
        u.assert_list_focus();
        assert!(u.root.join("aa").is_file());
        u.keys("ctrl-z");
        assert!(u.root.join("a").is_file());
    }
}
#[gpui::test]
fn r2_field_shortcuts_cancel(cx: &mut TestAppContext) {
    use gpui::Focusable;
    let mut u = open(cx, &["a"]);
    for key in ["ctrl-l", "alt-d", "ctrl-f"] {
        u.keys("home f2");
        u.input("abandon");
        u.keys(key);
        assert!(u.text().is_none(), "{key}");
        let p = u.pane();
        u.cx.update(|w, cx| {
            let p = p.read(cx);
            let input = if key == "ctrl-f" {
                p.filter_input()
            } else {
                p.path_input()
            };
            assert!(input.focus_handle(cx).is_focused(w));
        });
        u.keys("escape");
        u.assert_list_focus();
        assert!(u.root.join("a").exists());
    }
}
#[gpui::test]
fn r2_navigation_during_edit(cx: &mut TestAppContext) {
    let mut u = open(cx, &[]);
    for n in 0..90 {
        fs::write(u.root.join(format!("a{n:02}")), b"x").unwrap();
    }
    u.keys("f5 home pagedown pagedown f2");
    u.input("draft");
    let p = u.pane();
    let snapshot = |p: &Pane, _: &gpui::App| {
        (
            p.selected_path(),
            p.selection_count(),
            p.focused_row(),
            p.scroll_handle().0.borrow().base_handle.offset(),
        )
    };
    let before = p.read_with(u.cx, snapshot);
    assert!(before.0.is_some());
    for key in ["up", "down", "pageup", "pagedown"] {
        for prefix in ["", "ctrl-", "shift-", "ctrl-shift-"] {
            u.keys(&format!("{prefix}{key}"));
            assert_eq!(p.read_with(u.cx, snapshot), before, "{prefix}{key}");
            assert_eq!(u.text().as_deref(), Some("draft"));
        }
    }
    u.keys("escape down");
    assert_ne!(p.read_with(u.cx, snapshot), before);
}
#[gpui::test]
fn r2_notice_names(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    u.keys("home f2");
    u.input("b");
    u.keys("enter");
    assert!(
        u.notice().starts_with("『a』未改名，已有同名"),
        "{}",
        u.notice()
    );
    u.keys("ctrl-a");
    u.input("c");
    u.keys("enter");
    fs::write(u.root.join("a"), "occupied").unwrap();
    u.keys("ctrl-z");
    assert!(
        u.notice().starts_with("『c』未復原，已有同名"),
        "{}",
        u.notice()
    );
    fs::remove_file(u.root.join("a")).unwrap();
    u.keys("ctrl-z");
    fs::write(u.root.join("c"), "occupied").unwrap();
    u.keys("ctrl-y");
    assert!(
        u.notice().starts_with("『a』未重做，已有同名"),
        "{}",
        u.notice()
    );
    u.nav("missing");
    u.keys("ctrl-shift-n");
    assert!(
        u.notice().starts_with("『missing』未新增資料夾，"),
        "{}",
        u.notice()
    );
}

#[gpui::test]
fn r2_wait_and_confirm_keep_focus(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    u.keys("home f2");
    u.input("b");
    u.dispatch("enter");
    u.dispatch("tab");
    u.dispatch("ctrl-l");
    u.cx.run_until_parked();
    assert_eq!(u.text().as_deref(), Some("b"));
    assert!(u.notice().contains("同名"));
    u.keys("ctrl-a");
    u.input("c.exe");
    u.keys("enter tab ctrl-f ctrl-l");
    assert!(u.asking());
    u.keys("escape");
    assert_eq!(u.text().as_deref(), Some("c.exe"));
    u.keys("escape");
    u.assert_list_focus();
}
