#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use folderhelm::{cli, ui};
use gpui::App;

fn main() {
    let launch = match cli::parse(std::env::args_os().skip(1)) {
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
