//! 更新的介面流程，以及顯示版本與更新內容的提示視窗。

mod install;
mod notice;
mod startup;

use std::{io, rc::Rc, sync::Arc};

use futures::future::{Either, select};
use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, KeyBinding, Pixels, Role, ScrollHandle,
    SharedString, Stateful, Subscription, Task, Window, WindowHandle, actions, div, point,
    prelude::*, px, size,
};

use super::{browser::Browser, open_window_with, settings::SettingsWindow, theme};
use crate::update::{
    CHECK_TIMEOUT, CheckError, Outcome, RELEASE_PAGE, Release, ReleaseSource, Version, evaluate,
    integration::UpdateBackend,
    pack::Updates,
    preferences::{FilePreferences, PreferenceStore, should_prompt, skip, stop_skipping},
    state::{CheckState, Origin, Phase},
};

pub use install::{Installing, Stage};
pub use notice::{Notice, NoticeWindow};
pub use startup::{Readiness, start, start_after};

actions!(
    update,
    [
        Close,
        NextControl,
        PreviousControl,
        ScrollUp,
        ScrollDown,
        ScrollPageUp,
        ScrollPageDown,
        ScrollToTop,
        ScrollToBottom,
    ]
);

/// 設定與更新視窗共用的按鍵範圍。
pub const DIALOG_CONTEXT: &str = "UpdateDialog";
const NOTES_CONTEXT: &str = "ReleaseNotes";
const LINE: Pixels = px(40.);

pub fn bind_keys(cx: &mut App) {
    let dialog = Some(DIALOG_CONTEXT);
    let notes = Some(NOTES_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Close, dialog),
        KeyBinding::new("tab", NextControl, dialog),
        KeyBinding::new("shift-tab", PreviousControl, dialog),
        KeyBinding::new("up", ScrollUp, notes),
        KeyBinding::new("down", ScrollDown, notes),
        KeyBinding::new("pageup", ScrollPageUp, notes),
        KeyBinding::new("pagedown", ScrollPageDown, notes),
        KeyBinding::new("home", ScrollToTop, notes),
        KeyBinding::new("end", ScrollToBottom, notes),
    ]);
}

type OpenPage = Rc<dyn Fn(&str, &mut App)>;

/// 更新流程對外的所有接觸點。正式執行檔只使用 `production`，測試則全部替換。
#[derive(Clone)]
pub struct UpdateServices {
    pub current: Version,
    pub source: Arc<dyn ReleaseSource>,
    pub preferences: Arc<dyn PreferenceStore>,
    /// 啟動狀態、下載與安裝。
    pub backend: Arc<dyn UpdateBackend>,
    pub open_page: OpenPage,
    /// 結束整個程式。
    pub quit: Rc<dyn Fn(&mut App)>,
}

impl UpdateServices {
    pub fn production() -> Self {
        Self {
            current: Version::current(),
            source: Arc::new(Updates),
            preferences: Arc::new(FilePreferences::for_current_user()),
            backend: Arc::new(Updates),
            open_page: Rc::new(|url, cx| cx.open_url(url)),
            quit: Rc::new(|cx| cx.quit()),
        }
    }
}

pub struct Updater {
    main: WindowHandle<Browser>,
    services: UpdateServices,
    state: CheckState,
    check_task: Task<()>,
    /// 正在儲存選擇。由各提示視窗共用，確保前後兩次選擇不會同時寫檔。
    saving: bool,
    readiness: Readiness,
    /// 由各視窗共用，同時最多一項。
    installing: Option<Installing>,
    /// 主視窗已關閉，更新工作清理完就結束程式。
    closing: bool,
    notice: Option<Notice>,
    notice_window: Option<WindowHandle<NoticeWindow>>,
    /// 自動檢查找到新版，但還在等啟動狀態或結果通知。
    prompt_waiting: bool,
    prompt: Option<WindowHandle<UpdateWindow>>,
    pub(super) settings: Option<WindowHandle<SettingsWindow>>,
}

/// 把更新功能接到瀏覽視窗：首幀之後自動檢查一次，主視窗關閉時一併關閉附屬視窗。
///
/// 尚不能自動更新，直到以 [`Updater::apply_startup`] 告知啟動時查得的狀況。
pub fn attach(
    main: WindowHandle<Browser>,
    services: UpdateServices,
    cx: &mut App,
) -> anyhow::Result<Entity<Updater>> {
    let updater = cx.new(|_| Updater {
        main,
        services,
        state: CheckState::default(),
        check_task: Task::ready(()),
        saving: false,
        readiness: Readiness::Checking,
        installing: None,
        closing: false,
        notice: None,
        notice_window: None,
        prompt_waiting: false,
        prompt: None,
        settings: None,
    });
    main.update(cx, |browser, window, cx| {
        browser.set_updater(updater.clone(), cx);
        let updater = updater.downgrade();
        window.on_next_frame(move |_, cx| {
            // 視窗可能在首幀前就已關閉。
            updater
                .update(cx, |updater, cx| updater.check(Origin::Automatic, cx))
                .ok();
        });
    })?;
    let main = main.window_id();
    // 瀏覽畫面此時可能已釋放，須自行持有才能找到附屬視窗。
    let owner = updater.clone();
    cx.on_window_closed(move |cx, closed| {
        owner.update(cx, |updater, cx| {
            if closed == main {
                updater.shut_down(cx);
            } else if updater.is_notice(closed) {
                updater.notice_closed(cx);
            }
        });
    })
    .detach();
    Ok(updater)
}

impl Updater {
    pub fn current(&self) -> Version {
        self.services.current
    }

    pub fn phase(&self) -> &Phase {
        self.state.phase()
    }

    pub fn prompt_window(&self) -> Option<WindowHandle<UpdateWindow>> {
        self.prompt
    }

    pub fn settings_window(&self) -> Option<WindowHandle<SettingsWindow>> {
        self.settings
    }

    pub fn check(&mut self, origin: Origin, cx: &mut Context<Self>) {
        let Some(generation) = self.state.begin(origin) else {
            return;
        };
        let UpdateServices {
            current,
            source,
            preferences,
            ..
        } = self.services.clone();
        let work = cx.background_spawn(async move {
            let result = evaluate(source.latest(), current);
            let wanted = match &result {
                Ok(Outcome::Available(release)) => should_prompt(&*preferences, release.version),
                _ => false,
            };
            (result, wanted)
        });
        let timer = cx.background_executor().timer(CHECK_TIMEOUT);
        self.check_task = cx.spawn(async move |this, cx| {
            let (result, wanted) = match select(work, timer).await {
                Either::Left((finished, _)) => finished,
                Either::Right(_) => (Err(CheckError::Timeout), false),
            };
            // 更新流程隨主視窗結束，此時結果不再需要。
            this.update(cx, |this, cx| {
                let Some(origin) = this.state.finish(generation, result) else {
                    return;
                };
                if origin == Origin::Manual {
                    // 已停止的更新不算，否則會把失效的舊版叫回來。
                    if this.has_update() {
                        this.show_available(true, cx);
                    }
                } else if wanted {
                    this.prompt_waiting = true;
                    this.show_waiting_prompt(cx);
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// 有沒有可以查看的內容：最近一次檢查確認的新版，或進行中的更新。
    pub(super) fn has_update(&self) -> bool {
        self.is_installing() || matches!(self.phase(), Phase::Done(Outcome::Available(_)))
    }

    /// 有新版時開啟提示視窗；已開啟則更新內容，不會出現第二個。
    /// 自動提示不搶焦點，避免打斷正在輸入的使用者。
    pub fn show_available(&mut self, focus: bool, cx: &mut Context<Self>) {
        // 更新途中重新檢查，可能會改變或失去結果；此時仍要看得到進度。
        let release = match (self.state.phase(), &self.installing) {
            (Phase::Done(Outcome::Available(release)), _) => release.clone(),
            (_, Some(installing)) => installing.release.clone(),
            _ => return,
        };
        self.prompt_waiting = false;
        let updater = cx.entity();
        // 開窗時會立即繪製，須等本次更新結束。
        cx.defer(move |cx| {
            if let Some(open) = updater.read(cx).prompt {
                let shown = open.update(cx, |prompt, window, cx| {
                    prompt.replace(release.clone(), cx);
                    if focus {
                        window.activate_window();
                    }
                });
                if shown.is_ok() {
                    return;
                }
            }
            let owner = updater.clone();
            let opened = open_window_with(
                "FolderHelm 軟體更新",
                size(px(600.), px(540.)),
                size(px(440.), px(400.)),
                focus,
                cx,
                |window, cx| cx.new(|cx| UpdateWindow::new(release, owner, window, cx)),
            );
            match opened {
                Ok(prompt) => updater.update(cx, |updater, _| updater.prompt = Some(prompt)),
                Err(error) => {
                    eprintln!("無法開啟更新視窗：{error:#}");
                    // 使用者看不到進度，就不該在之後突然結束程式。
                    updater.update(cx, |updater, cx| updater.cancel_install(cx));
                }
            }
        });
    }

    /// 自動提示排在啟動狀態與結果通知之後。
    fn show_waiting_prompt(&mut self, cx: &mut Context<Self>) {
        let blocked = self.readiness == Readiness::Checking || self.notice.is_some();
        if self.prompt_waiting && !blocked {
            self.show_available(false, cx);
        }
    }

    /// 儲存使用者的選擇；上一個選擇還在寫入時回傳 `None`。
    pub fn save_choice(
        &mut self,
        choice: Choice,
        version: Version,
        cx: &mut Context<Self>,
    ) -> Option<Task<io::Result<()>>> {
        // 更新途中不寫偏好，提交時才能確定沒有寫到一半的檔案。
        if self.saving || self.is_installing() {
            return None;
        }
        self.saving = true;
        cx.notify();
        let preferences = self.services.preferences.clone();
        let work = cx.background_spawn(async move {
            match choice {
                Choice::RemindLater => stop_skipping(&*preferences, version),
                Choice::Skip => skip(&*preferences, version),
            }
        });
        Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            // 主視窗可能已關閉，此時只需把寫入做完。
            this.update(cx, |this, cx| {
                this.saving = false;
                cx.notify();
            })
            .ok();
            result
        }))
    }

    /// 放棄進行中的檢查並關閉附屬視窗。更新工作在提交前會取消。
    fn shut_down(&mut self, cx: &mut Context<Self>) {
        self.closing = true;
        self.check_task = Task::ready(());
        self.cancel_install(cx);
        let (prompt, settings) = (self.prompt.take(), self.settings.take());
        let notice = self.notice_window.take();
        cx.defer(move |cx| {
            // 使用者可能已自行關閉，找不到視窗即不需處理。
            if let Some(prompt) = prompt {
                prompt
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
            if let Some(settings) = settings {
                settings
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
            if let Some(notice) = notice {
                notice
                    .update(cx, |_, window, _| window.remove_window())
                    .ok();
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    RemindLater,
    Skip,
}

pub struct UpdateWindow {
    release: Release,
    /// 儲存與安裝的進行狀態都在這裡，關閉或重開視窗不會遺失。
    updater: Entity<Updater>,
    notice: Option<SharedString>,
    notes_focus: FocusHandle,
    cancel_focus: FocusHandle,
    scroll: ScrollHandle,
    _observe: Subscription,
}

impl UpdateWindow {
    fn new(
        release: Release,
        updater: Entity<Updater>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 焦點先放在說明區：可直接捲動，也避免正在輸入時誤按按鈕。
        let notes_focus = cx.focus_handle().tab_stop(true);
        window.focus(&notes_focus, cx);
        Self {
            release,
            _observe: cx.observe_in(&updater, window, |this, updater, window, cx| {
                // 取消鈕即將消失；焦點若還在上面，Esc 與 Tab 就會失效。
                if !updater.read(cx).can_cancel() && this.cancel_focus.is_focused(window) {
                    window.focus(&this.notes_focus, cx);
                }
                cx.notify();
            }),
            updater,
            notice: None,
            notes_focus,
            cancel_focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn release(&self) -> &Release {
        &self.release
    }

    /// 目前顯示的訊息：這個視窗自己的或更新工作的狀態，再加上不能安裝的原因。
    pub fn message(&self, cx: &App) -> Option<SharedString> {
        let updater = self.updater.read(cx);
        let message = self.notice.clone().or_else(|| updater.install_status());
        let offered = updater.is_automatic() && !updater.is_installing();
        let blocked = offered
            .then(|| updater.blocked(self.release.version))
            .flatten();
        match (message, blocked) {
            (Some(message), Some(blocked)) => Some(format!("{message}\n{blocked}").into()),
            (message, blocked) => message.or(blocked.map(SharedString::from)),
        }
    }

    fn replace(&mut self, release: Release, cx: &mut Context<Self>) {
        if self.release != release {
            self.scroll.set_offset(point(px(0.), px(0.)));
            self.release = release;
        }
        self.notice = None;
        cx.notify();
    }

    fn choose(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let version = self.release.version;
        let save = self
            .updater
            .update(cx, |updater, cx| updater.save_choice(choice, version, cx));
        let Some(work) = save else {
            return;
        };
        self.notice = None;
        // 按鈕即將停用，先移開焦點。
        window.focus(&self.notes_focus, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // 視窗可能已由使用者關閉。
            this.update_in(cx, |this, window, cx| {
                match (result, choice) {
                    // 儲存期間若已換成更新的版本，保留視窗供使用者重新選擇。
                    (Ok(()), _) if this.release.version == version => window.remove_window(),
                    (Ok(()), _) => {}
                    (Err(error), Choice::Skip) => {
                        this.notice = Some(
                            format!("無法確認已略過這一版，下次啟動可能仍會提示。原因：{error}")
                                .into(),
                        );
                    }
                    (Err(error), Choice::RemindLater) => {
                        this.notice = Some(
                            format!(
                                "無法確認已恢復提醒，下次啟動可能不會提示這一版。原因：{error}"
                            )
                            .into(),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_release_page(&mut self, cx: &mut Context<Self>) {
        let open_page = self.updater.read(cx).services.open_page.clone();
        open_page(RELEASE_PAGE, cx);
        self.notice =
            Some(format!("已請系統開啟瀏覽器。若沒有反應，請自行前往 {RELEASE_PAGE}").into());
        cx.notify();
    }

    fn install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 原因已經顯示在視窗中，並隨檢查結果更新。
        if self
            .updater
            .read(cx)
            .blocked(self.release.version)
            .is_some()
        {
            return;
        }
        let release = self.release.clone();
        let started = self
            .updater
            .update(cx, |updater, cx| updater.install(release, cx));
        self.notice = started.err().map(SharedString::from);
        // 按鈕即將停用，先移開焦點。
        window.focus(&self.notes_focus, cx);
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.updater
            .update(cx, |updater, cx| updater.cancel_install(cx));
        window.focus(&self.notes_focus, cx);
    }

    fn scroll_by(&self, distance: Pixels, cx: &mut Context<Self>) {
        let top = self.scroll.offset().y - distance;
        let top = top.clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(px(0.), top));
        cx.notify();
    }

    fn page(&self) -> Pixels {
        (self.scroll.bounds().size.height - LINE).max(LINE)
    }

    fn render_notes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let notes: SharedString = if self.release.notes.is_empty() {
            "此版本未提供更新說明。".into()
        } else {
            self.release.notes.clone().into()
        };
        div()
            .id("notes")
            .debug_selector(|| "update-notes".into())
            .role(Role::Document)
            .aria_label("更新內容")
            .aria_value(notes.clone())
            .key_context(NOTES_CONTEXT)
            .track_focus(&self.notes_focus)
            .on_action(cx.listener(|this, _: &ScrollUp, _, cx| this.scroll_by(-LINE, cx)))
            .on_action(cx.listener(|this, _: &ScrollDown, _, cx| this.scroll_by(LINE, cx)))
            .on_action(
                cx.listener(|this, _: &ScrollPageUp, _, cx| this.scroll_by(-this.page(), cx)),
            )
            .on_action(
                cx.listener(|this, _: &ScrollPageDown, _, cx| this.scroll_by(this.page(), cx)),
            )
            .on_action(cx.listener(|this, _: &ScrollToTop, _, cx| {
                this.scroll_by(-this.scroll.max_offset().y, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                this.scroll_by(this.scroll.max_offset().y, cx)
            }))
            .flex_1()
            .min_h(px(60.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(12.))
            .rounded(px(6.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::line())
            .focus(|style| style.border_color(theme::accent()))
            .child(notes)
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let ready = !updater.saving;
        let installing = updater.is_installing();
        let can_cancel = updater.can_cancel();
        let primary = if updater.is_automatic() {
            let label = match (installing, &updater.installing) {
                (true, _) => "更新中…",
                (false, Some(stopped)) if stopped.release.version == self.release.version => "重試",
                _ => "立即更新",
            };
            let allowed = updater.blocked(self.release.version).is_none();
            button("install", label, true, ready && !installing && allowed)
                .on_click(cx.listener(|this, _, window, cx| this.install(window, cx)))
        } else {
            button("download", "前往下載", true, ready)
                .on_click(cx.listener(|this, _, _, cx| this.open_release_page(cx)))
        };
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .when(!installing, |row| {
                row.child(button("skip", "不再提醒此版本", false, ready).on_click(
                    cx.listener(|this, _, window, cx| this.choose(Choice::Skip, window, cx)),
                ))
                .child(button("remind", "下次啟動再提醒", false, ready).on_click(
                    cx.listener(|this, _, window, cx| this.choose(Choice::RemindLater, window, cx)),
                ))
            })
            .when(can_cancel, |row| {
                row.child(
                    button("cancel-install", "取消更新", false, true)
                        .track_focus(&self.cancel_focus)
                        .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                )
            })
            .child(primary)
    }
}

impl Render for UpdateWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = self.updater.read(cx);
        let current = updater.services.current;
        let guidance = updater.guidance();
        let message = self.message(cx);
        dialog("update-window", "軟體更新")
            .child(heading("發現新版本"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(28.))
                    .child(version_label("目前版本", current))
                    .child(version_label("最新版本", self.release.version)),
            )
            .child(div().text_color(theme::label()).child("更新內容"))
            .child(self.render_notes(cx))
            .child(plain_text("guidance", guidance).text_color(theme::muted()))
            .when_some(message, |dialog, message| {
                dialog.child(message_area("update-notice", message))
            })
            .child(self.render_actions(cx))
    }
}

/// 附屬視窗的外框：Esc 關閉、Tab 切換控制項。關閉不會下載，也不會記住任何選擇。
pub(super) fn dialog(id: &'static str, label: &'static str) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(label)
        .key_context(DIALOG_CONTEXT)
        .on_action(|_: &Close, window, _| window.remove_window())
        .on_action(|_: &NextControl, window, cx| window.focus_next(cx))
        .on_action(|_: &PreviousControl, window, cx| window.focus_prev(cx))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(20.))
        .bg(theme::page())
        .font_family(theme::FONT)
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(theme::text())
}

pub(super) fn heading(text: &'static str) -> Stateful<gpui::Div> {
    div()
        .id("heading")
        .role(Role::Heading)
        .aria_label(text)
        .text_size(px(18.))
        .line_height(px(26.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

pub(super) fn version_label(label: &'static str, version: Version) -> Stateful<gpui::Div> {
    plain_text(label, format!("{label} v{version}"))
}

/// 助讀器讀得到的靜態文字。
pub(super) fn plain_text(id: &'static str, text: impl Into<SharedString>) -> Stateful<gpui::Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Label)
        // 靜態文字的名稱取自 value。
        .aria_value(text.clone())
        .child(text)
}

pub(super) fn status_text(id: &'static str, text: SharedString) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(text.clone())
        .text_color(theme::accent())
        .child(text)
}

/// 長度不定的訊息。過長時在自己的範圍內捲動，不會把按鈕擠出視窗。
pub(super) fn message_area(id: &'static str, text: SharedString) -> Stateful<gpui::Div> {
    status_text(id, text)
        .debug_selector(move || id.into())
        .flex_shrink_0()
        .max_h(px(60.))
        .overflow_y_scroll()
}

pub(super) fn button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    enabled: bool,
) -> Stateful<gpui::Div> {
    let (fill, text) = if primary {
        (theme::accent(), theme::surface())
    } else {
        (theme::surface(), theme::text())
    };
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(enabled)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(px(34.))
        .px(px(16.))
        .rounded(px(6.))
        .border_2()
        .border_color(if primary { fill } else { theme::line() })
        .bg(fill)
        .text_color(text)
        .focus_visible(|style| style.border_color(theme::folder_line()))
        .map(|button| {
            if enabled {
                button.cursor_pointer().hover(|style| style.opacity(0.85))
            } else {
                button.aria_description("目前無法使用").opacity(0.5)
            }
        })
        .child(label)
}
