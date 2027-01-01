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
        let start = std::time::Instant::now();
        loop {
            self.cx.run_until_parked();
            if !self.b.read_with(self.cx, |b, _| b.file_busy()) {
                assert!(!dialog, "{}", self.notice());
                break;
            }
            if dialog && self.cx.debug_bounds("copy-keep").is_some() {
                break;
            }
            assert!(start.elapsed().as_secs() < 8, "{}", self.notice());
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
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
struct Board(std::sync::Mutex<Option<Data>>);
impl Clipboard for Board {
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
        *self.0.lock().unwrap() = Some(d);
        Ok(())
    }
}
#[gpui::test]
fn paste_and_refresh(cx: &mut TestAppContext) {
    let mut u = open(cx, &["a.txt"]);
    u.keys("ctrl-c");
    assert!(u.notice().contains("請先選取"));
    assert!(!u.board.available());
    let first = u.pane();
    u.keys("home");
    u.press("ctrl-c", true);
    assert!(!u.board.available());
    u.keys("shift-f10");
    u.click("context-action-5");
    assert_eq!(
        clipboard::get(u.board.as_ref()).unwrap(),
        [u.root.join("a.txt")]
    );
    fs::write(u.root.join("a.txt"), "latest").unwrap();
    let second = u.tab("");
    u.press("ctrl-v", true);
    assert!(!u.b.read_with(u.cx, |b, _| b.file_busy()));
    u.keys("shift-f10");
    u.click("context-action-5");
    u.wait(false);
    let p = u.root.join("a - 複製.txt");
    assert_eq!(fs::read_to_string(&p).unwrap(), "latest");
    assert_eq!(second.read_with(u.cx, |p, _| p.selected_path()), Some(p));
    assert_eq!(first.read_with(u.cx, |p, _| p.listing().row_count()), 2);
    assert!(u.notice().contains("Ctrl+Z"));
    assert!(u.notice().contains("無法用 Ctrl+Z 復原"));
    u.keys("ctrl-z");
    assert!(u.notice().contains("回收筒"));
}
/// 對照 README 的時間與權限說明。
#[gpui::test]
fn copied_times_and_permissions(cx: &mut TestAppContext) {
    use std::{os::windows::fs::FileTimesExt, time::Duration};
    let mut u = open(cx, &["from/", "from/d/", "from/d/x", "from/f", "to/"]);
    let from = u.root.join("from");
    let old = std::time::SystemTime::now() - Duration::from_secs(86_400 * 30);
    let names = ["d/x", "d", "f"];
    for name in names {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .write(true)
            .custom_flags(0x0200_0000)
            .open(from.join(name))
            .unwrap();
        let times = fs::FileTimes::new().set_modified(old).set_created(old);
        file.set_times(times).unwrap();
    }
    // 直接授權的項目沒有繼承標記 (I)，繼承而來的才有。
    let direct = |path: PathBuf, args: &[&str]| {
        let out = std::process::Command::new("icacls")
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines().any(|l| l.contains(":(") && !l.contains("(I)"))
    };
    for name in ["f", "d"] {
        direct(from.join(name), &["/grant", "*S-1-1-0:(R)"]);
        assert!(direct(from.join(name), &[]));
    }
    u.tab("from");
    u.keys("ctrl-a ctrl-c");
    u.tab("to");
    u.keys("ctrl-v");
    u.wait(false);
    for name in names {
        let meta = fs::metadata(u.root.join("to").join(name)).unwrap();
        let kept = [meta.modified().unwrap(), meta.created().unwrap()].map(|t| t == old);
        assert_eq!(kept, [!meta.is_dir(), false], "{name}");
        assert!(!direct(u.root.join("to").join(name), &[]), "{name}");
    }
}
#[gpui::test]
fn decisions(cx: &mut TestAppContext) {
    let mut u = open(cx, &["from/", "from/a", "from/b", "a", "b"]);
    u.tab("from");
    u.keys("ctrl-a shift-f10");
    u.click("context-action-2");
    assert_eq!(clipboard::get(u.board.as_ref()).unwrap().len(), 2);
    u.tab("");
    u.keys("ctrl-v");
    u.wait(true);
    u.keys("enter");
    u.wait(false);
    assert!(u.notice().contains("取消"));
    u.keys("ctrl-v");
    u.wait(true);
    u.click("copy-all");
    u.click("copy-skip");
    u.wait(false);
    assert!(!u.root.join("a - 複製").exists());
    u.keys("ctrl-v");
    u.wait(true);
    u.click("copy-all");
    u.click("copy-keep");
    u.wait(false);
    assert_eq!(u.pane().read_with(u.cx, |p, _| p.selection_count()), 2);
    for f in ["a", "b", "a - 複製", "b - 複製"] {
        assert_eq!(fs::read_to_string(u.root.join(f)).unwrap(), "original")
    }
}
#[gpui::test]
fn focus_and_search(cx: &mut TestAppContext) {
    let mut u = open(cx, &["hit/", "hit/hit.txt"]);
    u.keys("home f2 ctrl-c ctrl-v escape");
    assert!(!u.board.available());
    u.click("scope");
    u.keys("ctrl-f");
    u.cx.simulate_input("hit");
    u.keys("enter ctrl-a ctrl-c");
    assert_eq!(
        clipboard::get(u.board.as_ref()).unwrap(),
        [u.root.join("hit")]
    );
    u.keys("ctrl-v");
    assert!(u.notice().contains("搜尋結果"));
}

#[gpui::test]
fn conflict_keeps_tabs_and_blocks_background(cx: &mut TestAppContext) {
    let mut u = open(cx, &["src/", "src/x", "x"]);
    u.tab("src");
    u.keys("home ctrl-c");
    u.tab("");
    let bounds = u.cx.debug_bounds("tab-0").unwrap();
    let area = u.cx.debug_bounds("new-tab").unwrap();
    u.keys("ctrl-v");
    u.wait(true);
    for key in [
        "ctrl-t",
        "ctrl-w",
        "ctrl-tab",
        "ctrl-shift-tab",
        "ctrl-l",
        "ctrl-f",
    ] {
        u.keys(key);
        assert_eq!(
            u.b.read_with(u.cx, |b, _| (b.tab_count(), b.active_tab())),
            (3, 2)
        );
        assert_eq!(u.cx.debug_bounds("tab-0"), Some(bounds));
        assert_eq!(u.cx.debug_bounds("new-tab"), Some(area));
        assert!(u.cx.debug_bounds("copy-cancel").is_some());
    }
    u.click("tab-0");
    u.click("new-tab");
    assert_eq!(
        u.b.read_with(u.cx, |b, _| (b.tab_count(), b.active_tab())),
        (3, 2)
    );
    u.keys("escape");
    u.wait(false);
    assert_eq!(u.cx.debug_bounds("tab-0"), Some(bounds));
    assert_eq!(fs::read(u.root.join("x")).unwrap(), b"original");
}
