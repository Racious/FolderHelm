//! GPUI 測試視窗，只有本次建立的暫存目錄接上檔案操作。
use folderhelm::{
    cli::Location,
    file_ops::Local,
    ui::{
        self,
        browser::{Browser, Pane},
    },
};
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, px,
    size,
};
use std::{fs, path::PathBuf, sync::Arc};

struct Ui<'a> {
    board: Arc<Board>,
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
    let board = Arc::new(Board::default());
    b.update(cx, |b, cx| {
        b.set_file_ops(Arc::new(Local), cx);
        b.set_clipboard(board.clone(), cx)
    });
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    Ui { board, root, b, cx }
}
impl Ui<'_> {
    fn pane(&mut self) -> Entity<Pane> {
        self.b.read_with(self.cx, |b, _| b.pane().clone())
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
    fn notice(&mut self) -> String {
        self.pane().read_with(self.cx, |p, _| {
            p.notice().map(ToString::to_string).unwrap_or_default()
        })
    }
    fn click(&mut self, s: &'static str) {
        let pos = self.cx.debug_bounds(s).unwrap().center();
        self.cx.simulate_click(pos, Modifiers::default());
        self.cx.run_until_parked()
    }
    fn keys(&mut self, s: &str) {
        for k in s.split_whitespace() {
            self.press(k, false)
        }
    }
    fn wait(&mut self, dialog: bool) {
        for _ in 0..4000 {
            self.cx.run_until_parked();
            if !self.b.read_with(self.cx, |b, _| b.file_busy()) {
                assert!(!dialog, "{}", self.notice());
                return;
            }
            if dialog && self.cx.debug_bounds("copy-keep").is_some() {
                return;
            }

            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("{}", self.notice());
    }
    fn tab(&mut self, path: &str) -> Entity<Pane> {
        self.b.update_in(self.cx, |b, w, cx| {
            b.open_tab(Location::Folder(self.root.join(path)), w, cx)
        });
        self.cx.run_until_parked();
        self.pane()
    }
}
use folderhelm::file_ops::clipboard::{self, Clipboard, Data};
#[derive(Default)]
struct Board(std::sync::Mutex<Option<Data>>, std::sync::atomic::AtomicU32);
impl Clipboard for Board {
    fn sequence(&self) -> Option<u32> {
        Some(self.1.load(Ordering::SeqCst))
    }
    fn write_marked(&self, d: Data) -> Result<Option<u32>, &'static str> {
        self.write(d)?;
        Ok(self.sequence())
    }
    fn clear_if(&self, n: u32) -> Result<(), &'static str> {
        let mut g = self.0.lock().unwrap();
        if self.sequence() == Some(n) {
            *g = None;
            self.1.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
    fn available(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
    fn read(&self) -> Result<Data, &'static str> {
        self.0
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| Data {
                files: d.files.clone(),
                effect: d.effect.clone(),
            })
            .ok_or("空白")
    }
    fn write(&self, d: Data) -> Result<(), &'static str> {
        let mut g = self.0.lock().unwrap();
        *g = Some(d);
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

use std::sync::atomic::Ordering;
#[gpui::test]
fn move_cut(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a"]);
    let a = u.pane();
    u.keys("ctrl-x");
    assert!(u.notice().contains("請先選取"));
    u.keys("home");
    u.press("ctrl-x", true);
    assert!(!u.board.available());
    u.keys("shift-f10");
    u.click("context-action-6");
    assert!(clipboard::paste(u.board.as_ref()).unwrap().1);
    assert!(a.read_with(u.cx, |p, _| p.is_cut(0)));
    let b = u.tab("");
    assert!(b.read_with(u.cx, |p, _| p.is_cut(0)));
    u.keys("shift-f10 escape");
    assert!(u.board.available());
    u.keys("escape");
    assert!(!u.board.available());
    assert!(!a.read_with(u.cx, |p, _| p.is_cut(0)));
    u.keys("home ctrl-x");
    clipboard::put(u.board.as_ref(), &[u.root.join("other")]).unwrap();
    assert!(!b.read_with(u.cx, |p, _| p.is_cut(0)));
    u.keys("escape");
    assert_eq!(
        clipboard::get(u.board.as_ref()).unwrap(),
        [u.root.join("other")]
    );
    u.keys("ctrl-x ctrl-v");
    u.wait(false);
    assert!(u.notice().contains("已在此資料夾"), "{}", u.notice());
    assert!(!u.notice().contains("已移動") && !u.notice().contains("複製"));
    assert!(u.board.available());
    assert_eq!(fs::read(u.root.join("a")).unwrap(), b"original");
}
#[gpui::test]
fn move_tabs(cx: &mut TestAppContext) {
    let mut u = open(cx, &["from/sub/inner/", "from/sub/inner/a", "to/"]);
    let parent = u.tab("from");
    u.keys("home ctrl-x");
    let child = u.tab("from/sub/inner");
    let dest = u.tab("to");
    u.keys("shift-f10");
    u.click("context-action-5");
    u.wait(false);
    // 沒有連接回收筒也能移回。同一磁碟不提回收筒空間，也不列出零項。
    assert_eq!(u.notice(), "已移動 1 項。可按 Ctrl+Z 嘗試復原。");
    assert!(!u.board.available());
    assert_eq!(parent.read_with(u.cx, |p, _| p.listing().row_count()), 0);
    assert_eq!(
        child.read_with(u.cx, |p, _| p.location().clone()),
        Location::Folder(u.root.join("from"))
    );
    assert_eq!(
        dest.read_with(u.cx, |p, _| p.selected_path()),
        Some(u.root.join("to/sub"))
    );
    u.keys("ctrl-z");
    u.wait(false);
    assert!(u.root.join("from/sub/inner/a").exists(), "{}", u.notice());
    assert_eq!(u.notice(), "已復原移動 1 項。");
    u.keys("ctrl-y");
    u.wait(false);
    assert_eq!(u.notice(), "已重做移動 1 項。");
    assert_eq!(
        fs::read(u.root.join("to/sub/inner/a")).unwrap(),
        b"original"
    );
}
#[gpui::test]
fn move_replace(cx: &mut TestAppContext) {
    let mut u = open(cx, &["from/", "from/a", "from/b", "a", "b"]);
    u.tab("from");
    u.keys("ctrl-a shift-f10");
    u.click("context-action-3");
    assert!(clipboard::paste(u.board.as_ref()).unwrap().1);
    u.tab("");
    for action in ["copy-cancel", "copy-skip", "copy-keep"] {
        u.keys("ctrl-v");
        u.wait(true);
        if action == "copy-keep" {
            clipboard::put(u.board.as_ref(), &[u.root.join("external")]).unwrap()
        }
        u.click("copy-all");
        u.click(action);
        u.wait(false);
        match action {
            "copy-cancel" => assert_eq!(u.notice(), "已取消。2 項未移動。"),
            "copy-skip" => assert_eq!(u.notice(), "已略過 2 個同名項目，例如『a』。"),
            _ => assert_eq!(u.notice(), "已移動 2 項。可按 Ctrl+Z 嘗試復原。"),
        }
        assert!(u.board.available());
    }
    assert_eq!(
        clipboard::get(u.board.as_ref()).unwrap(),
        [u.root.join("external")]
    );
    assert_eq!(u.pane().read_with(u.cx, |p, _| p.selection_count()), 2);
    for f in ["a", "a (2)", "b", "b (2)"] {
        assert_eq!(fs::read(u.root.join(f)).unwrap(), b"original")
    }
}
#[gpui::test]
fn move_search(cx: &mut TestAppContext) {
    let mut u = open(cx, &["hit/", "hit/hit.txt"]);
    u.click("scope");
    u.keys("ctrl-f");
    u.cx.simulate_input("hit");
    u.keys("enter ctrl-a ctrl-x ctrl-v");
    assert!(u.notice().contains("搜尋結果"));
    let (paths, moving, _) = clipboard::paste(u.board.as_ref()).unwrap();
    assert!(moving);
    assert_eq!(paths, [u.root.join("hit")]);
    u.keys("escape");
    assert!(u.board.available());
    u.keys("escape");
    assert!(!u.board.available());
}

#[gpui::test]
fn move_created_folder(cx: &mut TestAppContext) {
    let mut u = open(cx, &["from/", "to/"]);
    u.tab("from");
    u.keys("ctrl-shift-n escape home ctrl-x");
    let from = u.root.join("from/新增資料夾");
    let to = u.root.join("to/新增資料夾");
    assert!(from.is_dir());
    u.tab("to");
    u.keys("ctrl-v");
    u.wait(false);
    assert!(to.is_dir() && !from.exists());
    for (key, original, moved) in [
        ("ctrl-z", true, false),
        ("ctrl-z", false, false),
        ("ctrl-y", true, false),
        ("ctrl-y", false, true),
    ] {
        u.keys(key);
        u.wait(false);
        assert_eq!(from.is_dir(), original, "{}", u.notice());
        assert_eq!(to.is_dir(), moved, "{}", u.notice());
    }
}
