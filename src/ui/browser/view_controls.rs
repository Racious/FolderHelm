//! 切換檢視與排序的控制項，以及底列。

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyView, App, Bounds, ClickEvent, Context, DispatchPhase, Entity, FocusHandle, FontWeight,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role,
    SharedString, Window, canvas, deferred, div, prelude::*, px,
};

use super::{
    FocusNext, FocusPrevious, Pane, ViewMode, check_box, glyph, icons, tool_button,
    window_is_compact,
};
use crate::{
    listing::{SortColumn, SortOrder},
    ui::theme::{self, icon},
};

pub(super) const COLUMNS: [SortColumn; 4] = [
    SortColumn::Name,
    SortColumn::Modified,
    SortColumn::Type,
    SortColumn::Size,
];

const SLIDER_WIDTH: Pixels = px(100.);
const SLIDER_THUMB: Pixels = px(12.);
/// 相鄰兩段的距離。
fn slider_step() -> Pixels {
    (SLIDER_WIDTH - SLIDER_THUMB) / (ViewMode::ALL.len() - 1) as f32
}

pub(super) fn column_label(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "名稱",
        SortColumn::Modified => "修改日期",
        SortColumn::Type => "類型",
        SortColumn::Size => "大小",
    }
}

/// 排序選單與檢視滑桿的狀態。
pub(super) struct ViewControls {
    pub(super) menu_open: bool,
    menu_button: FocusHandle,
    menu_items: [FocusHandle; 4],
    slider_focus: FocusHandle,
    /// 上次繪製時滑桿的位置。
    slider_track: Rc<Cell<Bounds<Pixels>>>,
    pub(super) slider_dragging: bool,
}

impl ViewControls {
    pub(super) fn new(cx: &mut Context<Pane>) -> Self {
        Self {
            menu_open: false,
            menu_button: cx.focus_handle().tab_stop(true),
            menu_items: std::array::from_fn(|_| cx.focus_handle()),
            slider_focus: cx.focus_handle().tab_stop(true),
            slider_track: Rc::default(),
            slider_dragging: false,
        }
    }
}

/// 滑鼠停留時顯示被截斷的完整文字。
struct FullText(SharedString);

impl Render for FullText {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(520.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::line())
            .bg(theme::surface())
            .font_family(theme::FONT)
            .text_size(px(12.))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

impl Pane {
    /// 往大或往小切換，到兩端停止。
    pub(super) fn step_mode(&mut self, steps: isize, cx: &mut Context<Self>) {
        self.set_mode(self.mode().stepped(steps), cx);
    }

    /// 以滑鼠操作後回到清單，可接著用方向鍵。以鍵盤操作時，焦點留在控制項。
    fn after_control(&self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(event, ClickEvent::Keyboard(_)) {
            window.focus(&self.list_focus, cx);
        }
    }

    // ---- 檢視與排序列 ----

    pub(super) fn render_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let modes = ViewMode::ALL.map(|mode| self.render_mode(mode, cx));
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(14.))
            .py(px(8.))
            .border_b_1()
            .border_color(theme::line())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("modes")
                            .role(Role::Toolbar)
                            .aria_label("檢視")
                            .flex()
                            .flex_wrap()
                            .gap(px(2.))
                            .children(modes),
                    )
                    .child(self.render_preview_switch(cx))
                    .child(self.render_thumbnail_switch(cx)),
            )
            .child(self.render_sort(cx))
    }

    fn render_preview_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let enabled = self.previews();
        check_box("previews", "預覽", "懸停預覽圖片", enabled)
            .aria_description("在圖片上停留片刻，顯示圖片、尺寸與檔案大小")
            .on_click(cx.listener(move |this, event, window, cx| {
                this.set_previews(!enabled, cx);
                this.after_control(event, window, cx);
            }))
    }

    fn render_thumbnail_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let enabled = self.thumbnails();
        check_box("thumbnails", "縮圖", "顯示圖片縮圖", enabled)
            .aria_description("用於中圖示、大圖示與特大圖示")
            .on_click(cx.listener(move |this, event, window, cx| {
                this.set_thumbnails(!enabled, cx);
                this.after_control(event, window, cx);
            }))
    }

    fn render_mode(&self, mode: ViewMode, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let index = mode.index();
        let current = mode == self.mode();
        let color = if current {
            theme::accent()
        } else {
            theme::text()
        };
        div()
            .id(("mode", index))
            .debug_selector(|| format!("mode-{index}"))
            .role(Role::Button)
            .aria_label(mode.label())
            // 按鈕若標示選取狀態，UIA 會失去 Invoke，改以說明表達。
            .when(current, |button| button.aria_description("目前的檢視"))
            .focusable()
            .tab_stop(true)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.))
            .h(px(34.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(if current {
                theme::accent().opacity(0.35)
            } else {
                gpui::transparent_black()
            })
            .whitespace_nowrap()
            .text_color(color)
            .cursor_pointer()
            .focus_visible(|style| style.border_color(theme::accent()))
            .map(|button| {
                if current {
                    button
                        .bg(theme::selected())
                        .font_weight(FontWeight::SEMIBOLD)
                } else {
                    button.hover(|style| style.bg(theme::hover()))
                }
            })
            .child(icons::mode_icon(mode, color))
            .child(mode.label())
            .on_click(cx.listener(move |this, event, window, cx| {
                this.set_mode(mode, cx);
                this.after_control(event, window, cx);
            }))
    }

    fn render_sort(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = column_label(self.listing().column());
        let (arrow, order, other) = match self.listing().order() {
            SortOrder::Ascending => (icon::UP, "遞增", "遞減"),
            SortOrder::Descending => (icon::DOWN, "遞減", "遞增"),
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.))
            .child(
                tool_button("sort-order", arrow, "排序方向", true)
                    .debug_selector(|| "sort-order".into())
                    .aria_description(format!("目前{order}，按一下改為{other}"))
                    .on_click(cx.listener(|this, event, window, cx| {
                        this.sort_by(this.listing().column(), cx);
                        this.after_control(event, window, cx);
                    })),
            )
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id("sort-menu")
                            .debug_selector(|| "sort-menu".into())
                            .role(Role::Button)
                            .aria_label(format!("排序依據：{label}"))
                            .aria_expanded(self.controls.menu_open)
                            .track_focus(&self.controls.menu_button)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .w(px(100.))
                            .h(px(32.))
                            .px(px(9.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::hover()))
                            .focus_visible(|style| style.border_color(theme::accent()))
                            .child(label)
                            .child(glyph(icon::EXPAND, theme::label()).text_size(px(10.)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_sort_menu(window, cx);
                            })),
                    )
                    .when(self.controls.menu_open, |sort| {
                        sort.child(deferred(self.render_sort_menu(cx)))
                    }),
            )
    }

    fn render_sort_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let current = self.listing().column();
        let items = COLUMNS.iter().zip(&self.controls.menu_items).enumerate();
        let items: Vec<_> = items
            .map(|(index, (&column, focus))| {
                div()
                    .id(("sort-by", index))
                    .debug_selector(|| format!("sort-by-{index}"))
                    .role(Role::MenuItemRadio)
                    .aria_label(column_label(column))
                    .aria_toggled(if column == current {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .track_focus(focus)
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .focus(|style| style.bg(theme::selected()))
                    .when(column == current, |item| {
                        item.text_color(theme::accent())
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(column_label(column))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_sort_menu(cx);
                        window.focus(&this.list_focus, cx);
                        if this.listing().column() != column {
                            this.sort_by(column, cx);
                        }
                    }))
            })
            .collect();
        div()
            .id("sort-options")
            .role(Role::Menu)
            .aria_label("排序依據")
            .occlude()
            .on_key_down(cx.listener(Self::on_sort_menu_key))
            // 選單開著時，Tab 只離開選單。
            .on_action(
                cx.listener(|this, _: &FocusNext, window, cx| this.leave_sort_menu(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FocusPrevious, window, cx| this.leave_sort_menu(window, cx)),
            )
            .absolute()
            .top(px(34.))
            .right_0()
            .w(px(130.))
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line())
            .bg(theme::surface())
            .shadow_md()
            .children(items)
    }

    /// 選單開啟時蓋住整個分頁，點選其他位置只會關閉選單。
    pub(super) fn render_menu_backdrop(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        self.controls.menu_open.then(|| {
            div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.prevent_default();
                    this.leave_sort_menu(window, cx);
                }),
            )
        })
    }

    fn open_sort_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.listing().column();
        let index = COLUMNS.iter().position(|&column| column == current);
        self.controls.menu_open = true;
        window.focus(&self.controls.menu_items[index.unwrap_or(0)], cx);
        cx.notify();
    }

    fn close_sort_menu(&mut self, cx: &mut Context<Self>) {
        self.controls.menu_open = false;
        cx.notify();
    }

    fn leave_sort_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sort_menu(cx);
        window.focus(&self.controls.menu_button, cx);
    }

    fn on_sort_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let items = &self.controls.menu_items;
        let last = items.len() - 1;
        let current = items.iter().position(|item| item.is_focused(window));
        let current = current.unwrap_or(0);
        let next = match event.keystroke.key.as_str() {
            "up" => current.saturating_sub(1),
            "down" => (current + 1).min(last),
            "home" => 0,
            "end" => last,
            "escape" => {
                self.leave_sort_menu(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        window.focus(&items[next], cx);
        cx.stop_propagation();
    }

    /// 焦點因其他操作離開選單時，一併關閉選單。
    pub(super) fn close_unfocused_menu(&mut self, window: &Window) {
        let items = &self.controls.menu_items;
        if !items.iter().any(|item| item.is_focused(window)) {
            self.controls.menu_open = false;
        }
    }

    // ---- 底列 ----

    pub(super) fn update_multi_label(&mut self) {
        let n = self.selection_count();
        self.multi_label = (n > 1).then(|| {
            let mut folders = 0;
            let mut bytes = 0u64;
            for &id in &self.selection.items {
                let e = self.listing.entry(id).unwrap();
                if e.is_folder() {
                    folders += 1;
                } else {
                    bytes = bytes.saturating_add(e.size.unwrap_or_default());
                }
            }
            let files = n - folders;
            let mut parts = Vec::new();
            if folders > 0 {
                parts.push(format!("{folders} 個資料夾"));
            }
            if files > 0 {
                parts.push(format!("{files} 個檔案"));
            }
            let mut text = format!("已選取 {n} 個項目（{}）", parts.join("、"));
            if files > 0 {
                text.push_str(&format!("　檔案共 {}", crate::entry::format_size(bytes)));
            }
            text
        });
    }

    /// 選取項目的完整名稱、類型與大小；搜尋結果連同所在的資料夾。
    pub fn selection_label(&self) -> Option<String> {
        if let Some(label) = &self.multi_label {
            return Some(label.clone());
        }
        let entry = self.selected_entry()?;
        let mut text = entry.relative_path().to_string_lossy().into_owned();
        for detail in [entry.type_label(), entry.size_label()] {
            if !detail.is_empty() {
                text.push_str("　");
                text.push_str(&detail);
            }
        }
        Some(text)
    }

    pub(super) fn render_status(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let count = self.count_label();
        let mut notice = self.notice().cloned();
        let split = notice
            .as_ref()
            .and_then(|text| super::copy::split_warning(text))
            .map(|(text, warning)| (SharedString::from(text.to_owned()), warning));
        let warning = split.map(|(text, warning)| {
            notice = Some(text);
            warning
        });
        let roomy = !window_is_compact(window) && notice.is_none();
        let bar = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(12.))
            .h(px(36.))
            .px(px(17.))
            .text_size(px(12.))
            .text_color(theme::muted())
            .bg(theme::field())
            .border_t_1()
            .border_color(theme::line())
            .child(
                div()
                    .id("count")
                    .role(Role::Status)
                    .aria_label(count.clone())
                    .min_w_0()
                    .truncate()
                    .child(count),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(self.selection_label().map(|text| {
                        let text = SharedString::from(text);
                        div()
                            .id("selection")
                            .debug_selector(|| "selection".into())
                            .role(Role::Status)
                            .aria_label(if self.multi_label.is_some() {
                                text.to_string()
                            } else {
                                format!("已選取：{text}")
                            })
                            .truncate()
                            .child(text.clone())
                            .tooltip(move |_, cx: &mut App| -> AnyView {
                                cx.new(|_| FullText(text.clone())).into()
                            })
                    })),
            )
            .when_some(notice, |bar, notice| {
                bar.child(
                    div()
                        .id("notice")
                        .role(Role::Status)
                        .aria_label(notice.clone())
                        .min_w_0()
                        .truncate()
                        .text_color(theme::accent())
                        .child(notice),
                )
            })
            .when(roomy, |bar| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::label())
                        .child("Ctrl + 滾輪切換檢視"),
                )
            })
            .child(self.render_zoom(cx));
        let Some(warning) = warning else {
            return bar.into_any_element();
        };
        let id = if warning == super::copy::UPLOAD {
            "upload-warning"
        } else {
            "space-notice"
        };
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(Role::Status)
                    .aria_label(warning)
                    .px(px(17.))
                    .py(px(6.))
                    .text_size(px(13.))
                    .bg(theme::field())
                    .text_color(theme::accent())
                    .child(warning),
            )
            .child(bar)
            .into_any_element()
    }

    fn render_zoom(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mode = self.mode();
        let button = |id: &'static str, symbol, label, steps: isize, cx: &mut Context<Self>| {
            let enabled = mode.stepped(steps) != mode;
            tool_button(id, symbol, label, enabled)
                .debug_selector(move || id.into())
                .size(px(26.))
                .when(enabled, |button| {
                    button.on_click(cx.listener(move |this, event, window, cx| {
                        this.step_mode(steps, cx);
                        if this.mode().stepped(steps) == this.mode() {
                            // 到底後按鈕停用，焦點不能留在上面。
                            window.focus(&this.list_focus, cx);
                        } else {
                            this.after_control(event, window, cx);
                        }
                    }))
                })
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .debug_selector(|| "mode-name".into())
                    .w(px(52.))
                    .text_right()
                    .whitespace_nowrap()
                    .child(mode.label()),
            )
            .child(button("zoom-out", icon::REMOVE, "縮小", -1, cx))
            .child(self.render_slider(cx))
            .child(button("zoom-in", icon::ADD, "放大", 1, cx))
    }

    fn render_slider(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mode = self.mode();
        let track = self.controls.slider_track.clone();
        let pane = cx.entity();
        let filled = slider_step() * mode.index() as f32;
        let bar = |width| {
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .w(width)
                .h(px(4.))
                .rounded(px(2.))
        };
        div()
            .id("view-slider")
            .debug_selector(|| "view-slider".into())
            .role(Role::Slider)
            .aria_label("檢視大小")
            .aria_value(mode.label())
            .aria_numeric_value(mode.index() as f64)
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value((ViewMode::ALL.len() - 1) as f64)
            .aria_numeric_value_step(1.)
            .track_focus(&self.controls.slider_focus)
            .relative()
            .w(SLIDER_WIDTH)
            .h(px(20.))
            .rounded(px(4.))
            .cursor_pointer()
            .focus_visible(|style| style.bg(theme::selected()))
            .child(bar(SLIDER_WIDTH).bg(theme::thumb()))
            .child(bar(filled + SLIDER_THUMB / 2.).bg(theme::accent()))
            .child(
                div()
                    .debug_selector(|| "slider-thumb".into())
                    .absolute()
                    .top(px(4.))
                    .left(filled)
                    .size(SLIDER_THUMB)
                    .rounded_full()
                    .bg(theme::accent()),
            )
            .child(
                canvas(
                    move |bounds, _, _| track.set(bounds),
                    move |_, _, window, _| Self::follow_slider_drag(pane, window),
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_slider_down))
            .on_key_down(cx.listener(Self::on_slider_key))
    }

    fn on_slider_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        window.prevent_default();
        self.controls.slider_dragging = true;
        cx.notify();
        self.drag_slider(event.position.x, cx);
    }

    fn drag_slider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let from_first = x - self.controls.slider_track.get().left() - SLIDER_THUMB / 2.;
        let index = (from_first / slider_step()).round().max(0.) as usize;
        self.set_mode(ViewMode::ALL[index.min(ViewMode::ALL.len() - 1)], cx);
    }

    /// 拖曳中接收整個視窗的滑鼠事件，移到滑桿或視窗之外仍繼續。
    ///
    /// 每次繪製都要註冊，不能等拖曳開始：按下後的移動與放開，可能在下一次重繪之前就送達。
    fn follow_slider_drag(pane: Entity<Self>, window: &mut Window) {
        // 重新按下代表前一次拖曳已經放開；按在滑桿上時，隨後由滑桿重新開始。
        window.on_mouse_event({
            let pane = pane.clone();
            move |event: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    pane.update(cx, |pane, cx| pane.end_slider_drag(cx));
                }
            }
        });
        window.on_mouse_event({
            let pane = pane.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    pane.update(cx, |pane, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            pane.end_slider_drag(cx);
                        } else if pane.controls.slider_dragging {
                            pane.drag_slider(event.position.x, cx);
                        }
                    });
                }
            }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                pane.update(cx, |pane, cx| pane.end_slider_drag(cx));
            }
        });
    }

    pub(super) fn end_slider_drag(&mut self, cx: &mut Context<Self>) {
        if self.controls.slider_dragging {
            self.controls.slider_dragging = false;
            cx.notify();
        }
    }

    fn on_slider_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let last = ViewMode::ALL.len() as isize;
        let steps = match event.keystroke.key.as_str() {
            "left" | "down" => -1,
            "right" | "up" => 1,
            "home" => -last,
            "end" => last,
            _ => return,
        };
        self.step_mode(steps, cx);
        cx.stop_propagation();
    }
}
