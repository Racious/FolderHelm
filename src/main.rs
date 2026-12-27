#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use folderhelm::{cli, ui, update::install};
use gpui::App;

fn main() {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // 更新時由主程式啟動的副本；不開啟視窗，做完就結束。
    if let Some(code) = install::run_if_handoff(&arguments) {
        std::process::exit(code);
    }
    let launch = match cli::parse(arguments) {
        Ok(launch) => launch,
        Err(message) => {
            eprintln!("{message}\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    gpui_platform::application().run(move |cx: &mut App| {
        ui::init(cx);
        if let Err(error) = ui::launch(launch, cx) {
            eprintln!("無法開啟視窗：{error:#}");
            std::process::exit(1);
        }
        cx.activate(true);
    });
}
