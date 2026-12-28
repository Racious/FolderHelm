//! 啟動時先確認有沒有更新正在進行，再開啟主視窗。

use std::time::Duration;

use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui::{
    App, Context, FocusHandle, Subscription, Task, Window, WindowHandle, div, prelude::*, px, size,
};

use super::{Notice, UpdateServices, Updater, attach, button, dialog, heading, message_area};
use crate::{
    ui::{browser::Browser, open_window_with},
    update::integration::{Edition, Startup},
};

/// 查詢超過這麼久就顯示等待視窗。正常情況遠比這短。
const PATIENCE: Duration = Duration::from_secs(8);

/// 能不能自動更新。確認之前一律不能。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    Checking,
    Known(Edition),
    /// 查詢失敗的原因；可以重查。
    Unknown(String),
}

/// 查詢啟動狀態後開啟主視窗。更新正在進行時不開啟任何視窗，直接結束程式。
pub fn start(
    services: UpdateServices,
    open: impl FnOnce(&mut App) -> anyhow::Result<WindowHandle<Browser>> + 'static,
    cx: &mut App,
) {
    let query = query(&services, cx);
    start_after(query, services, open, cx);
}

/// [`start`] 取得查詢之後的流程。
pub fn start_after(
    query: Task<Startup>,
    services: UpdateServices,
    open: impl FnOnce(&mut App) -> anyhow::Result<WindowHandle<Browser>> + 'static,
    cx: &mut App,
) {
    let timer = cx.background_executor().timer(PATIENCE);
    cx.spawn(async move |cx| {
        let (startup, waiting) = match select(query, timer).await {
            Either::Left((startup, _)) => (startup, None),
            // 結果未定之前不能開啟主視窗，否則可能妨礙正在進行的安裝。
            Either::Right((_, query)) => {
                let Waiting {
                    window,
                    closed,
                    _watch,
                } = cx.update(open_waiting);
                match select(closed, query).await {
                    Either::Left(_) => {
                        cx.update(|cx| (services.quit)(cx));
                        return;
                    }
                    Either::Right((startup, _)) => (startup, Some(window)),
                }
            }
        };
        cx.update(|cx| {
            if startup == Startup::InProgress {
                (services.quit)(cx);
                return;
            }
            let opened = open(cx).and_then(|main| attach(main, services, cx));
            let updater = opened.unwrap_or_else(|error| exit_without_window(error));
            // 主視窗開啟後才關閉，程式不會因為沒有視窗而結束。
            if let Some(waiting) = waiting {
                waiting
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
            cx.activate(true);
            updater.update(cx, |updater, cx| updater.apply_startup(startup, cx));
        });
    })
    .detach();
}

fn exit_without_window(error: anyhow::Error) -> ! {
    eprintln!("無法開啟視窗：{error:#}");
    std::process::exit(1);
}

/// 開啟中的等待視窗。
struct Waiting {
    window: WindowHandle<WaitingWindow>,
    /// 使用者關閉視窗時完成。
    closed: oneshot::Receiver<()>,
    _watch: Subscription,
}

fn open_waiting(cx: &mut App) -> Waiting {
    let window = open_window_with(
        "FolderHelm",
        size(px(480.), px(220.)),
        size(px(400.), px(200.)),
        true,
        cx,
        |window, cx| cx.new(|cx| WaitingWindow::new(window, cx)),
    )
    .unwrap_or_else(|error| exit_without_window(error));
    let (sender, closed) = oneshot::channel();
    let mut sender = Some(sender);
    let watch = cx.on_window_closed(move |_, id| {
        if id == window.window_id()
            && let Some(sender) = sender.take()
        {
            // 查詢已有結果時，不再需要這個通知。
            let _ = sender.send(());
        }
    });
    Waiting {
        window,
        closed,
        _watch: watch,
    }
}

/// 查詢較久時的說明。關閉等同結束程式。
struct WaitingWindow {
    text_focus: FocusHandle,
}

impl WaitingWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // 焦點先放在說明文字，避免正在輸入時誤按「結束」。
        let text_focus = cx.focus_handle().tab_stop(true);
        window.focus(&text_focus, cx);
        Self { text_focus }
    }
}

impl Render for WaitingWindow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text = "這次比平常久。確認後會自動開啟 FolderHelm；若更新正在進行，則會自動結束，安裝完成後再重新開啟。";
        dialog("waiting-window", "更新狀態")
            .child(heading("正在確認更新狀態"))
            .child(message_area("waiting-text", text.into()).track_focus(&self.text_focus))
            .child(div().flex_1())
            .child(
                div().flex().justify_end().child(
                    button("close-waiting", "結束", false, true)
                        .on_click(|_, window, _| window.remove_window()),
                ),
            )
    }
}

fn query(services: &UpdateServices, cx: &App) -> Task<Startup> {
    let backend = services.backend.clone();
    cx.background_spawn(async move { backend.startup() })
}

impl Updater {
    pub fn readiness(&self) -> &Readiness {
        &self.readiness
    }

    pub(super) fn is_automatic(&self) -> bool {
        self.readiness == Readiness::Known(Edition::Automatic)
    }

    /// 套用查得的狀況。結果通知優先於自動更新提示。
    pub fn apply_startup(&mut self, startup: Startup, cx: &mut Context<Self>) {
        match startup {
            Startup::InProgress => {
                // 讓安裝程式能取代執行檔。
                self.readiness = Readiness::Unknown("更新正在進行。".into());
                (self.services.quit.clone())(cx);
            }
            Startup::Known { edition, finished } => {
                self.readiness = Readiness::Known(edition);
                match finished {
                    Some(report) => self.show_notice(Notice::Finished(report), cx),
                    None => self.dismiss_unknown(cx),
                }
            }
            Startup::Unknown(reason) => {
                self.readiness = Readiness::Unknown(reason);
                self.show_notice(Notice::Unknown, cx);
            }
        }
        self.show_waiting_prompt(cx);
        cx.notify();
    }

    /// 查詢失敗後重查。
    pub fn query_again(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.readiness, Readiness::Unknown(_)) {
            return;
        }
        self.readiness = Readiness::Checking;
        let query = query(&self.services, cx);
        cx.spawn(async move |this, cx| {
            let startup = query.await;
            // 主視窗已關閉時，程式即將結束。
            this.update(cx, |this, cx| {
                if !this.closing {
                    this.apply_startup(startup, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// 更新視窗中的操作說明。
    pub(super) fn guidance(&self) -> String {
        match &self.readiness {
            Readiness::Known(Edition::Automatic) => "按「立即更新」後會下載並驗證，接著自動關閉 FolderHelm、安裝並重新開啟。請先關閉其他 FolderHelm 視窗。關閉這個視窗不會停止更新。".into(),
            Readiness::Known(Edition::Portable) => "目前使用免安裝版，不會自動安裝。請前往官方發行頁下載 FolderHelm-win-Setup.exe，關閉 FolderHelm 後執行安裝。".into(),
            Readiness::Known(Edition::Untrusted) => "這個版本尚未開放自動更新。請前往官方發行頁下載，關閉 FolderHelm 後再自行安裝。".into(),
            Readiness::Known(Edition::Unverified(reason)) => {
                format!("安裝狀態異常（{reason}），不能自動更新。請前往官方發行頁下載。")
            }
            Readiness::Checking => "正在確認能否自動更新。也可以前往官方發行頁下載。".into(),
            Readiness::Unknown(_) => "無法確認更新狀態，暫時不能自動更新。請在設定中重新確認，或前往官方發行頁下載。".into(),
        }
    }
}
