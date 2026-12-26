//! GPUI 介面。

pub mod browser;
pub mod measure;
pub mod probe;
pub mod text_input;
pub mod theme;

use gpui::{
    App, AppContext, Bounds, Entity, Pixels, Render, Size, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};

use crate::cli::Launch;

pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    browser::bind_keys(cx);
}

pub fn open_window<V: 'static + Render>(
    title: &str,
    window_size: Size<Pixels>,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> anyhow::Result<WindowHandle<V>> {
    let bounds = Bounds::centered(None, window_size, cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(720.), px(420.))),
            titlebar: Some(TitlebarOptions {
                title: Some(title.to_owned().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        build,
    )
}

pub fn launch(launch: Launch, cx: &mut App) -> anyhow::Result<()> {
    match launch {
        Launch::Browse { location, measure } => {
            let window = open_window("FolderHelm", size(px(1180.), px(760.)), cx, |window, cx| {
                cx.new(|cx| browser::Browser::new(location, window, cx))
            })?;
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
