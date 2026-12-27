//! 上一次更新的結果，或無法確認狀態時的說明。同時最多一個視窗。

use gpui::{
    Context, Entity, FocusHandle, SharedString, Subscription, Window, WindowId, div, prelude::*,
    px, size,
};

use super::{Readiness, Updater, button, dialog, heading, message_area, version_label};
use crate::{
    ui::open_window_with,
    update::integration::{Report, describe},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Finished(Report),
    /// 無法確認有沒有更新正在進行；原因見 [`Readiness::Unknown`]。
    Unknown,
}

impl Updater {
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn notice_window(&self) -> Option<gpui::WindowHandle<NoticeWindow>> {
        self.notice_window
    }

    pub(super) fn show_notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.notice = Some(notice);
        let updater = cx.entity();
        // 開窗時會立即繪製，須等本次更新結束。
        cx.defer(move |cx| {
            let state = updater.read(cx);
            // 已開著的視窗會自行換成新內容。
            if state.closing || state.notice_window.is_some() {
                return;
            }
            let owner = updater.clone();
            let opened = open_window_with(
                "FolderHelm 更新狀態",
                size(px(480.), px(260.)),
                size(px(400.), px(220.)),
                // 結果可能較晚才查到，不打斷正在輸入的使用者。
                false,
                cx,
                |window, cx| cx.new(|cx| NoticeWindow::new(owner, window, cx)),
            );
            updater.update(cx, |updater, cx| match opened {
                Ok(window) => updater.notice_window = Some(window),
                Err(error) => {
                    eprintln!("無法開啟更新狀態視窗：{error:#}");
                    updater.notice_closed(cx);
                }
            });
        });
    }

    /// 已能確認狀態，不再需要先前的說明。
    pub(super) fn dismiss_unknown(&mut self, cx: &mut Context<Self>) {
        if self.notice != Some(Notice::Unknown) {
            return;
        }
        match self.notice_window {
            Some(window) => cx.defer(move |cx| {
                // 使用者可能剛好自行關閉。
                window
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }),
            None => self.notice = None,
        }
    }

    pub(super) fn is_notice(&self, window: WindowId) -> bool {
        self.notice_window
            .is_some_and(|notice| notice.window_id() == window)
    }

    pub(super) fn notice_closed(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.notice_window = None;
        self.show_waiting_prompt(cx);
        cx.notify();
    }
}

pub struct NoticeWindow {
    updater: Entity<Updater>,
    close_focus: FocusHandle,
    _observe: Subscription,
}

impl NoticeWindow {
    fn new(updater: Entity<Updater>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let close_focus = cx.focus_handle().tab_stop(true);
        window.focus(&close_focus, cx);
        Self {
            _observe: cx.observe(&updater, |_, _, cx| cx.notify()),
            updater,
            close_focus,
        }
    }

    /// 標題與說明。
    pub fn text(&self, cx: &gpui::App) -> (&'static str, SharedString) {
        let updater = self.updater.read(cx);
        match (&updater.notice, &updater.readiness) {
            (Some(Notice::Finished(report)), _) => {
                let (title, text) = describe(report);
                (title, text.into())
            }
            (_, Readiness::Checking) => ("無法確認更新狀態", "正在重新確認…".into()),
            (_, Readiness::Unknown(reason)) => (
                "無法確認更新狀態",
                format!(
                    "不能確定是否有更新正在進行，因此暫時不能自動更新；仍可正常瀏覽。原因：{reason}"
                )
                .into(),
            ),
            _ => ("更新狀態", "目前沒有進行中的更新。".into()),
        }
    }
}

impl Render for NoticeWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, text) = self.text(cx);
        let updater = self.updater.read(cx);
        let unknown = updater.notice == Some(Notice::Unknown);
        let checking = updater.readiness == Readiness::Checking;
        dialog("notice-window", "更新狀態")
            .child(heading(title))
            .child(message_area("notice-text", text))
            .child(version_label("目前版本", updater.current()))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .when(unknown, |row| {
                        row.child(button("query-again", "重新確認", true, !checking).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.updater
                                    .update(cx, |updater, cx| updater.query_again(cx))
                            }),
                        ))
                    })
                    .child(
                        button("close-notice", "關閉", !unknown, true)
                            .track_focus(&self.close_focus)
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }
}
