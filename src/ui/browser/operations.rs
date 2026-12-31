//! 改名欄由分頁持有。背景工作與紀錄由視窗持有，關閉分頁不撤回已送出的操作。
use super::{Browser, Opening, Pane, selection};
use crate::{
    cli::Location,
    file_ops::{
        Action, Batch, Change, Error, FileOps, History, Item, Prepared, Recycler, validate,
    },
    ui::text_input::{TextInput, TextInputEvent},
};
use gpui::{Context, Entity, EventEmitter, Focusable, KeyDownEvent, Window, prelude::*};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct Files {
    pub recycler: Option<Arc<dyn Recycler>>,
    pub ops: Option<Arc<dyn FileOps>>,
    pub(super) history: History,
    pub(super) busy: bool,
    pub(super) clipboard: Option<Arc<dyn crate::file_ops::clipboard::Clipboard>>,
    pub(super) cut: Option<Arc<super::copy::Cut>>,
    pub(super) job: Option<super::copy::Job>,
}

pub(super) struct Edit {
    pub index: u32,
    pub item: Item,
    initial: bool,
}

pub(super) struct Editor {
    pub(super) cut: Option<Arc<super::copy::Cut>>,
    pub can_trash: bool,
    pub clipboard: Option<Arc<dyn crate::file_ops::clipboard::Clipboard>>,
    pub trash_question: Option<Vec<Prepared>>,
    pub enabled: bool,
    pub input: Entity<TextInput>,
    pub current: Option<Edit>,
    pub asking: bool,
    pub outside: bool,
    pub epoch: u64,
    focus: bool,
    created: Option<Item>,
}

impl Editor {
    pub fn new(window: &mut Window, cx: &mut Context<Pane>) -> Self {
        let input = cx.new(|cx| TextInput::new("重新命名", "輸入新名稱", cx).compact());
        cx.subscribe_in(&input, window, Pane::on_name).detach();
        Self {
            cut: None,
            can_trash: false,
            clipboard: None,
            trash_question: None,
            enabled: false,
            input,
            current: None,
            asking: false,
            outside: false,
            epoch: 0,
            focus: false,
            created: None,
        }
    }
    pub fn cancel(&mut self) {
        self.epoch += 1;
        self.trash_question = None;
        self.current = None;
        self.created = None;
        self.focus = false;
        self.asking = false;
        self.outside = false;
    }
}

#[derive(Clone)]
pub(super) enum Request {
    Inspect(PathBuf, bool),
    Prepare(Vec<(PathBuf, bool)>),
    Trash(Vec<Prepared>),
    Run(Action),
}
impl EventEmitter<Request> for Pane {}

fn extension(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .map(str::to_lowercase)
}

impl Pane {
    pub fn rename_input(&self) -> Option<&Entity<TextInput>> {
        self.edit.current.as_ref().map(|_| &self.edit.input)
    }

    pub(super) fn message(&mut self, msg: impl Into<gpui::SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(msg.into());
        cx.notify();
    }

    pub(super) fn file_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if !self.edit.enabled
            || self.controls.menu_open
            || self.context.is_open()
            || self.marquee_active()
            || !matches!(self.opening, Opening::Idle)
        {
            return false;
        }
        let k = &event.keystroke;
        use super::copy::Transfer;
        if k.key == "escape" && !k.modifiers.modified() && self.edit.cut.is_some() {
            if !event.is_held {
                if !self.listing.filter().is_empty() {
                    self.clear_filter(cx)
                } else {
                    cx.emit(Transfer::Cancel)
                }
            }
            cx.stop_propagation();
            return true;
        }
        if k.key == "f2" && !k.modifiers.modified() {
            if !event.is_held {
                self.rename_selected(cx)
            }
            cx.stop_propagation();
            return true;
        }
        let mut mods = k.modifiers;
        let (ctrl, shift) = (mods.control, mods.shift);
        mods.control = false;
        mods.shift = false;
        if k.key == "delete" && self.edit.can_trash && !ctrl && !mods.modified() {
            if !event.is_held {
                if shift {
                    self.message("不提供永久刪除。", cx)
                } else {
                    self.delete_selected(cx)
                }
            }
            cx.stop_propagation();
            return true;
        }
        if mods.modified() || !ctrl {
            return false;
        }
        match (k.key.as_str(), shift) {
            ("c" | "x" | "v", false) if self.edit.clipboard.is_some() => {
                if !event.is_held {
                    cx.emit(match k.key.as_str() {
                        "x" => Transfer::Cut,
                        "v" => Transfer::Paste,
                        _ => Transfer::Copy,
                    })
                }
            }
            ("n", true) => {
                if !event.is_held {
                    self.create_folder(cx)
                }
            }
            ("z", false) => {
                if !event.is_held {
                    cx.emit(Request::Run(Action::Undo))
                }
            }
            ("y", false) => {
                if !event.is_held {
                    cx.emit(Request::Run(Action::Redo))
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }
    pub(super) fn create_folder(&mut self, cx: &mut Context<Self>) {
        if self.searching() {
            return self.message("搜尋結果中無法新增資料夾。", cx);
        }
        if let Location::Folder(root) = &self.location {
            cx.emit(Request::Run(Action::Create(root.clone())))
        }
    }

    pub(super) fn rename_selected(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(entry)) = (self.selected_path(), self.selected_entry()) else {
            return self.message("請只選取一個項目來重新命名。", cx);
        };
        if entry.file_name.to_str().is_none() {
            return self.message(
                format!("『{}』的名稱無法以 Unicode 表示，不能改名。", entry.name),
                cx,
            );
        }
        cx.emit(Request::Inspect(path, entry.is_folder()));
    }

    fn begin_name(&mut self, item: Item, initial: bool, cx: &mut Context<Self>) {
        if self.selected_path().as_ref() != Some(&item.path) {
            return;
        }
        let name = item.path.file_name().unwrap().to_str().unwrap();
        let end = if item.folder {
            name.len()
        } else {
            Path::new(name).file_stem().unwrap().len()
        };
        self.edit.input.update(cx, |input, cx| {
            input.set_text(name.to_owned(), cx);
            input.select_range(0..end, cx)
        });
        self.edit.current = Some(Edit {
            index: self.selection.single().unwrap(),
            item,
            initial,
        });
        self.edit.focus = true;
        self.pressed = None;
        if let Some(row) = self.focused_row() {
            self.reveal(row)
        }
        cx.notify();
    }

    pub(super) fn sync_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.edit.enabled {
            return;
        }
        if matches!(self.listing.status(), crate::listing::Status::Ready(_))
            && self.timings.sorted.is_some()
        {
            if let Some(item) = self.edit.created.take() {
                self.begin_name(item, true, cx)
            }
        }
        let focus = self.edit.input.focus_handle(cx);
        if std::mem::take(&mut self.edit.focus) {
            if self.edit.asking || self.edit.trash_question.is_some() {
                window.focus(&self.confirm_focus.cancel, cx)
            } else {
                window.focus(&focus, cx)
            }
        } else if self.edit.current.is_none() && focus.is_focused(window) {
            window.focus(&self.list_focus, cx)
        }
    }

    fn on_name(
        &mut self,
        _: &Entity<TextInput>,
        event: &TextInputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed => {}
            TextInputEvent::Submitted => self.submit_name(false, false, cx),
            TextInputEvent::Cancelled => {
                self.edit.cancel();
                self.notice = None;
                cx.notify()
            }
        }
    }

    pub(super) fn dismiss_question(&mut self, cx: &mut Context<Self>) {
        if self.edit.trash_question.take().is_some() {
            cx.notify()
        } else if self.edit.asking {
            self.edit.asking = false;
            self.edit.focus = true;
            cx.notify()
        } else {
            self.cancel_opening(cx)
        }
    }

    pub(super) fn submit_name(&mut self, blur: bool, confirmed: bool, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit.current else {
            return;
        };
        if self.edit.asking != confirmed {
            return;
        }
        self.edit.asking = false;
        let name = self.edit.input.read(cx).text().to_string();
        let old = edit.item.path.file_name().unwrap().to_str().unwrap();
        if old == name {
            self.edit.cancel();
            self.notice = None;
            cx.notify();
            return;
        }
        let changed = !edit.item.folder && extension(old) != extension(&name);
        if let Err(error) = validate(&name) {
            let msg = format!("『{old}』未改名，{error}。");
            if blur {
                self.edit.cancel()
            }
            self.message(msg, cx);
            return;
        }
        if changed && !confirmed {
            if blur {
                let msg = format!("『{old}』未改名，變更副檔名需要按 Enter 確認。");
                self.edit.cancel();
                self.message(msg, cx)
            } else {
                self.edit.asking = true;
                self.edit.focus = true;
                cx.notify()
            }
            return;
        }
        cx.emit(Request::Run(Action::Rename {
            item: edit.item.clone(),
            name,
            initial: edit.initial,
        }));
        if blur {
            self.edit.cancel()
        }
        cx.notify()
    }

    fn changed(&mut self, change: &Change, origin: bool, create: bool, cx: &mut Context<Self>) {
        let item = change.after.as_ref().or(change.before.as_ref()).unwrap();
        let parent = item.path.parent().unwrap();
        let mut moved = false;
        if let (Some(before), Some(after)) = (&change.before, &change.after) {
            for visit in self.back.iter_mut().chain(&mut self.forward) {
                if let Location::Folder(root) = &mut visit.location {
                    if let Some(selected) = &mut visit.selected {
                        let mut full = root.join(&*selected);
                        if redirect(&mut full, before, after)
                            && let Some(next) = relative(&full, root)
                        {
                            *selected = next.to_owned()
                        }
                    }
                    if before.folder {
                        redirect(root, before, after);
                    }
                }
            }
            if before.folder
                && let Location::Folder(root) = &mut self.location
            {
                moved = redirect(root, before, after);
            }
        }
        let Location::Folder(root) = &self.location else {
            return;
        };
        let showing = relative(parent, root)
            .is_some_and(|tail| tail.as_os_str().is_empty() || self.searching());
        if !showing && !moved && !(item.folder && relative(root, &item.path).is_some()) {
            return;
        }
        if origin
            && showing
            && let Some(after) = &change.after
        {
            let result = relative(&after.path, root).map(Path::to_owned);
            if create && !self.listing.accepts(after.path.file_name().unwrap()) {
                self.filter_input.update(cx, |i, cx| i.set_text("", cx));
                self.listing.set_filter("");
            }
            self.restore_selection = Some(selection::Saved::one(result));
            self.load(cx);
            if create {
                self.edit.created = Some(after.clone())
            }
        } else {
            self.reload(cx);
        }
    }
}

// Windows 手輸路徑可能與列舉時大小寫不同。逐層比對，避免 foo 誤中 foo2。
pub(super) fn relative<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    let mut parts = path.components();
    for parent in root.components() {
        let part = parts.next()?;
        if part != parent && !part.as_os_str().eq_ignore_ascii_case(parent.as_os_str()) {
            return None;
        }
    }
    Some(parts.as_path())
}
fn redirect(path: &mut PathBuf, before: &Item, after: &Item) -> bool {
    let Some(tail) = relative(path, &before.path) else {
        return false;
    };
    *path = if tail.as_os_str().is_empty() {
        after.path.clone()
    } else {
        after.path.join(tail)
    };
    true
}

enum Outcome {
    Inspected(Item),
    Applied(Change),
    Prepared(Vec<Prepared>),
    Batch(Batch),
}

pub(super) fn failure_name(path: &Path) -> String {
    use std::path::{Component, Prefix};
    if let Some(name) = path.file_name() {
        return crate::open::visible(name);
    }
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) = prefix.kind()
    {
        return format!("{}:", char::from(letter));
    }
    "目前資料夾".into()
}

fn describe(action: &Action, change: &Change) -> String {
    if change.after.as_ref().is_some_and(Item::unverified) {
        return "已改名，但無法確認，未加入復原。".into();
    }
    let name = |item: &Item| crate::open::visible(item.path.file_name().unwrap());
    let detail = match (&change.before, &change.after) {
        (Some(a), Some(b)) => format!("將『{}』改名為『{}』", name(a), name(b)),
        (None, Some(b)) => format!("建立資料夾『{}』", name(b)),
        (Some(a), None) => format!("移除空資料夾『{}』", name(a)),
        _ => unreachable!(),
    };
    match action {
        Action::Undo => format!("已復原：{detail}。"),
        Action::Redo => format!("已重做：{detail}。"),
        _ => format!("已{detail}，按 Ctrl+Z 可復原。"),
    }
}

impl Browser {
    /// Tab 送出並回清單，跳往文字欄則取消後交給原本的快捷鍵。
    /// 已送出的改名由背景結果決定是否繼續編輯，不重複送出或切走焦點。
    pub(super) fn leave_name(
        &self,
        tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pane = self.pane();
        if pane.read(cx).edit.current.is_none() {
            // 尚在辨識或等待新資料夾時，避免稍後的回覆搶回焦點。
            if self.files.busy || pane.read(cx).edit.created.is_some() {
                pane.update(cx, |p, _| p.edit.cancel());
            }
            return false;
        }
        if self.files.busy || pane.read(cx).edit.asking {
            return true;
        }
        pane.update(cx, |p, cx| {
            if tab {
                p.submit_name(true, false, cx);
                window.focus(&p.list_focus, cx)
            } else {
                p.edit.cancel();
                cx.notify()
            }
        });
        tab
    }

    pub(crate) fn set_recycler(&mut self, bin: Arc<dyn Recycler>, cx: &mut Context<Self>) {
        for pane in self.panes() {
            pane.update(cx, |p, _| p.edit.can_trash = true)
        }
        self.files.recycler = Some(bin)
    }
    pub fn set_file_ops(&mut self, ops: Arc<dyn FileOps>, cx: &mut Context<Self>) {
        for pane in self.panes() {
            pane.update(cx, |p, cx| {
                p.edit.enabled = true;
                cx.notify()
            })
        }
        self.files.ops = Some(ops)
    }

    pub(super) fn request(
        &mut self,
        source: Entity<Pane>,
        request: &Request,
        cx: &mut Context<Self>,
    ) {
        let Some(ops) = self.files.ops.clone() else {
            return;
        };
        if self.files.busy || self.installing(cx) {
            source.update(cx, |p, cx| p.message("檔案操作進行中，請稍候。", cx));
            return;
        }
        self.files.busy = true;

        let epoch = source.read(cx).edit.epoch;
        let location = source.read(cx).location.clone();
        let mut request = request.clone();
        let bin = self.files.recycler.clone();
        let moving = matches!(request, Request::Run(Action::Undo | Action::Redo))
            && self
                .files
                .history
                .move_count(matches!(request, Request::Run(Action::Redo)))
                .is_some();
        let progress = match &request {
            Request::Prepare(v) => Some(("檢查", v.len())),
            Request::Trash(v) => Some(("移到資源回收筒", v.len())),
            Request::Run(action @ (Action::Undo | Action::Redo)) => {
                let redo = matches!(action, Action::Redo);
                self.files
                    .history
                    .move_count(redo)
                    .map(|n| (if redo { "重做移動" } else { "復原移動" }, n))
                    .or_else(|| {
                        self.files.history.trash_count(redo).map(|n| {
                            (
                                if self.files.history.restores(redo) {
                                    "還原"
                                } else {
                                    "移到資源回收筒"
                                },
                                n,
                            )
                        })
                    })
            }
            _ => None,
        };
        if let Some((verb, n)) = progress {
            source.update(cx, |p, cx| {
                p.message(format!("正在{verb}，共 {n} 個項目…"), cx)
            });
        }
        if !moving && bin.is_none() && matches!(request, Request::Run(_)) && progress.is_some() {
            if matches!(request, Request::Run(Action::Undo)) {
                self.files.history.discard_unavailable_copy()
            }
            self.files.busy = false;
            source.update(cx, |p, cx| {
                p.message("無法使用資源回收筒，項目保留在原處。", cx)
            });
            return;
        }
        let mut history = std::mem::take(&mut self.files.history);
        cx.spawn(async move |owner, cx| {
            let (history, request, outcome) = cx
                .background_spawn(async move {
                    let result = match &mut request {
                        Request::Prepare(paths) => Ok(Outcome::Prepared(super::trash::prepare(
                            bin.as_deref().unwrap(),
                            std::mem::take(paths),
                        ))),
                        Request::Trash(items) => Ok(Outcome::Batch(
                            history.trash(bin.as_deref().unwrap(), std::mem::take(items)),
                        )),
                        Request::Run(action) if moving => Ok(Outcome::Batch(
                            history.replay_moves(bin.as_deref(), matches!(action, Action::Redo)),
                        )),
                        Request::Run(action) if progress.is_some() => Ok(Outcome::Batch(
                            history
                                .replay_trash(
                                    bin.as_deref().unwrap(),
                                    matches!(action, Action::Redo),
                                )
                                .unwrap(),
                        )),
                        Request::Inspect(path, folder) => ops
                            .inspect(path, *folder)
                            .map(Outcome::Inspected)
                            .map_err(|reason| crate::file_ops::Failure {
                                path: path.clone(),
                                reason,
                                discarded: false,
                            }),
                        Request::Run(action) => history
                            .perform(ops.as_ref(), action.clone())
                            .map(Outcome::Applied),
                    };
                    (history, request, result)
                })
                .await;
            owner
                .update(cx, |browser, cx| {
                    browser.files.busy = false;
                    browser.files.history = history;
                    match outcome {
                        Ok(Outcome::Prepared(items)) => source.update(cx, |p, cx| {
                            if p.edit.epoch != epoch
                                || browser.pane() != &source
                                || p.context.is_open()
                                || p.marquee_active()
                                || !matches!(p.opening, Opening::Idle)
                            {
                                if p.notice().is_some_and(|s| s.starts_with("正在檢查")) {
                                    p.notice = None;
                                    cx.notify()
                                }
                                return;
                            }
                            p.notice = None;
                            if items.len() > 1 || items.iter().flatten().any(|i| i.folder) {
                                p.edit.trash_question = Some(items);
                                p.edit.focus = true;
                                cx.notify()
                            } else {
                                cx.emit(Request::Trash(items))
                            }
                        }),
                        Ok(Outcome::Batch(batch)) => {
                            let arrivals = Batch {
                                restoring: true,
                                moved: batch.arrived.clone(),
                                ..Default::default()
                            };
                            let recipient = browser
                                .panes()
                                .find(|p| *p == &source)
                                .unwrap_or(browser.pane());
                            for pane in browser.panes() {
                                pane.update(cx, |p, cx| {
                                    p.trash_changed(
                                        &batch,
                                        pane == &source && p.location == location,
                                        cx,
                                    );
                                    if !arrivals.moved.is_empty() {
                                        p.trash_changed(
                                            &arrivals,
                                            pane == &source && p.location == location,
                                            cx,
                                        )
                                    }
                                    if pane == recipient {
                                        p.message(
                                            super::trash::describe(
                                                &batch,
                                                matches!(request, Request::Run(Action::Undo)),
                                            ),
                                            cx,
                                        )
                                    }
                                });
                            }
                        }
                        Ok(Outcome::Inspected(item)) => source.update(cx, |p, cx| {
                            if p.edit.epoch == epoch {
                                p.begin_name(item, false, cx)
                            }
                        }),
                        Ok(Outcome::Applied(change)) => {
                            let Request::Run(action) = request else {
                                unreachable!()
                            };
                            let recipient = browser
                                .panes()
                                .find(|p| *p == &source)
                                .unwrap_or(browser.pane());
                            for pane in browser.panes() {
                                pane.update(cx, |p, cx| {
                                    let origin = pane == &source && p.location == location;
                                    let create = origin
                                        && matches!(action, Action::Create(_))
                                        && p.edit.epoch == epoch;
                                    p.changed(&change, origin, create, cx);
                                    if pane == recipient {
                                        p.message(describe(&action, &change), cx)
                                    }
                                });
                            }
                        }
                        Err(e) => {
                            let action = match request {
                                Request::Run(Action::Undo) => "復原",
                                Request::Run(Action::Redo) => "重做",
                                Request::Run(Action::Create(_)) => "新增資料夾",
                                _ => "改名",
                            };
                            let msg = if e.path.as_os_str().is_empty() {
                                format!("{}。", e.reason)
                            } else {
                                format!(
                                    "『{}』未{action}，{}。{}",
                                    failure_name(&e.path),
                                    e.reason,
                                    if e.discarded {
                                        "已移除此筆紀錄。"
                                    } else {
                                        ""
                                    }
                                )
                            };
                            if browser.panes().any(|p| p == &source) {
                                source.update(cx, |p, cx| {
                                    if p.edit.epoch == epoch {
                                        if matches!(
                                            e.reason,
                                            Error::Changed | Error::Unconfirmed | Error::Missing
                                        ) {
                                            p.edit.cancel()
                                        } else if p.edit.current.is_some() {
                                            p.edit.focus = true
                                        }
                                    } else if matches!(request, Request::Inspect(..)) {
                                        return;
                                    }
                                    p.message(msg, cx)
                                });
                            } else {
                                browser.pane().update(cx, |p, cx| p.message(msg, cx))
                            }
                        }
                    }
                })
                .ok();
        })
        .detach();
    }
}

#[cfg(test)]
#[test]
fn r2_drive_label() {
    assert_eq!(failure_name(Path::new(r"C:\")), "C:");
    assert_eq!(failure_name(Path::new(r"\\?\E:\")), "E:");
    assert_eq!(failure_name(Path::new(r"C:\parent\子資料夾")), "子資料夾");
}
