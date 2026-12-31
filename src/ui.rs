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
    WindowHandle, WindowOptions, point, px, size,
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

/// 標題列與邊框另外加在內容之外，上下、左右各分一半。
/// 100% 縮放時最大，為 16×39；比例越高，換算後越小。
const FRAME: Size<Pixels> = size(px(16.), px(40.));

/// 扣除工作列後可放視窗的範圍。大小取自 `visible`，起點仍用螢幕的：
/// GPUI 開窗用的 `SetWindowPlacement` 以工作區左上角為原點，工作列在上方或左側時，
/// 若連起點也用 `visible` 的，系統會再推移一次。
fn work_area(screen: Bounds<Pixels>, visible: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(screen.origin, visible.size)
}

/// 置中於扣除工作列後的範圍；放不下時縮小，但不小於 `min`。
/// 連 `min` 都放不下時靠左上，標題列才拖得到。
fn place(area: Bounds<Pixels>, wanted: Size<Pixels>, min: Size<Pixels>) -> Bounds<Pixels> {
    let content = wanted.min(&(area.size - FRAME)).max(&min);
    let centered = Bounds::centered_at(area.center(), content).origin;
    let first = area.origin + point(FRAME.width / 2., FRAME.height / 2.);
    Bounds::new(centered.max(&first), content)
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
    let bounds = match cx.primary_display() {
        Some(display) => place(
            work_area(display.bounds(), display.visible_bounds()),
            window_size,
            min_size,
        ),
        None => Bounds::centered(None, window_size, cx),
    };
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
        cx.new(|cx| {
            let b = browser::Browser::new(location, window, cx);
            b.load_places(cx);
            b
        })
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
                    window.update(cx, |browser, _, cx| {
                        browser.set_opener(open::system(), cx);
                        browser.set_file_ops(std::sync::Arc::new(crate::file_ops::Local), cx);
                        browser.set_recycler(crate::file_ops::system_recycler(), cx);
                        browser.set_clipboard(
                            std::sync::Arc::new(crate::file_ops::clipboard::System),
                            cx,
                        )
                    })?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    const WANTED: Size<Pixels> = size(px(1180.), px(760.));
    const MIN: Size<Pixels> = size(px(720.), px(420.));

    /// 連同標題列與邊框的範圍。
    fn outer(content: Bounds<Pixels>, frame: Size<Pixels>) -> Bounds<Pixels> {
        Bounds::centered_at(content.center(), content.size + frame)
    }

    #[test]
    fn window_keeps_its_size_when_the_work_area_has_room() {
        assert_eq!(
            place(area(0., 0., 1920., 1032.), WANTED, MIN),
            area(370., 136., 1180., 760.)
        );
        // 恰好放得下。
        assert_eq!(
            place(area(0., 0., 1196., 800.), WANTED, MIN),
            area(8., 20., 1180., 760.)
        );
    }

    /// 1920×1200、150%，工作列在下方：原本的高度加上標題列會被工作列蓋住。
    #[test]
    fn window_shrinks_to_stay_above_the_taskbar() {
        assert_eq!(
            place(area(0., 0., 1280., 752.), WANTED, MIN),
            area(50., 20., 1180., 712.)
        );
        assert_eq!(
            place(area(0., 0., 1195., 799.), WANTED, MIN),
            area(8., 20., 1179., 759.)
        );
    }

    /// 開窗座標以工作區左上角為原點，所以工作列在哪一側都得到相同位置。
    #[test]
    fn window_is_not_shifted_twice_by_a_taskbar_on_top_or_left() {
        let screen = area(0., 0., 1280., 800.);
        for visible in [
            area(0., 0., 1280., 752.),
            area(0., 48., 1280., 752.),
            area(48., 0., 1232., 800.),
            area(0., 0., 1232., 800.),
        ] {
            let area = work_area(screen, visible);
            let window = outer(place(area, WANTED, MIN), FRAME);
            assert_eq!(area.origin, screen.origin);
            assert!(area.contains(&window.origin), "{visible:?}");
            assert!(window.right() <= area.right(), "{visible:?}");
            assert!(window.bottom() <= area.bottom(), "{visible:?}");
        }
    }

    #[test]
    fn minimum_window_fits_when_the_work_area_is_just_large_enough() {
        let area = area(0., 0., 736., 460.);
        let content = place(area, WANTED, MIN);
        assert_eq!(content.size, MIN);
        assert_eq!(outer(content, FRAME), area);
    }

    #[test]
    fn title_bar_stays_reachable_when_even_the_minimum_does_not_fit() {
        assert_eq!(
            place(area(0., 0., 640., 400.), WANTED, MIN),
            area(8., 20., 720., 420.)
        );
    }
}
