//! 視窗持有複製與移動工作，分頁只負責送出操作與顯示結果。
use super::{Browser, Pane, operations::failure_name};
use crate::{
    cli::Location,
    file_ops::{
        Batch, Error,
        clipboard::{self, Clipboard},
        copy::{Choice, Monitor, Progress, Report, copy},
    },
    ui::{theme, update::button},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, Entity, EventEmitter, FocusHandle, Role, Window, div, prelude::*, px};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc::Sender},
    time::{Duration, Instant},
};

/// 有跨磁碟項目確實移到資源回收筒時，接在訊息最後。
const SPACE: &str = "跨磁碟移動的原檔在資源回收筒，清空後才會釋放空間。";
/// 目的為非 NTFS 時取代 `SPACE`。
pub(super) const UPLOAD: &str = "跨磁碟移動的原檔在資源回收筒，清空後才會釋放空間。若目的為雲端磁碟，檔案可能仍在上傳，請先確認同步完成，再決定是否清空。";
/// 底列會截斷長訊息，結尾的提醒改列在上方。傳回其餘訊息與提醒。
pub(super) fn split_warning(text: &str) -> Option<(&str, &'static str)> {
    [UPLOAD, SPACE]
        .into_iter()
        .find_map(|warning| Some((text.strip_suffix(warning)?, warning)))
}
pub(super) enum Transfer {
    Copy,
    Cut,
    Paste,
    Cancel,
}
pub(super) struct Cut {
    seq: u32,
    paths: HashSet<PathBuf>,
}
impl Pane {
    pub fn is_cut(&self, index: u32) -> bool {
        let Some(mark) = &self.edit.cut else {
            return false;
        };
        let Location::Folder(root) = &self.location else {
            return false;
        };
        self.edit.clipboard.as_ref().and_then(|b| b.sequence()) == Some(mark.seq)
            && self
                .listing
                .entry(index)
                .and_then(|e| crate::paths::exact(&root.join(e.relative_path())).ok())
                .is_some_and(|p| mark.paths.contains(&p))
    }
}
fn display_path(path: &Path) -> String {
    let name = path
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(std::ffi::OsStr::new)
        .unwrap_or(path.as_os_str());
    crate::open::visible(name)
}
#[test]
fn move_dialog_path() {
    assert_eq!(display_path(Path::new(r"\\?\C:\中\a")), r"C:\中\a");
    assert_eq!(display_path(Path::new(r"C:\中\a")), r"C:\中\a");
}
impl EventEmitter<Transfer> for Pane {}

#[derive(Default)]
struct Control {
    state: Mutex<State>,
    wake: Condvar,
}
#[derive(Default, Clone, Copy, PartialEq)]
enum State {
    #[default]
    Running,
    Paused,
    Cancelled,
}
impl Control {
    fn set(&self, state: State) {
        let mut s = self.state.lock().unwrap();
        if *s != State::Cancelled {
            *s = state
        }
        self.wake.notify_all();
    }
    fn ready(&self) -> bool {
        let s = self.state.lock().unwrap();
        *self.wake.wait_while(s, |s| *s == State::Paused).unwrap() != State::Cancelled
    }
}
type Answer = Sender<(Choice, bool)>;
enum Event {
    Update(Progress),
    Ask(PathBuf, Answer),
    Finished(Report, &'static str),
}
struct Worker {
    tx: mpsc::UnboundedSender<Event>,
    control: Arc<Control>,
    all: Option<Choice>,
    last: Instant,
}
impl Monitor for Worker {
    fn proceed(&mut self, p: &Progress) -> bool {
        if !self.control.ready() {
            return false;
        }
        if self.last.elapsed() >= Duration::from_millis(100) {
            self.last = Instant::now();
            return self.tx.unbounded_send(Event::Update(p.clone())).is_ok();
        }
        true
    }
    fn conflict(&mut self, path: &Path) -> Choice {
        if !self.control.ready() {
            return Choice::Cancel;
        }
        if let Some(c) = self.all {
            return c;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        if self
            .tx
            .unbounded_send(Event::Ask(path.to_owned(), tx))
            .is_err()
        {
            return Choice::Cancel;
        }
        let (choice, all) = rx.recv().unwrap_or((Choice::Cancel, false));
        if all {
            self.all = Some(choice)
        }
        choice
    }
}

pub(super) struct Job {
    moving: bool,
    control: Arc<Control>,
    progress: Option<Progress>,
    pending: Option<(PathBuf, Answer)>,
    all: bool,
    closing: bool,
    exit: bool,
    focus: [FocusHandle; 4],
}
impl Job {
    fn cancel(&mut self) {
        self.control.set(State::Cancelled);
        self.pending = None;
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel()
    }
}

impl Browser {
    fn mark_cut(&mut self, mark: Option<Arc<Cut>>, cx: &mut Context<Self>) {
        self.files.cut = mark.clone();
        for pane in self.panes() {
            pane.update(cx, |p, cx| {
                p.edit.cut = mark.clone();
                cx.notify()
            })
        }
        if let Some(mark) = mark {
            cx.spawn(async move |owner, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    if !owner
                        .update(cx, |b, cx| {
                            if !b.files.cut.as_ref().is_some_and(|v| Arc::ptr_eq(v, &mark)) {
                                return false;
                            }
                            if b.files.clipboard.as_ref().and_then(|v| v.sequence())
                                != Some(mark.seq)
                            {
                                b.mark_cut(None, cx);
                                return false;
                            }
                            true
                        })
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            })
            .detach()
        }
    }
    pub fn set_clipboard(&mut self, board: Arc<dyn Clipboard>, cx: &mut Context<Self>) {
        for pane in self.panes() {
            pane.update(cx, |p, _| p.edit.clipboard = Some(board.clone()))
        }
        self.files.clipboard = Some(board);
    }
    pub fn file_busy(&self) -> bool {
        self.files.busy
    }
    pub(crate) fn check_install(&self) -> Result<(), String> {
        if self.file_busy() {
            Err("檔案操作進行中，請稍後再試。".into())
        } else {
            Ok(())
        }
    }
    pub(super) fn installing(&self, cx: &gpui::App) -> bool {
        self.updater
            .as_ref()
            .is_some_and(|u| u.read(cx).is_installing())
    }
    pub(super) fn transfer(
        &mut self,
        source: &Entity<Pane>,
        action: &Transfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = source.clone();
        let Some(board) = self.files.clipboard.clone() else {
            return;
        };
        let Location::Folder(root) = source.read(cx).location.clone() else {
            return;
        };
        if self.files.busy || self.installing(cx) {
            return source.update(cx, |p, cx| p.message("檔案操作或更新進行中，請稍候。", cx));
        }
        if matches!(action, Transfer::Cancel) {
            if let Some(mark) = &self.files.cut {
                if let Err(e) = board.clear_if(mark.seq) {
                    return source.update(cx, |p, cx| p.message(e, cx));
                }
                self.mark_cut(None, cx);
                source.update(cx, |p, cx| p.message("已取消剪下。", cx));
            }
            return;
        }
        if !matches!(action, Transfer::Paste) {
            let paths: Vec<_> = source
                .read(cx)
                .transfer_paths(&root)
                .into_iter()
                .map(|(path, _)| path)
                .collect();
            let cut = matches!(action, Transfer::Cut);
            let result = if cut {
                clipboard::cut(board.as_ref(), &paths)
            } else {
                clipboard::put(board.as_ref(), &paths).map(|_| None)
            };
            let msg = match result {
                Ok(seq) => {
                    self.mark_cut(
                        seq.map(|seq| {
                            Arc::new(Cut {
                                seq,
                                paths: paths
                                    .iter()
                                    .filter_map(|p| crate::paths::exact(p).ok())
                                    .collect(),
                            })
                        }),
                        cx,
                    );
                    format!(
                        "已{} {} 個項目，按 Ctrl+V 貼上。",
                        if cut { "剪下" } else { "複製" },
                        paths.len()
                    )
                }
                Err(e) => format!("{e}。"),
            };
            return source.update(cx, |p, cx| p.message(msg, cx));
        }
        if source.read(cx).searching() {
            return source.update(cx, |p, cx| p.message("搜尋結果中無法貼上。", cx));
        }
        let (paths, moving, seq) = match clipboard::paste(board.as_ref()) {
            Ok(paths) => paths,
            Err(e) => return source.update(cx, |p, cx| p.message(format!("{e}。"), cx)),
        };
        let total = moving.then_some(paths.len());
        let (tx, mut rx) = mpsc::unbounded();
        let control = Arc::new(Control::default());
        let mut worker = Worker {
            tx,
            control: control.clone(),
            all: None,
            last: Instant::now(),
        };
        let dest = root.clone();
        let recycler = self.files.recycler.clone();
        // 盤點及系統回呼可能等待使用者，不能佔住 GPUI 的執行緒池。
        if std::thread::Builder::new()
            .name("paste".into())
            .spawn(move || {
                let report = if moving {
                    if let Some(bin) = recycler.as_deref() {
                        crate::file_ops::copy::move_items(paths, &dest, &mut worker, bin)
                    } else {
                        crate::file_ops::copy::move_local(paths, &dest, &mut worker)
                    }
                } else {
                    copy(paths, &dest, &mut worker)
                };
                let hint = match (report.created.first(), recycler) {
                    _ if report.moved.iter().any(|(_, i)| !i.unverified()) => {
                        "可按 Ctrl+Z 嘗試復原。"
                    }
                    (Some(item), Some(bin)) => undo_hint(bin.check_volume(item)),
                    _ => "未連接資源回收筒，無法用 Ctrl+Z 復原。",
                };
                let _ = worker.tx.unbounded_send(Event::Finished(report, hint));
            })
            .is_err()
        {
            return source.update(cx, |p, cx| p.message("無法啟動貼上工作。", cx));
        }
        self.files.busy = true;
        self.files.job = Some(Job {
            moving,
            control,
            progress: None,
            pending: None,
            all: false,
            closing: false,
            exit: false,
            focus: std::array::from_fn(|_| cx.focus_handle()),
        });
        source.update(cx, |p, cx| {
            p.notice = None;
            cx.notify()
        });
        cx.spawn_in(window, async move |owner, cx| {
            loop {
                let event = rx.next().await;
                let finished = matches!(event, None | Some(Event::Finished(..)));
                if owner
                    .update_in(cx, |b, w, cx| {
                        let job = b.files.job.as_mut().unwrap();
                        match event {
                            Some(Event::Update(p)) => job.progress = Some(p),
                            Some(Event::Ask(path, answer)) => {
                                if *job.control.state.lock().unwrap() != State::Cancelled {
                                    job.pending = Some((path, answer));
                                    w.focus(&job.focus[0], cx);
                                }
                            }
                            result => {
                                let exit = job.exit;
                                let modal = job.closing;
                                b.files.job = None;
                                b.files.busy = false;
                                b.mark_cut(None, cx);
                                let mut clear_error = None;
                                if moving
                                    && let Some(seq) = seq
                                    && matches!(&result, Some(Event::Finished(r, _))
                                        if !r.cancelled && !r.moved.is_empty())
                                {
                                    clear_error = board.clear_if(seq).err()
                                }
                                if exit {
                                    w.remove_window();
                                    return;
                                }
                                if modal {
                                    w.focus(&b.pane().read(cx).list_focus.clone(), cx)
                                }
                                if let Some(Event::Finished(report, hint)) = result {
                                    b.finish_copy(
                                        &source,
                                        &root,
                                        report,
                                        hint,
                                        total,
                                        clear_error,
                                        cx,
                                    )
                                } else {
                                    b.pane().update(cx, |p, cx| {
                                        p.message("貼上意外中止，請檢查目的資料夾。", cx)
                                    })
                                }
                            }
                        }
                        cx.notify()
                    })
                    .is_err()
                    || finished
                {
                    break;
                }
            }
        })
        .detach()
    }
    fn finish_copy(
        &mut self,
        source: &Entity<Pane>,
        dest: &Path,
        mut r: Report,
        hint: &str,
        // 只有移動才有，為剪下的頂層項目數。
        total: Option<usize>,
        clear_error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let text = if let Some(total) = total {
            // 歷史登記會取走跨磁碟的紀錄，訊息要先產生。
            let text = move_notice(&r, total, hint, clear_error);
            self.files.history.moved(&mut r);
            let removed = Batch {
                moved: r.moved.iter().map(|(from, _)| from.clone()).collect(),
                uncertain: r.uncertain.first().cloned(),
                ..Default::default()
            };
            for pane in self.panes() {
                pane.update(cx, |p, cx| p.trash_changed(&removed, false, cx))
            }
            text
        } else {
            copy_notice(&r, hint)
        };
        let batch = Batch {
            restoring: true,
            moved: r.created,
            ..Default::default()
        };
        let recipient = self.panes().find(|p| *p == source).unwrap_or(self.pane());
        for pane in self.panes() {
            pane.update(cx, |p, cx| {
                let origin = pane == source
                    && !p.searching()
                    && matches!(&p.location,Location::Folder(root) if root==dest);
                if origin
                    && batch
                        .moved
                        .iter()
                        .any(|i| !p.listing.accepts(i.path.file_name().unwrap()))
                {
                    p.filter_input.update(cx, |i, cx| i.set_text("", cx));
                    p.listing.set_filter("");
                }
                p.trash_changed(&batch, origin, cx);
                if pane == recipient {
                    p.message(text.clone(), cx)
                }
            })
        }
        if total.is_none() {
            self.files.history.copied(batch.moved)
        }
    }

    pub(super) fn allow_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(job) = &mut self.files.job {
            if !job.exit {
                job.closing = true;
                w.focus(&job.focus[0], cx);
                cx.notify()
            }
            return false;
        }
        if self.files.busy {
            self.pane()
                .update(cx, |p, cx| p.message("檔案操作進行中，請稍後再關閉。", cx));
            return false;
        }
        true
    }
    fn answer(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(j) = &mut self.files.job else { return };
        if j.closing {
            j.closing = false;
            if index == 1 {
                j.exit = true;
                j.cancel()
            }
        } else if index == 3 {
            j.all = !j.all;
            cx.notify();
            return;
        } else if let Some((_, reply)) = j.pending.take() {
            let _ = reply.send(([Choice::Cancel, Choice::Keep, Choice::Skip][index], j.all));
        }
        if j.pending.is_some() {
            w.focus(&j.focus[0], cx)
        } else {
            w.focus(&self.pane().read(cx).list_focus.clone(), cx)
        }
        cx.notify()
    }
    pub(super) fn transfer_dialog(
        &self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let j = self.files.job.as_ref()?;
        let (title, detail, buttons) = if j.closing {
            (
                if j.moving {
                    "移動仍在進行中"
                } else {
                    "複製仍在進行中"
                },
                "取消後保留已完成的項目，清理未完成的檔案後關閉。".into(),
                vec![
                    (1, "copy-exit", "取消操作並關閉"),
                    (0, "copy-continue", "繼續操作"),
                ],
            )
        } else {
            let (path, _) = j.pending.as_ref()?;
            (
                "目的位置已有同名項目",
                display_path(path),
                vec![
                    (
                        3,
                        "copy-all",
                        if j.all {
                            "☑ 套用到其餘同名項目"
                        } else {
                            "☐ 套用到其餘同名項目"
                        },
                    ),
                    (1, "copy-keep", "保留兩份"),
                    (2, "copy-skip", "略過"),
                    (0, "copy-cancel", "取消"),
                ],
            )
        };
        let len = buttons.len();
        if !j.focus[..len].iter().any(|f| f.is_focused(w)) {
            w.focus(&j.focus[0], cx)
        }
        let dialog = div()
            .id("copy-dialog")
            .role(Role::AlertDialog)
            .aria_label(title)
            .capture_any_mouse_down(|_, w, _| w.prevent_default())
            .capture_key_down(cx.listener(move |b, e: &gpui::KeyDownEvent, w, cx| {
                let Some(job) = b.files.job.as_ref() else {
                    return;
                };
                if e.is_held {
                    cx.stop_propagation();
                    return;
                }
                match e.keystroke.key.as_str() {
                    "escape" => b.answer(0, w, cx),
                    "tab" => {
                        let i = job.focus.iter().position(|f| f.is_focused(w)).unwrap_or(0);
                        let step = if e.keystroke.modifiers.shift {
                            len - 1
                        } else {
                            1
                        };
                        w.focus(&job.focus[(i + step) % len], cx)
                    }
                    _ => return,
                }
                cx.stop_propagation()
            }))
            .flex()
            .flex_col()
            .gap(px(14.))
            .w(px(580.))
            .max_w_full()
            .max_h_full()
            .p(px(20.))
            .rounded(px(8.))
            .bg(theme::surface())
            .child(div().text_size(px(16.)).child(title))
            .child(
                div()
                    .id("copy-path")
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(detail),
            )
            .child(div().flex().flex_wrap().justify_end().gap(px(8.)).children(
                buttons.into_iter().map(|(i, id, label)| {
                    button(id, label, i == 0, true)
                        .track_focus(&j.focus[i])
                        .on_click(cx.listener(move |b, e: &gpui::ClickEvent, w, cx| {
                            if e.click_count() == 1 {
                                b.answer(i, w, cx)
                            }
                        }))
                }),
            ));
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::text().opacity(0.3))
                .child(dialog)
                .into_any_element(),
        )
    }
    pub(super) fn transfer_progress(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let j = self.files.job.as_ref()?;
        let p = j.progress.as_ref()?;
        let state = *j.control.state.lock().unwrap();
        let paused = state == State::Paused;
        let label = match state {
            State::Paused => "已暫停",
            State::Cancelled => "正在取消",
            _ if p.scanning => "盤點中",
            _ if j.moving => "移動中",
            _ => "複製中",
        };
        let active = state != State::Cancelled;
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .p(px(6.))
                .bg(theme::surface())
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .child(format!("{label}　{}", p.name)),
                )
                .child(progress_text(p))
                .child(
                    button(
                        "paste-pause",
                        if paused { "繼續" } else { "暫停" },
                        false,
                        active,
                    )
                    .on_click(cx.listener(move |b, _, _, cx| {
                        if let Some(j) = &b.files.job {
                            j.control.set(if paused {
                                State::Running
                            } else {
                                State::Paused
                            });
                            cx.notify()
                        }
                    })),
                )
                .child(
                    button("paste-stop", "取消", false, active).on_click(cx.listener(
                        |b, _, _, cx| {
                            if let Some(j) = &mut b.files.job {
                                j.cancel();
                                cx.notify()
                            }
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}

fn copy_notice(r: &Report, hint: &str) -> String {
    let mut text = String::new();
    if let Some(warning) = r.partial_warning() {
        text.push_str(warning)
    }
    if let Some((path, error)) = r.failures.first() {
        text.push_str(&format!("『{}』，{error}。", failure_name(path)))
    }
    if r.cancelled {
        text.push_str("已取消。")
    }
    if r.incomplete > 0 {
        text.push_str(&format!("{} 項未完成。", r.incomplete))
    }
    if !r.created.is_empty() {
        text.push_str(&format!("已寫入 {} 個頂層項目。{hint}", r.created.len()))
    } else if text.is_empty() {
        text.push_str("已略過，未寫入項目。")
    }
    text
}

/// 先說實際結果，再列原因。底列只有一行，後段可能被截斷。
fn move_notice(r: &Report, total: usize, hint: &str, clear_error: Option<&str>) -> String {
    const SKIPPED: Error = Error::Invalid("同名，已略過");
    let mut text = String::new();
    let moved: HashSet<_> = r.moved.iter().map(|(_, after)| &after.path).collect();
    // 回收狀態不明時，最後一個寫入的就是那一項，另外說明。
    let known = r.created.len() - r.uncertain.len().min(r.created.len());
    let left = || {
        r.created[..known]
            .iter()
            .filter(|item| !moved.contains(&item.path))
    };
    // 檔案寫入成功才會列入。資料夾一建立就列入，不能證明內容完整。
    let folders = left().filter(|item| item.folder).count();
    let files = left().count() - folders;
    let mut results = Vec::new();
    if !moved.is_empty() {
        results.push(format!("已移動 {} 項", moved.len()))
    }
    if files > 0 {
        results.push(format!("只完成複製 {files} 項"))
    }
    if folders > 0 {
        results.push(format!("{folders} 個資料夾已寫入目的位置，內容可能不完整"))
    }
    if !results.is_empty() {
        text = results.join("，") + "。"
    }
    if files + folders > 0 {
        text.push_str(if folders == 0 {
            "僅複製的"
        } else {
            "未完成移動的"
        });
        text.push_str("項目未回收來源，請檢查兩處內容。")
    }
    let unverified = r.moved.iter().filter(|(_, i)| i.unverified()).count();
    if unverified > 0 {
        text.push_str(&format!(
            "其中 {unverified} 項已移動，但無法確認，未加入復原。"
        ))
    }
    if let Some(item) = r.uncertain.first() {
        text.push_str(&format!(
            "『{}』已寫入目的位置，但無法確認原項目是否已移到資源回收筒，不列入復原。",
            failure_name(&item.path)
        ))
    }
    if let Some(warning) = r.partial_warning() {
        text.push_str(warning)
    }
    if r.cancelled {
        text.push_str("已取消。")
    }
    // 每個頂層項目只有一個結果。Report.incomplete 含資料夾內容與只差回收的複本，不能直接相加。
    let skips = r.failures.iter().filter(|(_, e)| *e == SKIPPED).count();
    let rest = total.saturating_sub(r.created.len() + skips);
    if rest > 0 {
        text.push_str(&if files + folders > 0 {
            format!("另有 {rest} 項未寫入。")
        } else {
            format!("{rest} 項未移動。")
        })
    }
    let mut failed = r
        .failures
        .iter()
        .filter(|(_, e)| !matches!(e, Error::UnverifiedMove) && *e != SKIPPED);
    if let Some((path, error)) = failed.next() {
        text.push_str(&format!("『{}』，{error}。", failure_name(path)));
        let more = failed.count();
        if more > 0 {
            text.push_str(&format!("另有 {more} 筆失敗。"))
        }
    }
    if let Some((path, _)) = r.failures.iter().find(|(_, e)| *e == SKIPPED) {
        text.push_str(&format!(
            "已略過 {skips} 個同名項目{}『{}』。",
            if skips > 1 { "，例如" } else { "" },
            failure_name(path)
        ));
    }
    if text.is_empty() {
        text.push_str("沒有移動任何項目。")
    }
    if r.moved.len() > unverified || files + folders > 0 {
        text.push_str(hint)
    }
    if let Some(e) = clear_error {
        text.push_str(&format!("{e}，未清空剪貼簿。"))
    }
    if !r.across.is_empty() {
        text.push_str(if r.upload { UPLOAD } else { SPACE })
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};
    #[gpui::test]
    fn move_mixed_notice(cx: &mut TestAppContext) {
        use crate::file_ops::{Item, Key};
        cx.update(crate::ui::init);
        let (b, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
        let item = |p: &str, n| Item {
            path: p.into(),
            folder: false,
            key: Key(1, n, 1),
            proof: None,
        };
        let mut r = Report::default();
        r.created = vec![item("to/a", 1), item("to/b", 2)];
        r.moved.push((item("from/a", 1), r.created[0].clone()));
        b.update(cx, |b, cx| {
            let pane = b.pane().clone();
            b.finish_copy(&pane, Path::new("to"), r, "", Some(2), None, cx);
            let text = pane.read(cx).notice().unwrap();
            assert!(text.contains("已移動 1 項，只完成複製 1 項") && text.contains("未回收來源"));
        });
    }
    /// 兩端位於同一個真實 NTFS，以 `simulated_cross` 模擬跨磁碟，回收筒換成測試資料夾。
    mod moves {
        use super::*;
        use crate::file_ops::{
            Action, Error, FileOps, Item, Local, Receipt, Recycler, Result,
            copy::{move_items, simulated_cross},
        };
        use std::{fs, fs::File};

        const HINT: &str = "可按 Ctrl+Z 嘗試復原。";
        const SPACE_TEXT: &str = "跨磁碟移動的原檔在資源回收筒，清空後才會釋放空間。";
        const BOTH: &str = "僅複製的項目未回收來源，請檢查兩處內容。";

        /// 依檔名指定回收或還原的結果，其餘照常移動。
        #[derive(Default)]
        struct Bin {
            dir: PathBuf,
            recycle: Mutex<Vec<(&'static str, Error)>>,
            restore: Mutex<Vec<(&'static str, Error)>>,
        }
        fn planned(list: &Mutex<Vec<(&'static str, Error)>>, path: &Path) -> Option<Error> {
            let list = list.lock().unwrap();
            let found = list.iter().find(|(name, _)| path.ends_with(name));
            found.map(|(_, e)| e.clone())
        }
        fn at(path: PathBuf, folder: bool) -> Item {
            let key = Local.inspect(&path, folder).unwrap().key;
            Item {
                path,
                folder,
                key,
                proof: None,
            }
        }
        impl Recycler for Bin {
            fn check_size(&self, _: &Item, _: u64) -> Result<()> {
                Ok(())
            }
            fn inspect(&self, path: &Path, folder: bool) -> Result<Item> {
                Local.inspect(path, folder)
            }
            fn notify(&self) {}
            fn recycle_checked(
                &self,
                item: &Item,
                verify: &mut dyn FnMut(&File) -> Result<()>,
            ) -> Result<Receipt> {
                use std::os::windows::fs::OpenOptionsExt;
                let error = planned(&self.recycle, &item.path);
                if let Some(e) = error.clone().filter(|e| *e != Error::UnverifiedMove) {
                    return Err(e);
                }
                // 與正式流程相同，磁碟查詢之後才核對身分。
                if Local.inspect(&item.path, item.folder)?.key != item.key {
                    return Err(Error::Changed);
                }
                let file = fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(0x0200_0000)
                    .open(&item.path)?;
                verify(&file)?;
                drop(file);
                let name = windows::core::GUID::new().unwrap().to_u128();
                let to = self.dir.join(format!("{name:032x}"));
                fs::rename(&item.path, &to)?;
                match error {
                    Some(e) => Err(e),
                    None => {
                        let recycled = at(to, item.folder);
                        Ok(Receipt::for_test(item.clone(), recycled))
                    }
                }
            }
            fn restore(&self, r: &Receipt) -> Result<Item> {
                if let Some(e) = planned(&self.restore, &r.original.path) {
                    return Err(e);
                }
                if r.original.path.exists() {
                    return Err(Error::Exists);
                }
                fs::rename(&r.recycled.path, &r.original.path)?;
                Ok(at(r.original.path.clone(), r.original.folder))
            }
        }

        pub(super) struct Watch(Box<dyn FnMut(&Progress) -> bool>);
        impl Monitor for Watch {
            fn proceed(&mut self, p: &Progress) -> bool {
                (self.0)(p)
            }
            fn conflict(&mut self, _: &Path) -> Choice {
                Choice::Skip
            }
        }
        pub(super) fn go() -> Watch {
            Watch(Box::new(|_| true))
        }

        pub(super) struct Case {
            root: PathBuf,
            bin: Arc<Bin>,
        }
        impl Case {
            pub(super) fn new(files: &[&str]) -> Self {
                let root = std::env::temp_dir().join(format!(
                    "folderhelm-notice-{:032x}",
                    windows::core::GUID::new().unwrap().to_u128()
                ));
                fs::create_dir(&root).unwrap();
                for dir in ["from", "to", "bin"] {
                    fs::create_dir(root.join(dir)).unwrap()
                }
                for f in files {
                    let path = root.join(f);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, "original").unwrap()
                }
                let bin = Arc::new(Bin {
                    dir: root.join("bin"),
                    ..Default::default()
                });
                Self { root, bin }
            }
            fn paths(&self, names: &[&str]) -> Vec<PathBuf> {
                names
                    .iter()
                    .map(|n| self.root.join("from").join(n))
                    .collect()
            }
            pub(super) fn cross(&self, names: &[&str], mut watch: Watch) -> Report {
                simulated_cross(
                    self.paths(names),
                    &self.root.join("to"),
                    &mut watch,
                    self.bin.as_ref(),
                )
            }
            fn local(&self, names: &[&str]) -> Report {
                move_items(
                    self.paths(names),
                    &self.root.join("to"),
                    &mut go(),
                    self.bin.as_ref(),
                )
            }
            fn has(&self, path: &str) -> bool {
                self.root.join(path).exists()
            }
            fn names(&self) -> usize {
                fs::read_dir(self.root.join("bin")).unwrap().count()
            }
        }
        impl Drop for Case {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.root).unwrap()
            }
        }

        struct Ui<'a>(Entity<Browser>, &'a mut gpui::VisualTestContext, PathBuf);
        fn open<'a>(cx: &'a mut TestAppContext, c: &Case) -> Ui<'a> {
            cx.executor().allow_parking();
            cx.update(crate::ui::init);
            let to = c.root.join("to");
            let (b, cx) =
                cx.add_window_view(|w, cx| Browser::new(Location::Folder(to.clone()), w, cx));
            cx.simulate_resize(gpui::size(px(750.), px(500.)));
            b.update(cx, |b, cx| {
                b.set_file_ops(Arc::new(Local), cx);
                b.set_recycler(c.bin.clone(), cx)
            });
            cx.run_until_parked();
            Ui(b, cx, to)
        }
        impl Ui<'_> {
            fn notice(&mut self) -> String {
                let text = self
                    .0
                    .read_with(self.1, |b, cx| b.pane().read(cx).notice().cloned());
                println!("{}", text.as_deref().unwrap_or_default());
                text.unwrap_or_default().to_string()
            }
            /// 走正式的完成處理，包含歷史登記。
            fn finish(&mut self, total: usize, r: Report, error: Option<&str>) -> String {
                let to = self.2.clone();
                self.0.update(self.1, |b, cx| {
                    let pane = b.pane().clone();
                    b.finish_copy(&pane, &to, r, HINT, Some(total), error, cx)
                });
                self.1.run_until_parked();
                self.notice()
            }
            fn replay(&mut self, action: Action) -> String {
                self.0.update(self.1, |b, cx| {
                    b.pane().update(cx, |_, cx| {
                        cx.emit(super::super::super::operations::Request::Run(action))
                    })
                });
                for _ in 0..2000 {
                    self.1.run_until_parked();
                    if !self.0.read_with(self.1, |b, _| b.file_busy()) {
                        return self.notice();
                    }
                    std::thread::sleep(Duration::from_millis(2))
                }
                panic!("操作未結束")
            }
            /// 依序為只提醒空間、連同上傳提醒。
            fn warnings(&mut self) -> [bool; 2] {
                ["space-notice", "upload-warning"].map(|id| {
                    self.1
                        .debug_bounds(id)
                        .is_some_and(|b| b.size.height > px(0.) && b.size.width > px(0.))
                })
            }
        }

        #[gpui::test]
        fn space_follows_the_recycled_originals(cx: &mut TestAppContext) {
            let c = Case::new(&["from/a", "from/b", "from/c", "from/d/x", "from/e", "from/f"]);
            let mut ui = open(cx, &c);
            // 同一磁碟。
            let r = c.local(&["a"]);
            assert_eq!(ui.finish(1, r, None), format!("已移動 1 項。{HINT}"));
            assert_eq!(ui.warnings(), [false; 2]);
            // 跨磁碟，含資料夾。
            let r = c.cross(&["b", "d"], go());
            assert_eq!((r.across.len(), c.names()), (2, 2));
            assert_eq!(
                ui.finish(2, r, None),
                format!("已移動 2 項。{HINT}{SPACE_TEXT}")
            );
            assert_eq!(ui.warnings(), [true, false]);
            // 目的為非 NTFS，兩項提醒合為一段。
            let mut r = c.cross(&["c"], go());
            r.upload = true;
            let text = ui.finish(1, r, None);
            assert_eq!(text, format!("已移動 1 項。{HINT}{UPLOAD}"));
            for s in ["清空後才會釋放空間", "資源回收筒", "同步完成"] {
                assert_eq!(text.matches(s).count(), 1, "{s}")
            }
            assert_eq!(ui.warnings(), [false, true]);
            // 同一批有同磁碟與跨磁碟，只提示一次。
            let mut r = c.local(&["e"]);
            let other = c.cross(&["f"], go());
            r.created.extend(other.created);
            r.moved.extend(other.moved);
            r.across.extend(other.across);
            assert_eq!(
                ui.finish(2, r, None),
                format!("已移動 2 項。{HINT}{SPACE_TEXT}")
            );
            // 一般複製不受影響，也不殘留先前的提醒。
            let r = Report {
                created: vec![at(c.root.join("to/a"), false)],
                ..Default::default()
            };
            let to = c.root.join("to");
            ui.0.update(ui.1, |b, cx| {
                let pane = b.pane().clone();
                b.finish_copy(&pane, &to, r, HINT, None, None, cx)
            });
            ui.1.run_until_parked();
            assert_eq!(ui.notice(), format!("已寫入 1 個頂層項目。{HINT}"));
            assert_eq!(ui.warnings(), [false; 2]);
        }

        #[gpui::test]
        fn results_are_counted_once(cx: &mut TestAppContext) {
            let c = Case::new(&[
                "from/a", "from/b", "from/c", "from/d/x", "from/d/y", "from/e", "to/c", "from/g",
                "from/h",
            ]);
            let mut ui = open(cx, &c);
            let plan =
                |list: &[(&'static str, Error)]| *c.bin.recycle.lock().unwrap() = list.to_vec();
            // 取消前、略過，都沒有寫入。
            let r = c.cross(&["a"], Watch(Box::new(|_| false)));
            assert_eq!(ui.finish(1, r, None), "已取消。1 項未移動。");
            let r = c.cross(&["c"], go());
            assert_eq!(ui.finish(1, r, None), "已略過 1 個同名項目『c』。");
            // 無法回收，只有複本。
            plan(&[("a", Error::Invalid("找不到此磁碟的資源回收筒"))]);
            let r = c.cross(&["a"], go());
            assert_eq!(
                ui.finish(1, r, None),
                format!("只完成複製 1 項。{BOTH}『a』，找不到此磁碟的資源回收筒。{HINT}")
            );
            assert!(c.has("from/a") && c.has("to/a"));
            assert_eq!(ui.warnings(), [false; 2]);
            // 成功、只複製、略過與失敗各計一次。
            plan(&[("e", Error::Busy)]);
            let r = c.cross(&["b", "c", "e", "missing"], go());
            assert_eq!(
                ui.finish(4, r, Some("剪貼簿使用中")),
                format!(
                    "已移動 1 項，只完成複製 1 項。{BOTH}另有 1 項未寫入。『missing』，找不到原項目，可能已被移動或刪除。\
                     另有 1 筆失敗。已略過 1 個同名項目『c』。{HINT}剪貼簿使用中，未清空剪貼簿。{SPACE_TEXT}"
                )
            );
            // 資料夾內有檔案無法讀取，不能當成完整複製。
            plan(&[]);
            let lock = {
                use std::os::windows::fs::OpenOptionsExt;
                let mut o = fs::OpenOptions::new();
                o.read(true)
                    .share_mode(0)
                    .open(c.root.join("from/d/y"))
                    .unwrap()
            };
            let mut r = c.cross(&["d"], go());
            drop(lock);
            assert!(r.across.is_empty() && c.has("from/d/x") && c.has("to/d/x"));
            r.possible_partial = true;
            let text = ui.finish(1, r, None);
            assert!(
                text.starts_with("1 個資料夾已寫入目的位置，內容可能不完整。未完成移動的項目未回收來源，請檢查兩處內容。目的資料夾可能留有 .partial 暫存檔。『y』，"),
                "{text}"
            );
            assert!(
                !text.contains("只完成複製") && !text.contains("已移動"),
                "{text}"
            );
            // 第一項完成後取消。
            let stop = Watch(Box::new(|p| p.scanning || p.name != "h"));
            let r = c.cross(&["g", "h"], stop);
            assert_eq!(
                ui.finish(2, r, None),
                format!("已移動 1 項。已取消。1 項未移動。{HINT}{SPACE_TEXT}")
            );
            assert!(c.has("from/h") && !c.has("to/h"));
        }

        #[gpui::test]
        fn unconfirmed_recycling_is_not_success(cx: &mut TestAppContext) {
            let c = Case::new(&["from/a", "from/b", "from/c"]);
            let mut ui = open(cx, &c);
            *c.bin.recycle.lock().unwrap() = vec![("b", Error::UnverifiedMove)];
            let unknown = "『b』已寫入目的位置，但無法確認原項目是否已移到資源回收筒，不列入復原。";
            let r = c.cross(&["a", "b", "c"], go());
            assert_eq!(
                ui.finish(3, r, None),
                format!("已移動 1 項。{unknown}1 項未移動。{HINT}{SPACE_TEXT}")
            );
            // 沒有其他成功項目時，不提示復原或空間。
            fs::write(c.root.join("from/b"), "original").unwrap();
            fs::remove_file(c.root.join("to/b")).unwrap();
            let r = c.cross(&["b"], go());
            assert_eq!(ui.finish(1, r, None), unknown);
            assert_eq!(ui.warnings(), [false; 2]);
        }

        #[gpui::test]
        fn folder_data_refusal_is_kept(cx: &mut TestAppContext) {
            let c = Case::new(&["from/d/sub/x"]);
            let mut ui = open(cx, &c);
            fs::write(c.root.join("from/d/sub:note"), "tag").unwrap();
            let r = c.cross(&["d"], go());
            let text = ui.finish(1, r, None);
            assert!(
                text.starts_with("1 項未移動。『sub』，") && text.contains("附加資料"),
                "{text}"
            );
            assert!(
                !text.contains("已移動") && !text.contains("複製 "),
                "{text}"
            );
            assert!(c.has("from/d/sub/x") && !c.has("to/d"));
            assert_eq!(c.names(), 0);
        }

        #[gpui::test]
        fn undo_names_the_restored_original_first(cx: &mut TestAppContext) {
            let c = Case::new(&["from/a"]);
            let mut ui = open(cx, &c);
            let r = c.cross(&["a"], go());
            ui.finish(1, r, None);
            // 目的磁碟沒有資源回收筒，複本永遠無法回收。
            *c.bin.recycle.lock().unwrap() =
                vec![("to/a", Error::Invalid("找不到此磁碟的資源回收筒"))];
            let text = ui.replay(Action::Undo);
            assert!(c.has("from/a") && c.has("to/a"));
            assert_eq!(
                text,
                "原檔已還原，複本未能移到資源回收筒，目的位置仍有同名項目。1 項未完成復原。『a』，找不到此磁碟的資源回收筒。\
                 1 項已失效，不能再復原或重做。"
            );
        }

        /// 目的複本換成同名的其他檔案，身分不同就不能回收，也不能當成原複本。
        #[gpui::test]
        fn undo_never_vouches_for_a_replaced_copy(cx: &mut TestAppContext) {
            let no_bin = Error::Invalid("找不到此磁碟的資源回收筒");
            for blocked in [false, true] {
                let c = Case::new(&["from/a"]);
                let mut ui = open(cx, &c);
                let r = c.cross(&["a"], go());
                ui.finish(1, r, None);
                let copy = c.root.join("to/a");
                fs::rename(&copy, c.root.join("moved-away")).unwrap();
                fs::write(&copy, "stranger").unwrap();
                if blocked {
                    *c.bin.recycle.lock().unwrap() = vec![("to/a", no_bin.clone())]
                }
                let text = ui.replay(Action::Undo);
                assert_eq!(fs::read(&copy).unwrap(), b"stranger");
                assert_eq!(fs::read(c.root.join("from/a")).unwrap(), b"original");
                assert_eq!(c.names(), 0);
                // 永久失效，兩邊都不留紀錄。
                let counts = ui.0.read_with(ui.1, |b, _| b.files.history.counts());
                assert_eq!(counts, (0, 0));
                assert_eq!(
                    text,
                    if blocked {
                        // 磁碟不支援回收時尚未核對身分，只能說明有同名項目。
                        "原檔已還原，複本未能移到資源回收筒，目的位置仍有同名項目。\
                         1 項未完成復原。『a』，找不到此磁碟的資源回收筒。1 項已失效，不能再復原或重做。"
                    } else {
                        "原檔已還原，但無法確認來源與目的位置目前的項目。\
                         1 項未完成復原。『a』，原項目已被替換。1 項已失效，不能再復原或重做。請檢查來源與目的位置。"
                    }
                );
            }
        }

        /// 第一次復原只差回收，再試之前複本被換掉。
        #[gpui::test]
        fn retry_checks_the_copy_again(cx: &mut TestAppContext) {
            let c = Case::new(&["from/a", "from/b"]);
            let mut ui = open(cx, &c);
            let r = c.cross(&["a", "b"], go());
            ui.finish(2, r, None);
            *c.bin.recycle.lock().unwrap() = vec![("to/b", Error::Busy)];
            ui.replay(Action::Undo);
            c.bin.recycle.lock().unwrap().clear();
            let copy = c.root.join("to/b");
            fs::rename(&copy, c.root.join("moved-away")).unwrap();
            fs::write(&copy, "stranger").unwrap();
            assert_eq!(
                ui.replay(Action::Undo),
                "原檔已還原，但無法確認來源與目的位置目前的項目。\
                 1 項未完成復原。『b』，原項目已被替換。1 項已失效，不能再復原或重做。請檢查來源與目的位置。"
            );
            assert_eq!(fs::read(&copy).unwrap(), b"stranger");
            // 重做 a 時原檔在複本還原之後才無法確認。
            *c.bin.recycle.lock().unwrap() = vec![("from/a", Error::Unconfirmed)];
            assert_eq!(
                ui.replay(Action::Redo),
                "複本已還原到目的位置，但無法確認來源與目的位置目前的項目。\
                 1 項未完成重做。『a』，無法確認是否為原項目。1 項已失效，不能再復原或重做。請檢查來源與目的位置。"
            );
            assert!(c.has("from/a") && c.has("to/a"));
        }

        /// 回收不明的項目排在多筆失敗之後，仍須看得到名稱與狀態。
        #[gpui::test]
        fn unconfirmed_replay_is_never_hidden(cx: &mut TestAppContext) {
            for redo in [false, true] {
                let c = Case::new(&["from/a", "from/b", "from/c", "from/d", "from/e", "from/f"]);
                let mut ui = open(cx, &c);
                let r = c.cross(&["a", "b", "c", "d", "e", "f"], go());
                ui.finish(6, r, None);
                let [b, c_, d, e] = if redo {
                    assert_eq!(ui.replay(Action::Undo), "已復原移動 6 項。");
                    ["from/b", "from/c", "from/d", "from/e"]
                } else {
                    ["to/b", "to/c", "to/d", "to/e"]
                };
                *c.bin.recycle.lock().unwrap() = vec![
                    (b, Error::Busy),
                    (c_, Error::Busy),
                    (d, Error::Denied),
                    (e, Error::UnverifiedMove),
                ];
                let (action, verb, state) = if redo {
                    (Action::Redo, "重做", "複本已還原到目的位置。")
                } else {
                    (Action::Undo, "復原", "原檔已還原，但未能回收複本。")
                };
                let busy = "項目使用中，請關閉使用它的程式後再試";
                assert_eq!(
                    ui.replay(action.clone()),
                    format!(
                        "已{verb}移動 1 項。『e』無法確認是否已移到資源回收筒。至少 1 項的{state}\
                         另有 3 項未完成{verb}。『b』，{busy}。『c』，{busy}。『d』，權限不足，無法完成操作。\
                         1 項已失效，不能再復原或重做。其餘 1 項未處理。請檢查來源與目的位置。"
                    )
                );
                // 不明的項目不再重試，其餘四項可以完成。
                c.bin.recycle.lock().unwrap().clear();
                assert_eq!(ui.replay(action), format!("已{verb}移動 4 項。"));
            }
        }

        #[gpui::test]
        fn undo_and_redo_say_where_things_are(cx: &mut TestAppContext) {
            let c = Case::new(&["from/a", "from/b"]);
            let mut ui = open(cx, &c);
            let plan =
                |list: &[(&'static str, Error)]| *c.bin.recycle.lock().unwrap() = list.to_vec();
            let r = c.cross(&["a", "b"], go());
            ui.finish(2, r, None);
            // 兩項都已還原原檔，但只有一個複本能回收。
            plan(&[("to/b", Error::Busy)]);
            let busy = "1 項未完成復原。『b』，項目使用中，請關閉使用它的程式後再試。";
            let kept = "原檔已還原，複本未能移到資源回收筒，目的位置仍有同名項目。";
            assert_eq!(
                ui.replay(Action::Undo),
                format!("已復原移動 1 項。另有 1 項的{kept}{busy}")
            );
            assert!(c.has("from/b") && c.has("to/b") && c.has("from/a") && !c.has("to/a"));
            assert_eq!(ui.warnings(), [false; 2]);
            // 再試一次仍無法回收，不得以零項成功開頭。
            assert_eq!(ui.replay(Action::Undo), format!("{kept}{busy}"));
            plan(&[]);
            assert_eq!(ui.replay(Action::Undo), "已復原移動 1 項。");
            // 複本已還原，原檔無法回收。
            plan(&[("from/a", Error::Busy)]);
            let text = ui.replay(Action::Redo);
            assert_eq!(
                text,
                "已重做移動 1 項。另有 1 項的複本已還原到目的位置，原檔未移到資源回收筒。\
                 1 項未完成重做。『a』，項目使用中，請關閉使用它的程式後再試。"
            );
            assert!(c.has("from/a") && c.has("to/a") && !c.has("from/b"));
            plan(&[]);
            assert_eq!(ui.replay(Action::Redo), "已重做移動 1 項。");
            // 還原前就失敗，不聲稱兩端狀態。
            *c.bin.restore.lock().unwrap() = vec![
                ("from/a", Error::MissingParent),
                ("from/b", Error::MissingParent),
            ];
            let text = ui.replay(Action::Undo);
            assert!(text.starts_with("2 項未完成復原。『"), "{text}");
            assert_eq!(text.matches("原位置的上層資料夾已不存在").count(), 2);
            assert!(
                !text.contains("已還原") && !text.contains("已復原"),
                "{text}"
            );
        }
    }
    #[gpui::test]
    fn upload_notice(cx: &mut TestAppContext) {
        use crate::file_ops::{Item, Key};
        cx.update(crate::ui::init);
        let (b, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
        cx.simulate_resize(gpui::size(px(750.), px(500.)));
        let case = moves::Case::new(&["from/file"]);
        for (moved, upload) in [(false, false), (true, false), (true, true), (false, false)] {
            b.update(cx, |b, cx| {
                let pane = b.pane().clone();
                let item = Item {
                    path: "to/file".into(),
                    folder: false,
                    key: Key(1, 1, 1),
                    proof: None,
                };
                let mut r = Report::default();
                if upload {
                    // 上傳提醒只隨實際的跨磁碟回收紀錄出現。
                    r = case.cross(&["file"], moves::go());
                    r.upload = true
                } else {
                    r.created.push(item.clone())
                }
                if moved && !upload {
                    r.moved.push((
                        Item {
                            path: "from/file".into(),
                            ..item.clone()
                        },
                        item,
                    ))
                }
                b.finish_copy(
                    &pane,
                    Path::new("to"),
                    r,
                    &"長訊息".repeat(100),
                    Some(1),
                    None,
                    cx,
                );
                assert_eq!(pane.read(cx).notice().unwrap().contains(UPLOAD), upload);
            });
            cx.run_until_parked();
            assert_eq!(
                cx.debug_bounds("upload-warning")
                    .is_some_and(|b| b.size.height > px(0.) && b.size.width > px(0.)),
                upload
            );
        }
    }
    #[gpui::test]
    fn progress_and_close(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        let (b, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
        let control = Arc::new(Control::default());
        b.update_in(cx, |b, w, cx| {
            assert!(b.allow_close(w, cx));
            assert!(b.check_install().is_ok());
            b.files.busy = true;
            b.files.job = Some(Job {
                moving: true,
                control: control.clone(),
                progress: Some(Progress {
                    total: 20,
                    bytes: 8,
                    count: 3,
                    done: 1,
                    name: "測試".into(),
                    scanning: false,
                }),
                pending: None,
                all: false,
                closing: false,
                exit: false,
                focus: std::array::from_fn(|_| cx.focus_handle()),
            });
            assert!(b.check_install().unwrap_err().contains("稍後"));
            b.open_tab(Location::Demo, w, cx);
            b.close_tab(0, w, cx);
            assert!(b.file_busy());
            cx.notify()
        });
        cx.run_until_parked();
        let new_tab = cx.debug_bounds("new-tab").unwrap();
        let pause = cx.debug_bounds("paste-pause").unwrap();
        for paused in [true, false, true] {
            let pos = cx.debug_bounds("paste-pause").unwrap().center();
            cx.simulate_click(pos, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(*control.state.lock().unwrap() == State::Paused, paused)
        }
        b.update_in(cx, |b, w, cx| assert!(!b.allow_close(w, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("copy-continue").is_some());
        assert_eq!(cx.debug_bounds("new-tab"), Some(new_tab));
        assert_eq!(cx.debug_bounds("paste-pause"), Some(pause));
        cx.simulate_click(pause.center(), Modifiers::default());
        cx.run_until_parked();
        assert!(*control.state.lock().unwrap() == State::Paused);
        let key = gpui::Keystroke::parse("enter").unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: key.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke: key });
        cx.run_until_parked();
        assert!(cx.debug_bounds("paste-pause").is_some());
        b.update_in(cx, |b, w, cx| assert!(!b.allow_close(w, cx)));
        cx.run_until_parked();
        let pos = cx.debug_bounds("copy-exit").unwrap().center();
        cx.simulate_click(pos, Modifiers::default());
        cx.run_until_parked();
        assert!(!control.ready());
        assert!(b.read_with(cx, |b, _| b.file_busy()
            && b.files.job.as_ref().unwrap().exit));
    }
    #[test]
    fn restore_collision() {
        let mut b = Batch {
            restoring: true,
            ..Default::default()
        };
        b.failures.push(crate::file_ops::Failure {
            path: "test".into(),
            reason: crate::file_ops::Error::Exists,
            discarded: false,
        });
        for undo in [true, false] {
            assert!(
                super::super::trash::describe(&b, undo)
                    .contains("原位置已有同名項目，請先移走或改名後再試")
            )
        }
        assert!(
            crate::file_ops::Error::Exists
                .to_string()
                .contains("換一個名稱")
        );
    }
}

fn undo_hint(result: crate::file_ops::Result<()>) -> &'static str {
    use crate::file_ops::Error;
    match result {
        Ok(()) => "可按 Ctrl+Z 嘗試復原。",
        Err(Error::Invalid(_) | Error::Protected | Error::Link) => {
            "目的磁碟無可用的資源回收筒，無法復原。"
        }
        Err(_) => "無法確認目的磁碟的資源回收筒是否可用。",
    }
}
#[test]
fn copy_volume_hints() {
    use crate::file_ops::Error;
    assert!(undo_hint(Ok(())).contains("Ctrl+Z"));
    assert!(undo_hint(Err(Error::Invalid("NTFS"))).contains("無法復原"));
    assert!(!undo_hint(Err(Error::RecycleSettings)).contains("Ctrl+Z"));
}

fn progress_text(p: &Progress) -> String {
    use crate::entry::format_size;
    format!(
        "{} / {}　{} / {} 項",
        format_size(p.bytes),
        format_size(p.total),
        p.done,
        p.count
    )
}
#[test]
fn copy_size_labels() {
    let mut p = Progress {
        bytes: 512,
        total: 1024,
        count: 2,
        ..Default::default()
    };
    assert_eq!(progress_text(&p), "512 bytes / 1.0 KB　0 / 2 項");
    p.bytes = 64 << 20;
    p.total = 2 << 30;
    p.done = 1;
    assert_eq!(progress_text(&p), "64 MB / 2.0 GB　1 / 2 項");
}
