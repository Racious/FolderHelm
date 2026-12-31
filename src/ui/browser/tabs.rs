//! 主視窗：分頁與整個視窗共用的操作。每個分頁是獨立的 [`Pane`]。

use std::sync::Arc;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, MouseButton, MouseUpEvent, Pixels, Role,
    ScrollHandle, Window, div, point, prelude::*, px,
};

use super::{
    CloseTab, FocusFilter, FocusNext, FocusPath, FocusPrevious, GoBack, GoForward, GoUp, NewTab,
    NextTab, OpenSettings, Pane, PreviousTab, Reload, folder_icon, glyph, icons,
    thumbnails::Textures, tool_button, window_is_compact,
};
use crate::{
    cli::Location,
    open::Opener,
    paths::{self, Places},
    ui::{
        settings,
        theme::{self, icon},
        update::Updater,
    },
};

/// 分頁與間距合計的寬度。固定寬度，才能在繪製前算出捲動位置。
const TAB_STRIDE: Pixels = px(172.);
const TAB_GAP: Pixels = px(4.);
/// 分頁列左右留白，加上新增與設定按鈕，以及各部分的間距。
const STRIP_RESERVED: Pixels = px(107.);

/// 羅盤與名稱的寬度，讓分頁大致對齊左側導覽的右緣。視窗較窄時只留羅盤。
fn brand_width(window: &Window) -> Pixels {
    if window_is_compact(window) {
        px(25.)
    } else if window.viewport_size().width <= px(1050.) {
        px(145.)
    } else {
        px(181.)
    }
}

struct Tab {
    id: u64,
    pane: Entity<Pane>,
    focus: FocusHandle,
}

pub struct Browser {
    /// 至少有一個。
    pub(super) files: super::operations::Files,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    strip: ScrollHandle,
    /// 下次繪製時，讓目前的分頁出現在畫面內。
    reveal_active: bool,
    places: Entity<Places>,
    /// 沒有更新功能的模式為 `None`，此時不顯示設定入口。
    pub(super) updater: Option<Entity<Updater>>,
    /// 預設為 `None`，不能開啟檔案；只有一般瀏覽才接上系統。
    opener: Option<Arc<dyn Opener>>,
    pub(super) textures: Textures,
    _preview_keys: gpui::Subscription,
    window_hovered: Box<dyn Fn(&Window) -> bool>,
}

impl Browser {
    pub fn new(location: Location, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_window_hover(location, window, cx, Window::is_window_hovered)
    }

    /// GPUI 測試視窗沒有提供切換游標是否在視窗內的介面。
    pub fn new_with_window_hover(
        location: Location,
        window: &mut Window,
        cx: &mut Context<Self>,
        window_hovered: impl Fn(&Window) -> bool + 'static,
    ) -> Self {
        let places = cx.new(|_| Places::default());
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        let owner = cx.weak_entity();
        window.on_window_should_close(cx, move |w, cx| {
            owner
                .update(cx, |this, cx| this.allow_close(w, cx))
                .unwrap_or(true)
        });
        cx.observe_window_bounds(window, |this, _, _| this.reveal_active = true)
            .detach();
        let mut this = Self {
            files: Default::default(),
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            strip: ScrollHandle::new(),
            reveal_active: true,
            places,
            updater: None,
            opener: None,
            textures: Textures::default(),
            _preview_keys: Self::preview_keys(window, cx),
            window_hovered: Box::new(window_hovered),
        };
        this.open_tab(location, window, cx);
        this
    }

    pub(crate) fn load_places(&self, cx: &mut Context<Self>) {
        let loading = self.places.downgrade();
        cx.spawn(async move |_, cx| {
            let loaded = cx.background_spawn(async { paths::load_places() }).await;
            loading
                .update(cx, |places, cx| {
                    *places = loaded;
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
    // ---- 分頁 ----

    /// 在最後新增分頁並切換過去；不沿用其他分頁的歷史、排序與搜尋。
    pub fn open_tab(&mut self, location: Location, window: &mut Window, cx: &mut Context<Self>) {
        let places = self.places.clone();
        let opener = self.opener.clone();
        let pane = cx.new(|cx| Pane::new(location, places, opener, window, cx));
        pane.update(cx, |p, _| {
            p.edit.enabled = self.files.ops.is_some();
            p.edit.clipboard = self.files.clipboard.clone();
            p.edit.cut = self.files.cut.clone();
            p.edit.can_trash = self.files.recycler.is_some();
        });
        cx.subscribe_in(&pane, window, Self::transfer).detach();
        cx.subscribe(&pane, Self::request).detach();
        cx.subscribe_in(
            &pane,
            window,
            |this, source, event: &super::context_menu::OpenInTab, window, cx| {
                if this.pane() == source {
                    this.open_tab(Location::Folder(event.0.clone()), window, cx);
                }
            },
        )
        .detach();
        self.tabs.push(Tab {
            id: self.next_id,
            pane,
            focus: cx.focus_handle().tab_stop(true),
        });
        self.next_id += 1;
        self.activate_tab(self.tabs.len() - 1, window, cx);
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let location = self.pane().read(cx).location().clone();
        self.open_tab(location, window, cx);
    }

    /// 切換分頁，焦點移到檔案清單。離開的分頁放棄尚未完成的開檔與縮圖。
    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.pane.update(cx, |pane, cx| {
                pane.cancel_opening(cx);
                pane.release_thumbnails(cx);
            });
        }
        self.active = index.min(self.tabs.len() - 1);
        self.reveal_active = true;
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    /// 關閉分頁，並取消它尚未完成的讀取。最後一個分頁不關閉。
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 || index >= self.tabs.len() {
            return;
        }
        // 其他地方可能仍持有這個分頁，不能只靠它釋放時才取消。
        self.tabs[index].pane.update(cx, |pane, cx| {
            pane.cancel_opening(cx);
            pane.release_thumbnails(cx);
        });
        self.tabs.remove(index);
        // 關閉目前的分頁後，由右側的分頁遞補。
        let active = if index < self.active {
            self.active - 1
        } else {
            self.active
        };
        self.activate_tab(active, window, cx);
    }

    fn close_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.index_of(id) {
            self.close_tab(index, window, cx);
        }
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// 向右或向左切換，到底後繞回另一端。
    fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        let step = if forward { 1 } else { count - 1 };
        self.activate_tab((self.active + step) % count, window, cx);
    }

    pub(super) fn panes(&self) -> impl Iterator<Item = &Entity<Pane>> {
        self.tabs.iter().map(|t| &t.pane)
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    /// 捲動到看得見第 `index` 個分頁的位置。
    fn reveal_tab(&self, index: usize, window: &Window) {
        let width = window.viewport_size().width - STRIP_RESERVED - brand_width(window);
        let left = TAB_STRIDE * index as f32;
        let right = left + TAB_STRIDE - TAB_GAP;
        let current = -self.strip.offset().x;
        let target = current.min(left).max(right - width).max(px(0.));
        self.strip.set_offset(point(-target, px(0.)));
    }

    fn render_strip(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let focused = self
            .tabs
            .iter()
            .position(|tab| tab.focus.is_focused(window));
        if let Some(index) = focused.or(self.reveal_active.then_some(self.active)) {
            self.reveal_tab(index, window);
        }
        let closable = self.tabs.len() > 1;
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let id = tab.id;
                let active = index == self.active;
                let pane = tab.pane.read(cx);
                let title = pane.title();
                div()
                    .id(("tab", id))
                    .debug_selector(|| format!("tab-{index}"))
                    .role(Role::Tab)
                    .aria_label(format!("分頁 {}：{}", index + 1, pane.location_label()))
                    .aria_selected(active)
                    .track_focus(&tab.focus)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .w(TAB_STRIDE - TAB_GAP)
                    .h(px(41.))
                    .gap(px(8.))
                    .pl(px(10.))
                    .pr(px(4.))
                    .rounded_t(px(9.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .map(|tab| {
                        if active {
                            tab.bg(theme::surface())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                        } else {
                            tab.text_color(theme::muted())
                                .hover(|style| style.bg(theme::hover()))
                        }
                    })
                    .focus_visible(|style| style.border_color(theme::accent()))
                    .child(folder_icon(
                        gpui::transparent_black(),
                        if active {
                            theme::accent()
                        } else {
                            theme::file_line()
                        },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .when(closable, |tab| {
                        tab.child(
                            div()
                                .id("close")
                                .debug_selector(|| format!("close-tab-{index}"))
                                .role(Role::Button)
                                .aria_label(format!("關閉分頁 {}", index + 1))
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded(px(4.))
                                .hover(|style| style.bg(theme::selected()))
                                .child(glyph(icon::CLOSE, theme::label()).text_size(px(10.)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_id(id, window, cx);
                                })),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(index) = this.index_of(id) {
                            this.activate_tab(index, window, cx);
                        }
                    }))
            })
            .collect();
        div()
            .flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(5.))
            .h(px(48.))
            .px(px(14.))
            .child(
                div()
                    .debug_selector(|| "brand".into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(9.))
                    .w(brand_width(window))
                    .h(px(41.))
                    .child(icons::compass())
                    .when(!window_is_compact(window), |brand| {
                        brand.child(
                            div()
                                .text_size(px(16.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("FolderHelm"),
                        )
                    }),
            )
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .aria_label("分頁")
                    .flex()
                    .min_w_0()
                    .gap(TAB_GAP)
                    .overflow_x_scroll()
                    .track_scroll(&self.strip)
                    .children(tabs),
            )
            .child(
                tool_button("new-tab", icon::ADD, "新增分頁", true)
                    .debug_selector(|| "new-tab".into())
                    .flex_shrink_0()
                    .mb(px(4.))
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
            )
            .child(div().flex_1())
            .when(self.updater.is_some(), |strip| {
                strip.child(
                    tool_button("settings", icon::SETTINGS, "設定", true)
                        .debug_selector(|| "open-settings".into())
                        .flex_shrink_0()
                        .mb(px(4.))
                        .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                )
            })
    }

    /// 目前顯示的分頁。
    pub fn pane(&self) -> &Entity<Pane> {
        &self.tabs[self.active].pane
    }

    pub fn set_updater(&mut self, updater: Entity<Updater>, cx: &mut Context<Self>) {
        self.updater = Some(updater);
        cx.notify();
    }

    /// 讓所有分頁可以用 `opener` 開啟檔案。
    pub fn set_opener(&mut self, opener: Arc<dyn Opener>, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let opener = opener.clone();
            tab.pane.update(cx, |pane, _| pane.opener = Some(opener));
        }
        self.opener = Some(opener);
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(updater) = &self.updater {
            settings::open(updater, cx);
        }
    }
}

impl Focusable for Browser {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.pane().focus_handle(cx)
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Windows 的 WM_MOUSELEAVE 會更新 hovered 並要求重繪，沒有 MouseExitEvent。
        if !(self.window_hovered)(window) {
            self.pane().update(cx, Pane::leave_preview_window);
        }
        let dialog = self.transfer_dialog(window, cx);
        let strip = self.render_strip(window, cx).into_any_element();
        self.reveal_active = false;
        // 焦點所在的元件消失時，按鍵只會送到最外層，因此共用操作都在這裡接收。
        // 詢問框與背景為同層，焦點在詢問框時不會經過 Browser 的快捷鍵。
        let background =
            div()
                .key_context("Browser")
                .on_modifiers_changed(
                    cx.listener(|this, _, _, cx| this.pane().update(cx, Pane::stop_preview)),
                )
                .on_action(cx.listener(|this, _: &GoBack, _, cx| {
                    this.pane().clone().update(cx, Pane::go_back)
                }))
                .on_action(cx.listener(|this, _: &GoForward, _, cx| {
                    this.pane().clone().update(cx, Pane::go_forward)
                }))
                .on_action(
                    cx.listener(|this, _: &GoUp, _, cx| {
                        this.pane().clone().update(cx, Pane::go_up)
                    }),
                )
                .on_action(cx.listener(|this, _: &Reload, _, cx| {
                    this.pane().clone().update(cx, Pane::reload)
                }))
                .on_action(cx.listener(|this, _: &FocusPath, window, cx| {
                    if this.leave_name(false, window, cx) {
                        return;
                    }
                    this.pane()
                        .clone()
                        .update(cx, |pane, cx| pane.edit_path(window, cx))
                }))
                .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                    if this.leave_name(false, window, cx) {
                        return;
                    }
                    let input = this.pane().read(cx).filter_input().focus_handle(cx);
                    window.focus(&input, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
                .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
                .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                    this.close_tab(this.active, window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(true, window, cx)),
                )
                .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                    this.cycle_tab(false, window, cx)
                }))
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                    if !this.leave_name(true, window, cx) {
                        window.focus_next(cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                    if !this.leave_name(true, window, cx) {
                        window.focus_prev(cx)
                    }
                }))
                .on_mouse_move(cx.listener(|this, event, window, cx| {
                    this.pane()
                        .clone()
                        .update(cx, |pane, cx| pane.on_mouse_move(event, window, cx))
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        this.pane()
                            .clone()
                            .update(cx, |pane, _| pane.scrollbar_grab = None)
                    }),
                )
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::page())
                .font_family(theme::FONT)
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(theme::text())
                .child(strip)
                .child(div().flex_1().min_h_0().child(self.pane().clone()))
                .children(self.pane().read(cx).render_preview(window))
                .child(self.preview_events())
                .child(self.track_textures(cx))
                .children(self.transfer_progress(cx));
        div()
            .size_full()
            .font_family(theme::FONT)
            .text_color(theme::text())
            .child(background)
            .children(dialog)
    }
}
