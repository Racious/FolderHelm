//! 框選起點固定在內容座標，游標保留視窗座標。捲動後再換算終點。
use super::{Pane, open::Opening, selection::Selection, theme};
use gpui::{
    BorderStyle, Bounds, Context, DispatchPhase, Entity, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, Task, Window,
    canvas, point, prelude::*, px, quad, size,
};
use std::time::Duration;

type Pos = Point<Pixels>;

#[derive(Default)]
pub(super) struct Marquee {
    drag: Option<Drag>,
    pub blocked: bool,
    pub suppress: bool,
    tick: Option<Task<()>>,
}
struct Drag {
    start: Pos,
    cursor: Pos,
    mods: Modifiers,
    before: Option<Selection>,
}

fn rect(a: Pos, b: Pos) -> Bounds<Pixels> {
    Bounds::new(
        point(a.x.min(b.x), a.y.min(b.y)),
        size((a.x - b.x).abs(), (a.y - b.y).abs()),
    )
}

impl Pane {
    pub fn marquee_active(&self) -> bool {
        self.marquee
            .drag
            .as_ref()
            .is_some_and(|d| d.before.is_some())
    }
    pub(super) fn finish_marquee(&mut self, cx: &mut Context<Self>) {
        if self.marquee.drag.take().is_some() {
            // move_marquee 跨過門檻後才會擋下單擊。排序中斷按下動作時保留原判定。
            self.marquee.tick = None;
            cx.notify();
        }
    }
    pub(super) fn cancel_marquee(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.marquee.drag.as_mut().and_then(|d| d.before.take()) {
            self.selection = before;
            self.update_multi_label();
        }
        self.finish_marquee(cx);
    }
    pub(super) fn begin_marquee(
        &mut self,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let h = self.scroll.0.borrow().base_handle.clone();
        let b = h.bounds();
        if self.marquee.blocked
            || !b.contains(&e.position)
            || e.position.x >= b.right() - theme::SCROLLBAR_WIDTH
            || self.controls.menu_open
            || self.context.is_open()
            || matches!(self.opening, Opening::Asking(_))
        {
            return;
        }
        w.focus(&self.list_focus, cx);
        self.marquee.drag = Some(Drag {
            start: e.position - b.origin - h.offset(),
            cursor: e.position,
            mods: e.modifiers,
            before: None,
        });
    }

    fn move_marquee(&mut self, pos: Pos, cx: &mut Context<Self>) {
        let Some(layout) = self.drawn_layout() else {
            return;
        };
        let Some(d) = &mut self.marquee.drag else {
            return;
        };
        let h = self.scroll.0.borrow().base_handle.clone();
        let b = h.bounds();
        let end = pos - b.origin - h.offset();
        let delta = end - d.start;
        if d.before.is_none() && f32::from(delta.x).hypot(f32::from(delta.y)) <= 4. {
            return;
        }
        d.cursor = pos;
        let before = d.before.get_or_insert_with(|| self.selection.clone());
        let area = rect(d.start, end);
        let count = self.listing.row_count();
        let mut next = if d.mods.control || d.mods.shift {
            before.clone()
        } else {
            Selection::default()
        };
        let mut nearest = None;
        let mut best = f32::INFINITY;
        let row = |y: Pixels| ((y - layout.mode.top_padding()) / layout.stride).max(0.) as usize;
        for r in row(area.top())..(row(area.bottom()) + 1).min(layout.row_count(count)) {
            let top = layout.mode.top_padding() + layout.stride * r as f32;
            if top > area.bottom() || top + layout.cell.height <= area.top() {
                continue;
            }
            for item in layout.items_in(r, count) {
                let left = layout.mode.padding()
                    + (layout.cell.width + layout.column_gap()) * (item % layout.columns) as f32;
                if left > area.right() || left + layout.cell.width <= area.left() {
                    continue;
                }
                let id = self.listing.entry_index_at(item).unwrap();
                if !self.listing.is_visible(id) {
                    continue;
                }
                let dx = d.start.x - d.start.x.clamp(left, left + layout.cell.width);
                let dy = d.start.y - d.start.y.clamp(top, top + layout.cell.height);
                let dist = f32::from(dx).powi(2) + f32::from(dy).powi(2);
                if dist < best {
                    best = dist;
                    nearest = Some(id);
                }
                if !d.mods.control || !next.items.remove(&id) {
                    next.items.insert(id);
                }
            }
        }
        if nearest.is_some() {
            next.focus = nearest;
            next.origin = nearest;
        }
        self.marquee.suppress = true;
        self.selection = next;
        self.selection_changed();
        self.stop_preview(cx);
        self.schedule_scroll(cx);
        cx.notify();
    }

    fn edge_step(&self) -> Pixels {
        let Some(d) = &self.marquee.drag else {
            return px(0.);
        };
        let h = self.scroll.0.borrow().base_handle.clone();
        let b = h.bounds();
        if d.cursor.y < b.top() + px(24.) && h.offset().y < px(0.) {
            px(24.)
        } else if d.cursor.y > b.bottom() - px(24.) && -h.offset().y < h.max_offset().y {
            -px(24.)
        } else {
            px(0.)
        }
    }
    fn scroll_marquee(&mut self, step: Pixels, cx: &mut Context<Self>) {
        let Some(d) = &self.marquee.drag else { return };
        let h = self.scroll.0.borrow().base_handle.clone();
        let y = (h.offset().y + step).clamp(-h.max_offset().y, px(0.));
        h.set_offset(point(h.offset().x, y));
        self.move_marquee(d.cursor, cx);
    }
    fn schedule_scroll(&mut self, cx: &mut Context<Self>) {
        if self.marquee.tick.is_some() || self.edge_step() == px(0.) {
            return;
        }
        let delay = cx.background_executor().timer(Duration::from_millis(16));
        self.marquee.tick = Some(cx.spawn(async move |owner, cx| {
            delay.await;
            let _ = owner.update(cx, |p, cx| {
                p.marquee.tick = None;
                let step = p.edge_step();
                if step != px(0.) {
                    p.scroll_marquee(step, cx);
                }
            });
        }));
    }

    pub(super) fn marquee_layer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = cx.entity();
        let drag = self
            .marquee
            .drag
            .as_ref()
            .filter(|d| d.before.is_some())
            .map(|d| (d.start, d.cursor));
        let scroll = self.scroll.clone();
        canvas(
            |_, _, _| (),
            move |b, _, w, _| {
                if let Some((start, cursor)) = drag {
                    let bounds = rect(
                        b.origin + start + scroll.0.borrow().base_handle.offset(),
                        cursor,
                    )
                    .intersect(&b);
                    w.paint_quad(quad(
                        bounds,
                        px(0.),
                        theme::accent().opacity(0.14),
                        px(1.),
                        theme::accent(),
                        BorderStyle::default(),
                    ));
                }
                Self::follow_marquee(pane, w);
            },
        )
        .absolute()
        .inset_0()
    }

    // 捕捉階段永遠註冊，涵蓋尚未重繪就移動或放開的情況。
    fn follow_marquee(pane: Entity<Self>, w: &mut Window) {
        let down = pane.clone();
        w.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                down.update(cx, |p, cx| {
                    p.edit.outside = true;
                    p.finish_marquee(cx);
                    if e.button == MouseButton::Left {
                        p.marquee.blocked = false;
                        p.marquee.suppress = false;
                    }
                });
            }
        });
        let moves = pane.clone();
        w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && moves.read(cx).marquee.drag.is_some() {
                moves.update(cx, |p, cx| {
                    if e.pressed_button == Some(MouseButton::Left) {
                        p.move_marquee(e.position, cx);
                    } else {
                        p.finish_marquee(cx);
                    }
                });
            }
        });
        let wheel = pane.clone();
        w.on_mouse_event(move |e: &ScrollWheelEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && wheel.read(cx).marquee_active() {
                let step = match e.delta {
                    ScrollDelta::Pixels(p) => p.y,
                    ScrollDelta::Lines(l) => px(l.y * 36.),
                };
                wheel.update(cx, |p, cx| p.scroll_marquee(step, cx));
                cx.stop_propagation();
            }
        });
        w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture
                && pane.read(cx).edit.outside
                && pane.read(cx).edit.current.is_some()
                && !pane.read(cx).edit.asking
            {
                // 點選欄頭、換分頁等操作先取消編輯，其餘點擊才送出。
                let target = pane.clone();
                let epoch = pane.read(cx).edit.epoch;
                cx.defer(move |cx| {
                    target.update(cx, |p, cx| {
                        if p.edit.epoch == epoch && p.edit.outside {
                            p.submit_name(true, false, cx)
                        }
                    })
                });
            }
            if phase == DispatchPhase::Capture
                && e.button == MouseButton::Left
                && pane.read(cx).marquee.drag.is_some()
            {
                pane.update(cx, |p, cx| {
                    p.move_marquee(e.position, cx);
                    if p.marquee_active() {
                        p.finish_marquee(cx);
                    } else {
                        p.marquee.drag = None;
                    }
                });
            }
        });
    }
}

#[cfg(test)]
#[gpui::test]
fn pending_filter_and_batch(cx: &mut gpui::TestAppContext) {
    use super::{Browser, Entry, Location, Update};
    use crate::entry::EntryKind;
    use gpui::{ClickEvent, KeyDownEvent, Keystroke, MouseClickEvent};
    cx.executor().allow_parking();
    cx.update(crate::ui::init);
    let (browser, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    let pane = browser.read_with(cx, |b, _| b.pane().clone());
    cx.update(|w, cx| {
        pane.update(cx, |p, cx| {
            let g = p.listing.begin();
            let entry = |name: &str| Entry::new(name.into(), EntryKind::File, Some(4), None);
            assert!(p.receive(
                g,
                Update::Batch(vec![entry("a"), entry("b"), entry("aa")]),
                cx
            ));
            let all = KeyDownEvent {
                keystroke: Keystroke::parse("ctrl-a").unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            p.on_list_key(&all, w, cx);
            assert_eq!(p.selection_count(), 3);
            assert!(p.receive(g, Update::Batch(vec![entry("ab")]), cx));
            assert_eq!(p.selection_count(), 3);
            p.listing.set_filter("a");
            p.drop_hidden_selection();
            let click = |shift| {
                ClickEvent::Mouse(MouseClickEvent {
                    down: MouseDownEvent {
                        modifiers: Modifiers {
                            shift,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ..Default::default()
                })
            };
            p.on_row_click(1, &click(false), w, cx);
            assert_eq!(p.selection_count(), 0);
            p.on_row_click(0, &click(false), w, cx);
            p.on_row_click(2, &click(true), w, cx);
            assert_eq!(p.selection_count(), 2);
            assert!(!p.is_selected(1));
            p.on_list_key(&all, w, cx);
            assert_eq!(p.selection_count(), 3);
            assert!(!p.is_selected(1));
            let b = p.scroll.0.borrow().base_handle.bounds();
            let a = b.origin + point(px(2.), px(5.));
            let end = b.origin + point(px(100.), p.drawn_layout().unwrap().stride * 3.5);
            p.begin_marquee(
                &MouseDownEvent {
                    position: a,
                    ..Default::default()
                },
                w,
                cx,
            );
            p.move_marquee(end, cx);
            assert!(p.marquee_active());
            assert!(!p.is_selected(1));
            assert_eq!(p.selection_count(), 3);
            assert!(p.receive(g, Update::Batch(vec![entry("abc")]), cx));
            assert!(p.marquee_active());
            assert_eq!(p.selection_count(), 3);
            assert!(p.preview_info().is_none());
            p.finish_marquee(cx);
        })
    });
}
