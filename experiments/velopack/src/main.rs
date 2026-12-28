//! 用法：
//!   folderhelm-velopack.exe [--demo-100k] [--measure]
//!   folderhelm-velopack.exe --smoke [--feed <資料夾>]
//!
//! 只開啟既有的示範畫面，因此不會觸發正式的更新檢查。`--smoke` 依序印出啟動步驟後結束，不開視窗；
//! 加上 `--feed` 時，另從本機的發行清單檢查更新。

use std::{ffi::OsString, path::PathBuf, process::exit};

use folderhelm::{
    cli::{Launch, Location},
    ui,
};
use folderhelm_velopack::{check, startup};
use gpui::App;
use velopack::{UpdateManager, sources::FileSource};

#[derive(Default)]
struct Options {
    smoke: bool,
    measure: bool,
    feed: Option<PathBuf>,
}

fn parse(arguments: impl IntoIterator<Item = OsString>) -> Option<Options> {
    let mut options = Options::default();
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        match argument.to_str()? {
            "--demo-100k" => {}
            "--smoke" => options.smoke = true,
            "--measure" => options.measure = true,
            "--feed" => options.feed = Some(arguments.next()?.into()),
            _ => return None,
        }
    }
    let valid = options.smoke || options.feed.is_none();
    valid.then_some(options)
}

fn main() {
    let started = startup();
    let Some(options) = parse(std::env::args_os().skip(1)) else {
        eprintln!("不認得的參數（Velopack 啟動流程：{started}）");
        exit(2);
    };
    if options.smoke {
        println!("1 Velopack 啟動流程：{started}");
        report(options.feed.unwrap_or_default());
    }
    gpui_platform::application().run(move |cx: &mut App| {
        if options.smoke {
            println!("3 GPUI 已啟動，視窗數：{}", cx.windows().len());
            cx.quit();
            return;
        }
        ui::init(cx);
        let launch = Launch::Browse {
            location: Location::Demo,
            measure: options.measure,
        };
        if let Err(error) = ui::launch(launch, cx) {
            eprintln!("無法開啟視窗：{error:#}");
            exit(1);
        }
        cx.activate(true);
    });
}

fn report(feed: PathBuf) {
    match UpdateManager::new(FileSource::new(feed), None, None) {
        Ok(manager) => {
            let (id, version) = (manager.get_app_id(), manager.get_current_version());
            println!("2 已安裝：{id} {version}，檢查結果：{:?}", check(&manager));
        }
        Err(error) => println!("2 沒有安裝：{error}"),
    }
}
