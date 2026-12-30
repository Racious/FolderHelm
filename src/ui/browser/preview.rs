//! 懸停預覽不經縮圖佇列或快取；全程式最多一件讀取和一件候補。
use super::{Pane, Thumbnails, thumbnails::render_image};
use crate::{enumerate::CancelToken, thumbnail::PreviewRequest};
use gpui::{App, Context, Global, Pixels, Point, RenderImage, Task, WeakEntity, prelude::*};
use std::{path::PathBuf, sync::Arc, time::Duration};

use super::{Browser, open::Opening, thumbnails};
use crate::{cli::Location, entry::format_size, thumbnail::supports, ui::theme};
use gpui::{Bounds, DispatchPhase, MouseMoveEvent, Size, Window, canvas, div, point, px, size};

struct Picture {
    image: Arc<RenderImage>,
    original: (u32, u32),
    bytes: u64,
}

struct Hover {
    id: u64,
    path: PathBuf,
    anchor: Point<Pixels>,
    limits: [(u32, u32); 2],
    cancel: CancelToken,
    _timer: Task<()>,
    picture: Option<Picture>,
}

impl Drop for Hover {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct Preview {
    pub(super) hit: Option<u32>,
    blocked: Option<PathBuf>,
    disabled: bool,
    serial: u64,
    hover: Option<Hover>,
}

struct Job {
    owner: WeakEntity<Pane>,
    id: u64,
    request: PreviewRequest,
}

#[derive(Default)]
struct Queue {
    busy: bool,
    next: Option<Job>,
}
impl Global for Queue {}

impl Queue {
    fn start(cx: &mut App) {
        let queue = cx.default_global::<Self>();
        if queue.busy {
            return;
        }
        let Some(Job { owner, id, request }) = queue.next.take() else {
            return;
        };
        if request.cancel.is_cancelled() {
            return;
        }
        queue.busy = true;
        let path = request.path.clone();
        let source = cx.default_global::<Thumbnails>().source.clone();
        let work = cx.background_spawn(async move {
            if request.cancel.is_cancelled() {
                return None;
            }
            let result = source.preview(request).await.ok()?;
            Some(Picture {
                image: render_image(result.pixels).ok()?,
                original: result.original,
                bytes: result.bytes,
            })
        });
        // 即使來源不理會取消也要等它結束，不能提早釋出工作名額。
        cx.spawn(async move |cx| {
            let picture = work.await;
            cx.update(|cx| {
                if let Some(picture) = picture {
                    owner
                        .update(cx, |pane, cx| {
                            if let Some(hover) = &mut pane.preview.hover
                                && hover.id == id
                                && hover.path.as_os_str() == path.as_os_str()
                                && !hover.cancel.is_cancelled()
                            {
                                hover.picture = Some(picture);
                                cx.notify();
                            }
                        })
                        .ok();
                }
                cx.global_mut::<Self>().busy = false;
                Self::start(cx);
            });
        })
        .detach();
    }
}

impl Pane {
    fn begin_preview(
        &mut self,
        path: PathBuf,
        anchor: Point<Pixels>,
        frames: [(u32, u32); 2],
        cx: &mut Context<Self>,
    ) {
        self.stop_preview(cx);
        self.preview.serial += 1;
        let id = self.preview.serial;
        let cancel = CancelToken::default();

        let delay = cx.background_executor().timer(Duration::from_millis(350));
        let timer = cx.spawn(async move |owner, cx| {
            delay.await;
            cx.update(|cx| {
                let Some(pane) = owner.upgrade() else { return };
                let Some(hover) = pane.read(cx).preview.hover.as_ref().filter(|h| h.id == id)
                else {
                    return;
                };
                let request = PreviewRequest {
                    path: hover.path.clone(),
                    frames: hover.limits,
                    cancel: hover.cancel.clone(),
                };
                cx.default_global::<Queue>().next = Some(Job { owner, id, request });
                Queue::start(cx);
            });
        });
        self.preview.hover = Some(Hover {
            id,
            path,
            anchor,
            limits: frames,
            cancel,
            _timer: timer,
            picture: None,
        });
    }

    fn dismiss_preview(&mut self, cx: &mut Context<Self>) {
        self.preview.blocked = self.preview.hover.as_ref().map(|hover| hover.path.clone());
        self.stop_preview(cx);
    }

    pub(super) fn leave_preview_window(&mut self, cx: &mut Context<Self>) {
        self.preview.hit = None;
        self.preview.blocked = None;
        self.stop_preview(cx);
    }

    pub(super) fn stop_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(hover) = self.preview.hover.take() {
            if hover.picture.is_some() {
                cx.notify();
            }
            drop(hover);
            let queue = cx.default_global::<Queue>();
            if queue
                .next
                .as_ref()
                .is_some_and(|job| job.request.cancel.is_cancelled())
            {
                queue.next = None;
            }
        }
    }
}

const GAP: f32 = 12.;
const INSET: f32 = 6.;
const INFO: f32 = 24.;
const MIN_WIDTH: f32 = 160.;
const MIN_HEIGHT: f32 = 90.;

fn frames(view: Size<Pixels>, at: Point<Pixels>, scale: f32) -> [(u32, u32); 2] {
    let w = f32::from(view.width);
    let h = f32::from(view.height);
    let x = f32::from(at.x);
    let y = f32::from(at.y);
    let frame = |width: f32, height: f32| {
        let width = (width - 2. * INSET).min(1280.);
        let height = (height - 2. * INSET - INFO).min(720.);
        if width < MIN_WIDTH || height <= 0. {
            return (0, 0);
        }
        (
            (width * scale).floor() as u32,
            (height * scale).floor() as u32,
        )
    };
    let mut choices = [frame(x.max(w - x) - GAP, h), frame(w, y.max(h - y) - GAP)];
    // 只要任一側放得下標準最小框，就不採用狹小的另一側。
    if choices
        .iter()
        .any(|&(w, h)| w > 0 && h as f32 >= MIN_HEIGHT * scale)
    {
        for choice in &mut choices {
            if (choice.1 as f32) < MIN_HEIGHT * scale {
                *choice = (0, 0);
            }
        }
    }
    choices
}

fn position(
    view: Size<Pixels>,
    at: Point<Pixels>,
    image: Size<Pixels>,
    original: (u32, u32),
    scale: f32,
) -> Option<Bounds<Pixels>> {
    let panel = size(
        image.width.max(px(MIN_WIDTH)) + px(2. * INSET),
        image.height + px(2. * INSET + INFO),
    );
    if panel.width > view.width || panel.height > view.height {
        return None;
    }
    if view.height < px(MIN_HEIGHT + 2. * INSET + INFO)
        && original.1 as f32 > f32::from(view.height - px(2. * INSET + INFO)) * scale
    {
        return None;
    }
    let gap = px(GAP);
    let side = |cursor: Pixels, extent: Pixels, length: Pixels| {
        if cursor + gap + length <= extent && (cursor <= extent / 2. || cursor < length + gap) {
            Some(cursor + gap)
        } else if cursor >= length + gap {
            Some(cursor - gap - length)
        } else {
            None
        }
    };
    let centered = |cursor: Pixels, extent: Pixels, length: Pixels| {
        (cursor - length / 2.).max(px(0.)).min(extent - length)
    };
    let origin = if let Some(x) = side(at.x, view.width, panel.width) {
        point(x, centered(at.y, view.height, panel.height))
    } else {
        let room = at.y.max(view.height - at.y) - gap - px(2. * INSET + INFO);
        if room < px(MIN_HEIGHT) && original.1 as f32 > f32::from(room) * scale {
            return None;
        }
        point(
            centered(at.x, view.width, panel.width),
            side(at.y, view.height, panel.height)?,
        )
    };
    Some(Bounds::new(origin, panel))
}

impl Pane {
    pub fn previews(&self) -> bool {
        !self.preview.disabled
    }
    pub fn set_previews(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.preview.disabled = !enabled;
        if !enabled {
            self.stop_preview(cx);
        }
        cx.notify();
    }

    /// 正在顯示的完整路徑、轉正後的尺寸與來源大小。
    pub fn preview_info(&self) -> Option<(&std::path::Path, (u32, u32), u64)> {
        let hover = self.preview.hover.as_ref()?;
        let picture = hover.picture.as_ref()?;
        Some((&hover.path, picture.original, picture.bytes))
    }

    fn preview_layout(&self, window: &Window) -> Option<(Bounds<Pixels>, (u32, u32))> {
        let hover = self.preview.hover.as_ref()?;
        let picture = hover.picture.as_ref()?;
        let pixels = picture.image.size(0);
        let scale = window.scale_factor();
        let (w, h) = crate::thumbnail::preview_fit(
            (pixels.width.0 as u32, pixels.height.0 as u32),
            hover.limits,
        )
        .ok()?;
        let image = size(px(w as f32 / scale), px(h as f32 / scale));
        let bounds = position(
            window.viewport_size(),
            hover.anchor,
            image,
            picture.original,
            scale,
        )?;
        Some((bounds, (w, h)))
    }

    pub(super) fn preview_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let hit = self.preview.hit.take();
        if self
            .preview_layout(window)
            .is_some_and(|(b, _)| b.contains(&event.position))
        {
            // 面板不攔截滑鼠。同一事件可能已移到面板下的另一個檔案。
            self.dismiss_preview(cx);
        }
        let path = hit.and_then(|index| {
            let Location::Folder(folder) = &self.location else {
                return None;
            };
            let entry = self.listing.entry(index).filter(|entry| supports(entry))?;
            Some(folder.join(entry.relative_path()))
        });
        if self.preview.blocked.as_ref().map(|p| p.as_os_str())
            != path.as_ref().map(|p| p.as_os_str())
        {
            self.preview.blocked = None;
        }
        let Some(path) = path.filter(|_| {
            self.previews()
                && self.preview.blocked.is_none()
                && window.is_window_active()
                && event.pressed_button.is_none()
                && !self.marquee_active()
                && !self.controls.slider_dragging
                && self.scrollbar_grab.is_none()
                && !self.context.is_open()
                && !self.controls.menu_open
                && !matches!(self.opening, Opening::Asking(_))
        }) else {
            self.stop_preview(cx);
            return;
        };
        let limits = frames(
            window.viewport_size(),
            event.position,
            window.scale_factor(),
        );
        if let Some(hover) = &mut self.preview.hover
            && hover.path.as_os_str() == path.as_os_str()
        {
            // 計時與讀取期間只更新落點，不重設時鐘。畫出後位置固定。
            if hover.picture.is_none() {
                hover.anchor = event.position;
                hover.limits = limits;
            }
            return;
        }
        self.begin_preview(path, event.position, limits, cx);
    }

    pub(super) fn render_preview(&self, window: &Window) -> Option<impl IntoElement + use<>> {
        let (bounds, (w, h)) = self.preview_layout(window)?;
        let picture = self.preview.hover.as_ref()?.picture.as_ref()?;
        let (width, height) = picture.original;
        let scale = window.scale_factor();
        let frame = size(px(w as f32 / scale), px(h as f32 / scale));
        Some(
            div()
                .absolute()
                .left(bounds.left())
                .top(bounds.top())
                .debug_selector(|| "hover-preview".into())
                .w(bounds.size.width)
                .h(bounds.size.height)
                .flex()
                .flex_col()
                .items_center()
                .p(px(INSET - 1.))
                .border_1()
                .border_color(theme::line())
                .rounded(px(6.))
                .bg(theme::surface())
                .child(thumbnails::draw_image(
                    picture.image.clone(),
                    frame,
                    Some((w, h)),
                ))
                .child(
                    div()
                        .h(px(INFO))
                        .flex()
                        .items_center()
                        .text_size(px(11.))
                        .text_color(theme::label())
                        .child(format!(
                            "{width} × {height}   {}",
                            format_size(picture.bytes)
                        )),
                ),
        )
    }
}

impl Browser {
    // 先於輸入框與全域快捷鍵，只有預覽顯示中的 Esc 會消耗事件。
    pub(super) fn preview_keys(window: &Window, cx: &mut Context<Self>) -> gpui::Subscription {
        let owner = cx.weak_entity();
        let id = window.window_handle().window_id();
        cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != id {
                return;
            }
            if let Some(browser) = owner.upgrade() {
                let pane = browser.read(cx).pane().clone();
                pane.update(cx, |p, cx| {
                    if event.keystroke.key == "escape" && p.marquee_active() {
                        p.cancel_marquee(cx);
                        cx.stop_propagation();
                    } else if event.keystroke.key == "escape" && p.preview_layout(window).is_some()
                    {
                        p.dismiss_preview(cx);
                        cx.stop_propagation();
                    } else {
                        p.stop_preview(cx);
                    }
                });
            }
        })
    }
    pub(super) fn preview_events(&self) -> impl IntoElement + use<> {
        let pane = self.pane().clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let wheel = pane.clone();
                window.on_mouse_event(move |_: &gpui::ScrollWheelEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        wheel.update(cx, Pane::stop_preview);
                    }
                });
                let down = pane;
                window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        down.update(cx, Pane::stop_preview);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli::Location,
        thumbnail::{
            Failure, Limits, Loaded, Pixels as Image, PreviewImage, Request, Source, Version,
        },
    };
    use futures::{FutureExt, channel::oneshot, future::BoxFuture};
    use gpui::{TestAppContext, point, px};
    use std::sync::Mutex;

    type Call = (PreviewRequest, oneshot::Sender<u8>);
    #[derive(Default)]
    struct Fake(Mutex<Vec<Call>>);
    fn pixel(n: u8) -> Image {
        Image {
            width: 1,
            height: 1,
            bgra: vec![n, 0, 0, 255],
        }
    }
    impl Source for Fake {
        fn load(&self, _: Request) -> BoxFuture<'static, Result<Loaded, Failure>> {
            async { Ok(Loaded::Image(Version::default(), pixel(1))) }.boxed()
        }
        fn preview(
            &self,
            request: PreviewRequest,
        ) -> BoxFuture<'static, Result<PreviewImage, Failure>> {
            let (tx, rx) = oneshot::channel();
            self.0.lock().unwrap().push((request, tx));
            async move {
                let n = rx.await.unwrap();
                Ok(PreviewImage {
                    pixels: pixel(n),
                    original: (1, 1),
                    bytes: n as u64,
                })
            }
            .boxed()
        }
    }
    #[gpui::test]
    fn preview_queue(cx: &mut TestAppContext) {
        use super::super::{Browser, ViewMode};
        cx.executor().allow_parking();
        let clock = cx.executor().clone();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/tmp")
            .join(format!("folderhelm-preview-queue-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.png"), []).unwrap();
        let fake = Arc::new(Fake::default());
        cx.update(|cx| {
            crate::ui::init(cx);
            cx.set_global(Thumbnails::new(fake.clone(), Limits::default()));
        });
        let (browser, cx) = cx.add_window_view(|w, cx| {
            Browser::new_with_window_hover(Location::Folder(root.clone()), w, cx, |_| true)
        });
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        let pane = browser.read_with(cx, |b, _| b.pane().clone());
        pane.update(cx, |p, cx| p.set_mode(ViewMode::LargeIcons, cx));
        cx.run_until_parked();
        let stats = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let s = cx.global::<Thumbnails>().stats();
                (s.cached, s.cached_bytes, s.evicted, s.decoded)
            })
        };
        let before = stats(cx);
        assert_eq!(before.0, 1);
        let enter = |n: u32, ms: u64, cx: &mut gpui::VisualTestContext| {
            pane.update(cx, |p, cx| {
                p.begin_preview(
                    root.join(format!("{n}.png")),
                    point(px(10.), px(10.)),
                    [(100, 100); 2],
                    cx,
                )
            });
            cx.run_until_parked();
            clock.advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        for i in 0..100 {
            enter(i, 10, cx);
        }
        pane.update(cx, Pane::stop_preview);
        clock.advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(fake.0.lock().unwrap().is_empty());
        enter(1, 350, cx);
        enter(2, 350, cx);
        enter(3, 350, cx);
        assert_eq!(fake.0.lock().unwrap().len(), 1);
        let (req, tx) = fake.0.lock().unwrap().pop().unwrap();
        assert_eq!(req.path, root.join("1.png"));
        assert!(req.cancel.is_cancelled());
        tx.send(1).unwrap();
        cx.run_until_parked();
        pane.read_with(cx, |p, _| {
            assert!(p.preview.hover.as_ref().unwrap().picture.is_none())
        });
        let (req, tx) = fake.0.lock().unwrap().pop().unwrap();
        assert_eq!(req.path, root.join("3.png"));
        tx.send(3).unwrap();
        cx.run_until_parked();
        pane.read_with(cx, |p, _| {
            assert_eq!(
                p.preview
                    .hover
                    .as_ref()
                    .unwrap()
                    .picture
                    .as_ref()
                    .unwrap()
                    .bytes,
                3
            )
        });
        pane.update(cx, Pane::stop_preview);
        cx.run_until_parked();
        assert_eq!(stats(cx), before);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn preview_geometry() {
        let view = size(px(2600.), px(1600.));
        for scale in [1., 1.5, 2.] {
            for x in [0., 2599.] {
                for y in [0., 1599.] {
                    let at = point(px(x), px(y));
                    let limits = frames(view, at, scale);
                    assert_eq!(
                        crate::thumbnail::preview_fit((4096, 2304), limits).unwrap(),
                        ((1280. * scale) as u32, (720. * scale) as u32)
                    );
                    let b =
                        position(view, at, size(px(1280.), px(720.)), (4096, 2304), scale).unwrap();
                    assert!(
                        b.left() >= px(0.)
                            && b.right() <= view.width
                            && b.top() >= px(0.)
                            && b.bottom() <= view.height
                    );
                    assert!(
                        b.left() - at.x >= px(12.)
                            || at.x - b.right() >= px(12.)
                            || b.top() - at.y >= px(12.)
                            || at.y - b.bottom() >= px(12.)
                    );
                }
            }
        }
        let tiny = size(px(400.), px(100.));
        let at = point(px(2.), px(2.));
        assert!(position(tiny, at, size(px(64.), px(64.)), (600, 600), 1.).is_none());
        assert!(position(tiny, at, size(px(8.), px(8.)), (8, 8), 1.).is_some());
        let at = point(px(420.), px(100.));
        let view = size(px(840.), px(620.));
        let wide = crate::thumbnail::preview_fit((2000, 500), frames(view, at, 1.)).unwrap();
        assert_eq!(wide, (828, 207));
        assert!(
            position(view, at, size(px(828.), px(207.)), (2000, 500), 1.)
                .unwrap()
                .top()
                >= px(112.)
        );
    }
}
