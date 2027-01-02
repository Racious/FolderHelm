//! GPUI 測試視窗，只有本次建立的暫存目錄接上檔案操作。
use crate::{
    cli::Location,
    file_ops::Local,
    ui::{
        self,
        browser::{Browser, Pane, ViewMode},
    },
};
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, px,
    size,
};
use std::{fs, path::PathBuf, sync::Arc};

struct Ui<'a> {
    _temp: super::Temp,
    root: PathBuf,
    b: Entity<Browser>,
    cx: &'a mut VisualTestContext,
}
fn open<'a>(cx: &'a mut TestAppContext, files: &[&str]) -> Ui<'a> {
    let tmp = super::Temp::new();
    let root = tmp.0.join("view");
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
    b.update(cx, |b, cx| {
        b.set_file_ops(Arc::new(Local), cx);
        b.set_recycler(Arc::new(tmp.bin()), cx)
    });
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    Ui {
        _temp: tmp,
        root,
        b,
        cx,
    }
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
fn keys_and_single(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    u.keys("delete");
    assert!(u.notice().contains("先選取"));
    u.keys("home shift-delete");
    assert!(u.notice().contains("永久"));
    u.press("delete", true);
    assert!(u.root.join("a").exists());
    u.keys("f2 delete");
    assert!(u.text().is_some());
    u.keys("escape ctrl-l delete escape");
    assert!(u.root.join("a").exists());
    u.keys("home delete");
    assert!(!u.asking() && !u.root.join("a").exists(), "{}", u.notice());
    assert!(u.notice().contains("Ctrl+Z"));
    u.keys("ctrl-z");
    assert!(u.root.join("a").exists() && u.notice().contains("還原"));
    u.keys("ctrl-y");
    assert!(!u.root.join("a").exists() && u.notice().contains("重做"));
}
#[gpui::test]
fn questions(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a/", "b"]);
    u.keys("home delete");
    assert!(u.asking());
    u.press("enter", false);
    assert!(!u.asking());
    u.keys("delete tab");
    u.press("enter", true);
    assert!(u.asking());
    u.keys("delete escape");
    assert!(!u.asking());
    u.keys("ctrl-a delete");
    assert!(u.asking());
    fs::rename(u.root.join("b"), u.root.join("old")).unwrap();
    fs::write(u.root.join("b"), "new").unwrap();
    u.keys("tab");
    u.press("enter", false);
    assert!(
        !u.root.join("a").exists()
            && u.notice().contains("1 個未移動")
            && u.notice().contains("『b』"),
        "{}",
        u.notice()
    );
    assert_eq!(fs::read(u.root.join("b")).unwrap(), b"new");
    u.keys("ctrl-z");
    assert!(u.root.join("a").is_dir());
}
#[gpui::test]
fn menus(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a/", "b", "c"]);
    u.keys("shift-f10");
    assert!(u.cx.debug_bounds("context-action-5").is_none());
    u.keys("escape home shift-f10 delete");
    u.click("context-action-6");
    assert!(u.asking());
    u.keys("escape ctrl-a shift-f10");
    u.click("context-action-2");
    assert!(u.asking());
    u.keys("escape end shift-f10");
    u.click("context-action-5");
    assert!(!u.root.join("c").exists(), "{}", u.notice());
}
#[gpui::test]
fn cancelled(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a/"]);
    for i in 0..6 {
        u.keys("home delete");
        assert!(u.asking(), "{i}");
        let p = u.pane();
        match i {
            0 => p.update(u.cx, |p, cx| p.reload(cx)),
            1 => p.update(u.cx, |p, cx| p.sort_by(p.listing().column(), cx)),
            2 => p.update(u.cx, |p, cx| {
                p.set_mode(
                    ViewMode::ALL.into_iter().find(|m| *m != p.mode()).unwrap(),
                    cx,
                )
            }),
            3 => {
                u.tab("");
                u.at(0)
            }
            4 => {
                u.nav("a");
                u.nav("")
            }
            _ => p.update(u.cx, |p, cx| {
                p.filter_input().update(cx, |input, cx| {
                    input.set_text("a", cx);
                    cx.emit(ui::text_input::TextInputEvent::Changed)
                })
            }),
        }
        u.cx.run_until_parked();
        assert!(!u.asking(), "{i}");
        assert!(u.root.join("a").is_dir());
    }
}
#[gpui::test]
fn search_root(cx: &mut TestAppContext) {
    let mut u = open(cx, &["hit/", "hit/hit.txt", "hit2"]);
    u.search("hit");
    u.keys("ctrl-a delete");
    assert!(u.asking());
    u.click("open-approve");
    assert!(
        u.notice().contains("2 個項目") && !u.notice().contains("未移動"),
        "{}",
        u.notice()
    );
    assert!(!u.root.join("hit").exists());
    u.keys("ctrl-z");
    assert!(u.root.join("hit/hit.txt").exists());
}

#[gpui::test]
fn progress_and_rejections(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b", "c", "d"]);
    fs::write(u.root.join("a"), [0; 100]).unwrap();
    u.keys("home");
    u.cx.update(|w, cx| {
        w.dispatch_keystroke(Keystroke::parse("delete").unwrap(), cx);
    });
    assert!(u.notice().contains("1 個項目"), "{}", u.notice());
    u.cx.run_until_parked();
    assert!(
        u.notice().contains("『a』，項目大小") && !u.notice().contains("Ctrl+Z"),
        "{}",
        u.notice()
    );
    u.keys("ctrl-a delete");
    assert!(u.asking());
    fs::remove_file(u.root.join("b")).unwrap();
    fs::rename(u.root.join("c"), u.root.join("other")).unwrap();
    u.click("open-approve");
    assert!(u.notice().contains("3 個未移動"), "{}", u.notice());
    assert!(
        u.root.join("a").exists() && u.root.join("other").exists() && !u.root.join("d").exists()
    );
}

#[gpui::test]
fn focus_and_drag(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a", "b"]);
    u.keys("home ctrl-space delete");
    assert!(u.notice().contains("先選取"));
    u.keys("home ctrl-down delete");
    assert!(!u.root.join("a").exists() && u.root.join("b").exists());
    u.keys("ctrl-z");
    let left = u.pane().read_with(u.cx, |p, _| {
        p.scroll_handle().0.borrow().base_handle.bounds().left()
    });
    let end = u.cx.debug_bounds("item-0").unwrap().center();
    u.cx.simulate_event(gpui::MouseDownEvent {
        position: gpui::point(left + px(2.), end.y),
        button: gpui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    u.cx.simulate_event(gpui::MouseMoveEvent {
        position: end,
        pressed_button: Some(gpui::MouseButton::Left),
        ..Default::default()
    });
    assert!(
        u.pane()
            .read_with(u.cx, |p, _| p.marquee_active() && p.selection_count() == 1)
    );
    u.keys("delete");
    assert!(u.root.join("a").exists() && !u.asking());
}
#[gpui::test]
fn reasons(cx: &mut TestAppContext) {
    use crate::file_ops::Error;
    let mut u = open(cx, &["a"]);
    for (reason, part) in [
        (Error::RecycleSettings, "無法確認"),
        (Error::Invalid("此磁碟設定為直接刪除，未移動"), "直接刪除"),
        (
            Error::Invalid("路徑過長，超過 259 個 UTF-16 單位"),
            "路徑過長",
        ),
    ] {
        let mut bin = u._temp.bin();
        bin.0.limit = Err(reason);
        u.b.update(u.cx, |b, cx| b.set_recycler(Arc::new(bin), cx));
        u.keys("home delete");
        assert!(
            u.notice().contains(part) && u.root.join("a").exists(),
            "{}",
            u.notice()
        );
    }
}

#[gpui::test]
fn tabs(cx: &mut TestAppContext) {
    let mut u = open(cx, &["foo/inner/deep/", "foo2/", "z"]);
    let parent = u.pane();
    let peer = u.tab("");
    let inner = u.tab("foo2");
    u.nav("foo/inner/deep");
    u.nav("foo2");
    inner.update(u.cx, |p, cx| p.go_back(cx));
    u.cx.run_until_parked();
    let near = u.tab("foo2");
    u.at(0);
    let counts =
        |u: &mut Ui<'_>| [&parent, &peer, &inner, &near].map(|p| p.read_with(u.cx, |p, _| p.loads));
    let before = counts(&mut u);
    u.keys("home delete");
    u.click("open-approve");
    u.location(&inner, "");
    u.location(&near, "foo2");
    let mut expected = before;
    for n in &mut expected[..3] {
        *n += 1
    }
    assert_eq!(counts(&mut u), expected);
    assert_eq!(
        parent.read_with(u.cx, |p, _| (p.selection_count(), p.focused_row())),
        (0, Some(0))
    );
    u.keys("delete");
    assert!(!u.asking() && u.root.join("foo2").exists());
    u.at(1);
    u.keys("ctrl-z");
    u.selected(&peer, "foo");
    u.location(&inner, "");
    for n in &mut expected[..3] {
        *n += 1
    }
    assert_eq!(counts(&mut u), expected);
    inner.update(u.cx, |p, cx| p.go_forward(cx));
    u.location(&inner, "foo2");
    inner.update(u.cx, |p, cx| p.go_back(cx));
    u.location(&inner, "");
    inner.update(u.cx, |p, cx| p.go_back(cx));
    u.location(&inner, "foo2");
}
#[gpui::test]
fn scroll(cx: &mut TestAppContext) {
    let names: Vec<_> = (0..100).map(|i| format!("f{i:03}")).collect();
    let mut u = open(cx, &names.iter().map(String::as_str).collect::<Vec<_>>());
    let pane = u.pane();
    let offset = |u: &mut Ui<'_>| {
        pane.read_with(u.cx, |p, _| {
            p.scroll_handle().0.borrow().base_handle.offset().y
        })
    };
    u.keys("end");
    for _ in 0..24 {
        u.keys("up")
    }
    u.keys("shift-down");
    let old = offset(&mut u);
    assert!(old < px(0.));
    let loads = pane.read_with(u.cx, |p, _| p.loads);
    u.keys("delete");
    u.click("open-approve");
    assert_eq!(
        pane.read_with(u.cx, |p, _| (p.loads, p.selection_count(), p.focused_row())),
        (loads + 1, 0, Some(75))
    );
    assert_eq!(old, offset(&mut u));
    u.keys("home ctrl-z");
    assert_eq!(
        pane.read_with(u.cx, |p, _| (p.loads, p.selection_count(), p.focused_row())),
        (loads + 2, 2, Some(75))
    );
    assert!(offset(&mut u) < px(0.));
    u.keys("end delete");
    assert_eq!(
        pane.read_with(u.cx, |p, _| (p.selection_count(), p.focused_row())),
        (0, Some(98))
    );
    assert_eq!(
        -offset(&mut u),
        pane.read_with(u.cx, |p, _| p
            .scroll_handle()
            .0
            .borrow()
            .base_handle
            .max_offset()
            .y)
    );
}
#[gpui::test]
fn restored_search(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a/", "b/", "a/match", "b/match"]);
    let parent = u.pane();
    let peer = u.tab("a");
    u.at(0);
    u.search("match");
    u.keys("ctrl-a delete");
    u.click("open-approve");
    assert_eq!(parent.read_with(u.cx, |p, _| p.listing().row_count()), 0);
    assert_eq!(peer.read_with(u.cx, |p, _| p.listing().row_count()), 0);
    u.keys("ctrl-z");
    assert_eq!(parent.read_with(u.cx, |p, _| p.selection_count()), 2);
    assert_eq!(peer.read_with(u.cx, |p, _| p.listing().row_count()), 1);
}

use crate::file_ops::clipboard::{Clipboard, Data, put};
#[derive(Default)]
struct Board(std::sync::Mutex<Option<Data>>);
impl Clipboard for Board {
    fn available(&self) -> bool {
        true
    }
    fn read(&self) -> Result<Data, &'static str> {
        self.0.lock().unwrap().take().ok_or("empty")
    }
    fn write(&self, data: Data) -> Result<(), &'static str> {
        *self.0.lock().unwrap() = Some(data);
        Ok(())
    }
}
#[gpui::test]
fn copy_undo_next_operation(cx: &mut TestAppContext) {
    let mut u = open(cx, &[]);
    let board = Arc::new(Board::default());
    let src = u._temp.file("source");
    put(board.as_ref(), &[src.path.clone()]).unwrap();
    let mut bin = u._temp.bin();
    bin.0.limit = Err(super::NO_BIN);
    u.b.update(u.cx, |b, cx| {
        b.set_clipboard(board, cx);
        b.set_recycler(Arc::new(bin), cx)
    });
    u.press("ctrl-shift-n", false);
    u.press("escape", false);
    let folder = u.root.join("新增資料夾");
    assert!(folder.exists());
    u.press("ctrl-v", false);
    let start = std::time::Instant::now();
    while u.b.read_with(u.cx, |b, _| b.file_busy()) {
        assert!(start.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(2));
        u.cx.run_until_parked();
    }
    assert!(
        u.notice().contains("無法復原") && !u.notice().contains("Ctrl+Z"),
        "{}",
        u.notice()
    );
    u.press("ctrl-z", false);
    assert!(
        u.notice().contains("『source』，找不到此磁碟")
            && u.notice().contains(LOST)
            && !u.notice().contains("留在原處"),
        "{}",
        u.notice()
    );
    assert!(folder.exists());
    u.press("ctrl-z", false);
    assert!(!folder.exists());
    assert_eq!(fs::read(u.root.join("source")).unwrap(), b"original");
    assert_eq!(fs::read(src.path).unwrap(), b"original");
}

/// 複本的紀錄失效時只說紀錄的狀態，不說複本在哪裡。
const LOST: &str = "已移除 1 項失效紀錄，無法再透過操作紀錄回收或復原，請檢查複本位置。";
fn unknown(name: &str, place: &str) -> String {
    format!(
        "無法確認『{name}』是否已移到資源回收筒，該項無法透過操作紀錄復原或重做。請檢查{place}與資源回收筒。"
    )
}
impl Ui<'_> {
    /// 改名移入之後，第 n 次（從 0 起算）核對失敗。走真正的回收、紀錄與畫面提示。
    fn fail_verify(&mut self, n: usize) {
        let mut bin = self._temp.bin();
        let seen = std::sync::atomic::AtomicUsize::new(0);
        bin.0.hook = Box::new(move |at| {
            if at == "verify" && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == n {
                Err(crate::file_ops::Error::Denied)
            } else {
                Ok(())
            }
        });
        self.recycler(bin)
    }
    fn recycler(&mut self, bin: super::Bin<super::Fake>) {
        self.b
            .update(self.cx, |b, cx| b.set_recycler(Arc::new(bin), cx))
    }
    /// 貼上暫存目錄中的同名來源，等候複製完成。
    fn paste(&mut self, names: &[&str]) {
        let board = Arc::new(Board::default());
        let paths: Vec<_> = names.iter().map(|n| self._temp.file(n).path).collect();
        put(board.as_ref(), &paths).unwrap();
        self.b.update(self.cx, |b, cx| b.set_clipboard(board, cx));
        self.press("ctrl-v", false);
        let start = std::time::Instant::now();
        while self.b.read_with(self.cx, |b, _| b.file_busy()) {
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.cx.run_until_parked();
        }
        for n in names {
            assert_eq!(fs::read(self.root.join(n)).unwrap(), b"original")
        }
    }
    fn exists(&self, names: &[&str]) -> Vec<bool> {
        names.iter().map(|n| self.root.join(n).exists()).collect()
    }
}

#[gpui::test]
fn unverified_delete(cx: &mut TestAppContext) {
    // 單項：沒有成功項，也沒有後續，不提供快捷鍵。
    let mut u = open(cx, &["a"]);
    u.fail_verify(0);
    u.keys("home delete");
    assert_eq!(u.notice(), unknown("a", "原位置"));
    assert_eq!(u.exists(&["a"]), [false]);
    u.keys("ctrl-z");
    assert_eq!(u.exists(&["a"]), [false], "不明項不在紀錄中");
}
#[gpui::test]
fn unverified_delete_batch(cx: &mut TestAppContext) {
    let names = ["a", "b", "c"];
    let mut u = open(cx, &names);
    u.fail_verify(1);
    u.keys("ctrl-a delete");
    u.click("open-approve");
    assert_eq!(
        u.notice(),
        format!(
            "已將『a』移到資源回收筒，按 Ctrl+Z 可復原。{}其餘 1 項未處理。",
            unknown("b", "原位置")
        )
    );
    assert_eq!(u.exists(&names), [false, false, true]);
    assert_eq!(fs::read(u.root.join("c")).unwrap(), b"original");
    u.keys("ctrl-z");
    assert_eq!(u.notice(), "已還原『a』。");
    assert_eq!(u.exists(&names), [true, false, true]);
    // 重做移入時同樣核對不明。
    u.fail_verify(0);
    u.keys("ctrl-y");
    assert_eq!(u.notice(), unknown("a", "原位置"));
    u.keys("ctrl-z ctrl-y");
    assert_eq!(u.exists(&names), [false, false, true]);
}
#[gpui::test]
fn unverified_redo_keeps_the_rest(cx: &mut TestAppContext) {
    let names = ["a", "b", "c"];
    let mut u = open(cx, &names);
    u.keys("ctrl-a delete");
    u.click("open-approve");
    u.keys("ctrl-z");
    assert_eq!(u.exists(&names), [true; 3]);
    u.fail_verify(1);
    u.keys("ctrl-y");
    assert_eq!(
        u.notice(),
        format!(
            "已重做，將『a』移到資源回收筒，按 Ctrl+Z 可復原。{}其餘 1 項未處理。",
            unknown("b", "原位置")
        )
    );
    assert_eq!(u.exists(&names), [false, false, true]);
    u.keys("ctrl-y");
    assert_eq!(
        u.notice(),
        "已重做，將『c』移到資源回收筒，按 Ctrl+Z 可復原。"
    );
    u.keys("ctrl-z");
    assert_eq!(u.exists(&names), [true, false, true]);
}
#[gpui::test]
fn unverified_copy_undo(cx: &mut TestAppContext) {
    let names = ["a", "b", "c"];
    let mut u = open(cx, &[]);
    u.paste(&["only"]);
    u.fail_verify(0);
    u.press("ctrl-z", false);
    assert_eq!(u.notice(), unknown("only", "複本位置"));
    assert_eq!(u.exists(&["only"]), [false]);
    u.press("ctrl-y", false);
    assert_eq!(u.exists(&["only"]), [false], "不明項不能重做");

    u.paste(&names);
    u.fail_verify(1);
    u.press("ctrl-z", false);
    assert_eq!(
        u.notice(),
        format!(
            "已將『a』移到資源回收筒，按 Ctrl+Y 可重做。{}其餘 1 項未處理。",
            unknown("b", "複本位置")
        )
    );
    assert_eq!(u.exists(&names), [false, false, true]);
    // 未處理的項目保留紀錄，可再試。
    u.press("ctrl-z", false);
    assert_eq!(u.notice(), "已將『c』移到資源回收筒，按 Ctrl+Y 可重做。");
    u.press("ctrl-y", false);
    assert_eq!(u.exists(&names), [true, false, true]);
    for n in names.iter().chain(&["only"]) {
        assert_eq!(fs::read(u._temp.0.join(n)).unwrap(), b"original", "來源")
    }
}
#[gpui::test]
fn rejected_copy_undo(cx: &mut TestAppContext) {
    let mut u = open(cx, &[]);
    // 複本已被刪除、被同名項目替換：紀錄失效，不說複本在哪裡。
    for (name, replaced, reason) in [
        ("gone", false, "找不到原項目，可能已被移動或刪除"),
        ("swap", true, "原項目已被替換"),
    ] {
        u.paste(&[name]);
        fs::rename(u.root.join(name), u._temp.0.join("aside")).unwrap();
        if replaced {
            fs::write(u.root.join(name), "other").unwrap()
        }
        u.press("ctrl-z", false);
        assert_eq!(
            u.notice(),
            format!("1 個未移動。『{name}』，{reason}。{LOST}")
        );
        assert_eq!(u.exists(&[name]), [replaced]);
        if replaced {
            assert_eq!(fs::read(u.root.join(name)).unwrap(), b"other")
        }
    }
    // 可重試與失效混合，失效數只計已移出紀錄的項目。
    u.paste(&["big", "busy"]);
    fs::write(u.root.join("big"), [0; 110]).unwrap();
    let locked = super::super::open(&u.root.join("busy"), super::FILE_GENERIC_READ.0).unwrap();
    u.press("ctrl-z", false);
    let text = u.notice();
    assert!(
        text.starts_with("2 個未移動。『big』，項目大小") && text.ends_with(LOST),
        "{text}"
    );
    assert!(
        !text.contains("Ctrl") && !text.contains("留在原處"),
        "{text}"
    );
    // 只剩可重試的項目，不說紀錄已移除。
    u.press("ctrl-z", false);
    assert_eq!(
        u.notice(),
        "1 個未移動。『busy』，項目使用中，請關閉使用它的程式後再試。"
    );
    drop(locked);
    u.press("ctrl-z", false);
    assert_eq!(u.notice(), "已將『busy』移到資源回收筒，按 Ctrl+Y 可重做。");
    assert_eq!(u.exists(&["big", "busy"]), [true, false]);
}

#[gpui::test]
fn post_rename_f2(cx: &mut TestAppContext) {
    let mut u = open(cx, &["from/a/inner/", "from/a/inner/data"]);
    u.press("ctrl-shift-n", false);
    u.press("escape", false);
    let earlier = u.root.join("新增資料夾");
    assert!(earlier.is_dir());
    let child = u.tab("from/a/inner");
    let parent = u.tab("from");
    let dest = u.root.join("from/new");
    super::identity::FAIL_REOPEN
        .lock()
        .unwrap()
        .push(dest.clone());
    u.press("home", false);
    u.press("f2", false);
    u.input("new");
    u.press("enter", false);
    assert_eq!(u.notice(), "已改名，但無法確認，未加入復原。");
    assert!(u.text().is_none());
    assert_eq!(fs::read(dest.join("inner/data")).unwrap(), b"original");
    assert!(!u.root.join("from/a").exists());
    u.location(&child, "from/new/inner");
    assert_eq!(
        parent.read_with(u.cx, |p, _| p.selected_path()),
        Some(dest.clone())
    );
    u.press("ctrl-z", false);
    assert!(!earlier.exists(), "{}", u.notice());
    assert!(dest.is_dir());
}
#[gpui::test]
fn post_rename_batch(cx: &mut TestAppContext) {
    use crate::file_ops::clipboard::cut;
    let mut u = open(cx, &["from/", "from/a", "from/b", "to/"]);
    let from = u.tab("from");
    let dest = u.tab("to");
    let board = Arc::new(Board::default());
    cut(
        board.as_ref(),
        &[u.root.join("from/a"), u.root.join("from/b")],
    )
    .unwrap();
    u.b.update(u.cx, |b, cx| b.set_clipboard(board, cx));
    super::identity::FAIL_REOPEN
        .lock()
        .unwrap()
        .push(u.root.join("to/a"));
    u.press("ctrl-v", false);
    for _ in 0..4000 {
        u.cx.run_until_parked();
        if !u.b.read_with(u.cx, |b, _| b.file_busy()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2))
    }
    let text = u.notice();
    assert!(
        text.contains("1 項已移動，但無法確認，未加入復原")
            && text.contains("已移動 2 項")
            && !text.contains("未完成"),
        "{text}"
    );
    assert_eq!(from.read_with(u.cx, |p, _| p.listing().row_count()), 0);
    assert_eq!(dest.read_with(u.cx, |p, _| p.selection_count()), 2);
    for name in ["a", "b"] {
        assert!(!u.root.join("from").join(name).exists());
        assert_eq!(fs::read(u.root.join("to").join(name)).unwrap(), b"original")
    }
    u.press("ctrl-z", false);
    assert!(u.root.join("to/a").exists());
    assert!(u.root.join("from/b").exists());
    assert!(!u.root.join("to/b").exists());
    assert_eq!(from.read_with(u.cx, |p, _| p.listing().row_count()), 1);
}
