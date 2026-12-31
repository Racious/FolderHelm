//! 更新工作的畫面狀態。工作本身在專用執行緒，這裡只反映進度並決定要不要提交。

use std::time::Duration;

use futures::StreamExt;
use gpui::{Context, QuitMode, SharedString, Task};

use super::Updater;
use crate::update::{
    Outcome, Release, Version,
    download::Progress,
    integration::{Event, Job, StopReason, Stopped},
    state::Phase,
};

/// 更新視窗已關閉時，結束程式前先讓使用者看到並能取消的時間。
const GRACE: Duration = Duration::from_secs(10);

/// 一次更新，從按下「立即更新」到結束。失敗後保留，直到重試。
pub struct Installing {
    pub release: Release,
    stage: Stage,
    job: Option<Job>,
    _events: Task<()>,
    grace: Task<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    Starting,
    Downloading(Progress),
    Preparing,
    /// 就緒，等候 [`GRACE`] 後提交。
    Leaving,
    /// 已放行，不能再取消。
    Committing,
    /// 已提交，等程式結束。
    Committed,
    /// 已要求取消，等清理完成。
    Cancelling,
    Stopped(Stopped),
}

impl Updater {
    pub fn stage(&self) -> Option<&Stage> {
        Some(&self.installing.as_ref()?.stage)
    }

    /// 更新工作是否還沒結束，包括正在清理。
    pub fn is_installing(&self) -> bool {
        self.stage()
            .is_some_and(|stage| !matches!(stage, Stage::Stopped(_)))
    }

    /// 進行中的更新要安裝的版本。
    pub fn requested_install(&self) -> Option<Version> {
        let installing = self.installing.as_ref()?;
        self.is_installing().then_some(installing.release.version)
    }

    pub(super) fn can_cancel(&self) -> bool {
        let job = self.installing.as_ref().and_then(|it| it.job.as_ref());
        job.is_some_and(Job::can_cancel)
    }

    /// 這一版現在不能安裝的原因；可以安裝時為 `None`。按鈕與實際執行都以此為準。
    ///
    /// 只認最近一次檢查確認的新版。檢查中、檢查失敗或已經換版，都不沿用先前的結果，
    /// 已撤回的版本才不會恢復資格。
    pub fn blocked(&self, version: Version) -> Option<&'static str> {
        match self.phase() {
            Phase::Done(Outcome::Available(latest))
                if latest.version == version && version > self.services.current =>
            {
                None
            }
            Phase::Checking => Some("正在檢查更新，完成後才能安裝。"),
            _ => Some("無法確認這一版仍是官方最新發行，請重新檢查更新。"),
        }
    }

    /// 開始更新到使用者看到的這一版。已有工作時不做任何事。
    pub fn install(&mut self, release: Release, cx: &mut Context<Self>) -> Result<(), String> {
        if let Ok(browser) = self.main.read(cx) {
            browser.check_install()?
        }
        if self.is_installing() || self.saving || self.closing {
            return Ok(());
        }
        if !self.is_automatic() {
            return Err("目前不能自動更新。".into());
        }
        if let Some(reason) = self.blocked(release.version) {
            return Err(reason.into());
        }
        let (job, mut events) = Job::start(self.services.backend.clone(), release.version)
            .map_err(|error| format!("無法開始更新：{error}"))?;
        // 主視窗關閉後，仍要等更新工作清理完才能結束程式。
        cx.set_quit_mode(QuitMode::Explicit);
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
            // 正常情況最後一個事件是 `Stopped`，這裡就不會再改變任何狀態。
            this.update(cx, |this, cx| {
                if this.is_installing() {
                    this.stopped(
                        Stopped {
                            reason: StopReason::Failed("更新工作意外中止。".into()),
                            leftover: Vec::new(),
                        },
                        cx,
                    );
                }
            })
            .ok();
        });
        self.installing = Some(Installing {
            release,
            stage: Stage::Starting,
            job: Some(job),
            _events: events,
            grace: Task::ready(()),
        });
        cx.notify();
        Ok(())
    }

    /// 取消更新。已放行提交後沒有作用。
    pub fn cancel_install(&mut self, cx: &mut Context<Self>) {
        if !self.can_cancel() {
            return;
        }
        if let Some(installing) = &mut self.installing
            && let Some(job) = &mut installing.job
        {
            job.cancel();
            installing.grace = Task::ready(());
            installing.stage = Stage::Cancelling;
            cx.notify();
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        let cancelling = self.stage() == Some(&Stage::Cancelling);
        match event {
            Event::Stopped(stopped) => return self.stopped(stopped, cx),
            Event::Committed => {
                self.set_stage(Stage::Committed, cx);
                (self.services.quit.clone())(cx);
            }
            // 取消前就送出的進度不再有意義。
            _ if cancelling => {}
            Event::Progress(progress) => self.set_stage(Stage::Downloading(progress), cx),
            Event::Preparing => self.set_stage(Stage::Preparing, cx),
            Event::Ready if self.is_prompt_open(cx) => self.commit(cx),
            Event::Ready => {
                // 視窗已關閉，不能毫無預警就結束程式。
                self.set_stage(Stage::Leaving, cx);
                self.show_available(false, cx);
                let timer = cx.background_executor().timer(GRACE);
                let grace = cx.spawn(async move |this, cx| {
                    timer.await;
                    this.update(cx, |this, cx| this.commit(cx)).ok();
                });
                if let Some(installing) = &mut self.installing {
                    installing.grace = grace;
                }
            }
        }
    }

    /// 放行提交。偏好寫入與更新互斥，而且只瀏覽不修改檔案，因此這時一定可以結束程式。
    fn commit(&mut self, cx: &mut Context<Self>) {
        if !self.can_cancel() {
            return;
        }
        if let Some(installing) = &mut self.installing
            && let Some(job) = &mut installing.job
        {
            job.proceed();
        }
        self.set_stage(Stage::Committing, cx);
    }

    fn stopped(&mut self, stopped: Stopped, cx: &mut Context<Self>) {
        let failed = stopped.reason != StopReason::Cancelled;
        if let Some(installing) = &mut self.installing {
            installing.job = None;
        }
        self.set_stage(Stage::Stopped(stopped), cx);
        cx.set_quit_mode(QuitMode::Default);
        if self.closing {
            (self.services.quit.clone())(cx);
        } else if failed && !self.is_prompt_open(cx) {
            // 使用者要求過更新，關閉視窗後仍應知道沒有成功。
            self.show_available(false, cx);
        }
    }

    fn set_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        if let Some(installing) = &mut self.installing {
            installing.stage = stage;
        }
        cx.notify();
    }

    fn is_prompt_open(&self, cx: &gpui::App) -> bool {
        self.prompt
            .is_some_and(|prompt| cx.windows().contains(&prompt.into()))
    }

    /// 更新工作的說明；沒有工作時為 `None`。
    pub fn install_status(&self) -> Option<SharedString> {
        let installing = self.installing.as_ref()?;
        let version = installing.release.version;
        let text = match &installing.stage {
            Stage::Starting => format!("正在準備下載 v{version}…"),
            Stage::Downloading(Progress::CheckingManifest) => {
                format!("正在取得並驗證 v{version} 的更新清單…")
            }
            Stage::Downloading(Progress::Downloading { received, total }) => {
                let percent = received * 100 / (*total).max(1);
                format!("正在下載 v{version}：{percent}%")
            }
            Stage::Downloading(Progress::Verifying) => format!("正在驗證 v{version} 的安裝套件…"),
            Stage::Preparing => format!("正在準備安裝 v{version}…"),
            Stage::Leaving => format!(
                "已準備好安裝 v{version}。{} 秒後會關閉 FolderHelm 並開始安裝，仍可取消。",
                GRACE.as_secs()
            ),
            Stage::Committing => format!("正在開始安裝 v{version}…"),
            Stage::Committed => {
                format!("正在關閉 FolderHelm，隨後安裝 v{version}。結果會在重新開啟後顯示。")
            }
            Stage::Cancelling => "正在取消並清理，可能需要一點時間…".into(),
            Stage::Stopped(stopped) => format!("v{version}：{stopped}"),
        };
        Some(text.into())
    }
}
