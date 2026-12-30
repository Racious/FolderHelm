//! 真實清單、GPUI 虛擬時鐘與測試視窗。外部開檔只使用替身。
use folderhelm::{
    cli::Location,
    thumbnail::{Limits, Source},
    ui::{
        self,
        browser::{Browser, Pane, Thumbnails, ViewMode},
    },
};
use gpui::{
    Bounds, Entity, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
#[path = "support/open.rs"]
mod open;
#[path = "support/thumbnails.rs"]
#[allow(dead_code, reason = "共用圖片樣本")]
mod samples;
use open::FakeOpener;
use samples::*;

struct Ui<'a> {
    cx: &'a mut VisualTestContext,
    browser: Entity<Browser>,
    root: PathBuf,
    opener: Arc<FakeOpener>,
    clock: gpui::BackgroundExecutor,
    inside: std::rc::Rc<std::cell::Cell<bool>>,
}
impl Drop for Ui<'_> {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn start<'a>(
    cx: &'a mut TestAppContext,
    name: &str,
    files: &[(&str, Vec<u8>)],
    source: Option<Arc<dyn Source>>,
) -> Ui<'a> {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("folderhelm-preview-{}-{name}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (file, bytes) in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let clock = cx.executor().clone();
    clock.allow_parking();
    cx.update(|cx| {
        ui::init(cx);
        if let Some(source) = source {
            cx.set_global(Thumbnails::new(source, Limits::default()));
        }
    });
    let inside = std::rc::Rc::new(std::cell::Cell::new(true));
    let hovered = inside.clone();
    let (browser, cx) = cx.add_window_view(|w, cx| {
        Browser::new_with_window_hover(Location::Folder(root.clone()), w, cx, move |window| {
            hovered.get() || window.is_window_hovered()
        })
    });
    let opener = FakeOpener::new();
    browser.update(cx, |b, cx| b.set_opener(opener.clone(), cx));
    cx.simulate_resize(size(px(920.), px(610.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    Ui {
        browser,
        cx,
        root,
        opener,
        clock,
        inside,
    }
}

impl Ui<'_> {
    fn pane(&mut self) -> Entity<Pane> {
        self.browser.read_with(self.cx, |b, _| b.pane().clone())
    }
    fn read<R>(&mut self, f: impl FnOnce(&Pane) -> R) -> R {
        self.pane().read_with(self.cx, |p, _| f(p))
    }
    fn update(&mut self, f: impl FnOnce(&mut Pane, &mut gpui::Context<Pane>)) {
        self.pane().update(self.cx, f);
        self.cx.run_until_parked();
    }
    fn window_hover(&mut self, inside: bool) {
        self.inside.set(inside);
        self.cx.update(|w, _| {
            assert!(w.is_window_active());
            assert!(!w.is_window_hovered());
            w.refresh();
        });
        self.cx.run_until_parked();
    }
    fn advance(&mut self, ms: u64) {
        self.clock.advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }
    fn area(&mut self, id: &'static str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"))
    }
    fn movement(&mut self, pos: Point<Pixels>) {
        self.cx.simulate_event(MouseMoveEvent {
            position: pos,
            ..Default::default()
        });
    }
    fn hover(&mut self, id: &'static str) -> Point<Pixels> {
        let pos = self.area(id).center();
        self.movement(pos);
        self.advance(350);
        self.area("hover-preview");
        pos
    }
    fn leave(&mut self) {
        self.movement(point(px(1.), px(1.)));
        self.hidden();
    }
    fn hidden(&mut self) {
        assert!(self.cx.debug_bounds("hover-preview").is_none());
        assert!(self.read(|p| p.preview_info().is_none()));
    }
    fn press(&mut self, key: &str) {
        let keystroke = Keystroke::parse(key).unwrap();
        self.cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        self.cx.simulate_event(KeyUpEvent { keystroke });
    }
    fn click(&mut self, pos: Point<Pixels>, button: MouseButton, count: usize) {
        self.cx.simulate_event(MouseDownEvent {
            position: pos,
            button,
            click_count: count,
            ..Default::default()
        });
        self.cx.simulate_event(MouseUpEvent {
            position: pos,
            button,
            click_count: count,
            ..Default::default()
        });
    }
    fn control(&mut self, id: &'static str) {
        let pos = self.area(id).center();
        self.click(pos, MouseButton::Left, 1);
    }
    fn wheel(&mut self, pos: Point<Pixels>, control: bool) {
        self.cx.simulate_event(ScrollWheelEvent {
            position: pos,
            modifiers: Modifiers {
                control,
                ..Default::default()
            },
            delta: ScrollDelta::Lines(point(0., 1.)),
            ..Default::default()
        });
    }
}

#[gpui::test]
fn covered_items_across_views(cx: &mut TestAppContext) {
    let data = solid(Kind::Png, 1200, 800, BLUE);
    let names = ["a.png", "b.png", "c.png", "d.png", "e.png", "f.png"];
    let ids = ["item-0", "item-1", "item-2", "item-3", "item-4", "item-5"];
    let mut ui = start(cx, "covered", &names.map(|n| (n, data.clone())), None);
    ui.control("thumbnails");
    let mut failed = Vec::new();
    for mode in ViewMode::ALL {
        ui.update(|p, cx| p.set_mode(mode, cx));
        let mut checked = false;
        for id in ids {
            ui.hover(id);
            let panel = ui.area("hover-preview");
            let covered = ids.iter().enumerate().find_map(|(i, other)| {
                let at = ui.cx.debug_bounds(other)?.center();
                (panel.contains(&at) && *other != id).then_some((i, at))
            });
            if let Some((i, at)) = covered {
                ui.movement(at);
                ui.advance(349);
                ui.hidden();
                ui.advance(1);
                let path = ui.read(|p| p.preview_info().map(|v| v.0.to_owned()));
                if path != Some(ui.root.join(names[i]))
                    || ui.cx.debug_bounds("hover-preview").is_none()
                {
                    failed.push(mode);
                }
                checked = true;
                ui.leave();
                break;
            }
            ui.leave();
        }
        assert!(checked, "no covered target in {mode:?}");
    }
    assert!(failed.is_empty(), "{failed:?}");
}

#[gpui::test]
fn covered_diagonal(cx: &mut TestAppContext) {
    let data = solid(Kind::Png, 1200, 800, RED);
    let mut ui = start(
        cx,
        "diagonal",
        &[("a.png", data.clone()), ("b.png", data)],
        None,
    );
    for distance in [30., 20.] {
        let from = ui.hover("item-0");
        let panel = ui.area("hover-preview");
        let dx = if panel.left() > from.x {
            distance
        } else {
            -distance
        };
        let to = ui.area("item-1").center() + point(px(dx), px(0.));
        assert!(panel.contains(&to));
        for i in 1..=6 {
            ui.movement(from + (to - from) * (i as f32 / 6.));
            ui.advance(10);
        }
        ui.advance(350);
        assert_eq!(
            ui.read(|p| p.preview_info().map(|v| v.0.to_owned())),
            Some(ui.root.join("b.png"))
        );
        ui.leave();
    }
}

#[gpui::test]
fn covered_same_and_replaced(cx: &mut TestAppContext) {
    let data = solid(Kind::Png, 50, 30, RED);
    let mut ui = start(
        cx,
        "blocked",
        &[("a.png", data.clone()), ("b.png", data.clone())],
        None,
    );
    let from = ui.hover("item-0");
    let center = ui.area("hover-preview").center();
    assert!(ui.area("item-0").contains(&center));
    ui.movement(center);
    ui.movement(from);
    ui.advance(600);
    ui.hidden();
    ui.hover("item-1");
    ui.press("escape");
    ui.hover("item-0");
    ui.press("escape");
    ui.movement(from);
    ui.advance(400);
    ui.hidden();
    fs::remove_file(ui.root.join("a.png")).unwrap();
    ui.update(Pane::reload);
    ui.advance(400);
    ui.hidden();
    ui.hover("item-0");
    assert_eq!(
        ui.read(|p| p.preview_info().map(|v| v.0.to_owned())),
        Some(ui.root.join("b.png"))
    );
    fs::write(ui.root.join("c.png"), data).unwrap();
    ui.update(Pane::reload);
    ui.hover("item-0");
    ui.press("escape");
    ui.update(|p, cx| p.sort_by(folderhelm::listing::SortColumn::Name, cx));
    ui.hover("item-0");
    assert_eq!(
        ui.read(|p| p.preview_info().map(|v| v.0.to_owned())),
        Some(ui.root.join("c.png"))
    );
}

#[gpui::test]
fn delay_and_release(cx: &mut TestAppContext) {
    let mut ui = start(
        cx,
        "delay",
        &[("a.png", solid(Kind::Png, 40, 30, RED))],
        None,
    );
    let pos = ui.area("item-0").center();
    ui.movement(pos);
    ui.advance(300);
    ui.hidden();
    ui.movement(pos + point(px(2.), px(0.)));
    ui.advance(49);
    ui.hidden();
    ui.advance(1);
    let panel = ui.area("hover-preview");
    assert!(!panel.contains(&pos));
    ui.movement(pos);
    assert_eq!(panel, ui.area("hover-preview"));
    ui.movement(panel.center());
    ui.hidden();
    // 詳細資料的預覽中心仍可能在原列內；先確實離開才開始下一輪。
    ui.leave();
    let start = ui.browser.read_with(ui.cx, |b, _| b.texture_use());
    assert_eq!((start.count, start.bytes), (0, 0));
    for _ in 0..100 {
        ui.hover("item-0");
        let active = ui.browser.read_with(ui.cx, |b, _| b.texture_use());
        assert_eq!((active.count, active.bytes), (1, 40 * 30 * 4));
        ui.leave();
        let end = ui.browser.read_with(ui.cx, |b, _| b.texture_use());
        assert_eq!((end.count, end.bytes), (start.count, start.bytes));
    }
    assert_eq!(
        ui.browser.read_with(ui.cx, |b, _| b.texture_use().released),
        start.released + 100
    );
}

#[gpui::test]
fn clicks_and_keys(cx: &mut TestAppContext) {
    let mut ui = start(
        cx,
        "click",
        &[("a.png", solid(Kind::Png, 50, 30, RED))],
        None,
    );
    ui.press("ctrl-f");
    ui.cx.simulate_input("a");
    ui.cx.run_until_parked();
    let focus = ui.read(|p| p.filter_input().clone());
    ui.hover("item-0");
    assert!(ui.cx.update(|w, cx| focus.focus_handle(cx).is_focused(w)));
    ui.press("escape");
    ui.hidden();
    assert_eq!(ui.read(|p| p.listing().filter().to_owned()), "a");
    let pos = ui.area("item-0").center();
    ui.movement(pos + point(px(4.), px(0.)));
    ui.advance(600);
    ui.hidden();
    ui.leave();
    ui.hover("item-0");
    ui.click(pos, MouseButton::Left, 1);
    ui.hidden();
    assert!(ui.opener.take().is_empty());
    assert_eq!(ui.read(Pane::selected_path), Some(ui.root.join("a.png")));
    ui.hover("item-0");
    ui.click(pos, MouseButton::Left, 1);
    ui.click(pos, MouseButton::Left, 2);
    assert_eq!(ui.opener.take(), [ui.root.join("a.png")]);
    ui.hover("item-0");
    ui.click(pos, MouseButton::Right, 1);
    ui.hidden();
    ui.area("context-menu");
    ui.press("escape");
    ui.hover("item-0");
    ui.wheel(pos, true);
    ui.hidden();
    assert_eq!(ui.read(Pane::mode), ViewMode::List);
    ui.hover("item-0");
    ui.press("ctrl-f");
    ui.hidden();
    assert!(ui.cx.update(|w, cx| focus.focus_handle(cx).is_focused(w)));
}

#[gpui::test]
fn six_views_and_same_names(cx: &mut TestAppContext) {
    let a = Kind::Jpeg.encode(80, 40, CORNERS, 6);
    let b = solid(Kind::WebP, 44, 36, BLUE);
    let sizes = [a.len(), b.len()];
    let mut ui = start(cx, "search", &[("A/731.png", a), ("B/731.png", b)], None);
    ui.control("thumbnails");
    assert!(ui.read(Pane::previews));
    assert!(!ui.read(Pane::thumbnails));
    ui.control("scope");
    ui.press("ctrl-f");
    ui.cx.simulate_input("731");
    ui.cx.run_until_parked();
    for mode in ViewMode::ALL {
        ui.update(|p, cx| p.set_mode(mode, cx));
        for (i, (dir, dims)) in [("A", (40, 80)), ("B", (44, 36))].into_iter().enumerate() {
            ui.hover(["item-0", "item-1"][i]);
            let expected = ui.root.join(dir).join("731.png");
            ui.read(|p| {
                assert_eq!(
                    p.preview_info(),
                    Some((expected.as_path(), dims, sizes[i] as u64))
                )
            });
            ui.leave();
        }
    }
    ui.control("previews");
    assert!(!ui.read(Pane::previews));
    ui.press("ctrl-t");
    assert!(ui.read(Pane::previews) && ui.read(Pane::thumbnails));
    ui.press("ctrl-tab");
    assert!(!ui.read(Pane::previews));
}

#[gpui::test]
fn fresh_content_and_failures(cx: &mut TestAppContext) {
    let mut ui = start(cx, "rewrite", &[("image.webp", vec![1, 2])], None);
    let path = ui.root.join("image.webp");
    let pos = ui.area("item-0").center();
    ui.movement(pos);
    ui.advance(200);
    let data = solid(Kind::Png, 67, 43, RED);
    fs::write(&path, &data).unwrap();
    ui.advance(150);
    ui.read(|p| {
        assert_eq!(
            p.preview_info(),
            Some((path.as_path(), (67, 43), data.len() as u64))
        )
    });
    ui.leave();
    let tmp = ui.root.join("renamed");
    fs::rename(&path, &tmp).unwrap();
    fs::remove_file(tmp).unwrap();
    for bytes in [
        vec![],
        vec![1, 2, 3],
        png_header(16_385, 1),
        webp(&[(b"VP8X", &webp_canvas(2, 1, 1)), (b"ANIM", &[0; 6])]),
    ] {
        fs::write(&path, &bytes).unwrap();
        ui.movement(pos);
        ui.advance(200);
        if bytes.is_empty() {
            fs::remove_file(&path).unwrap();
        }
        ui.advance(200);
        ui.hidden();
        assert!(ui.read(|p| p.notice().is_none()));
        ui.leave();
    }
}

#[gpui::test]
fn scale_and_window(cx: &mut TestAppContext) {
    let mut ui = start(
        cx,
        "dpi",
        &[
            ("a.png", solid(Kind::Png, 100, 80, RED)),
            ("b.png", solid(Kind::Png, 1, 2000, BLUE)),
        ],
        None,
    );
    ui.cx.simulate_resize(size(px(720.), px(420.)));
    ui.cx.run_until_parked();
    for scale in [1., 1.5, 2.] {
        ui.cx.update(|w, _| w.set_scale_factor(scale));
        ui.cx.run_until_parked();
        for (i, id) in ["item-0", "item-1"].into_iter().enumerate() {
            let at = ui.hover(id);
            let b = ui.area("hover-preview");
            assert!(
                b.left() >= px(0.)
                    && b.right() <= px(720.)
                    && b.top() >= px(0.)
                    && b.bottom() <= px(420.)
            );
            assert!(
                b.left() - at.x >= px(12.)
                    || at.x - b.right() >= px(12.)
                    || b.top() - at.y >= px(12.)
                    || at.y - b.bottom() >= px(12.)
            );
            let image = ui
                .browser
                .read_with(ui.cx, |b, _| b.drawn_thumbnails()[0].clone());
            let raw = image.image.size(0);
            assert_eq!(raw.width.0, if i == 0 { 100 } else { 1 });
            if i == 0 {
                assert_eq!(raw.height.0, 80);
            } else {
                assert!(raw.height.0 >= (300. * scale) as i32);
            }
            assert!((f32::from(image.bounds.size.width) * scale - raw.width.0 as f32).abs() < 0.01);
            ui.leave();
        }
    }
}

use folderhelm::thumbnail::{
    Failure, Loaded, Pixels as Bitmap, PreviewImage, PreviewRequest, Request,
};
use futures::{FutureExt, channel::oneshot, future::BoxFuture};
use std::sync::Mutex;
type Pending = (PreviewRequest, oneshot::Sender<()>);
#[derive(Default)]
struct Paused(Mutex<Vec<Pending>>);
impl Source for Paused {
    fn load(&self, _: Request) -> BoxFuture<'static, Result<Loaded, Failure>> {
        async { Err(Failure::Unreadable) }.boxed()
    }
    fn preview(
        &self,
        request: PreviewRequest,
    ) -> BoxFuture<'static, Result<PreviewImage, Failure>> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().unwrap().push((request, tx));
        async move {
            rx.await.unwrap();
            Ok(PreviewImage {
                pixels: Bitmap {
                    width: 4,
                    height: 4,
                    bgra: vec![255; 64],
                },
                original: (4, 4),
                bytes: 99,
            })
        }
        .boxed()
    }
}

#[gpui::test]
fn window_leave_timer(cx: &mut TestAppContext) {
    window_leave(cx, "timer");
}

#[gpui::test]
fn window_leave_loading(cx: &mut TestAppContext) {
    window_leave(cx, "loading");
}

#[gpui::test]
fn window_leave_visible(cx: &mut TestAppContext) {
    window_leave(cx, "visible");
}

fn window_leave(cx: &mut TestAppContext, phase: &str) {
    let source = Arc::new(Paused::default());
    let mut ui = start(cx, phase, &[("a.png", vec![])], Some(source.clone()));
    let at = ui.area("item-0").center();
    ui.movement(at);
    ui.advance(if phase == "timer" { 200 } else { 350 });
    let pending = source.0.lock().unwrap().pop();
    assert_eq!(pending.is_some(), phase != "timer");
    let late = if phase == "visible" {
        pending.unwrap().1.send(()).unwrap();
        ui.cx.run_until_parked();
        ui.area("hover-preview");
        None
    } else {
        pending
    };
    ui.window_hover(false);
    ui.hidden();
    if let Some((request, done)) = late {
        assert!(request.cancel.is_cancelled());
        done.send(()).unwrap();
    }
    ui.advance(600);
    ui.hidden();
    assert!(source.0.lock().unwrap().is_empty());
    ui.window_hover(true);
    ui.advance(400);
    assert!(source.0.lock().unwrap().is_empty());
    ui.movement(at);
    ui.advance(349);
    assert!(source.0.lock().unwrap().is_empty());
    ui.advance(1);
    let (_, done) = source.0.lock().unwrap().pop().unwrap();
    done.send(()).unwrap();
    ui.cx.run_until_parked();
    ui.area("hover-preview");
    ui.press("escape");
    ui.window_hover(false);
    ui.window_hover(true);
    ui.movement(at);
    ui.advance(350);
    assert_eq!(source.0.lock().unwrap().len(), 1);
    let (_, done) = source.0.lock().unwrap().pop().unwrap();
    done.send(()).unwrap();
    ui.cx.run_until_parked();
    ui.area("hover-preview");
}

#[gpui::test]
fn cancel_while_waiting_loading_and_visible(cx: &mut TestAppContext) {
    let fake = Arc::new(Paused::default());
    let mut ui = start(
        cx,
        "cancel",
        &[("1.png", vec![]), ("2.png", vec![])],
        Some(fake.clone()),
    );
    ui.press("ctrl-t");
    for phase in 0..3 {
        for action in [
            "leave",
            "wheel",
            "sort",
            "reload",
            "mode",
            "switch",
            "close",
            "disable",
            "resize",
            "deactivate",
            "middle",
            "key",
            "context",
            "navigate",
        ] {
            assert!(fake.0.lock().unwrap().is_empty(), "{phase} {action}");
            ui.leave();
            let pos = ui.area("item-0").center();
            ui.movement(pos);
            ui.advance(if phase == 0 { 200 } else { 350 });
            let pending = if phase == 0 {
                None
            } else {
                let (req, tx) = fake
                    .0
                    .lock()
                    .unwrap()
                    .pop()
                    .unwrap_or_else(|| panic!("無請求 {phase} {action}"));
                assert!(!req.cancel.is_cancelled());
                if phase == 2 {
                    tx.send(()).unwrap();
                    ui.cx.run_until_parked();
                    ui.area("hover-preview");
                    None
                } else {
                    Some((req, tx))
                }
            };
            let old = ui.pane();
            let index = ui.browser.read_with(ui.cx, |b, _| b.active_tab());
            match action {
                "leave" => ui.leave(),
                "wheel" => ui.wheel(pos, false),
                "sort" => ui.update(|p, cx| p.sort_by(folderhelm::listing::SortColumn::Name, cx)),
                "reload" => ui.update(Pane::reload),
                "mode" => ui.update(|p, cx| {
                    p.set_mode(
                        if p.mode() == ViewMode::Details {
                            ViewMode::List
                        } else {
                            ViewMode::Details
                        },
                        cx,
                    )
                }),
                "switch" => ui.cx.update(|w, cx| {
                    ui.browser
                        .update(cx, |b, cx| b.activate_tab(1 - index, w, cx))
                }),
                "close" => ui
                    .cx
                    .update(|w, cx| ui.browser.update(cx, |b, cx| b.close_tab(index, w, cx))),
                "disable" => ui.update(|p, cx| p.set_previews(false, cx)),
                "resize" => ui
                    .cx
                    .simulate_resize(size(px(850. + phase as f32 * 10.), px(520.))),
                "deactivate" => ui.cx.deactivate_window(),
                "middle" => ui.click(pos, MouseButton::Middle, 1),
                "key" => ui.press("home"),
                "context" => ui.click(pos, MouseButton::Right, 1),
                "navigate" => {
                    let path = ui.root.join("missing");
                    ui.update(|p, cx| p.navigate(Location::Folder(path), cx));
                }
                _ => unreachable!(),
            }
            ui.cx.run_until_parked();
            if let Some((req, tx)) = pending {
                assert!(req.cancel.is_cancelled(), "{phase} {action}");
                tx.send(()).unwrap();
            }
            ui.advance(500);
            assert!(
                fake.0.lock().unwrap().is_empty(),
                "意外重啟 {phase} {action}"
            );
            old.read_with(ui.cx, |p, _| {
                assert!(p.preview_info().is_none(), "{phase} {action}")
            });
            ui.hidden();
            match action {
                "close" => ui.press("ctrl-t"),
                "disable" => ui.update(|p, cx| p.set_previews(true, cx)),
                "deactivate" => {
                    ui.movement(pos);
                    ui.advance(500);
                    assert!(fake.0.lock().unwrap().is_empty());
                    ui.cx.update(|w, _| w.activate_window());
                }
                "context" => ui.press("escape"),
                "navigate" => ui.update(Pane::go_back),
                _ => {}
            }
            ui.cx.run_until_parked();
        }
    }
}

#[gpui::test]
fn no_hover_during_drag_or_question(cx: &mut TestAppContext) {
    let mut ui = start(
        cx,
        "drag",
        &[("a.png", solid(Kind::Png, 32, 16, RED)), ("b.cmd", vec![])],
        None,
    );
    let pos = ui.area("item-0").center();
    ui.cx.simulate_event(MouseMoveEvent {
        position: pos,
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    });
    ui.advance(500);
    ui.hidden();
    ui.hover("item-0");
    ui.cx.simulate_event(gpui::ModifiersChangedEvent {
        modifiers: Modifiers {
            shift: true,
            ..Default::default()
        },
        ..Default::default()
    });
    ui.hidden();
    ui.cx.simulate_event(gpui::ModifiersChangedEvent::default());
    ui.hover("item-0");
    let pane = ui.pane();
    ui.cx.update(|w, cx| {
        pane.update(cx, |p, cx| {
            p.select_row(1);
            p.open_selected(w, cx);
        })
    });
    ui.cx.run_until_parked();
    assert!(ui.read(Pane::question).is_some());
    ui.hidden();
    ui.movement(pos);
    ui.advance(500);
    ui.hidden();
    ui.press("escape");
    assert!(ui.opener.take().is_empty());
    ui.leave();
    for i in 0..50 {
        fs::write(ui.root.join(format!("c{i}.txt")), []).unwrap();
    }
    ui.update(Pane::reload);
    ui.hover("item-0");
    let track = ui.read(|p| p.scroll_handle().0.borrow().base_handle.bounds());
    let start = point(track.right() - px(4.), track.top() + px(8.));
    ui.cx.simulate_event(MouseDownEvent {
        position: start,
        button: MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    ui.hidden();
    ui.cx.simulate_event(MouseMoveEvent {
        position: track.center(),
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    });
    ui.cx.simulate_event(MouseUpEvent {
        position: track.center(),
        button: MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    ui.advance(600);
    assert!(ui.read(|p| p.scroll_handle().0.borrow().base_handle.offset().y) < px(0.));
    ui.hidden();
}

#[gpui::test]
fn moving_in_pending_row_does_not_cover_pointer(cx: &mut TestAppContext) {
    let mut ui = start(
        cx,
        "moving",
        &[("a.png", solid(Kind::Png, 64, 32, WHITE))],
        None,
    );
    let at = ui.area("item-0").center();
    ui.movement(at);
    ui.advance(300);
    let moved = at - point(px(80.), px(0.));
    ui.movement(moved);
    ui.advance(50);
    let b = ui.area("hover-preview");
    assert!(!b.contains(&moved));
    ui.movement(moved + point(px(1.), px(0.)));
    assert_eq!(b, ui.area("hover-preview"));
}

#[gpui::test]
fn keyboard_switch_is_independent(cx: &mut TestAppContext) {
    let mut ui = start(cx, "keyboard", &[("a.png", vec![])], None);
    // 大圖示沒有詳細資料欄頭，從清單往前第四站為預覽。
    ui.update(|p, cx| p.set_mode(ViewMode::LargeIcons, cx));
    for _ in 0..4 {
        ui.press("shift-tab");
    }
    for enabled in [false, true] {
        ui.press("space");
        assert_eq!(ui.read(Pane::previews), enabled);
        assert!(ui.read(Pane::thumbnails));
    }
}

#[gpui::test]
fn unsupported_and_same_path_reentry(cx: &mut TestAppContext) {
    let fake = Arc::new(Paused::default());
    let mut ui = start(
        cx,
        "same",
        &[
            ("folder.png/child.png", vec![]),
            ("a.txt", vec![]),
            ("b.png", vec![]),
        ],
        Some(fake.clone()),
    );
    for id in ["item-0", "item-1"] {
        let pos = ui.area(id).center();
        ui.movement(pos);
        ui.advance(400);
        assert!(fake.0.lock().unwrap().is_empty());
    }
    let at = ui.area("item-2").center();
    ui.movement(at);
    ui.advance(350);
    let (old, late) = fake.0.lock().unwrap().pop().unwrap();
    ui.leave();
    ui.movement(at);
    ui.advance(350);
    assert!(old.cancel.is_cancelled());
    late.send(()).unwrap();
    ui.cx.run_until_parked();
    ui.hidden();
    let (new, done) = fake.0.lock().unwrap().pop().unwrap();
    assert_eq!(old.path, new.path);
    done.send(()).unwrap();
    ui.cx.run_until_parked();
    ui.area("hover-preview");
    ui.update(|p, cx| p.navigate(Location::Demo, cx));
    let pos = ui.area("item-0").center();
    ui.movement(pos);
    ui.advance(500);
    ui.hidden();
    assert!(fake.0.lock().unwrap().is_empty());
}
