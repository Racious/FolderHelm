//! 開啟程式、腳本或捷徑之前的確認。蓋住分頁內容，關閉前不能操作清單。

use std::{ffi::OsStr, path::Path};

use gpui::{
    Context, FocusHandle, FontWeight, KeyBinding, Role, Window, actions, div, prelude::*, px,
};

use super::{FocusFilter, FocusNext, FocusPath, FocusPrevious, Pane, open::Opening};
use crate::{
    open::{extension, visible},
    ui::{
        theme,
        update::{button, plain_text},
    },
};

actions!(open_confirm, [Dismiss]);

const CONTEXT: &str = "OpenConfirm";

pub(super) fn key_binding() -> KeyBinding {
    KeyBinding::new("escape", Dismiss, Some(CONTEXT))
}

pub(super) struct ConfirmFocus {
    pub(super) cancel: FocusHandle,
    approve: FocusHandle,
}

impl ConfirmFocus {
    pub(super) fn new(cx: &mut Context<Pane>) -> Self {
        Self {
            cancel: cx.focus_handle().tab_stop(true),
            approve: cx.focus_handle().tab_stop(true),
        }
    }

    fn contains(&self, window: &Window) -> bool {
        self.cancel.is_focused(window) || self.approve.is_focused(window)
    }

    fn switch(&self, window: &mut Window, cx: &mut Context<Pane>) {
        let next = if self.cancel.is_focused(window) {
            &self.approve
        } else {
            &self.cancel
        };
        window.focus(next, cx);
    }
}

fn detail(id: &'static str, label: &'static str, text: String) -> impl IntoElement {
    div()
        .flex()
        .gap(px(12.))
        .child(
            div()
                .flex_shrink_0()
                .w(px(36.))
                .text_color(theme::label())
                .child(label),
        )
        .child(
            plain_text(id, text)
                .debug_selector(move || id.into())
                .flex_1()
                .min_w_0(),
        )
}

impl Pane {
    /// 等候確認的說明文字：名稱、位置與類型。
    pub fn question(&self) -> Option<[String; 3]> {
        let Opening::Asking(question) = &self.opening else {
            return None;
        };
        let path = question.target.path();
        let name = path.file_name().unwrap_or(OsStr::new(""));
        let kind = question.target.risk().map_or("檔案", |risk| risk.label());
        let extension = extension(name).unwrap_or_default().to_ascii_uppercase();
        Some([
            visible(name),
            visible(path.parent().unwrap_or(Path::new("")).as_os_str()),
            format!("{kind}（{}）", visible(&extension)),
        ])
    }

    /// 詢問因重新整理等操作消失後，把焦點還給清單，否則按鍵不再有作用。
    pub(super) fn restore_list_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.opening, Opening::Asking(_)) && self.confirm_focus.contains(window) {
            window.focus(&self.list_focus, cx);
        }
    }

    pub(super) fn render_confirm(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let Opening::Asking(question) = &self.opening else {
            return None;
        };
        let id = question.id;
        let explanation = question.target.risk().map(|risk| risk.explanation());
        let [name, place, kind] = self.question()?;
        let dialog = div()
            .id("open-confirm")
            .debug_selector(|| "open-confirm".into())
            .role(Role::AlertDialog)
            .aria_label("要開啟這個檔案嗎？")
            .aria_description(format!(
                "{name}。{kind}。{}",
                explanation.unwrap_or_default()
            ))
            .key_context(CONTEXT)
            // 按住不放產生的重複按鍵不算操作，也不能啟動按鈕。
            .capture_key_down(|event, _, cx| {
                if event.is_held {
                    cx.stop_propagation();
                }
            })
            // 滑鼠不移動焦點。否則連點落在「仍要開啟」後，下一次 Enter 會變成同意。
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.cancel_opening(cx)))
            // 焦點留在兩個按鈕之間。
            .on_action(
                cx.listener(|this, _: &FocusNext, window, cx| {
                    this.confirm_focus.switch(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                this.confirm_focus.switch(window, cx)
            }))
            .on_action(|_: &FocusFilter, _, _| {})
            .on_action(|_: &FocusPath, _, _| {})
            .flex()
            .flex_col()
            .gap(px(12.))
            .w(px(520.))
            .max_h_full()
            .p(px(20.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::line())
            .bg(theme::surface())
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("要開啟這個檔案嗎？"),
            )
            .child(
                // 名稱與路徑完整顯示，過長時捲動，不截斷。
                div()
                    .id("open-details")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(detail("open-name", "名稱", name))
                    .child(detail("open-place", "位置", place))
                    .child(detail("open-kind", "類型", kind)),
            )
            .children(explanation.map(|text| div().flex_shrink_0().child(text)))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .justify_end()
                    .gap(px(10.))
                    .child(
                        button("open-approve", "仍要開啟", false, true)
                            .track_focus(&self.confirm_focus.approve)
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                                // 清單上的連點可能剛好落在按鈕上，只接受單獨的一下。
                                if event.click_count() == 1 {
                                    this.approve(id, cx);
                                }
                            })),
                    )
                    .child(
                        button("open-cancel", "取消", true, true)
                            .track_focus(&self.confirm_focus.cancel)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_opening(cx))),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.))
                .bg(theme::text().opacity(0.3))
                .child(dialog),
        )
    }
}
