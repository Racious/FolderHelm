//! 開啟真實視窗，供人工檢視更新流程。發行資料來自固定檔案，偏好存於 `target/tmp`，
//! 「前往下載」只印出網址。沒有指定 `--open-window` 時立即結束，不影響一般測試。
//!
//! 用法：`cargo test --test update_window -- --open-window <available|slow|error|current|installer|failure|finished|unknown|starting|busy>`
//!
//! `installer` 與 `failure` 模擬安裝版的更新過程，只印出步驟，不連線也不安裝。

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    thread,
    time::Duration,
};

use folderhelm::{
    cli::Location,
    ui::{
        self,
        browser::Browser,
        update::{self, UpdateServices},
    },
    update::{
        CheckError, ReleaseSource, Response, Version,
        download::{Cancellation, Progress},
        integration::{
            Edition, Failure, Leaving, Outcome, Package, Ready, Refusal, Report, Startup,
            UpdateBackend,
        },
        preferences::FilePreferences,
    },
};
use gpui::{App, AppContext, px, size};

struct Fixture(String);

impl ReleaseSource for Fixture {
    fn latest(&self) -> Result<Response, CheckError> {
        println!("查詢發行資料（{}）", self.0);
        let body = match self.0.as_str() {
            "error" => return Err(CheckError::Offline),
            "slow" => {
                std::thread::sleep(Duration::from_secs(30));
                return Err(CheckError::Offline);
            }
            "current" => include_str!("fixtures/update/current.json"),
            _ => include_str!("fixtures/update/available.json"),
        };
        Ok(Response {
            status: 200,
            body: body.into(),
        })
    }
}

/// 模擬的更新底層，只印出步驟。
struct Simulated(String);

impl UpdateBackend for Simulated {
    fn startup(&self) -> Startup {
        if matches!(self.0.as_str(), "starting" | "busy") {
            println!("模擬較久的啟動查詢");
            thread::sleep(Duration::from_secs(12));
            println!("查詢完成");
        }
        let finished = (self.0 == "finished").then(|| Report {
            from: "0.0.9".into(),
            to: "0.1.0".into(),
            outcome: Outcome::Installed,
            reopened: Some("0.1.0".into()),
            leftover: vec![r"C:\樣本\FolderHelm\updates\folderhelm-update-0001.exe".into()],
        });
        let edition = match self.0.as_str() {
            "installer" | "failure" | "finished" => Edition::Automatic,
            "busy" => return Startup::InProgress,
            "unknown" => return Startup::Unknown("模擬的查詢失敗。".into()),
            _ => Edition::Portable,
        };
        Startup::Known { edition, finished }
    }

    fn download(
        &self,
        chosen: Version,
        cancellation: &Cancellation,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Box<dyn Package>, Failure> {
        println!("模擬下載 v{chosen}");
        let failure = |reason: &str| Failure {
            reason: reason.into(),
            leftover: None,
        };
        progress(Progress::CheckingManifest);
        for received in 0..=100 {
            thread::sleep(Duration::from_millis(80));
            if cancellation.is_cancelled() {
                return Err(failure("已取消下載。"));
            }
            progress(Progress::Downloading {
                received,
                total: 100,
            });
        }
        match self.0.as_str() {
            "failure" => Err(failure("更新清單的簽章不符，內容可能遭到更動。")),
            _ => Ok(Box::new(Simulated(self.0.clone()))),
        }
    }
}

impl Package for Simulated {
    fn begin(self: Box<Self>, chosen: Version) -> Result<Box<dyn Ready>, Refusal> {
        println!("模擬準備安裝 v{chosen}");
        thread::sleep(Duration::from_secs(1));
        Ok(self)
    }

    fn discard(self: Box<Self>) -> Option<PathBuf> {
        println!("模擬刪除套件");
        None
    }
}

impl Ready for Simulated {
    fn cancel(self: Box<Self>) -> (Box<dyn Package>, Option<PathBuf>) {
        println!("模擬取消交接");
        (self, None)
    }

    fn commit(self: Box<Self>) -> Result<Box<dyn Leaving>, Refusal> {
        println!("模擬提交，程式即將結束");
        Ok(self)
    }
}

impl Leaving for Simulated {
    fn reclaim(self: Box<Self>) -> Result<Refusal, Box<dyn Leaving>> {
        Err(self)
    }
}

fn main() {
    let mut args = std::env::args().skip_while(|arg| arg != "--open-window");
    if args.next().is_none() {
        return;
    }
    let mode = args.next().unwrap_or_else(|| "available".into());
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("update window");
    let folder = root.join("樣本");
    std::fs::create_dir_all(&folder).expect("建立樣本資料夾");
    std::fs::write(folder.join("說明.txt"), b"fixture").expect("建立樣本檔案");

    gpui_platform::application().run(move |cx| {
        ui::init(cx);
        let title = "FolderHelm 更新測試";
        let services = UpdateServices {
            current: Version::new(0, 1, 0),
            backend: Arc::new(Simulated(mode.clone())),
            source: Arc::new(Fixture(mode)),
            preferences: Arc::new(FilePreferences::in_folder(root.join("偏好"))),
            open_page: Rc::new(|url, _| println!("要求開啟網頁：{url}")),
            quit: Rc::new(|cx| cx.quit()),
        };
        let open = move |cx: &mut App| {
            ui::open_window(title, size(px(1180.), px(760.)), cx, |window, cx| {
                cx.new(|cx| Browser::new(Location::Folder(folder), window, cx))
            })
        };
        update::start(services, open, cx);
    });
}
