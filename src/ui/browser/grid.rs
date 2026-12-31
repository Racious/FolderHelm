//! 檔案清單的繪製、捲動位置與方向鍵。六種檢視都以虛擬列繪製，一列可含多個項目。

use std::ops::Range;

use gpui::{
    ClickEvent, Context, DispatchPhase, HitboxBehavior, Pixels, Role, ScrollDelta, ScrollStrategy,
    ScrollWheelEvent, Size, Stateful, Window, canvas, div, point, prelude::*, px,
};

use super::{
    Layout, Pane, ViewMode, column_widths, icons::FileIcon, moved, search, sidebar_width,
    thumbnails,
};
use crate::{entry::Entry, ui::theme};

/// 副檔名比整個名稱欄還寬時，留給主檔名的寬度。
const STEM_ROOM: Pixels = px(40.);
/// 名稱的字級，與樣稿相同。繪製與量測都由此取得。
fn name_text(mode: ViewMode) -> Pixels {
    if mode.is_stacked() { px(13.) } else { px(14.) }
}

/// 上次繪製的排列方式與捲動基準。
#[derive(Default)]
pub(super) struct GridState {
    drawn: Option<Drawn>,
    /// 下次繪製時須看得見的項目位置。欄數可能在此之前改變，因此不直接記列數。
    reveal: Option<usize>,
    /// 沒有可見的選取時，作為基準的首個可見項目，以及當時設定的捲動距離。
    /// 距離沒有變動就沿用同一項，反覆調整寬度才不會逐漸偏移。
    anchor: Option<(usize, Pixels)>,
    /// 最近一次實際建立的列與項目。
    built_rows: Range<usize>,
    /// 尚未滿一級的 Ctrl+滾輪。
    wheel: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    layout: Layout,
    window: Size<Pixels>,
}

/// 拆成可截斷的前段與必須保留的副檔名。不限文字種類與長度，但含空白的結尾多半是句子。
pub fn split_name(name: &str) -> (&str, &str) {
    let is_extension = |text: &str| {
        !text.is_empty() && !text.contains(|c: char| c.is_whitespace() || c.is_control())
    };
    match name.rfind('.') {
        Some(dot) if dot > 0 && is_extension(&name[dot + 1..]) => name.split_at(dot),
        _ => (name, ""),
    }
}

/// 名稱可用的寬度：格子扣除框線、留白、圖示與其他欄位。
fn name_width(layout: &Layout, window: &Window) -> Pixels {
    let used = if layout.mode.is_stacked() {
        px(18.)
    } else {
        px(29.) + layout.mode.frame()
    };
    let columns = if layout.mode == ViewMode::Details {
        let [date, kind, size] = column_widths(window);
        date + kind + size
    } else {
        px(0.)
    };
    (layout.cell.width - used - columns).max(px(0.))
}

/// 副檔名最多佔用的寬度。放得下就完整保留，否則一併截斷，讓主檔名仍看得見。
fn extension_limit(extension: &str, mode: ViewMode, room: Pixels, window: &Window) -> Pixels {
    let run = window.text_style().to_run(extension.len());
    let text = extension.to_owned().into();
    let width = window
        .text_system()
        .shape_line(text, name_text(mode), &[run], None)
        .width;
    // 排版時文字寬度進位到整數。
    if width.ceil() <= room {
        room
    } else {
        room - STEM_ROOM.min(room / 2.)
    }
}

/// 空間不足時省略中間，副檔名一直看得見。
fn file_name(item: usize, entry: &Entry, layout: &Layout, window: &Window) -> gpui::Div {
    let (stem, extension) = if entry.is_folder() {
        (entry.name.as_str(), "")
    } else {
        split_name(&entry.name)
    };
    div()
        .flex()
        .min_w_0()
        .max_w_full()
        .text_size(name_text(layout.mode))
        .child(
            div()
                .debug_selector(|| format!("stem-{item}"))
                .min_w_0()
                .truncate()
                .child(stem.to_owned()),
        )
        .when(!extension.is_empty(), |name| {
            let room = name_width(layout, window);
            let limit = extension_limit(extension, layout.mode, room, window);
            name.child(
                div()
                    .debug_selector(|| format!("extension-{item}"))
                    .flex_shrink_0()
                    .max_w(limit)
                    .truncate()
                    .child(extension.to_owned()),
            )
        })
}

impl Pane {
    fn layout(&self, window: &Window) -> Layout {
        let width = window.viewport_size().width - sidebar_width(window);
        Layout::new(self.mode(), width, self.searching())
    }

    /// 最近一次繪製的排列方式。
    pub fn drawn_layout(&self) -> Option<Layout> {
        self.grid.drawn.map(|drawn| drawn.layout)
    }

    /// 最近一次繪製建立的列，用來證明清單是虛擬化的。
    pub fn built_rows(&self) -> Range<usize> {
        self.grid.built_rows.clone()
    }

    pub(super) fn columns(&self) -> usize {
        self.drawn_layout().map_or(1, |layout| layout.columns)
    }

    // ---- 捲動 ----

    pub(super) fn reveal(&mut self, item: usize) {
        self.grid.reveal = Some(item);
    }

    /// 換了資料或順序，原本的基準不再代表同一個項目。
    pub(super) fn forget_anchor(&mut self) {
        self.grid.anchor = None;
    }

    pub(super) fn scroll_to_top(&mut self) {
        self.grid.reveal = None;
        self.grid.anchor = None;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    /// 繪製前依新的排列調整捲動位置：可見的選取留在原處，否則以首個可見項目為準。
    pub(super) fn sync_layout(&mut self, window: &Window) {
        let layout = self.layout(window);
        let next = Drawn {
            layout,
            window: window.viewport_size(),
        };
        let previous = self.grid.drawn.replace(next);
        let handle = self.scroll.0.borrow().base_handle.clone();
        let (scrolled, height) = (-handle.offset().y, handle.bounds().size.height);
        let limit = handle.max_offset().y;
        // 捲動過就重新決定基準。接近結尾時，實際距離會被限制在最大值以內。
        self.grid.anchor = self
            .grid
            .anchor
            .filter(|(_, set)| ((*set).min(limit) - scrolled).abs() < px(1.));
        let mut reveal = self.grid.reveal.take();
        if let Some(previous) = previous.filter(|previous| *previous != next) {
            // 排列改變後，前一次點選不再算在同一格上。
            if previous.layout != layout {
                self.pressed = None;
            }
            let old = previous.layout;
            let selected = self
                .focused_row()
                .filter(|&item| old.shows(item, scrolled, height));
            // 不同檢視的列距可能相同，上方留白仍不同。
            let rearranged =
                (old.mode, old.columns, old.stride) != (layout.mode, layout.columns, layout.stride);
            if let Some(item) = selected {
                let distance = old.distance(item, scrolled);
                if rearranged {
                    let offset = -layout.scroll_keeping(item, distance);
                    handle.set_offset(point(px(0.), offset));
                }
                reveal = reveal.or(Some(item));
                self.grid.anchor = None;
            } else if rearranged && self.listing().row_count() > 0 {
                let first = old.items_in(old.first_row(scrolled), usize::MAX).start;
                let item = self.grid.anchor.map_or(first, |(item, _)| item);
                let item = item.min(self.listing().row_count() - 1);
                let offset = layout.scroll_to_first(item);
                handle.set_offset(point(px(0.), -offset));
                self.grid.anchor = Some((item, offset));
            }
        }
        if let Some(item) = reveal {
            let row = layout.position(item).0;
            // 清單新的高度要到排版後才知道，先以視窗高度的變化估計。
            let grown = previous.map_or(px(0.), |old| next.window.height - old.window.height);
            let room = height + grown - layout.mode.top_padding();
            if height > px(0.) && layout.stride > room {
                // 清單比一格還矮。靠下對齊時，圖示與名稱都看得見。
                self.scroll
                    .scroll_to_item_strict(row, ScrollStrategy::Bottom);
            } else {
                self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    // ---- 鍵盤 ----

    /// 移動 `rows` 列；多欄檢視的一列是整排項目。
    pub(super) fn move_rows(&mut self, rows: isize, cx: &mut Context<Self>) {
        self.move_selection(rows * self.columns() as isize, cx);
    }

    pub(super) fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(item) = moved(self.focused_row(), delta, self.listing().row_count()) {
            self.select_row(item);
            cx.notify();
        }
    }

    pub(super) fn page_rows(&self) -> isize {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        let stride = self
            .drawn_layout()
            .map_or(theme::ROW_HEIGHT, |layout| layout.stride);
        ((height / stride) as isize - 1).max(1)
    }

    // ---- 滾輪 ----

    /// 蓋在清單上、不影響點選的區域，搶在清單捲動之前接收 Ctrl+滾輪。
    pub(super) fn wheel_area(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && !pane.read(cx).marquee_active()
                        && event.modifiers.control
                        && hitbox.should_handle_scroll(window)
                    {
                        cx.stop_propagation();
                        pane.update(cx, |pane, cx| pane.on_zoom_wheel(event, cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    /// 滾輪一格為一級。觸控板會送出許多不滿一行的小段，累積滿一行才算一級。
    fn on_zoom_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let lines = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => pixels.y / px(20.),
        };
        if lines * self.grid.wheel < 0. {
            self.grid.wheel = 0.;
        }
        self.grid.wheel += lines;
        if self.grid.wheel.abs() >= 1. {
            let step = self.grid.wheel.signum() as isize;
            self.grid.wheel = 0.;
            self.step_mode(step, cx);
        }
    }

    // ---- 繪製 ----

    pub(super) fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        self.max_rows_built = self.max_rows_built.max(range.len());
        self.grid.built_rows = range.clone();
        let layout = self.layout(window);
        let count = self.listing().row_count();
        range
            .map(|row| {
                let items: Vec<_> = layout
                    .items_in(row, count)
                    .filter_map(|item| self.render_item(item, &layout, window, cx))
                    .collect();
                div()
                    .flex()
                    .items_start()
                    .gap(layout.column_gap())
                    .h(layout.stride)
                    .children(items)
            })
            .collect()
    }

    fn render_item(
        &self,
        item: usize,
        layout: &Layout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<gpui::Div>> {
        let index = self.listing().entry_index_at(item)?;
        let entry = self.listing().entry(index)?;
        let mode = layout.mode;
        let selected = self.is_selected(index);
        let focused = self.selection.focus == Some(index) && self.list_focus.is_focused(window);
        let place = self.searching().then(|| search::place_label(entry));
        let spoken = window.is_a11y_active().then(|| {
            let mut text = format!("{}，{}", entry.name, entry.type_label());
            let details = [entry.size_label(), entry.modified_label()];
            for detail in details.iter().chain(&place) {
                if !detail.is_empty() {
                    text.push('，');
                    text.push_str(detail);
                }
            }
            text
        });
        let icon = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(mode.frame())
            .debug_selector(|| format!("icon-{item}"))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|p, _, _, _| p.marquee.blocked = true),
            )
            .map(|icon| match self.thumbnail(entry, window, cx) {
                Some(image) => icon.child(thumbnails::draw(image, mode.frame())),
                None => icon.child(FileIcon::of(entry).draw(mode.icon())),
            });
        let name = div()
            .min_w_0()
            .max_w_full()
            .debug_selector(|| format!("name-{item}"))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|p, _, _, _| p.marquee.blocked = true),
            )
            .map(|name| {
                if self.edit.current.as_ref().is_some_and(|e| e.index == index) && !self.edit.asking
                {
                    name.w_full()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|p, _, _, cx| {
                                p.edit.outside = false;
                                cx.stop_propagation()
                            }),
                        )
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(|p, _, _, cx| {
                                p.edit.outside = false;
                                cx.stop_propagation()
                            }),
                        )
                        .child(self.edit.input.clone())
                } else {
                    name.child(file_name(item, entry, layout, window))
                }
            })
            .when_some(place, |name, place| {
                name.child(
                    div()
                        .debug_selector(|| format!("place-{item}"))
                        .truncate()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(theme::label())
                        .when(mode.is_stacked(), |place| place.text_center())
                        .child(place),
                )
            });
        let cell = div()
            .id(("row", index as usize))
            .when(self.is_cut(index), |cell| cell.opacity(0.45))
            .on_mouse_move(cx.listener(move |pane, _, _, _| pane.preview.hit = Some(index)))
            .debug_selector(|| format!("item-{item}"))
            .role(Role::ListBoxOption)
            .when_some(spoken, |cell, text| cell.aria_label(text))
            .aria_selected(selected)
            .aria_position_in_set(item + 1)
            .aria_size_of_set(self.listing().row_count())
            .when(focused, |cell| cell.aria_active_descendant())
            .flex()
            .flex_shrink_0()
            .items_center()
            .w(layout.cell.width)
            .h(layout.cell.height)
            .rounded(if mode.is_stacked() { px(8.) } else { px(5.) })
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                gpui::transparent_black()
            })
            .map(|cell| {
                if selected {
                    cell.bg(theme::selected())
                } else {
                    cell.hover(|style| style.bg(theme::hover()))
                }
            })
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.context_at(Some(index), event, window, cx)
                }),
            )
            .on_click(cx.listener(move |this, event, window, cx| {
                cx.stop_propagation();
                if this.edit.current.is_none() || this.edit.outside {
                    this.on_row_click(index, event, window, cx)
                }
            }));
        let faded = |part: gpui::Div| part.when(entry.hidden, |part| part.opacity(0.6));
        Some(if mode.is_stacked() {
            cell.flex_col()
                .gap(px(8.))
                .px(px(8.))
                .py(px(10.))
                .child(faded(icon))
                .child(faded(name))
        } else {
            let label = div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(9.))
                .child(icon)
                .child(name);
            cell.px(px(9.))
                .child(faded(label))
                .when(mode == ViewMode::Details, |cell| {
                    let [date, kind, size] = column_widths(window);
                    let column = |width, text: String| {
                        div()
                            .flex_shrink_0()
                            .w(width)
                            .truncate()
                            .text_color(theme::muted())
                            .child(text)
                    };
                    cell.child(column(date, entry.modified_label()))
                        .child(column(kind, entry.type_label()))
                        .child(column(size, entry.size_label()).text_right())
                })
        })
    }

    /// 點選清單的空白處，取消選取。
    pub(super) fn on_blank_click(
        &mut self,
        event: &ClickEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Enter 與空白鍵也會送出點選，但不是點在空白處。
        if !self.marquee.suppress
            && let ClickEvent::Mouse(e) = event
            && !e.down.modifiers.control
            && !e.down.modifiers.shift
        {
            self.set_selected(None);
            self.pressed = None;
            cx.notify();
        }
    }
}
