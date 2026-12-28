#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use folderhelm::{cli, ui, update::install};
use gpui::App;

fn main() {
    #[cfg(feature = "acceptance")]
    let restarted = std::env::var_os("VELOPACK_RESTART").is_some();
    folderhelm::update::pack::startup();
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(feature = "acceptance")]
    if arguments
        .first()
        .is_some_and(|a| a.to_string_lossy().starts_with("--fh-"))
    {
        std::process::exit(
            if folderhelm::update::pack::acceptance::run(&arguments, restarted).is_ok() {
                0
            } else {
                3
            },
        );
    }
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
