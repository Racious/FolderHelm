//! 右鍵與鍵盤共用同一份目標快照。清單改變時丟棄整份選單。
use super::{
    FocusNext, FocusPrevious, Pane, ViewMode, column_label, open::Opening, view_controls::COLUMNS,
};
use crate::{
    cli::Location,
    listing::{SortColumn, SortOrder},
    ui::theme,
};
use gpui::{
    Context, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point, Role, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use std::{ffi::OsString, path::PathBuf};

struct Subject {
    batch: Vec<u32>,
    path: Option<PathBuf>,
    name: Option<OsString>,
    folder: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Open,
    NewTab,
    Reveal,
    Create,
    Rename,
    Trash,
    Copy,
    Cut,
    Paste,
    CopyPath,
    CopyName,
    Reload,
    Sort,
    View,
    Column(SortColumn),
    Mode(ViewMode),
}

impl Command {
    fn label(self, target: &Subject) -> &'static str {
        match self {
            Self::Open => "開啟",
            Self::NewTab => "在新分頁開啟",
            Self::Copy => "複製",
            Self::Cut => "剪下",
            Self::Paste => "貼上",
            Self::Trash => "移到資源回收筒",
            Self::Rename => "重新命名",
            Self::Create => "新增資料夾",
            Self::Reveal => "在檔案總管中顯示",
            Self::CopyPath if target.name.is_none() && target.batch.is_empty() => "複製目前路徑",
            Self::CopyPath => "複製路徑",
            Self::CopyName if target.folder || !target.batch.is_empty() => "複製名稱",
            Self::CopyName => "複製檔名",
            Self::Reload => "重新整理",
            Self::Sort => "排序",
            Self::View => "檢視",
            Self::Column(c) => column_label(c),
            Self::Mode(m) => m.label(),
        }
    }
    fn branch(self) -> bool {
        matches!(self, Self::Sort | Self::View)
    }
}

struct Popup {
    transfer: bool,
    trash: bool,
    writable: bool,
    target: Subject,
    at: Point<Pixels>,
    branch: Option<Command>,
    cursor: usize,
}

impl Popup {
    fn commands(&self) -> Vec<Command> {
        use Command::*;
        let mut commands = match self.branch {
            Some(Sort) => COLUMNS.map(Column).to_vec(),
            Some(View) => ViewMode::ALL.map(Mode).to_vec(),
            _ if !self.target.batch.is_empty() => vec![CopyPath, CopyName],
            _ if self.writable && self.target.name.is_none() => {
                vec![Create, Reload, Sort, View, CopyPath]
            }
            _ if self.writable && self.target.folder => {
                vec![Open, NewTab, Reveal, Rename, CopyPath, CopyName]
            }
            _ if self.writable => vec![Open, Reveal, Rename, CopyPath, CopyName],
            _ if self.target.name.is_none() => vec![Reload, Sort, View, CopyPath],
            _ if self.target.folder => vec![Open, NewTab, Reveal, CopyPath, CopyName],
            _ => vec![Open, Reveal, CopyPath, CopyName],
        };
        if self.trash && self.branch.is_none() {
            commands.push(Trash)
        }
        if self.transfer && self.branch.is_none() {
            if self.target.name.is_some() || !self.target.batch.is_empty() {
                commands.extend([Copy, Cut])
            } else if self.writable {
                commands.push(Paste)
            }
        }
        commands
    }
}

pub(super) struct ContextMenu {
    popup: Option<Popup>,
    focus: [FocusHandle; 9],
}

impl ContextMenu {
    pub(super) fn new(cx: &mut Context<Pane>) -> Self {
        Self {
            popup: None,
            focus: std::array::from_fn(|_| cx.focus_handle()),
        }
    }
    pub(super) fn is_open(&self) -> bool {
        self.popup.is_some()
    }
    pub(super) fn close(&mut self) {
        self.popup = None;
    }
}

impl Pane {
    pub(super) fn sync_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.context.focus.iter().any(|f| f.is_focused(window));
        if !focused {
            self.context.close();
        } else if self.context.popup.is_none() {
            window.focus(&self.list_focus, cx);
        }
    }

    fn show_context(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_marquee(cx);
        self.stop_preview(cx);
        self.pressed = None;
        self.scrollbar_grab = None;
        self.end_slider_drag(cx);
        let target = match self.selected_entry() {
            Some(e) => Subject {
                batch: Vec::new(),
                path: self.selected_path(),
                name: Some(e.file_name.clone()),
                folder: e.is_folder(),
            },
            None => Subject {
                batch: (0..self.listing.row_count())
                    .filter_map(|r| self.listing.entry_index_at(r))
                    .filter(|&i| self.is_selected(i))
                    .collect(),
                path: match &self.location {
                    Location::Folder(p) => Some(p.clone()),
                    Location::Demo => None,
                },
                name: None,
                folder: false,
            },
        };
        self.context.popup = Some(Popup {
            transfer: self.edit.clipboard.is_some() && matches!(self.location, Location::Folder(_)),
            trash: self.edit.can_trash
                && self.edit.enabled
                && (target.name.is_some() || !target.batch.is_empty()),
            writable: self.edit.enabled
                && target.path.is_some()
                && match &target.name {
                    Some(n) => n.to_str().is_some(),
                    None => !self.searching(),
                },
            target,
            at,
            branch: None,
            cursor: 0,
        });
        window.focus(&self.context.focus[0], cx);
        cx.notify();
    }

    pub(super) fn context_at(
        &mut self,
        index: Option<u32>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        window.prevent_default();
        if matches!(self.opening, Opening::Asking(_)) {
            return;
        }
        if index.is_some_and(|id| self.is_selected(id)) {
            self.selection.focus = index;
            self.selection_changed();
        } else {
            self.set_selected(index);
        }
        if self.selection.focus == index {
            self.show_context(event.position, window, cx);
        }
    }

    pub(super) fn context_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &event.keystroke;
        let mut mods = k.modifiers;
        let shift = mods.shift;
        mods.shift = false;
        if mods.modified() || !matches!((k.key.as_str(), shift), ("menu", false) | ("f10", true)) {
            return false;
        }
        cx.stop_propagation();
        if event.is_held || matches!(self.opening, Opening::Asking(_)) {
            return true;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let bounds = handle.bounds();
        let mut at = bounds.origin + point(px(12.), px(12.));
        if let (Some(item), Some(layout)) = (self.focused_row(), self.drawn_layout()) {
            self.reveal(item);
            let col = layout.position(item).1;
            at.x += self.mode.padding() + (layout.cell.width + layout.column_gap()) * col as f32;
            let top = layout.distance(item, -handle.offset().y);
            at.y = bounds.top()
                + (top + layout.cell.height / 2.)
                    .max(px(4.))
                    .min(bounds.size.height - px(4.));
        }
        self.show_context(at, window, cx);
        true
    }

    fn dismiss_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context.close();
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn back_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.context.popup
            && let Some(parent) = menu.branch.take()
        {
            menu.cursor = menu
                .commands()
                .iter()
                .position(|&c| c == parent)
                .unwrap_or(0);
            window.focus(&self.context.focus[menu.cursor], cx);
            cx.notify();
        }
    }

    fn context_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(menu) = &mut self.context.popup else {
            return;
        };
        let commands = menu.commands();
        let last = commands.len() - 1;
        let action = commands[menu.cursor];
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "home" => menu.cursor = 0,
            "end" => menu.cursor = last,
            "up" => menu.cursor = menu.cursor.saturating_sub(1),
            "down" => menu.cursor = (menu.cursor + 1).min(last),
            "left" => return self.back_context(window, cx),
            "escape" if menu.branch.is_some() => return self.back_context(window, cx),
            "escape" | "tab" => return self.dismiss_context(window, cx),
            "right" if action.branch() => return self.invoke_context(action, window, cx),
            // Enter 與空白鍵由 GPUI 在放開時送出 on_click。若按下就展開，
            // 子選單與父項共用同一焦點時，放開還會選中子項。
            _ => return,
        }
        window.focus(&self.context.focus[menu.cursor], cx);
        cx.notify();
    }

    fn enabled(&self, action: Command, target: &Subject) -> bool {
        match action {
            Command::Paste => self.edit.clipboard.as_ref().is_some_and(|c| c.available()),
            Command::Open => target.path.is_some() && (target.folder || self.opener.is_some()),
            Command::NewTab | Command::CopyPath => target.path.is_some(),
            Command::Reveal => target.path.is_some() && self.opener.is_some(),
            _ => true,
        }
    }

    fn invoke_context(&mut self, action: Command, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.context.popup.as_ref() else {
            return;
        };
        if !menu.commands().contains(&action) || !self.enabled(action, &menu.target) {
            return;
        }
        if action.branch() {
            let cursor = if action == Command::View {
                self.mode.index()
            } else {
                COLUMNS
                    .iter()
                    .position(|&c| c == self.listing.column())
                    .unwrap_or(0)
            };
            let menu = self.context.popup.as_mut().unwrap();
            menu.branch = Some(action);
            menu.cursor = cursor;
            window.focus(&self.context.focus[cursor], cx);
            cx.notify();
            return;
        }
        let menu = self.context.popup.take().unwrap();
        self.dismiss_context(window, cx);
        let Subject {
            batch,
            path,
            name,
            folder,
        } = menu.target;
        match action {
            Command::CopyName | Command::CopyPath => {
                let mut joined = String::new();
                let text = if !batch.is_empty() {
                    batch
                        .iter()
                        .try_for_each(|&id| {
                            let entry = self.listing.entry(id)?;
                            let full;
                            let line = if action == Command::CopyName {
                                entry.file_name.to_str()?
                            } else {
                                full = path.as_ref()?.join(entry.relative_path());
                                let raw = full.to_str()?;
                                raw.strip_prefix(r"\\?\").unwrap_or(raw)
                            };
                            if !joined.is_empty() {
                                joined.push_str("\r\n");
                            }
                            joined.push_str(line);
                            Some(())
                        })
                        .map(|_| joined.as_str())
                } else if action == Command::CopyName {
                    name.as_deref().and_then(|s| s.to_str())
                } else {
                    path.as_deref()
                        .and_then(|p| p.to_str())
                        .map(|s| s.strip_prefix(r"\\?\").unwrap_or(s))
                };
                if let Some(text) = text {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                    self.notice = None;
                } else {
                    self.notice = Some("名稱含無法以 Unicode 表示的字元，無法複製".into());
                }
            }
            Command::Copy | Command::Cut | Command::Paste => {
                use super::copy::Transfer;
                cx.emit(match action {
                    Command::Cut => Transfer::Cut,
                    Command::Paste => Transfer::Paste,
                    _ => Transfer::Copy,
                })
            }
            Command::Trash => self.delete_selected(cx),
            Command::Create => self.create_folder(cx),
            Command::Rename => {
                if path == self.selected_path() {
                    self.rename_selected(cx)
                }
            }
            Command::Reload => self.reload(cx),
            Command::Column(c) => self.sort_by(c, cx),
            Command::Mode(m) => self.set_mode(m, cx),
            Command::Open | Command::NewTab | Command::Reveal => {
                let Some(path) = path else { return };
                match action {
                    Command::Open if folder => self.navigate(Location::Folder(path), cx),
                    Command::Open => self.open_file(path, window, cx),
                    Command::NewTab => cx.emit(OpenInTab(path)),
                    _ => self.reveal_in_explorer(path, folder, cx),
                }
            }
            Command::Sort | Command::View => unreachable!(),
        }
    }

    pub(super) fn render_context(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let popup = self.context.popup.as_ref()?;
        let commands = popup.commands();
        let height = ((window.viewport_size().height - px(18.))
            / (commands.len() + usize::from(popup.branch.is_some())) as f32)
            .min(px(30.));
        let mut panel = div()
            .id("context-menu")
            .debug_selector(|| "context-menu".into())
            .role(Role::Menu)
            .aria_label(popup.branch.map_or("快顯選單", |b| b.label(&popup.target)))
            .occlude()
            .flex()
            .flex_col()
            .w(px(214.).min(window.viewport_size().width - px(8.)))
            .p(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line())
            .bg(theme::surface())
            .shadow_md()
            .on_key_down(cx.listener(Self::context_key))
            .on_action(cx.listener(|this, _: &FocusNext, w, cx| this.dismiss_context(w, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, w, cx| this.dismiss_context(w, cx)))
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, w, cx| {
                if e.button == MouseButton::Left {
                    w.prevent_default();
                    cx.stop_propagation();
                }
                this.dismiss_context(w, cx)
            }))
            .on_scroll_wheel(cx.listener(|this, _, w, cx| this.dismiss_context(w, cx)));
        if let Some(branch) = popup.branch {
            panel = panel.child(
                div()
                    .id("context-back")
                    .debug_selector(|| "context-back".into())
                    .role(Role::MenuItem)
                    .aria_label("返回上一層")
                    .aria_expanded(true)
                    .h(height)
                    .px(px(10.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover()))
                    .child(format!("‹  {}", branch.label(&popup.target)))
                    .on_click(cx.listener(|this, _, w, cx| this.back_context(w, cx))),
            );
        }
        for (i, command) in commands.into_iter().enumerate() {
            let checked = match command {
                Command::Column(c) => Some(self.listing.column() == c),
                Command::Mode(m) => Some(self.mode == m),
                _ => None,
            };
            let label = command.label(&popup.target);
            let enabled = self.enabled(command, &popup.target);
            let mark = match (command, checked) {
                (Command::Column(_), Some(true)) => {
                    if self.listing.order() == SortOrder::Ascending {
                        "↑"
                    } else {
                        "↓"
                    }
                }
                (_, Some(true)) => "✓",
                _ if command.branch() => "›",
                _ => "",
            };
            let row = div()
                .id(("context-action", i))
                .debug_selector(move || format!("context-action-{i}"))
                .role(if checked.is_some() {
                    Role::MenuItemRadio
                } else {
                    Role::MenuItem
                })
                .aria_label(label)
                .track_focus(&self.context.focus[i])
                .when_some(checked, |e, b| {
                    e.aria_toggled(if b {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                })
                .when(command.branch(), |e| e.aria_expanded(false))
                .flex()
                .items_center()
                .justify_between()
                .h(height)
                .px(px(10.))
                .rounded(px(4.))
                .focus(|s| s.bg(theme::selected()))
                .when(!enabled, |e| {
                    e.text_color(theme::muted()).aria_description("無法使用")
                })
                .when(enabled, |e| {
                    e.cursor_pointer().hover(|s| s.bg(theme::hover())).on_click(
                        cx.listener(move |this, _, w, cx| this.invoke_context(command, w, cx)),
                    )
                })
                .child(label)
                .child(mark);
            panel = panel.child(row);
        }
        let owner = cx.entity();
        Some(
            div()
                .absolute()
                .child(gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(
                            move |_: &gpui::ScrollWheelEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    owner.update(cx, |pane, cx| {
                                        if pane.context.popup.is_some() {
                                            pane.dismiss_context(window, cx)
                                        }
                                    });
                                }
                            },
                        );
                    },
                ))
                .child(deferred(
                    anchored()
                        .position(popup.at)
                        .snap_to_window_with_margin(px(4.))
                        .child(panel),
                )),
        )
    }
}

pub(super) struct OpenInTab(pub(super) PathBuf);
impl gpui::EventEmitter<OpenInTab> for Pane {}

#[cfg(test)]
#[gpui::test]
fn viewport_corners(cx: &mut gpui::TestAppContext) {
    use super::Browser;
    cx.executor().allow_parking();
    cx.update(crate::ui::init);
    let (browser, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
    cx.simulate_resize(gpui::size(px(620.), px(420.)));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    let pane = browser.read_with(cx, |b, _| b.pane().clone());
    for x in [0., 619.] {
        for y in [0., 419.] {
            cx.update(|w, cx| pane.update(cx, |p, cx| p.show_context(point(px(x), px(y)), w, cx)));
            cx.run_until_parked();
            for key in ["home", "down down right"] {
                for k in key.split(' ') {
                    cx.simulate_keystrokes(k);
                    cx.run_until_parked();
                }
                let b = cx.debug_bounds("context-menu").unwrap();
                assert!(
                    b.left() >= px(0.)
                        && b.top() >= px(0.)
                        && b.right() <= px(620.)
                        && b.bottom() <= px(420.),
                    "{b:?}"
                );
            }
            assert!(cx.debug_bounds("context-action-5").is_some());
        }
    }
}

#[cfg(test)]
#[gpui::test]
fn menu_loading_root_and_restricted(cx: &mut gpui::TestAppContext) {
    use super::Browser;
    cx.executor().allow_parking();
    cx.update(crate::ui::init);
    let (browser, cx) = cx.add_window_view(|w, cx| Browser::new(Location::Demo, w, cx));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    let pane = browser.read_with(cx, |b, _| b.pane().clone());
    cx.update(|w, cx| {
        pane.update(cx, |p, cx| {
            p.reload(cx);
            assert!(p.timings.loaded.is_none());
            p.show_context(point(px(30.), px(30.)), w, cx);
            let target = &p.context.popup.as_ref().unwrap().target;
            assert!(!p.enabled(Command::CopyPath, target));
            assert!(!p.enabled(Command::Reveal, target));
        })
    });
    cx.run_until_parked();
    cx.update(|w, cx| {
        pane.update(cx, |p, cx| {
            assert!(p.context.popup.is_none());
            // 只替換路徑，不列舉真實根目錄。
            p.location = Location::Folder(r"\\?\C:\".into());
            p.show_context(point(px(30.), px(30.)), w, cx);
            p.invoke_context(Command::CopyPath, w, cx);
            assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), r"C:\");
            let file = Subject {
                batch: Vec::new(),
                path: Some(r"C:\a.txt".into()),
                name: Some("a.txt".into()),
                folder: false,
            };
            assert!(!p.enabled(Command::Open, &file));
            assert!(!p.enabled(Command::Reveal, &file));
        })
    });
}

#[cfg(test)]
#[gpui::test]
fn multi_selection_cost_and_root(cx: &mut gpui::TestAppContext) {
    use gpui::Keystroke;
    use std::time::{Duration, Instant};
    cx.executor().allow_parking();
    cx.update(crate::ui::init);
    let (browser, cx) = cx.add_window_view(|w, cx| super::Browser::new(Location::Demo, w, cx));
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    let pane = browser.read_with(cx, |b, _| b.pane().clone());
    cx.update(|w, cx| {
        pane.update(cx, |p, cx| {
            assert_eq!(p.listing.row_count(), 100_000);
            for key in ["ctrl-a", "shift-end", "menu"] {
                if key == "shift-end" {
                    p.select_row(0);
                }
                let event = KeyDownEvent {
                    keystroke: Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                let start = Instant::now();
                p.on_list_key(&event, w, cx);
                let elapsed = start.elapsed();
                println!("{key}: {elapsed:?}");
                if !cfg!(debug_assertions) {
                    assert!(elapsed <= Duration::from_millis(100));
                }
                assert_eq!(p.selection_count(), 100_000);
            }
            let popup = p.context.popup.as_ref().unwrap();
            assert_eq!(popup.target.batch.len(), 100_000);
            assert!(popup.commands() == [Command::CopyPath, Command::CopyName]);
            p.context.close();
            p.location = Location::Folder(r"\\?\C:\".into());
            p.select_row(0);
            let second = p.listing.entry_index_at(1);
            p.selection.choose(&p.listing, second, true, false);
            p.selection_changed();
            let expected = (0..2)
                .map(|r| format!(r"C:\{}", p.listing.entry_at(r).unwrap().name))
                .collect::<Vec<_>>()
                .join("\r\n");
            p.show_context(point(px(10.), px(10.)), w, cx);
            p.invoke_context(Command::CopyPath, w, cx);
            assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), expected);
        })
    });
}
