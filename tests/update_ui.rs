//! 以 GPUI 測試平台驅動更新流程與視窗。來源、偏好與網址開啟器全部替換，不連線也不開啟瀏覽器。

use std::{
    cell::Cell,
    cell::RefCell,
    collections::VecDeque,
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use folderhelm::{
    cli::{Launch, Location},
    ui::{
        self,
        browser::Browser,
        licenses::{Document, LicensesWindow},
        settings::{self, SettingsWindow},
        update::{self, Choice, Notice, Readiness, Stage, UpdateServices, UpdateWindow, Updater},
    },
    update::{
        CheckError, RELEASE_PAGE, ReleaseSource, Response, Version,
        download::{Cancellation, Progress},
        installed::NotInstalled,
        integration::{
            Edition, Failure, Leaving, Outcome, Package, Ready, Refusal, Report, Startup,
            UpdateBackend, WindowsUpdates,
        },
        preferences::{FilePreferences, PreferenceStore},
        state::Origin,
    },
};
use gpui::{
    AnyWindowHandle, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext, WindowHandle,
    px, size,
};

const AVAILABLE: &str = include_str!("fixtures/update/available.json");
const EMPTY_NOTES: &str = include_str!("fixtures/update/empty_notes.json");
const CURRENT: &str = include_str!("fixtures/update/current.json");
const V011: Version = Version::new(0, 1, 1);

type Reply = Result<Response, CheckError>;

fn json(body: &str) -> Reply {
    Ok(Response {
        status: 200,
        body: body.into(),
    })
}

/// 依序回覆；沒有預備回覆時視為多送了一次查詢。
struct Replies(Mutex<VecDeque<Reply>>);

impl ReleaseSource for Replies {
    fn latest(&self) -> Reply {
        let next = self.0.lock().unwrap().pop_front();
        next.expect("送出了多餘的查詢")
    }
}

/// 可切換成失敗的偏好。
#[derive(Default)]
struct Memory {
    skipped: Mutex<Option<Version>>,
    broken: Mutex<bool>,
}

impl PreferenceStore for Memory {
    fn skipped(&self) -> io::Result<Option<Version>> {
        Ok(*self.skipped.lock().unwrap())
    }

    fn set_skipped(&self, version: Option<Version>) -> io::Result<()> {
        if *self.broken.lock().unwrap() {
            return Err(io::Error::other("磁碟唯讀"));
        }
        *self.skipped.lock().unwrap() = version;
        Ok(())
    }
}

/// 一次更新在各階段的安排。
#[derive(Clone, Default)]
struct Plan {
    /// 在這個階段停住，直到測試放行；下載中也會因取消而繼續。
    pause: Option<&'static str>,
    /// 在這個階段失敗。
    fail: Option<&'static str>,
    /// 程式沒有結束，交接程序已放棄。
    abandoned: bool,
    /// 套件無法刪除。
    stuck: bool,
}

/// 無害的更新底層：只記下做過的事，不連線、不寫檔，也不啟動任何程式。
struct Fake {
    startups: Mutex<VecDeque<Startup>>,
    plans: Mutex<VecDeque<Plan>>,
    log: Arc<Mutex<Vec<String>>>,
    release: mpsc::Sender<()>,
    gate: Arc<Mutex<mpsc::Receiver<()>>>,
}

const LEFTOVER: &str = r"C:\樣本\套件.msi";

impl Fake {
    fn new(
        startups: impl IntoIterator<Item = Startup>,
        plans: impl IntoIterator<Item = Plan>,
    ) -> Arc<Self> {
        let (release, gate) = mpsc::channel();
        Arc::new(Self {
            startups: Mutex::new(startups.into_iter().collect()),
            plans: Mutex::new(plans.into_iter().collect()),
            log: Arc::default(),
            release,
            gate: Arc::new(Mutex::new(gate)),
        })
    }

    /// 可以自動更新的安裝版。
    fn installed(plans: impl IntoIterator<Item = Plan>) -> Arc<Self> {
        Self::new([known(Edition::Automatic)], plans)
    }

    fn portable() -> Arc<Self> {
        Self::new([known(Edition::Portable)], [])
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    fn count(&self, action: &str) -> usize {
        let log = self.log();
        log.iter().filter(|entry| entry.starts_with(action)).count()
    }

    fn resume(&self) {
        self.release.send(()).unwrap();
    }
}

fn known(edition: Edition) -> Startup {
    Startup::Known {
        edition,
        finished: None,
    }
}

impl UpdateBackend for Fake {
    fn startup(&self) -> Startup {
        let next = self.startups.lock().unwrap().pop_front();
        next.expect("多查了一次啟動狀態")
    }

    fn download(
        &self,
        chosen: Version,
        cancellation: &Cancellation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Box<dyn Package>, Failure> {
        let next = self.plans.lock().unwrap().pop_front();
        let work = Work {
            plan: next.expect("多下載了一次"),
            log: self.log.clone(),
            gate: self.gate.clone(),
        };
        work.note(format!("下載 {chosen}"));
        progress(Progress::CheckingManifest);
        for (step, received) in [0, 37, 37, 100].into_iter().enumerate() {
            progress(Progress::Downloading {
                received,
                total: 100,
            });
            if step == 2 && work.plan.pause == Some("下載") {
                work.wait(Some(cancellation));
            }
        }
        if cancellation.is_cancelled() {
            return Err(work.failure("已取消下載。"));
        }
        if work.plan.fail == Some("下載") {
            return Err(work.failure("更新清單的簽章不符。"));
        }
        progress(Progress::Verifying);
        Ok(Box::new(work))
    }
}

/// 同時代表套件、交接程序與提交後的等待。
struct Work {
    plan: Plan,
    log: Arc<Mutex<Vec<String>>>,
    gate: Arc<Mutex<mpsc::Receiver<()>>>,
}

impl Work {
    fn note(&self, text: impl Into<String>) {
        self.log.lock().unwrap().push(text.into());
    }

    fn wait(&self, cancellation: Option<&Cancellation>) {
        let gate = self.gate.lock().unwrap();
        while gate.recv_timeout(Duration::from_millis(2)).is_err() {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return;
            }
        }
    }

    fn failure(self, reason: &str) -> Failure {
        Failure {
            reason: reason.into(),
            leftover: Box::new(self).discard(),
        }
    }

    fn step(self: Box<Self>, name: &'static str) -> Result<Box<Self>, Refusal> {
        self.note(name);
        if self.plan.pause == Some(name) {
            self.wait(None);
        }
        match self.plan.fail == Some(name) {
            true => Err(self.refusal(&format!("{name}被拒絕。"))),
            false => Ok(self),
        }
    }

    fn refusal(self: Box<Self>, reason: &str) -> Refusal {
        Refusal {
            reason: reason.into(),
            package: self,
            leftover: None,
        }
    }
}

impl Package for Work {
    fn begin(self: Box<Self>, chosen: Version) -> Result<Box<dyn Ready>, Refusal> {
        self.note(format!("選定 {chosen}"));
        Ok(self.step("準備")?)
    }

    fn discard(self: Box<Self>) -> Option<PathBuf> {
        self.note("刪除套件");
        self.plan.stuck.then(|| LEFTOVER.into())
    }
}

impl Ready for Work {
    fn cancel(self: Box<Self>) -> (Box<dyn Package>, Option<PathBuf>) {
        self.note("取消交接");
        (self, None)
    }

    fn commit(self: Box<Self>) -> Result<Box<dyn Leaving>, Refusal> {
        Ok(self.step("提交")?)
    }
}

impl Leaving for Work {
    fn reclaim(self: Box<Self>) -> Result<Refusal, Box<dyn Leaving>> {
        match self.plan.abandoned {
            true => Ok(self.refusal("FolderHelm 沒有及時關閉，已停止更新。")),
            false => Err(self),
        }
    }
}

struct App {
    main: WindowHandle<Browser>,
    updater: Entity<Updater>,
    opened: Rc<RefCell<Vec<String>>>,
    /// 要求結束程式的次數；替身不會真的結束。
    quits: Rc<Cell<usize>>,
}

impl App {
    /// 每次呼叫都相當於重新啟動一次程式。
    fn start(
        replies: impl IntoIterator<Item = Reply>,
        preferences: Arc<dyn PreferenceStore>,
        backend: Option<Arc<Fake>>,
        cx: &mut TestAppContext,
    ) -> Self {
        let backend = backend.unwrap_or_else(Fake::portable);
        let startup = backend.startup();
        let app = Self::attach(replies, preferences, backend, cx);
        app.apply(startup, cx);
        app
    }

    fn apply(&self, startup: Startup, cx: &mut TestAppContext) {
        self.updater
            .update(cx, |updater, cx| updater.apply_startup(startup, cx));
        cx.run_until_parked();
    }

    /// 接上更新功能，但還不知道啟動狀態。
    fn attach(
        replies: impl IntoIterator<Item = Reply>,
        preferences: Arc<dyn PreferenceStore>,
        backend: Arc<Fake>,
        cx: &mut TestAppContext,
    ) -> Self {
        cx.executor().allow_parking();
        cx.update(ui::init);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update ui");
        fs::create_dir_all(&root).unwrap();
        let main = cx.open_window(size(px(1180.), px(760.)), |window, cx| {
            Browser::new(Location::Folder(root), window, cx)
        });
        let opened = Rc::new(RefCell::new(Vec::new()));
        let log = opened.clone();
        let quits = Rc::new(Cell::new(0));
        let count = quits.clone();
        let services = UpdateServices {
            current: Version::new(0, 1, 0),
            source: Arc::new(Replies(Mutex::new(replies.into_iter().collect()))),
            preferences,
            backend,
            open_page: Rc::new(move |url, _| log.borrow_mut().push(url.into())),
            quit: Rc::new(move |_| count.set(count.get() + 1)),
        };
        let updater = cx.update(|cx| update::attach(main, services, cx)).unwrap();
        cx.run_until_parked();
        Self {
            main,
            updater,
            opened,
            quits,
        }
    }

    fn stage(&self, cx: &mut TestAppContext) -> Option<Stage> {
        self.updater
            .read_with(cx, |updater, _| updater.stage().cloned())
    }

    /// 等更新執行緒走到指定的階段。
    fn wait_for(&self, reached: impl Fn(&Stage) -> bool, cx: &mut TestAppContext) {
        let started = Instant::now();
        loop {
            cx.run_until_parked();
            let stage = self.stage(cx);
            if stage.as_ref().is_some_and(&reached) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "停在 {stage:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wait_until_stopped(&self, cx: &mut TestAppContext) {
        self.wait_for(|stage| matches!(stage, Stage::Stopped(_)), cx);
    }

    fn wait_until_committed(&self, cx: &mut TestAppContext) {
        self.wait_for(|stage| *stage == Stage::Committed, cx);
    }

    /// 等到下載停在 37%。
    fn wait_for_download(&self, cx: &mut TestAppContext) {
        let halfway = Progress::Downloading {
            received: 37,
            total: 100,
        };
        self.wait_for(|stage| *stage == Stage::Downloading(halfway), cx);
    }

    /// 手動檢查後在更新視窗按下「立即更新」。
    fn install(&self, cx: &mut TestAppContext) -> WindowHandle<UpdateWindow> {
        self.check(Origin::Manual, cx);
        let prompt = self.prompt(cx).unwrap();
        click(prompt, "install", cx);
        prompt
    }

    fn check(&self, origin: Origin, cx: &mut TestAppContext) {
        self.updater
            .update(cx, |updater, cx| updater.check(origin, cx));
        cx.run_until_parked();
    }

    fn settings(&self, cx: &mut TestAppContext) -> WindowHandle<SettingsWindow> {
        cx.update(|cx| settings::open(&self.updater, cx));
        cx.run_until_parked();
        self.updater
            .read_with(cx, |updater, _| updater.settings_window())
            .unwrap()
    }

    /// 仍開著的提示視窗。
    fn prompt(&self, cx: &mut TestAppContext) -> Option<WindowHandle<UpdateWindow>> {
        let prompt = self
            .updater
            .read_with(cx, |updater, _| updater.prompt_window())?;
        cx.windows().contains(&prompt.into()).then_some(prompt)
    }

    fn status(&self, cx: &mut TestAppContext) -> String {
        let settings = self.settings(cx);
        settings
            .update(cx, |settings, _, cx| settings.status(cx).to_string())
            .unwrap()
    }
}

fn click(window: impl Into<AnyWindowHandle>, target: &'static str, cx: &mut TestAppContext) {
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(target)
        .unwrap_or_else(|| panic!("找不到 {target}"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn shows(
    window: impl Into<AnyWindowHandle>,
    target: &'static str,
    cx: &mut TestAppContext,
) -> bool {
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.debug_bounds(target).is_some()
}

fn notice(prompt: WindowHandle<UpdateWindow>, cx: &mut TestAppContext) -> String {
    let notice = prompt
        .update(cx, |prompt, _, cx| prompt.message(cx))
        .unwrap();
    notice.map(String::from).unwrap_or_default()
}

#[gpui::test]
fn skip_and_remind_follow_the_agreed_cycle(cx: &mut TestAppContext) {
    let folder: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update ui 偏好");
    let _ = fs::remove_dir_all(&folder);
    let preferences = || Arc::new(FilePreferences::in_folder(&folder));

    let app = App::start([json(AVAILABLE)], preferences(), None, cx);
    app.check(Origin::Automatic, cx);
    let prompt = app.prompt(cx).expect("首次應提示");
    click(prompt, "skip", cx);
    assert!(app.prompt(cx).is_none(), "儲存成功後應關閉");

    // 重新啟動後靜默，手動仍看得到，再選擇恢復提醒。
    let app = App::start([json(AVAILABLE), json(AVAILABLE)], preferences(), None, cx);
    app.check(Origin::Automatic, cx);
    assert!(app.prompt(cx).is_none());
    app.check(Origin::Manual, cx);
    click(app.prompt(cx).expect("手動應繞過略過"), "remind", cx);
    assert!(app.prompt(cx).is_none());

    let app = App::start([json(AVAILABLE)], preferences(), None, cx);
    app.check(Origin::Automatic, cx);
    click(app.prompt(cx).expect("應恢復提示"), "skip", cx);

    // 略過 v0.1.1 不影響 v0.2.0。
    let app = App::start([json(EMPTY_NOTES)], preferences(), None, cx);
    app.check(Origin::Automatic, cx);
    let prompt = app.prompt(cx).expect("更新一版應提示");
    let version = prompt.update(cx, |prompt, _, _| prompt.release().version);
    assert_eq!(version.unwrap(), Version::new(0, 2, 0));
}

#[gpui::test]
fn automatic_check_is_silent_without_news(cx: &mut TestAppContext) {
    let missing = Ok(Response {
        status: 404,
        body: Vec::new(),
    });
    for reply in [Err(CheckError::Offline), missing, json(CURRENT), json("{")] {
        let app = App::start([reply], Arc::new(Memory::default()), None, cx);
        let before = cx.windows().len();
        app.check(Origin::Automatic, cx);
        // 自動檢查只有一次；再要求也不會送出查詢。
        app.check(Origin::Automatic, cx);
        assert_eq!(cx.windows().len(), before);
        assert!(app.status(cx).contains("手動檢查"));
    }
}

#[gpui::test]
fn settings_reports_each_result_and_retries(cx: &mut TestAppContext) {
    let status = |status| {
        Ok(Response {
            status,
            body: Vec::new(),
        })
    };
    let replies = [
        Err(CheckError::Offline),
        status(404),
        status(403),
        json(CURRENT),
        json(AVAILABLE),
    ];
    let app = App::start(replies, Arc::new(Memory::default()), None, cx);
    let settings = app.settings(cx);
    for expected in [
        "無法連線",
        "查無正式發行",
        "暫時限制",
        "已是最新版本",
        "有新版本 v0.1.1",
    ] {
        click(settings, "check-update", cx);
        let status = app.status(cx);
        assert!(status.contains(expected), "{status}");
        assert_eq!(status.contains("最新版本"), expected == "已是最新版本");
    }
    // 關閉提示後可由設定再次查看，不需重新查詢。
    let prompt = app.prompt(cx).unwrap();
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("escape");
    assert!(app.prompt(cx).is_none());
    click(settings, "show-update", cx);
    assert!(app.prompt(cx).is_some());
}

#[gpui::test]
fn repeated_checks_send_one_request_and_one_window(cx: &mut TestAppContext) {
    let app = App::start(
        [json(AVAILABLE), json(EMPTY_NOTES)],
        Arc::new(Memory::default()),
        None,
        cx,
    );
    let settings = app.settings(cx);
    assert_eq!(app.settings(cx), settings, "設定視窗不得重複");
    app.updater.update(cx, |updater, cx| {
        for _ in 0..5 {
            updater.check(Origin::Manual, cx);
        }
    });
    cx.run_until_parked();
    let prompt = app.prompt(cx).unwrap();
    app.check(Origin::Manual, cx);
    assert_eq!(app.prompt(cx), Some(prompt), "沿用同一個視窗");
    assert_eq!(cx.windows().len(), 3);
    let notes = prompt.update(cx, |prompt, _, _| prompt.release().notes.clone());
    assert_eq!(notes.unwrap(), "");
}

#[gpui::test]
fn escape_neither_downloads_nor_skips(cx: &mut TestAppContext) {
    let memory = Arc::new(Memory::default());
    let app = App::start([json(AVAILABLE)], memory.clone(), None, cx);
    app.check(Origin::Automatic, cx);
    let prompt = app.prompt(cx).unwrap();
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("escape");
    assert!(app.prompt(cx).is_none());
    assert_eq!(memory.skipped().unwrap(), None);
    assert!(app.opened.borrow().is_empty());
}

#[gpui::test]
fn portable_download_opens_only_the_fixed_page(cx: &mut TestAppContext) {
    let app = App::start([json(AVAILABLE)], Arc::new(Memory::default()), None, cx);
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    assert!(!shows(prompt, "install", cx));
    // 點擊說明中的連結文字不會開啟任何網頁。
    click(prompt, "update-notes", cx);
    assert!(app.opened.borrow().is_empty());
    click(prompt, "download", cx);
    assert_eq!(*app.opened.borrow(), [RELEASE_PAGE]);
    assert_eq!(
        RELEASE_PAGE,
        "https://github.com/Racious/FolderHelm/releases/latest"
    );
    assert!(notice(prompt, cx).contains("已請系統開啟瀏覽器"));
}

#[gpui::test]
fn installer_receives_the_shown_version_once(cx: &mut TestAppContext) {
    let installer = Fake::installed([Plan::default()]);
    let app = App::start(
        [json(AVAILABLE)],
        Arc::new(Memory::default()),
        Some(installer.clone()),
        cx,
    );
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    assert!(!shows(prompt, "download", cx));
    assert_eq!(installer.count("下載"), 0, "未經同意就下載");
    click(prompt, "install", cx);
    click(prompt, "install", cx);
    app.wait_until_committed(cx);
    click(prompt, "install", cx);
    assert_eq!(
        installer.log(),
        ["下載 0.1.1", "選定 0.1.1", "準備", "提交"]
    );
    assert_eq!(app.quits.get(), 1);
    assert!(app.opened.borrow().is_empty());
}

#[gpui::test]
fn failed_choices_stay_visible(cx: &mut TestAppContext) {
    let memory = Arc::new(Memory::default());
    let app = App::start([json(AVAILABLE)], memory.clone(), None, cx);
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();

    *memory.broken.lock().unwrap() = true;
    click(prompt, "skip", cx);
    assert!(notice(prompt, cx).contains("無法確認已略過"));
    *memory.skipped.lock().unwrap() = Some(V011);
    click(prompt, "remind", cx);
    assert!(notice(prompt, cx).contains("無法確認已恢復提醒"));
    assert!(app.prompt(cx).is_some());

    *memory.broken.lock().unwrap() = false;
    click(prompt, "remind", cx);
    assert!(app.prompt(cx).is_none());
    assert_eq!(memory.skipped().unwrap(), None);
}

fn licenses(cx: &mut TestAppContext) -> Vec<WindowHandle<LicensesWindow>> {
    let windows = cx.windows().into_iter();
    windows.filter_map(|window| window.downcast()).collect()
}

/// 指定的一行是否完整出現在全文範圍內。
fn reads(window: WindowHandle<LicensesWindow>, line: usize, cx: &mut TestAppContext) -> bool {
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    let area = cx.debug_bounds("license-text").unwrap();
    let line = cx.debug_bounds(format!("license-line-{line}").leak());
    line.is_some_and(|line| line.top() >= area.top() && line.bottom() <= area.bottom())
}

#[gpui::test]
fn licenses_are_readable_from_settings(cx: &mut TestAppContext) {
    // 沒有預備任何回覆：若有連線查詢即失敗。
    let app = App::start([], Arc::new(Memory::default()), None, cx);
    let settings = app.settings(cx);
    assert!(licenses(cx).is_empty(), "開啟前不應建立視窗");
    click(settings, "show-licenses", cx);
    click(settings, "show-licenses", cx);
    let [window] = licenses(cx)[..] else {
        panic!("應只有一個授權視窗");
    };
    let document = |cx: &mut TestAppContext| {
        window
            .update(cx, |licenses, _, _| licenses.document())
            .unwrap()
    };
    assert_eq!(document(cx), Document::Project);
    let last = Document::Project.text().lines().count() - 1;
    assert!(reads(window, 0, cx));
    press(window, "end", cx);
    assert!(reads(window, last, cx));

    click(window, "show-third-party", cx);
    assert_eq!(document(cx), Document::ThirdParty);
    let last = Document::ThirdParty.text().lines().count() - 1;
    assert!(last > 5000);
    assert!(reads(window, 0, cx) && !reads(window, last, cx));
    // 切換後不必移動焦點就能捲動。
    press(window, "end", cx);
    assert!(reads(window, last, cx));
    // 由結尾往回翻頁不會跳回開頭。
    press(window, "pageup", cx);
    assert!(!reads(window, last, cx) && !reads(window, 0, cx));
    press(window, "pagedown", cx);
    assert!(reads(window, last, cx));
    press(window, "home", cx);
    assert!(reads(window, 0, cx));

    // 只排版附近的內容，不處理整份全文。
    assert!(!shows(window, "license-line-5000", cx));

    // 關閉後可以重新開啟，不影響設定與重新檢查更新。
    VisualTestContext::from_window(window.into(), cx).simulate_keystrokes("escape");
    assert!(licenses(cx).is_empty());
    assert_eq!(app.settings(cx), settings);
    click(settings, "show-licenses", cx);
    assert_eq!(licenses(cx).len(), 1);
    click(licenses(cx)[0], "close-licenses", cx);
    assert!(licenses(cx).is_empty());
}

#[gpui::test]
fn every_license_line_can_be_reached_by_paging(cx: &mut TestAppContext) {
    let app = App::start([], Arc::new(Memory::default()), None, cx);
    click(app.settings(cx), "show-licenses", cx);
    let window = licenses(cx)[0];
    click(window, "show-third-party", cx);
    let mut seen = 0;
    let last = Document::ThirdParty.text().lines().count();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    // 每一頁都接續上一頁，中間沒有遺漏。
    while seen < last {
        let area = cx.debug_bounds("license-text").unwrap();
        let before = seen;
        while seen < last
            && cx
                .debug_bounds(format!("license-line-{seen}").leak())
                .is_some_and(|line| line.top() < area.bottom() && line.bottom() > area.top())
        {
            seen += 1;
        }
        assert!(seen > before, "第 {before} 行之後中斷");
        cx.simulate_keystrokes("pagedown");
    }
}

#[gpui::test]
fn licenses_fit_the_smallest_window_and_close_with_the_main_window(cx: &mut TestAppContext) {
    let app = App::start([json(AVAILABLE)], Arc::new(Memory::default()), None, cx);
    let settings = app.settings(cx);
    click(settings, "show-licenses", cx);
    let window = licenses(cx)[0];
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(400.), px(320.)));
    visual.run_until_parked();
    for target in [
        "license-text",
        "show-project-license",
        "show-third-party",
        "close-licenses",
    ] {
        let bounds = visual.debug_bounds(target).unwrap();
        let inside = bounds.left() >= px(0.)
            && bounds.right() <= px(400.)
            && bounds.top() >= px(0.)
            && bounds.bottom() <= px(320.);
        assert!(inside, "{target}：{bounds:?}");
    }
    let area = visual.debug_bounds("license-text").unwrap();
    assert!(area.size.height >= px(60.));
    visual.simulate_keystrokes("end");
    let last = Document::Project.text().lines().count() - 1;
    assert!(reads(window, last, cx));

    // 開著授權資訊時仍可檢查更新；設定關閉後可以繼續閱讀。
    click(settings, "check-update", cx);
    assert!(app.status(cx).contains("有新版本 v0.1.1"));
    settings
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(licenses(cx).len(), 1);

    app.main
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 0);
}

#[gpui::test]
fn closing_windows_during_a_check_is_safe(cx: &mut TestAppContext) {
    // 設定視窗先關閉，結果仍會送達。
    let app = App::start([json(AVAILABLE)], Arc::new(Memory::default()), None, cx);
    let settings = app.settings(cx);
    app.updater
        .update(cx, |updater, cx| updater.check(Origin::Manual, cx));
    settings
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert!(app.prompt(cx).is_some());

    // 主視窗關閉時，附屬視窗一併關閉。
    app.settings(cx);
    app.main
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 0);

    // 檢查途中關閉主視窗，之後不得再出現提示。
    let app = App::start([json(AVAILABLE)], Arc::new(Memory::default()), None, cx);
    app.updater
        .update(cx, |updater, cx| updater.check(Origin::Manual, cx));
    app.main
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 0);
}

#[gpui::test]
fn keyboard_reaches_every_control_at_the_smallest_size(cx: &mut TestAppContext) {
    let app = App::start([json(AVAILABLE)], Arc::new(Memory::default()), None, cx);

    // 由主視窗以快捷鍵進入設定，再以 Enter 檢查。
    let mut main = VisualTestContext::from_window(app.main.into(), cx);
    main.simulate_keystrokes("ctrl-,");
    let settings = app
        .updater
        .read_with(cx, |updater, _| updater.settings_window())
        .expect("快捷鍵應開啟設定");
    press(settings, "enter", cx);

    let prompt = app.prompt(cx).unwrap();
    let mut window = VisualTestContext::from_window(prompt.into(), cx);
    window.simulate_resize(size(px(440.), px(400.)));
    window.run_until_parked();
    for target in ["update-notes", "skip", "remind", "download"] {
        let bounds = window.debug_bounds(target).unwrap();
        assert!(
            bounds.left() >= px(0.) && bounds.right() <= px(440.),
            "{target}"
        );
        assert!(
            bounds.top() >= px(0.) && bounds.bottom() <= px(400.),
            "{target}"
        );
    }
    assert!(window.debug_bounds("update-notes").unwrap().size.height >= px(60.));

    // 說明 → 略過 → 再提醒 → 前往下載。
    window.simulate_keystrokes("tab tab tab");
    press(prompt, "enter", cx);
    assert_eq!(*app.opened.borrow(), [RELEASE_PAGE]);

    // 主視窗的清單焦點不受影響。
    let focused = app.main.update(cx, |browser, window, cx| {
        browser.focus_handle(cx).is_focused(window)
    });
    assert!(focused.unwrap());
}

/// 按下並放開；按鈕在放開時才觸發。
fn press(window: impl Into<AnyWindowHandle>, key: &str, cx: &mut TestAppContext) {
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let keystroke = gpui::Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

#[test]
fn only_plain_browsing_checks_for_updates() {
    let folder = || Location::Folder(PathBuf::from("C:\\"));
    let browse = |location, measure| ui::offers_updates(&Launch::Browse { location, measure });
    assert!(browse(folder(), false));
    assert!(!browse(folder(), true));
    assert!(!browse(Location::Demo, false));
    assert!(!browse(Location::Demo, true));
    assert!(!ui::offers_updates(&Launch::Probe("C:\\".into())));
}

fn close(window: impl Into<AnyWindowHandle>, cx: &mut TestAppContext) {
    close_now(window, cx);
    cx.run_until_parked();
}

#[gpui::test]
fn accepted_install_is_not_sent_again_from_another_window(cx: &mut TestAppContext) {
    let installer = Fake::installed([Plan {
        pause: Some("下載"),
        ..Plan::default()
    }]);
    let reworded = AVAILABLE.replace("本次更新", "改寫後的說明");
    let app = App::start(
        [json(AVAILABLE), json(AVAILABLE), json(&reworded)],
        Arc::new(Memory::default()),
        Some(installer.clone()),
        cx,
    );
    let settings = app.settings(cx);
    click(settings, "check-update", cx);
    click(app.prompt(cx).unwrap(), "install", cx);
    app.wait_for_download(cx);

    // 關閉視窗後重新查詢。
    close(app.prompt(cx).unwrap(), cx);
    click(settings, "check-update", cx);
    click(app.prompt(cx).unwrap(), "install", cx);
    assert_eq!(installer.count("下載"), 1, "重新查詢後重送");

    // Esc 關閉後由設定查看。
    let prompt = app.prompt(cx).unwrap();
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("escape");
    click(settings, "show-update", cx);
    click(app.prompt(cx).unwrap(), "install", cx);
    assert_eq!(installer.count("下載"), 1, "查看更新內容後重送");

    // 同一版的說明改寫，沿用開著的視窗。
    click(settings, "check-update", cx);
    let prompt = app.prompt(cx).unwrap();
    let notes = prompt.update(cx, |prompt, _, _| prompt.release().notes.clone());
    assert!(notes.unwrap().contains("改寫後的說明"));
    click(prompt, "install", cx);
    installer.resume();
    app.wait_until_committed(cx);
    assert_eq!(
        installer.log(),
        ["下載 0.1.1", "選定 0.1.1", "準備", "提交"]
    );
}

/// 開啟中且只分享讀取權，使偏好檔無法被取代。
fn lock(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    let share_read = 1;
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .share_mode(share_read)
        .open(path)
        .unwrap()
}

#[gpui::test]
fn failed_skip_never_promises_what_the_next_start_does(cx: &mut TestAppContext) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update ui 略過失敗");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    // 沒有舊值、已略過同一版、已略過另一版。
    for (name, old) in [
        ("無舊值", None),
        ("同版", Some(V011)),
        ("他版", Some(Version::new(0, 2, 0))),
    ] {
        let folder = root.join(name);
        let store = || Arc::new(FilePreferences::in_folder(&folder));
        let file = folder.join("update.json");
        let before = old.map(|old| {
            store().set_skipped(Some(old)).unwrap();
            fs::read(&file).unwrap()
        });
        let blocker = match old {
            Some(_) => lock(&file),
            // 設定資料夾的位置被檔案佔用。
            None => fs::File::create(&folder).unwrap(),
        };

        let app = App::start([json(AVAILABLE)], store(), None, cx);
        app.check(Origin::Manual, cx);
        let prompt = app.prompt(cx).unwrap();
        click(prompt, "skip", cx);
        let same = old == Some(V011);
        assert_eq!(app.prompt(cx).is_none(), same, "{name}");
        if !same {
            let notice = notice(prompt, cx);
            assert!(notice.contains("可能仍會提示"), "{name}：{notice}");
        }
        assert_eq!(before, fs::read(&file).ok(), "{name}：舊偏好被改動");

        // 下次啟動的實際結果。
        let app = App::start([json(AVAILABLE)], store(), None, cx);
        app.check(Origin::Automatic, cx);
        assert_eq!(app.prompt(cx).is_none(), same, "{name}");
        drop(blocker);
    }
}

#[gpui::test]
fn refused_install_can_be_retried(cx: &mut TestAppContext) {
    let refuses = Plan {
        fail: Some("準備"),
        ..Plan::default()
    };
    let installer = Fake::installed([refuses, Plan::default()]);
    let app = App::start(
        [json(AVAILABLE)],
        Arc::new(Memory::default()),
        Some(installer.clone()),
        cx,
    );
    let requested = |cx: &mut TestAppContext| {
        app.updater
            .read_with(cx, |updater, _| updater.requested_install())
    };
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    click(prompt, "install", cx);
    app.wait_until_stopped(cx);
    assert!(notice(prompt, cx).contains("準備被拒絕"));
    assert_eq!(requested(cx), None);
    assert_eq!(app.quits.get(), 0);
    for _ in 0..3 {
        click(prompt, "install", cx);
    }
    app.wait_until_committed(cx);
    assert_eq!(installer.count("下載"), 2);
    assert_eq!(requested(cx), Some(V011));
    assert!(!notice(prompt, cx).contains("拒絕"));
}

#[gpui::test]
fn choices_from_different_windows_are_saved_one_at_a_time(cx: &mut TestAppContext) {
    let memory = Arc::new(Memory::default());
    let app = App::start([json(AVAILABLE)], memory.clone(), None, cx);
    app.check(Origin::Manual, cx);
    let save = |choice, cx: &mut TestAppContext| {
        app.updater
            .update(cx, |updater, cx| updater.save_choice(choice, V011, cx))
    };
    // 前一個視窗送出選擇後關閉，寫入尚未完成。
    let first = save(Choice::Skip, cx).unwrap();
    close_now(app.prompt(cx).unwrap(), cx);
    assert!(save(Choice::RemindLater, cx).is_none(), "兩次選擇同時寫檔");
    first.detach();
    cx.run_until_parked();
    assert_eq!(memory.skipped().unwrap(), Some(V011));

    // 寫完後，重開的視窗可以改變選擇。
    app.updater
        .update(cx, |updater, cx| updater.show_available(true, cx));
    cx.run_until_parked();
    click(app.prompt(cx).unwrap(), "remind", cx);
    assert_eq!(memory.skipped().unwrap(), None);
}

/// 關閉視窗，但不讓背景工作前進。
fn close_now(window: impl Into<AnyWindowHandle>, cx: &mut TestAppContext) {
    let window = window.into();
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
}

// ---- 更新與安裝交接 ----

fn start_installed(
    replies: impl IntoIterator<Item = Reply>,
    plans: impl IntoIterator<Item = Plan>,
    cx: &mut TestAppContext,
) -> (App, Arc<Fake>) {
    let fake = Fake::installed(plans);
    let app = App::start(replies, Arc::new(Memory::default()), Some(fake.clone()), cx);
    (app, fake)
}

fn pause(at: &'static str) -> Plan {
    Plan {
        pause: Some(at),
        ..Plan::default()
    }
}

#[gpui::test]
fn every_failure_is_cleaned_up_and_can_be_retried(cx: &mut TestAppContext) {
    for (step, reason, steps) in [
        ("下載", "簽章不符", vec!["下載 0.1.1", "刪除套件"]),
        (
            "準備",
            "準備被拒絕",
            vec!["下載 0.1.1", "選定 0.1.1", "準備", "刪除套件"],
        ),
        (
            "提交",
            "提交被拒絕",
            vec!["下載 0.1.1", "選定 0.1.1", "準備", "提交", "刪除套件"],
        ),
    ] {
        let fails = Plan {
            fail: Some(step),
            stuck: true,
            ..Plan::default()
        };
        let (app, fake) = start_installed([json(AVAILABLE)], [fails, Plan::default()], cx);
        let prompt = app.install(cx);
        app.wait_until_stopped(cx);
        assert_eq!(fake.log(), steps);
        assert_eq!(app.quits.get(), 0, "{step}失敗卻結束程式");
        let message = notice(prompt, cx);
        assert!(
            message.contains(reason) && message.contains(LEFTOVER),
            "{message}"
        );
        assert!(message.contains("沒有安裝更新"), "{message}");

        click(prompt, "install", cx);
        app.wait_until_committed(cx);
        assert_eq!(app.quits.get(), 1);
        assert!(!notice(prompt, cx).contains("更新完成"), "提交不等於完成");
    }
}

#[gpui::test]
fn cancelling_before_commit_never_installs(cx: &mut TestAppContext) {
    for (step, steps) in [
        ("下載", vec!["下載 0.1.1", "刪除套件"]),
        (
            "準備",
            vec!["下載 0.1.1", "選定 0.1.1", "準備", "取消交接", "刪除套件"],
        ),
    ] {
        let (app, fake) = start_installed([json(AVAILABLE)], [pause(step), Plan::default()], cx);
        let prompt = app.install(cx);
        match step {
            "下載" => app.wait_for_download(cx),
            _ => app.wait_for(|stage| *stage == Stage::Preparing, cx),
        }
        click(prompt, "cancel-install", cx);
        if step == "準備" {
            // 清理完成前不能開始另一次。
            assert_eq!(app.stage(cx), Some(Stage::Cancelling));
            assert!(!shows(prompt, "cancel-install", cx));
            click(prompt, "install", cx);
            fake.resume();
        }
        app.wait_until_stopped(cx);
        assert_eq!(fake.log(), steps);
        assert_eq!(app.quits.get(), 0);
        assert!(notice(prompt, cx).contains("已取消更新"));

        click(prompt, "install", cx);
        app.wait_until_committed(cx);
        assert_eq!(fake.count("提交"), 1);
    }
}

#[gpui::test]
fn commit_is_the_last_moment_to_cancel(cx: &mut TestAppContext) {
    let (app, fake) = start_installed([json(AVAILABLE)], [pause("提交")], cx);
    let prompt = app.install(cx);
    app.wait_for(|stage| *stage == Stage::Committing, cx);
    assert!(!shows(prompt, "cancel-install", cx));
    app.updater
        .update(cx, |updater, cx| updater.cancel_install(cx));
    assert_eq!(app.stage(cx), Some(Stage::Committing));
    assert_eq!(app.quits.get(), 0, "確認之前就結束程式");
    fake.resume();
    app.wait_until_committed(cx);
    assert_eq!(app.quits.get(), 1);
    assert_eq!(fake.count("取消交接"), 0);
}

#[gpui::test]
fn closed_window_never_leads_to_a_sudden_exit(cx: &mut TestAppContext) {
    // 第一次在寬限時間內取消，第二次等到時間結束。
    for cancel in [true, false] {
        let (app, fake) = start_installed([json(AVAILABLE)], [pause("下載")], cx);
        close(app.install(cx), cx);
        app.wait_for_download(cx);
        let settings = app.settings(cx);
        let status = settings
            .update(cx, |settings, _, cx| settings.install_status(cx).unwrap())
            .unwrap();
        assert!(status.contains("37%"), "{status}");

        fake.resume();
        app.wait_for(|stage| *stage == Stage::Leaving, cx);
        let prompt = app.prompt(cx).expect("結束前應重新顯示視窗");
        assert!(notice(prompt, cx).contains("仍可取消"));
        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert_eq!((fake.count("提交"), app.quits.get()), (0, 0));
        if cancel {
            click(prompt, "cancel-install", cx);
            app.wait_until_stopped(cx);
        }
        cx.executor().advance_clock(Duration::from_secs(2));
        if !cancel {
            app.wait_until_committed(cx);
        }
        cx.run_until_parked();
        let expected = usize::from(!cancel);
        assert_eq!((fake.count("提交"), app.quits.get()), (expected, expected));
    }
}

#[gpui::test]
fn failure_after_closing_the_window_is_still_shown(cx: &mut TestAppContext) {
    let fails = Plan {
        fail: Some("準備"),
        ..pause("下載")
    };
    let (app, fake) = start_installed([json(AVAILABLE)], [fails], cx);
    close(app.install(cx), cx);
    app.wait_for_download(cx);
    fake.resume();
    app.wait_until_stopped(cx);
    let prompt = app.prompt(cx).expect("失敗應重新顯示");
    assert!(notice(prompt, cx).contains("準備被拒絕"));
    assert_eq!(cx.windows().len(), 2);
}

#[gpui::test]
fn closing_the_main_window_cancels_and_waits_for_cleanup(cx: &mut TestAppContext) {
    let (app, fake) = start_installed([json(AVAILABLE)], [pause("準備")], cx);
    app.install(cx);
    app.settings(cx);
    app.wait_for(|stage| *stage == Stage::Preparing, cx);
    close(app.main, cx);
    assert_eq!(cx.windows().len(), 0);
    assert_eq!(app.quits.get(), 0, "清理完成前就結束程式");
    fake.resume();
    app.wait_until_stopped(cx);
    assert_eq!(app.quits.get(), 1);
    assert_eq!(fake.count("提交"), 0);
    assert_eq!(fake.count("刪除套件"), 1);
    assert_eq!(cx.windows().len(), 0);

    // 已放行提交時不能反悔，照常結束。
    let (app, fake) = start_installed([json(AVAILABLE)], [pause("提交")], cx);
    app.install(cx);
    app.wait_for(|stage| *stage == Stage::Committing, cx);
    close(app.main, cx);
    assert_eq!(app.quits.get(), 0);
    fake.resume();
    app.wait_until_committed(cx);
    assert_eq!((fake.count("提交"), app.quits.get()), (1, 1));
}

#[gpui::test]
fn update_is_reclaimed_when_the_program_does_not_exit(cx: &mut TestAppContext) {
    let abandoned = Plan {
        abandoned: true,
        ..Plan::default()
    };
    let (app, fake) = start_installed([json(AVAILABLE)], [abandoned, Plan::default()], cx);
    let prompt = app.install(cx);
    app.wait_until_stopped(cx);
    assert_eq!(app.quits.get(), 1, "只要求結束一次");
    assert_eq!(fake.count("刪除套件"), 1);
    assert!(notice(prompt, cx).contains("沒有及時關閉"));
    click(prompt, "install", cx);
    app.wait_until_committed(cx);
    assert_eq!(fake.count("提交"), 2);
}

#[gpui::test]
fn checking_again_does_not_change_the_chosen_version(cx: &mut TestAppContext) {
    let replies = [json(AVAILABLE), json(EMPTY_NOTES), Err(CheckError::Offline)];
    let (app, fake) = start_installed(replies, [pause("下載")], cx);
    app.install(cx);
    app.wait_for_download(cx);
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    let shown = prompt.update(cx, |prompt, _, _| prompt.release().version);
    assert_eq!(shown.unwrap(), Version::new(0, 2, 0));
    assert!(
        notice(prompt, cx).contains("v0.1.1"),
        "應標明正在安裝的版本"
    );
    click(prompt, "install", cx);

    // 檢查失敗後，關閉的視窗仍能由設定重新開啟並看到進度。
    app.check(Origin::Manual, cx);
    close(prompt, cx);
    click(app.settings(cx), "show-update", cx);
    assert!(notice(app.prompt(cx).unwrap(), cx).contains("37%"));

    fake.resume();
    app.wait_until_committed(cx);
    assert_eq!(fake.log(), ["下載 0.1.1", "選定 0.1.1", "準備", "提交"]);
}

#[gpui::test]
fn withdrawn_release_cannot_be_installed(cx: &mut TestAppContext) {
    let (app, fake) = start_installed([json(AVAILABLE), json(CURRENT)], [], cx);
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    app.check(Origin::Manual, cx);
    click(prompt, "install", cx);
    assert!(notice(prompt, cx).contains("重新檢查"));
    assert_eq!(fake.count("下載"), 0);
}

#[gpui::test]
fn withdrawn_release_stays_blocked_when_a_check_fails(cx: &mut TestAppContext) {
    let replies = [
        json(AVAILABLE),
        json(CURRENT),
        Err(CheckError::Offline),
        json(AVAILABLE),
    ];
    let (app, fake) = start_installed(replies, [Plan::default()], cx);
    app.check(Origin::Manual, cx);
    let prompt = app.prompt(cx).unwrap();
    app.check(Origin::Manual, cx);
    app.check(Origin::Manual, cx);
    click(prompt, "install", cx);
    if app.stage(cx).is_some() {
        app.wait_until_committed(cx);
    }
    assert_eq!((fake.count("下載"), fake.count("提交")), (0, 0));
    assert_eq!(app.quits.get(), 0);

    // 重新發布並再次確認後恢復。
    app.check(Origin::Manual, cx);
    click(prompt, "install", cx);
    app.wait_until_committed(cx);
    assert_eq!((fake.count("下載"), fake.count("提交")), (1, 1));
}

#[gpui::test]
fn only_the_latest_confirmed_version_can_be_installed(cx: &mut TestAppContext) {
    let replies = [
        json(AVAILABLE),
        Err(CheckError::Offline),
        json(AVAILABLE),
        json(EMPTY_NOTES),
        Err(CheckError::Offline),
    ];
    let (app, fake) = start_installed(replies, [], cx);
    let allowed = |version, cx: &mut TestAppContext| {
        app.updater
            .read_with(cx, |updater, _| updater.blocked(version).is_none())
    };
    assert!(!allowed(V011, cx), "還沒檢查過");
    app.check(Origin::Manual, cx);
    assert!(allowed(V011, cx));
    let prompt = app.prompt(cx).unwrap();
    let old = prompt
        .update(cx, |prompt, _, _| prompt.release().clone())
        .unwrap();
    // 不經按鈕，直接要求安裝舊提示的版本。
    let refused = |cx: &mut TestAppContext| {
        let old = old.clone();
        app.updater
            .update(cx, |updater, cx| updater.install(old, cx))
            .is_err()
    };

    // 檢查途中。
    app.updater
        .update(cx, |updater, cx| updater.check(Origin::Manual, cx));
    assert!(!allowed(V011, cx) && refused(cx));
    assert!(notice(prompt, cx).contains("正在檢查"));
    // 檢查失敗，說明隨之更新。
    cx.run_until_parked();
    assert!(!allowed(V011, cx) && refused(cx));
    click(prompt, "install", cx);
    let message = notice(prompt, cx);
    assert!(
        message.contains("重新檢查") && !message.contains("正在檢查"),
        "{message}"
    );
    // 再次確認後恢復，不留下先前的說明。
    app.check(Origin::Manual, cx);
    assert!(allowed(V011, cx));
    assert_eq!(notice(prompt, cx), "");

    // 換成更新的版本後，舊版失效；之後檢查失敗，兩版都不能安裝。
    let v020 = Version::new(0, 2, 0);
    app.check(Origin::Manual, cx);
    assert!(!allowed(V011, cx) && allowed(v020, cx) && refused(cx));
    app.check(Origin::Manual, cx);
    assert!(!allowed(V011, cx) && !allowed(v020, cx) && refused(cx));
    click(prompt, "install", cx);
    assert!(fake.log().is_empty());
}

#[gpui::test]
fn stopped_update_does_not_bring_back_an_old_prompt(cx: &mut TestAppContext) {
    let fails = || Plan {
        fail: Some("下載"),
        ..Plan::default()
    };
    // 已撤回或查詢失敗時，不重新開啟舊版的提示。
    for reply in [json(CURRENT), Err(CheckError::Offline)] {
        let (app, _fake) = start_installed([json(AVAILABLE), reply], [fails()], cx);
        let prompt = app.install(cx);
        app.wait_until_stopped(cx);
        close(prompt, cx);
        app.check(Origin::Manual, cx);
        assert!(app.prompt(cx).is_none());
    }
    // 已換成新版的提示，不會退回舊版。
    let replies = [json(AVAILABLE), json(EMPTY_NOTES), Err(CheckError::Offline)];
    let (app, _fake) = start_installed(replies, [fails()], cx);
    let prompt = app.install(cx);
    app.wait_until_stopped(cx);
    app.check(Origin::Manual, cx);
    app.check(Origin::Manual, cx);
    let shown = prompt.update(cx, |prompt, _, _| prompt.release().version);
    assert_eq!(shown.unwrap(), Version::new(0, 2, 0));
}

#[gpui::test]
fn preferences_are_not_written_during_an_update(cx: &mut TestAppContext) {
    let (app, fake) = start_installed([json(AVAILABLE)], [pause("下載")], cx);
    let prompt = app.install(cx);
    app.wait_for_download(cx);
    assert!(!shows(prompt, "skip", cx) && !shows(prompt, "remind", cx));
    let saving = app.updater.update(cx, |updater, cx| {
        updater.save_choice(Choice::Skip, V011, cx)
    });
    assert!(saving.is_none());
    fake.resume();
    app.wait_until_committed(cx);
}

#[gpui::test]
fn only_a_verified_installation_can_update_itself(cx: &mut TestAppContext) {
    let unknown = || Startup::Unknown("結果無法讀取".into());
    let editions = [
        Some(known(Edition::Portable)),
        Some(known(Edition::Untrusted)),
        Some(known(Edition::Unverified(NotInstalled::WrongProduct))),
        Some(unknown()),
        // 還沒查到結果。
        None,
    ];
    for startup in editions {
        let name = format!("{startup:?}");
        let fake = Fake::new([], []);
        let memory = Arc::new(Memory::default());
        let app = App::attach([json(AVAILABLE)], memory, fake.clone(), cx);
        if let Some(startup) = startup {
            app.apply(startup, cx);
        }
        app.check(Origin::Manual, cx);
        let prompt = app.prompt(cx).unwrap();
        assert!(!shows(prompt, "install", cx), "{name}");
        let release = prompt
            .update(cx, |prompt, _, _| prompt.release().clone())
            .unwrap();
        let refused = app
            .updater
            .update(cx, |updater, cx| updater.install(release, cx));
        assert!(refused.is_err(), "{name}");
        click(prompt, "download", cx);
        assert_eq!(*app.opened.borrow(), [RELEASE_PAGE], "{name}");
        assert!(fake.log().is_empty(), "{name}");
    }
}

#[gpui::test]
fn long_failure_keeps_every_control_visible(cx: &mut TestAppContext) {
    let fails = Plan {
        fail: Some("提交"),
        stuck: true,
        ..Plan::default()
    };
    let (app, _fake) = start_installed([json(AVAILABLE)], [fails], cx);
    let prompt = app.install(cx);
    app.wait_until_stopped(cx);
    let check = |window: AnyWindowHandle, width, height, targets: &[&'static str], cx: &mut _| {
        let mut window = VisualTestContext::from_window(window, cx);
        window.simulate_resize(size(px(width), px(height)));
        window.run_until_parked();
        for target in targets {
            let bounds = window.debug_bounds(target).unwrap();
            let inside = bounds.left() >= px(0.)
                && bounds.right() <= px(width)
                && bounds.top() >= px(0.)
                && bounds.bottom() <= px(height);
            assert!(inside, "{target}：{bounds:?}");
        }
    };
    let prompt_targets = ["update-notes", "update-notice", "skip", "remind", "install"];
    check(prompt.into(), 440., 400., &prompt_targets, cx);

    let settings = app.settings(cx);
    let targets = [
        "install-status",
        "show-update",
        "check-update",
        "show-licenses",
    ];
    check(settings.into(), 400., 320., &targets, cx);
    // 無法確認狀態時，按鈕最多。
    let memory = Arc::new(Memory::default());
    let app = App::attach([json(AVAILABLE)], memory, Fake::new([], []), cx);
    app.apply(Startup::Unknown("無法讀取更新結果的紀錄。".repeat(8)), cx);
    app.check(Origin::Manual, cx);
    let settings = app.settings(cx);
    let targets = [
        "install-status",
        "show-update",
        "confirm-status",
        "check-update",
        "show-licenses",
    ];
    check(settings.into(), 400., 320., &targets, cx);
    let notice = app
        .updater
        .read_with(cx, |updater, _| updater.notice_window())
        .unwrap();
    let targets = ["notice-text", "query-again", "close-notice"];
    check(notice.into(), 400., 220., &targets, cx);
}

#[gpui::test]
fn escape_still_works_when_the_focused_button_disappears(cx: &mut TestAppContext) {
    let (app, fake) = start_installed([json(AVAILABLE)], [pause("下載")], cx);
    let prompt = app.install(cx);
    app.wait_for_download(cx);
    // 說明 → 取消更新。
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("tab");
    fake.resume();
    app.wait_until_committed(cx);
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("escape");
    assert!(app.prompt(cx).is_none());

    // 同一個位置按下 Enter 就是取消。
    let (app, _fake) = start_installed([json(AVAILABLE)], [pause("下載")], cx);
    let prompt = app.install(cx);
    app.wait_for_download(cx);
    VisualTestContext::from_window(prompt.into(), cx).simulate_keystrokes("tab");
    press(prompt, "enter", cx);
    app.wait_until_stopped(cx);
    assert!(notice(prompt, cx).contains("已取消更新"));
}

// ---- 啟動狀態與結果通知 ----

fn finished(outcome: Outcome) -> Startup {
    Startup::Known {
        edition: Edition::Automatic,
        finished: Some(Report {
            from: "0.1.0".into(),
            to: "0.1.1".into(),
            outcome,
            reopened: None,
            leftover: Vec::new(),
        }),
    }
}

/// 以正式的啟動流程開啟，回傳要求結束的次數與主視窗開啟的次數。
fn launch(fake: Arc<Fake>, cx: &mut TestAppContext) -> (Rc<Cell<usize>>, Rc<Cell<usize>>) {
    launch_with(fake, None, cx)
}

/// `slow` 是查詢要花的時間與結果；沒有時由替身立即回答。
fn launch_with(
    fake: Arc<Fake>,
    slow: Option<(Duration, Startup)>,
    cx: &mut TestAppContext,
) -> (Rc<Cell<usize>>, Rc<Cell<usize>>) {
    cx.executor().allow_parking();
    cx.update(ui::init);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update ui");
    fs::create_dir_all(&root).unwrap();
    let (quits, opens) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (quit, open) = (quits.clone(), opens.clone());
    let services = UpdateServices {
        current: Version::new(0, 1, 0),
        source: Arc::new(Replies(Mutex::new([json(AVAILABLE)].into()))),
        preferences: Arc::new(Memory::default()),
        backend: fake,
        open_page: Rc::new(|_, _| {}),
        quit: Rc::new(move |_| quit.set(quit.get() + 1)),
    };
    cx.update(|cx| {
        let open = move |cx: &mut gpui::App| {
            open.set(open.get() + 1);
            ui::open_window("測試", size(px(1180.), px(760.)), cx, |window, cx| {
                gpui::AppContext::new(cx, |cx| Browser::new(Location::Folder(root), window, cx))
            })
        };
        match slow {
            None => update::start(services, open, cx),
            Some((delay, startup)) => {
                let timer = cx.background_executor().timer(delay);
                let query = cx.background_executor().spawn(async move {
                    timer.await;
                    startup
                });
                update::start_after(query, services, open, cx);
            }
        }
    });
    cx.run_until_parked();
    (quits, opens)
}

#[gpui::test]
fn starting_during_an_update_exits_without_a_window(cx: &mut TestAppContext) {
    let (quits, opens) = launch(Fake::new([Startup::InProgress], []), cx);
    assert_eq!((quits.get(), opens.get()), (1, 0));
    assert_eq!(cx.windows().len(), 0);

    for startup in [
        known(Edition::Portable),
        finished(Outcome::Installed),
        Startup::Unknown("結果無法讀取".into()),
    ] {
        let before = cx.windows().len();
        let windows = if matches!(&startup, Startup::Known { finished: None, .. }) {
            1
        } else {
            2
        };
        let (quits, opens) = launch(Fake::new([startup], []), cx);
        assert_eq!((quits.get(), opens.get()), (0, 1));
        assert_eq!(cx.windows().len() - before, windows);
    }
}

/// 啟動後經過 `seconds` 秒。
fn wait_seconds(seconds: u64, cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(seconds));
    cx.run_until_parked();
}

#[gpui::test]
fn slow_startup_never_opens_the_browser_early(cx: &mut TestAppContext) {
    let late = Some((Duration::from_secs(12), Startup::InProgress));
    let (quits, opens) = launch_with(Fake::new([], []), late, cx);
    wait_seconds(9, cx);
    assert_eq!((opens.get(), quits.get()), (0, 0), "第 9 秒");
    wait_seconds(4, cx);
    assert_eq!((opens.get(), quits.get()), (0, 1), "第 13 秒");
    wait_seconds(60, cx);
    assert_eq!((opens.get(), quits.get()), (0, 1), "之後");
}

#[gpui::test]
fn slow_startup_shows_a_waiting_window_until_the_result(cx: &mut TestAppContext) {
    for (startup, windows) in [
        (known(Edition::Automatic), 1),
        (finished(Outcome::Installed), 2),
        (Startup::Unknown("結果無法讀取".into()), 2),
    ] {
        let before = cx.windows();
        let late = Some((Duration::from_secs(12), startup));
        let (quits, opens) = launch_with(Fake::new([], []), late, cx);
        wait_seconds(7, cx);
        assert_eq!(cx.windows().len(), before.len(), "正常等待不顯示視窗");
        wait_seconds(2, cx);
        let waiting = added(&before, cx);
        assert_eq!((waiting.len(), opens.get()), (1, 0));
        assert!(shows(waiting[0], "waiting-text", cx));
        wait_seconds(4, cx);
        let after = added(&before, cx);
        assert_eq!((after.len(), opens.get(), quits.get()), (windows, 1, 0));
        assert!(!after.contains(&waiting[0]), "等待視窗應關閉");
        wait_seconds(60, cx);
        assert_eq!((added(&before, cx).len(), opens.get()), (windows, 1));
    }
}

#[gpui::test]
fn closing_the_waiting_window_ends_the_program(cx: &mut TestAppContext) {
    for by_keyboard in [true, false] {
        for startup in [Startup::InProgress, finished(Outcome::Installed)] {
            let before = cx.windows();
            let late = Some((Duration::from_secs(12), startup));
            let (quits, opens) = launch_with(Fake::new([], []), late, cx);
            wait_seconds(9, cx);
            let waiting = added(&before, cx)[0];
            if by_keyboard {
                VisualTestContext::from_window(waiting, cx).simulate_keystrokes("escape");
            } else {
                click(waiting, "close-waiting", cx);
            }
            cx.run_until_parked();
            assert_eq!((opens.get(), quits.get()), (0, 1));
            wait_seconds(60, cx);
            assert_eq!((opens.get(), quits.get()), (0, 1), "關閉後又有動作");
            assert_eq!(added(&before, cx).len(), 0);
        }
    }
}

/// `before` 之後開啟、而且仍開著的視窗。
fn added(before: &[AnyWindowHandle], cx: &mut TestAppContext) -> Vec<AnyWindowHandle> {
    let mut windows = cx.windows();
    windows.retain(|window| !before.contains(window));
    windows
}

fn notice_text(app: &App, cx: &mut TestAppContext) -> Option<(String, String)> {
    let window = app
        .updater
        .read_with(cx, |updater, _| updater.notice_window())?;
    let text = window.update(cx, |notice, _, cx| notice.text(cx)).unwrap();
    Some((text.0.into(), text.1.into()))
}

#[gpui::test]
fn each_outcome_is_reported_once_and_before_the_prompt(cx: &mut TestAppContext) {
    let not_started = Outcome::NotStarted {
        reason: "安裝內容\u{202E}已變更".into(),
    };
    for (outcome, title, text) in [
        (Outcome::Installed, "更新完成", "更新完成"),
        (Outcome::RestartRequired, "需要重新開機", "需要重新開機"),
        (Outcome::RestartStarted, "需要重新開機", "已要求重新開機"),
        (Outcome::Cancelled, "更新已取消", "更新已取消"),
        (Outcome::Busy, "更新沒有完成", "另一項安裝"),
        (Outcome::Failed { code: 1603 }, "更新沒有完成", "1603"),
        (Outcome::Unconfirmed, "無法確認更新結果", "無法確認"),
        (not_started, "更新沒有完成", "安裝內容已變更"),
        (Outcome::Unknown, "無法確認更新結果", "更新中斷"),
    ] {
        let done = outcome == Outcome::Installed;
        let fake = Fake::new([], []);
        let memory = Arc::new(Memory::default());
        let app = App::attach([json(AVAILABLE), json(AVAILABLE)], memory, fake.clone(), cx);
        // 自動檢查先完成，仍要等啟動狀態與結果通知。
        app.check(Origin::Automatic, cx);
        assert!(app.prompt(cx).is_none(), "搶在啟動狀態之前");
        app.apply(finished(outcome), cx);
        assert!(app.prompt(cx).is_none(), "搶在結果通知之前");
        let shown = notice_text(&app, cx).unwrap();
        assert_eq!(shown.0, title);
        assert!(
            shown.1.contains(text) && shown.1.contains("v0.1.1"),
            "{shown:?}"
        );
        assert_eq!(shown.0.contains("更新完成"), done);
        assert_eq!(shown.1.contains("更新完成"), done);

        // 其他視窗不重複通知。
        let settings = app.settings(cx);
        let repeated = settings
            .update(cx, |settings, _, cx| settings.install_status(cx))
            .unwrap();
        assert_eq!(repeated, None);

        let window = app
            .updater
            .read_with(cx, |updater, _| updater.notice_window())
            .unwrap();
        VisualTestContext::from_window(window.into(), cx).simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(notice_text(&app, cx).is_none());
        let prompt = app.prompt(cx).expect("通知關閉後才提示新版");
        close(prompt, cx);
        app.check(Origin::Manual, cx);
        assert!(notice_text(&app, cx).is_none(), "結果重複出現");
        assert!(fake.log().is_empty(), "結果紀錄引發了更新");
    }
}

#[gpui::test]
fn unknown_state_blocks_updates_until_confirmed(cx: &mut TestAppContext) {
    let unknown = || Startup::Unknown("結果無法讀取".into());
    let fake = Fake::new([unknown(), known(Edition::Automatic)], [Plan::default()]);
    let memory = Arc::new(Memory::default());
    let app = App::attach([json(AVAILABLE)], memory, fake.clone(), cx);
    app.apply(unknown(), cx);
    let (title, text) = notice_text(&app, cx).unwrap();
    assert_eq!(title, "無法確認更新狀態");
    assert!(text.contains("結果無法讀取"));
    let window = app
        .updater
        .read_with(cx, |updater, _| updater.notice_window())
        .unwrap();
    click(window, "query-again", cx);
    assert!(notice_text(&app, cx).is_some(), "仍無法確認，應保留說明");

    // 關閉說明後，仍可由設定重新確認。
    close(window, cx);
    let settings = app.settings(cx);
    click(settings, "confirm-status", cx);
    let readiness = app
        .updater
        .read_with(cx, |updater, _| updater.readiness().clone());
    assert_eq!(readiness, Readiness::Known(Edition::Automatic));
    assert!(notice_text(&app, cx).is_none());
    assert_eq!(app.quits.get(), 0);
    app.install(cx);
    app.wait_until_committed(cx);
}

#[gpui::test]
fn confirming_again_reports_what_was_found(cx: &mut TestAppContext) {
    let unknown = || Startup::Unknown("結果無法讀取".into());
    let retry = |found, cx: &mut TestAppContext| {
        let memory = Arc::new(Memory::default());
        let app = App::attach([], memory, Fake::new([found], []), cx);
        app.apply(unknown(), cx);
        let window = app
            .updater
            .read_with(cx, |updater, _| updater.notice_window())
            .unwrap();
        click(window, "query-again", cx);
        app
    };
    // 沒有更新：說明自行關閉。
    let app = retry(known(Edition::Portable), cx);
    assert!(notice_text(&app, cx).is_none());
    // 有結果：同一個視窗改為顯示結果。
    let app = retry(finished(Outcome::Cancelled), cx);
    assert_eq!(notice_text(&app, cx).unwrap().0, "更新已取消");
    let notice = app
        .updater
        .read_with(cx, |updater, _| updater.notice().cloned());
    assert!(matches!(notice, Some(Notice::Finished(_))));
    // 更新正在進行：結束程式，而且不能自動更新。
    let app = retry(Startup::InProgress, cx);
    assert_eq!(app.quits.get(), 1);
    app.updater.read_with(cx, |updater, _| {
        assert!(matches!(updater.readiness(), Readiness::Unknown(_)))
    });
}

/// 正式的底層在這台電腦上只會判為免安裝版，而且因為更新尚未開放，在連線前就停止。
#[test]
fn production_wiring_is_closed_by_default() {
    let services = UpdateServices::production();
    assert_eq!(services.current, Version::current());
    assert_eq!(services.backend.startup(), known(Edition::Portable));
    assert_eq!(WindowsUpdates.startup(), known(Edition::Portable));
    let mut steps = 0;
    let result = services
        .backend
        .download(V011, &Cancellation::default(), &mut |_| steps += 1);
    let failure = result.err().expect("更新尚未開放卻取得套件");
    assert!(
        failure
            .reason
            .contains("更新尚未開放（視同沒有內建更新公鑰）"),
        "{}",
        failure.reason
    );
    assert_eq!((failure.leftover, steps), (None, 0));
}
