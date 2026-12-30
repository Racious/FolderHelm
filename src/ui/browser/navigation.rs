//! 位置與歷史，以及路徑列：平時是可點選的各層資料夾，也能改為手動輸入。

use std::path::{Component, Path, PathBuf};

use gpui::{
    Context, Entity, FocusHandle, Focusable, Pixels, Role, SharedString, Stateful, Window, div,
    linear_color_stop, linear_gradient, point, prelude::*, px,
};

use super::{Pane, Scope, Visit, glyph};
use crate::{
    cli::Location,
    paths,
    ui::{
        text_input::{TextInput, TextInputEvent},
        theme::{self, icon},
    },
};

/// 不超過名稱左側的留白，沒有捲動時不會蓋到文字。
const CRUMB_FADE: Pixels = px(14.);
const CRUMB_PADDING: Pixels = px(6.);

fn separator() -> gpui::Div {
    div().text_color(theme::label()).child("›")
}

impl Pane {
    pub fn navigate(&mut self, location: Location, cx: &mut Context<Self>) {
        if location != self.location {
            self.back.push(self.current_visit(cx));
            self.forward.clear();
        }
        let visit = Visit {
            location,
            selected: None,
            search: None,
        };
        self.show(visit, cx);
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(visit) = self.back.pop() {
            self.forward.push(self.current_visit(cx));
            self.show(visit, cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(visit) = self.forward.pop() {
            self.back.push(self.current_visit(cx));
            self.show(visit, cx);
        }
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.parent() else {
            return;
        };
        let child = match &self.location {
            Location::Folder(path) => path.file_name().map(PathBuf::from),
            Location::Demo => None,
        };
        self.navigate(Location::Folder(parent), cx);
        self.restore_selection = Some(super::selection::Saved::one(child));
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reread_thumbnails(cx);
        self.save_selection();
        self.load(cx);
    }

    pub(super) fn parent(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Folder(path) => path.parent().map(Path::to_path_buf),
            Location::Demo => None,
        }
    }

    fn current_visit(&self, cx: &Context<Self>) -> Visit {
        Visit {
            location: self.location.clone(),
            selected: self.wanted_selection(),
            search: self
                .searching()
                .then(|| self.filter_input.read(cx).text().clone()),
        }
    }

    /// 載入中尚未還原的選取也要保留，連續重新整理才不會遺失。
    pub(super) fn wanted_selection(&self) -> Option<PathBuf> {
        self.selection
            .focus
            .and_then(|i| self.listing.entry(i))
            .map(|entry| entry.relative_path())
            .or_else(|| self.restore_selection.as_ref()?.focus.clone())
    }

    fn show(&mut self, visit: Visit, cx: &mut Context<Self>) {
        let same_place = visit.location == self.location;
        self.location = visit.location;
        self.restore_selection = Some(super::selection::Saved::one(visit.selected));
        if !same_place {
            if visit.search.is_some() {
                self.change_scope(Scope::Subfolders, cx);
            }
            let text = visit.search.unwrap_or_default();
            self.listing.set_filter(&text);
            self.filter_input
                .update(cx, |input, cx| input.set_text(text, cx));
            self.scroll_to_top();
        }
        self.load(cx);
    }

    pub(super) fn location_label(&self) -> String {
        match &self.location {
            Location::Folder(path) => path.to_string_lossy().into_owned(),
            Location::Demo => "示範資料（記憶體，100,000 筆）".into(),
        }
    }

    /// 分頁上的簡短名稱。
    pub(super) fn title(&self) -> SharedString {
        match &self.location {
            Location::Folder(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
                .into(),
            Location::Demo => "示範資料".into(),
        }
    }

    // ---- 手動輸入 ----

    pub(super) fn edit_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_path = true;
        self.path_input
            .update(cx, |input, cx| input.select_all_text(cx));
        window.focus(&self.path_input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn stop_editing_path(&mut self, cx: &mut Context<Self>) {
        self.editing_path = false;
        self.reset_path(cx);
        cx.notify();
    }

    /// 讓路徑列符合目前位置，並捲動到最後一層。
    pub(super) fn reset_path(&mut self, cx: &mut Context<Self>) {
        let label = self.location_label();
        self.path_input
            .update(cx, |input, cx| input.set_text(label, cx));
        let levels = self.levels().len();
        self.crumb_focus
            .resize_with(levels, || cx.focus_handle().tab_stop(true));
        self.show_current_level();
    }

    pub(super) fn show_current_level(&self) {
        // GPUI 繪製時會把超出的部分修正為最右端。`scroll_to_item` 依據的是上一幀的寬度，
        // 視窗大小改變時會算錯。
        self.crumb_scroll.set_offset(point(-Pixels::MAX, px(0.)));
    }

    pub(super) fn on_path_event(
        &mut self,
        input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed => return,
            TextInputEvent::Submitted => {
                let text = input.read(cx).text().clone();
                if text.as_ref() != self.location_label() {
                    match self.resolve_input(&text) {
                        Ok(path) => self.navigate(Location::Folder(path), cx),
                        Err(error) => {
                            self.notice = Some(format!("路徑無效：{error}").into());
                            cx.notify();
                            return;
                        }
                    }
                }
            }
            TextInputEvent::Cancelled => {}
        }
        self.stop_editing_path(cx);
        window.focus(&self.list_focus, cx);
    }

    /// 相對路徑以目前資料夾為起點。
    fn resolve_input(&self, text: &str) -> std::io::Result<PathBuf> {
        let relative = text.trim().trim_matches('"');
        let is_relative = matches!(
            Path::new(relative).components().next(),
            Some(Component::Normal(_) | Component::CurDir | Component::ParentDir)
        );
        match &self.location {
            Location::Folder(current) if is_relative => {
                paths::parse_relative(current, relative.as_ref())
            }
            _ => paths::parse_input(text.as_ref()),
        }
    }

    // ---- 各層資料夾 ----

    /// 由磁碟根目錄到目前位置。
    fn levels(&self) -> Vec<PathBuf> {
        let Location::Folder(path) = &self.location else {
            return Vec::new();
        };
        let mut levels: Vec<_> = path.ancestors().map(Path::to_path_buf).collect();
        levels.reverse();
        levels
    }

    pub(super) fn render_path(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bar = div().id("path").flex_1().min_w_0();
        if self.editing_path {
            return bar.child(self.path_input.clone());
        }
        // 以鍵盤移到畫面外的資料夾時，捲動到看得見的位置。
        let focused = self.crumb_focus.iter().position(|f| f.is_focused(window));
        if let Some(index) = focused.and_then(|index| index.checked_sub(1)) {
            self.crumb_scroll.scroll_to_item(index);
        }
        let mut crumbs: Vec<_> = self
            .levels()
            .into_iter()
            .zip(&self.crumb_focus)
            .enumerate()
            .map(|(index, (path, focus))| self.render_crumb(index, path, focus, cx))
            .collect();
        // 磁碟固定在左側，其餘可捲動，因此路徑再長也能抵達每一層。
        let root = (!crumbs.is_empty()).then(|| crumbs.remove(0));
        let is_demo = root.is_none();
        bar.debug_selector(|| "path-bar".into())
            .flex()
            .items_center()
            .h(px(32.))
            .px(px(4.))
            .rounded(px(6.))
            .bg(theme::field())
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| this.edit_path(window, cx)))
            .children(root)
            .when(!crumbs.is_empty(), |bar| bar.child(separator()))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("crumbs")
                            .flex()
                            .items_center()
                            .overflow_x_scroll()
                            .track_scroll(&self.crumb_scroll)
                            .children(crumbs)
                            .when(is_demo, |bar| {
                                bar.child(div().px(px(6.)).child(self.location_label()))
                            }),
                    )
                    // 左側淡出，被截斷的名稱才不會看似緊接在磁碟之後。
                    .child(div().absolute().left_0().top_0().h_full().w(CRUMB_FADE).bg(
                        linear_gradient(
                            90.,
                            linear_color_stop(theme::field(), 0.),
                            linear_color_stop(theme::field().opacity(0.), 1.),
                        ),
                    )),
            )
            .child(
                div()
                    .id("edit-path")
                    .debug_selector(|| "edit-path".into())
                    .role(Role::Button)
                    .aria_label("編輯路徑")
                    .focusable()
                    .tab_stop(true)
                    .flex_shrink_0()
                    .px(px(5.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::selected()))
                    .focus_visible(|style| style.bg(theme::selected()))
                    .child(glyph(icon::EDIT, theme::label()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit_path(window, cx)
                    })),
            )
    }

    fn render_crumb(
        &self,
        index: usize,
        path: PathBuf,
        focus: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let label: SharedString = match path.file_name() {
            Some(name) => name.to_string_lossy().into_owned().into(),
            None => path.to_string_lossy().into_owned().into(),
        };
        let spoken = path.to_string_lossy().into_owned();
        div()
            .id(("crumb", index))
            .when(index == 1, |crumb| crumb.pl(CRUMB_FADE - CRUMB_PADDING))
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(index > 1, |crumb| crumb.child(separator()))
            .child(
                div()
                    .id("open")
                    .debug_selector(|| format!("crumb-{index}"))
                    .role(Role::Button)
                    .aria_label(spoken)
                    .track_focus(focus)
                    .max_w(px(200.))
                    .truncate()
                    .px(CRUMB_PADDING)
                    .py(px(3.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::selected()))
                    .focus_visible(|style| style.bg(theme::selected()))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.list_focus, cx);
                        this.open_level(&path, cx);
                    })),
            )
    }

    /// 前往上方的某一層，並選取來時的資料夾；點選目前這一層則重新整理。
    fn open_level(&mut self, path: &Path, cx: &mut Context<Self>) {
        let child = match &self.location {
            Location::Folder(current) if current == path => return self.reload(cx),
            Location::Folder(current) => current
                .strip_prefix(path)
                .ok()
                .and_then(|rest| rest.components().next())
                .map(|name| PathBuf::from(name.as_os_str())),
            Location::Demo => None,
        };
        self.navigate(Location::Folder(path.to_path_buf()), cx);
        self.restore_selection = Some(super::selection::Saved::one(child));
    }
}
