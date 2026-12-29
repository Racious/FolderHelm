//! GPUI 介面。

pub mod browser;
pub mod licenses;
pub mod measure;
pub mod probe;
pub mod settings;
pub mod text_input;
pub mod theme;
pub mod update;
mod window_icon;

use gpui::{
    App, AppContext, Bounds, Entity, Pixels, Render, Size, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};

use crate::{
    cli::{Launch, Location},
    open,
    update::cleanup,
};

pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    browser::bind_keys(cx);
    update::bind_keys(cx);
}

pub fn open_window<V: 'static + Render>(
    title: &str,
    window_size: Size<Pixels>,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<WindowHandle<V>> {
    open_window_with(
        title,
        window_size,
        size(px(720.), px(420.)),
        true,
        cx,
        build,
    )
}

/// `focus` 為假時，視窗會顯示但不搶走目前的輸入焦點。
pub fn open_window_with<V: 'static + Render>(
    title: &str,
    window_size: Size<Pixels>,
    min_size: Size<Pixels>,
    focus: bool,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<WindowHandle<V>> {
    let bounds = Bounds::centered(None, window_size, cx);
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(min_size),
            focus,
            titlebar: Some(TitlebarOptions {
                title: Some(title.to_owned().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let view = build(window, cx);
            window_icon::follow_scale(&view, window, cx);
            view
        },
    )?;
    window_icon::apply();
    Ok(opened)
}

/// 只有一般瀏覽提供更新；示範、量測與探測模式都不連線，也不查詢更新狀態。
pub fn offers_updates(launch: &Launch) -> bool {
    matches!(
        launch,
        Launch::Browse {
            location: Location::Folder(_),
            measure: false,
        }
    )
}

fn open_browser(
    location: Location,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<browser::Browser>> {
    open_window("FolderHelm", size(px(1180.), px(760.)), cx, |window, cx| {
        cx.new(|cx| browser::Browser::new(location, window, cx))
    })
}

pub fn launch(launch: Launch, cx: &mut App) -> anyhow::Result<()> {
    let offers_updates = offers_updates(&launch);
    match launch {
        // 更新進行中不能開啟視窗，因此先查詢狀態。
        Launch::Browse { location, .. } if offers_updates => {
            update::start(
                update::UpdateServices::production(),
                |cx| {
                    let window = open_browser(location, cx)?;
                    // 唯一接上系統的位置；示範、量測、探測模式與測試都不會開啟檔案。
                    window.update(cx, |browser, _, cx| browser.set_opener(open::system(), cx))?;
                    // 已領取上一次的結果，也確認沒有更新正在進行。在背景執行，不等待。
                    cleanup::start();
                    Ok(window)
                },
                cx,
            );
        }
        Launch::Browse { location, measure } => {
            let window = open_browser(location, cx)?;
            if measure {
                measure::start(window, cx);
            }
        }
        Launch::Probe(folder) => {
            open_window(
                "FolderHelm 平台探測",
                size(px(860.), px(680.)),
                cx,
                |window, cx| cx.new(|cx| probe::Probe::new(folder, window, cx)),
            )?;
        }
    }
    Ok(())
}
