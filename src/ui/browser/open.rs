//! 開啟選取的檔案：檢查、必要時詢問，再交給 Windows。每個請求都綁定當時的檔案，不隨選取改變。

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context, SharedString, Task, Window};

use super::Pane;
use crate::{
    enumerate::CancelToken,
    open::{OpenError, Target, visible},
};

/// 同一分頁一次只處理一個請求。
#[derive(Default)]
pub(super) enum Opening {
    #[default]
    Idle,
    /// 檢查中，或正在交給系統。
    Working {
        cancel: CancelToken,
        _task: Task<()>,
    },
    /// 等候使用者確認。
    Asking(Question),
}

pub(super) struct Question {
    pub(super) id: u64,
    pub(super) target: Target,
}

/// 原因在前，名稱過長時才不會遮住。
fn describe(reason: impl std::fmt::Display, path: &Path) -> SharedString {
    let name = path.file_name().unwrap_or(path.as_os_str());
    format!("{reason}：{}", visible(name)).into()
}

impl Pane {
    pub(super) fn reveal_in_explorer(
        &mut self,
        path: PathBuf,
        folder: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(opener) = self.opener.clone() else {
            return;
        };
        if !matches!(self.opening, Opening::Idle) {
            return;
        }
        self.notice = Some(describe("正在檔案總管中定位", &path));
        let cancel = CancelToken::default();
        let result = cx.background_spawn({
            let cancel = cancel.clone();
            let path = path.clone();
            async move { crate::open::RevealTarget::send(&path, folder, &*opener, &cancel) }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = result.await;
            this.update(cx, |this, cx| {
                this.opening = Opening::Idle;
                this.notice = result
                    .err()
                    .map(|error| describe(format!("無法在檔案總管中顯示，{error}"), &path));
                cx.notify();
            })
            .ok();
        });
        self.opening = Opening::Working {
            cancel,
            _task: task,
        };
        cx.notify();
    }

    pub(super) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(opener) = self.opener.clone() else {
            self.notice = Some("這個模式只供瀏覽，不會開啟檔案".into());
            cx.notify();
            return;
        };
        if !matches!(self.opening, Opening::Idle) {
            return;
        }
        self.notice = Some(describe("正在開啟", &path));
        let checked = cx.background_spawn({
            let path = path.clone();
            async move { Target::prepare(&path, &*opener) }
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = checked.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(target) if target.risk().is_some() => this.ask(target, window, cx),
                Ok(target) => this.launch(target, cx),
                Err(error) => this.finish_opening(Err(error), &path, cx),
            })
            .ok();
        });
        self.opening = Opening::Working {
            cancel: CancelToken::default(),
            _task: task,
        };
        cx.notify();
    }

    fn ask(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        // 詢問出現前按下的滑鼠，不再操作底下的清單、捲軸與滑桿。
        self.pressed = None;
        self.scrollbar_grab = None;
        self.edit.cancel();
        self.finish_marquee(cx);
        self.end_slider_drag(cx);
        self.next_question += 1;
        self.stop_preview(cx);
        self.context.close();
        self.opening = Opening::Asking(Question {
            id: self.next_question,
            target,
        });
        // 預設停在「取消」，連按 Enter 不會變成同意。
        window.focus(&self.confirm_focus.cancel, cx);
        cx.notify();
    }

    /// 使用者同意開啟畫面上顯示的檔案。`id` 不符代表按下的是已經過期的詢問。
    pub(super) fn approve(&mut self, id: u64, cx: &mut Context<Self>) {
        if !matches!(&self.opening, Opening::Asking(question) if question.id == id) {
            return;
        }
        if let Opening::Asking(question) = std::mem::take(&mut self.opening) {
            self.launch(question.target, cx);
        }
    }

    fn launch(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(opener) = self.opener.clone() else {
            return;
        };
        let path = target.path().to_path_buf();
        self.notice = Some(describe("正在開啟", &path));
        let cancel = CancelToken::default();
        let opened = cx.background_spawn({
            let cancel = cancel.clone();
            async move { target.open(&*opener, &cancel) }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = opened.await;
            this.update(cx, |this, cx| this.finish_opening(result, &path, cx))
                .ok();
        });
        self.opening = Opening::Working {
            cancel,
            _task: task,
        };
        cx.notify();
    }

    fn finish_opening(
        &mut self,
        result: Result<(), OpenError>,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        self.opening = Opening::Idle;
        self.notice = result.err().map(|error| describe(error, path));
        cx.notify();
    }

    /// 放棄尚未交給系統的請求，包含等候確認的詢問。已經交出的無法收回。
    pub(super) fn cancel_opening(&mut self, cx: &mut Context<Self>) {
        self.edit.cancel();
        self.finish_marquee(cx);
        self.stop_preview(cx);
        self.context.close();
        // 離開、重排或取消詢問之後，要重新點兩下才算雙擊。
        self.pressed = None;
        match std::mem::take(&mut self.opening) {
            Opening::Idle => return,
            Opening::Working { cancel, .. } => {
                cancel.cancel();
                self.notice = None;
            }
            Opening::Asking(_) => {}
        }
        cx.notify();
    }
}
