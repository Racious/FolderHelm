//! 名稱篩選，以及切換成搜尋子資料夾。

use gpui::{Context, Entity, Focusable, Role, SharedString, Toggled, Window, div, prelude::*, px};

use super::{Pane, glyph, is_narrow};
use crate::{
    cli::Location,
    entry::Entry,
    ui::{
        text_input::{TextInput, TextInputEvent},
        theme::{self, icon},
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// 篩選已載入的直屬項目。
    #[default]
    Folder,
    /// 輸入文字後，另外讀取所有子資料夾。
    Subfolders,
}

impl Scope {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Folder => "篩選目前資料夾",
            Self::Subfolders => "搜尋子資料夾",
        }
    }
}

/// 搜尋結果所在的位置，相對於搜尋起點。
pub(super) fn place_label(entry: &Entry) -> String {
    match &entry.relative_parent {
        Some(parent) => parent.to_string_lossy().into_owned(),
        None => "目前資料夾".into(),
    }
}

impl Pane {
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// 清單目前是子資料夾的搜尋結果。沒有輸入文字時只列出目前資料夾，不讀取子資料夾。
    pub(super) fn searching(&self) -> bool {
        self.scope == Scope::Subfolders
            && !self.listing.filter().is_empty()
            && matches!(self.location, Location::Folder(_))
    }

    pub(super) fn on_filter_event(
        &mut self,
        input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().clone();
                self.apply_filter(&text, cx);
            }
            TextInputEvent::Submitted => window.focus(&self.list_focus, cx),
            TextInputEvent::Cancelled => {
                self.clear_filter(cx);
                window.focus(&self.list_focus, cx);
            }
        }
    }

    fn clear_filter(&mut self, cx: &mut Context<Self>) {
        self.filter_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.apply_filter("", cx);
    }

    fn apply_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.cancel_opening(cx);
        let was_searching = self.searching();
        self.listing.set_filter(text);
        self.drop_hidden_selection();
        self.refresh_results(was_searching, cx);
    }

    pub fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let was_searching = self.searching();
        self.change_scope(scope, cx);
        if was_searching != self.searching() {
            self.refresh_results(was_searching, cx);
        }
    }

    /// 只更換範圍與輸入框的說明，不重新載入。
    pub(super) fn change_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.filter_input
            .update(cx, |input, cx| input.set_label(scope.label(), cx));
        cx.notify();
    }

    /// 只在目前資料夾篩選時重排即可；開始、改變或離開搜尋都要重新讀取。
    fn refresh_results(&mut self, was_searching: bool, cx: &mut Context<Self>) {
        self.scroll_to_top();
        if was_searching || self.searching() {
            self.restore_selection = self.wanted_selection();
            self.load(cx);
        } else {
            self.sort(cx);
        }
    }

    pub(super) fn render_search(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let subfolders = self.scope == Scope::Subfolders;
        let has_text = !self.filter_input.read(cx).text().is_empty();
        let (toggled, mark) = if subfolders {
            (Toggled::True, icon::CHECKED)
        } else {
            (Toggled::False, icon::UNCHECKED)
        };
        let focused = self.filter_input.focus_handle(cx).is_focused(window);
        let field = div()
            .flex()
            .items_center()
            .w(if is_narrow(window) {
                px(196.)
            } else {
                (window.viewport_size().width * 0.2).min(px(320.))
            })
            .h(px(34.))
            .pl(px(9.))
            .pr(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::field()
            })
            .bg(theme::field())
            .child(glyph(icon::SEARCH, theme::label()))
            .child(
                // 裁掉輸入框自己的框線，與左側的圖示合為一個欄位。
                div()
                    .id("filter")
                    .flex_1()
                    .min_w_0()
                    .h(px(32.))
                    .overflow_hidden()
                    .child(div().m(px(-1.)).child(self.filter_input.clone())),
            )
            // 沒有文字時仍保留位置，輸入時版面不會移動。
            .child(div().w(px(24.)).flex_shrink_0().when(has_text, |slot| {
                slot.child(
                    div()
                        .id("clear-filter")
                        .debug_selector(|| "clear-filter".into())
                        .role(Role::Button)
                        .aria_label("清除搜尋文字")
                        .focusable()
                        .tab_stop(true)
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .focus_visible(|style| style.bg(theme::selected()))
                        .child(glyph(icon::CLOSE, theme::label()).text_size(px(11.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_filter(cx);
                            window.focus(&this.filter_input.focus_handle(cx), cx);
                        })),
                )
            }));
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .child(field)
            .child(
                div()
                    .id("scope")
                    .debug_selector(|| "scope".into())
                    .role(Role::CheckBox)
                    .aria_label("包含子資料夾")
                    .aria_toggled(toggled)
                    .focusable()
                    .tab_stop(true)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(5.))
                    .h(px(32.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .focus_visible(|style| style.border_color(theme::accent()))
                    .child(glyph(
                        mark,
                        if subfolders {
                            theme::accent()
                        } else {
                            theme::label()
                        },
                    ))
                    .child(SharedString::from("含子資料夾"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let scope = if subfolders {
                            Scope::Folder
                        } else {
                            Scope::Subfolders
                        };
                        this.set_scope(scope, cx);
                    })),
            )
    }
}
