//! 設定視窗：版本、更新與授權資訊的入口。

use gpui::{
    App, Context, Entity, FocusHandle, SharedString, Subscription, Window, div, prelude::*, px,
    size,
};

use super::{
    licenses, open_window_with, theme,
    update::{
        Readiness, Updater, button, dialog, heading, message_area, plain_text, status_text,
        version_label,
    },
};
use crate::update::{
    Outcome,
    state::{Origin, Phase},
};

/// 開啟設定視窗；已開啟則移到最前面。
pub fn open(updater: &Entity<Updater>, cx: &mut App) {
    if let Some(open) = updater.read(cx).settings
        && open
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let opened = open_window_with(
        "FolderHelm 設定",
        size(px(500.), px(340.)),
        size(px(400.), px(320.)),
        true,
        cx,
        |window, cx| cx.new(|cx| SettingsWindow::new(updater.clone(), window, cx)),
    );
    match opened {
        Ok(window) => updater.update(cx, |updater, _| updater.settings = Some(window)),
        Err(error) => eprintln!("無法開啟設定視窗：{error:#}"),
    }
}

pub struct SettingsWindow {
    updater: Entity<Updater>,
    check_focus: FocusHandle,
    _observe: Subscription,
}

impl SettingsWindow {
    fn new(updater: Entity<Updater>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let check_focus = cx.focus_handle().tab_stop(true);
        window.focus(&check_focus, cx);
        let observe = cx.observe(&updater, |_, _, cx| cx.notify());
        Self {
            updater,
            check_focus,
            _observe: observe,
        }
    }

    pub fn status(&self, cx: &App) -> SharedString {
        match self.updater.read(cx).phase() {
            Phase::Idle => "啟動時會自動檢查一次，也可以在這裡手動檢查。".into(),
            Phase::Checking => "正在檢查更新…".into(),
            Phase::Done(Outcome::Available(release)) => {
                format!("有新版本 v{}。", release.version).into()
            }
            Phase::Done(Outcome::UpToDate { latest }) => {
                format!("目前已是最新版本。官方最新正式發行為 v{latest}。").into()
            }
            Phase::Done(Outcome::NoRelease) => "官方目前查無正式發行，無法比較版本。".into(),
            Phase::Failed(error) => format!("檢查失敗。{error}").into(),
        }
    }

    /// 更新工作的進度，或不能自動更新的原因；沒有需要說明的事時為 `None`。
    pub fn install_status(&self, cx: &App) -> Option<SharedString> {
        let updater = self.updater.read(cx);
        updater
            .install_status()
            .or_else(|| match updater.readiness() {
                Readiness::Unknown(reason) => {
                    Some(format!("無法確認更新狀態，暫時不能自動更新。{reason}").into())
                }
                _ => None,
            })
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let current = updater.current();
        let checking = matches!(updater.phase(), Phase::Checking);
        let installing = updater.is_installing();
        let available = updater.has_update();
        let unknown = matches!(updater.readiness(), Readiness::Unknown(_));
        let show = match installing {
            true => "查看更新進度",
            false => "查看更新內容",
        };
        let label = match updater.phase() {
            Phase::Checking => "檢查中…",
            Phase::Failed(_) => "重試",
            _ => "檢查更新",
        };
        dialog("settings-window", "設定")
            .child(heading("軟體更新"))
            .child(version_label("目前版本", current))
            .child(status_text("update-status", self.status(cx)))
            .when_some(self.install_status(cx), |dialog, status| {
                dialog.child(message_area("install-status", status))
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .when(available, |row| {
                        row.child(
                            button("show-update", show, true, true).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.updater
                                        .update(cx, |updater, cx| updater.show_available(true, cx))
                                },
                            )),
                        )
                    })
                    .when(unknown, |row| {
                        row.child(
                            button("confirm-status", "重新確認狀態", false, true).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.updater
                                        .update(cx, |updater, cx| updater.query_again(cx))
                                }),
                            ),
                        )
                    })
                    .child(
                        button("check-update", label, !available, !checking)
                            .track_focus(&self.check_focus)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.updater
                                    .update(cx, |updater, cx| updater.check(Origin::Manual, cx))
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        plain_text("privacy", "檢查時只向 GitHub 查詢公開的發行資料。")
                            .flex_1()
                            .min_w(px(0.))
                            .text_color(theme::muted()),
                    )
                    .child(
                        button("show-licenses", "授權資訊", false, true)
                            .on_click(|_, _, cx| licenses::open(cx)),
                    ),
            )
    }
}
