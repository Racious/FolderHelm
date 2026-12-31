//! 視窗持有複製與移動工作，分頁只負責送出操作與顯示結果。
use super::{Browser, Pane, operations::failure_name};
use crate::{
    cli::Location,
    file_ops::{
        Batch,
        clipboard::{self, Clipboard},
        copy::{Choice, Monitor, Progress, Report, copy},
    },
    ui::{theme, update::button},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{Context, Entity, EventEmitter, FocusHandle, Role, Window, div, prelude::*, px};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, mpsc::Sender},
    time::{Duration, Instant},
};

pub(super) const UPLOAD: &str =
    "若目的為雲端磁碟，檔案可能仍在上傳，請確認同步完成再清空資源回收筒。";
pub(super) enum Transfer {
    Copy,
    Cut,
    Paste,
    Cancel,
}
pub(super) struct Cut {
    seq: u32,
    paths: std::collections::HashSet<PathBuf>,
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
                    _ if !report.moved.is_empty() => "可按 Ctrl+Z 嘗試復原。",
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
                                        moving,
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
        moving: bool,
        clear_error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut text = String::new();
        let unverified = r
            .moved
            .iter()
            .filter(|(_, after)| after.unverified())
            .count();
        if unverified > 0 {
            text.push_str(&format!("{unverified} 項已移動，但無法確認，未加入復原。"))
        }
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
        if moving {
            self.files.history.moved(&mut r);
            let removed = Batch {
                moved: r.moved.iter().map(|(from, _)| from.clone()).collect(),
                uncertain: r.uncertain.first().cloned(),
                ..Default::default()
            };
            for pane in self.panes() {
                pane.update(cx, |p, cx| p.trash_changed(&removed, false, cx))
            }
            let copied = r.created.len() - r.moved.len() - r.uncertain.len();
            text.push_str(&format!(
                "已移動 {} 項，只完成複製 {copied} 項。",
                r.moved.len()
            ));
            if copied > 0 {
                text.push_str("僅複製的項目未回收來源，請檢查兩處內容。")
            }
            if !r.uncertain.is_empty() {
                text.push_str("另有一項無法確認回收紀錄，不列入復原。")
            }
            if r.created.is_empty() && r.failures.is_empty() && !r.cancelled {
                text.push_str("已略過。")
            }
            if r.moved.len() > unverified || copied > 0 {
                text.push_str(hint)
            }
            if let Some(e) = clear_error {
                text.push_str(&format!("{e}，未清空剪貼簿。"))
            }
            if r.upload {
                text.push_str(UPLOAD)
            }
        } else if !r.created.is_empty() {
            text.push_str(&format!("已寫入 {} 個頂層項目。{hint}", r.created.len()))
        } else if text.is_empty() {
            text.push_str("已略過，未寫入項目。")
        }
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
        if !moving {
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
            b.finish_copy(&pane, Path::new("to"), r, "", true, None, cx);
            let text = pane.read(cx).notice().unwrap();
            assert!(text.contains("已移動 1 項，只完成複製 1 項") && text.contains("未回收來源"));
        });
    }
    #[gpui::test]
    fn upload_notice(cx: &mut TestAppContext) {
        use crate::file_ops::{Item, Key};
        cx.update(crate::ui::init);
        let (b, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
        cx.simulate_resize(gpui::size(px(750.), px(500.)));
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
                r.upload = upload;
                r.created.push(item.clone());
                if moved {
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
                    true,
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
