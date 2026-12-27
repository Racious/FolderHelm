//! 經典單窗格檔案瀏覽畫面。

use std::{
    ffi::OsString,
    ops::Range,
    path::{Component, Path, PathBuf},
    time::Instant,
};

use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, ScrollStrategy,
    SharedString, Stateful, Task, UniformListScrollHandle, Window, actions, canvas, div, fill,
    point, prelude::*, px, size, uniform_list,
};

use super::{
    settings,
    text_input::{TextInput, TextInputEvent},
    theme::{self, icon},
    update::Updater,
};
use crate::{
    cli::Location,
    demo,
    entry::Entry,
    enumerate::{CancelToken, enumerate_folder, send_batches},
    listing::{Listing, SortOrder, Status, Update},
    paths::{self, Place, Places},
};

actions!(
    browser,
    [
        SelectPrevious,
        SelectNext,
        SelectPageUp,
        SelectPageDown,
        SelectFirst,
        SelectLast,
        OpenSelected,
        GoBack,
        GoForward,
        GoUp,
        Reload,
        FocusPath,
        FocusFilter,
        FocusNext,
        FocusPrevious,
        OpenSettings,
    ]
);

const LIST_CONTEXT: &str = "FileList";
const SCROLLBAR_WIDTH: Pixels = px(12.);
const MIN_THUMB: Pixels = px(32.);

pub fn bind_keys(cx: &mut App) {
    let list = Some(LIST_CONTEXT);
    let browser = Some("Browser");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("pageup", SelectPageUp, list),
        KeyBinding::new("pagedown", SelectPageDown, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("enter", OpenSelected, list),
        KeyBinding::new("backspace", GoBack, list),
        KeyBinding::new("alt-left", GoBack, browser),
        KeyBinding::new("alt-right", GoForward, browser),
        KeyBinding::new("alt-up", GoUp, browser),
        KeyBinding::new("f5", Reload, browser),
        KeyBinding::new("ctrl-l", FocusPath, browser),
        KeyBinding::new("alt-d", FocusPath, browser),
        KeyBinding::new("ctrl-f", FocusFilter, browser),
        KeyBinding::new("ctrl-,", OpenSettings, browser),
        KeyBinding::new("tab", FocusNext, browser),
        KeyBinding::new("shift-tab", FocusPrevious, browser),
    ]);
}

/// 一次載入的時間點，供量測使用。
#[derive(Clone, Copy, Debug)]
pub struct LoadTimings {
    pub started: Instant,
    pub first_batch: Option<Instant>,
    pub loaded: Option<Instant>,
    pub sort_requested: Option<Instant>,
    pub sorted: Option<Instant>,
}

impl LoadTimings {
    fn start() -> Self {
        Self {
            started: Instant::now(),
            first_batch: None,
            loaded: None,
            sort_requested: None,
            sorted: None,
        }
    }
}

/// 歷史紀錄中的一站，連同離開時選取的名稱。
#[derive(Clone, Debug)]
struct Visit {
    location: Location,
    selected: Option<OsString>,
}

pub struct Browser {
    location: Location,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    listing: Listing,
    /// 選取項目在 `listing` 中的索引，排序後仍指向同一筆。
    /// 必定符合目前的篩選；只由 `load`、`set_selected` 與 `drop_hidden_selection` 寫入。
    selected: Option<u32>,
    restore_selection: Option<OsString>,
    notice: Option<SharedString>,
    places: Places,
    path_input: Entity<TextInput>,
    filter_input: Entity<TextInput>,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// 拖曳捲軸時，滑鼠與滑塊頂端的距離。
    scrollbar_grab: Option<Pixels>,
    cancel: CancelToken,
    load_task: Task<()>,
    sort_task: Task<()>,
    timings: LoadTimings,
    max_rows_built: usize,
    /// 沒有更新功能的模式為 `None`，此時不顯示設定入口。
    updater: Option<Entity<Updater>>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Browser {
    pub fn new(location: Location, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path_input = cx.new(|cx| TextInput::new("路徑", "輸入資料夾路徑", cx));
        let filter_input = cx.new(|cx| TextInput::new("篩選目前資料夾", "篩選目前資料夾", cx));
        cx.subscribe_in(&path_input, window, Self::on_path_event)
            .detach();
        cx.subscribe_in(&filter_input, window, Self::on_filter_event)
            .detach();
        cx.spawn(async move |this, cx| {
            let places = cx.background_spawn(async { paths::load_places() }).await;
            this.update(cx, |this, cx| {
                this.places = places;
                cx.notify();
            })
            .ok();
        })
        .detach();

        let list_focus = cx.focus_handle().tab_stop(true);
        window.focus(&list_focus, cx);
        let mut this = Self {
            location,
            back: Vec::new(),
            forward: Vec::new(),
            listing: Listing::default(),
            selected: None,
            restore_selection: None,
            notice: None,
            places: Places::default(),
            path_input,
            filter_input,
            list_focus,
            scroll: UniformListScrollHandle::new(),
            scrollbar_grab: None,
            cancel: CancelToken::default(),
            load_task: Task::ready(()),
            sort_task: Task::ready(()),
            timings: LoadTimings::start(),
            max_rows_built: 0,
            updater: None,
        };
        this.load(cx);
        this
    }

    pub fn set_updater(&mut self, updater: Entity<Updater>, cx: &mut Context<Self>) {
        self.updater = Some(updater);
        cx.notify();
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(updater) = &self.updater {
            settings::open(updater, cx);
        }
    }

    pub fn listing(&self) -> &Listing {
        &self.listing
    }

    pub fn location(&self) -> &Location {
        &self.location
    }

    pub fn timings(&self) -> LoadTimings {
        self.timings
    }

    /// 單次繪製建立過的最多列數，用來證明清單是虛擬化的。
    pub fn max_rows_built(&self) -> usize {
        self.max_rows_built
    }

    pub fn scroll_handle(&self) -> &UniformListScrollHandle {
        &self.scroll
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        self.selected.and_then(|index| self.listing.entry(index))
    }

    pub fn filter_input(&self) -> &Entity<TextInput> {
        &self.filter_input
    }

    pub fn path_input(&self) -> &Entity<TextInput> {
        &self.path_input
    }

    // ---- 導覽 ----

    pub fn navigate(&mut self, location: Location, cx: &mut Context<Self>) {
        if location != self.location {
            self.back.push(self.current_visit());
            self.forward.clear();
        }
        self.show(location, None, cx);
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(visit) = self.back.pop() {
            self.forward.push(self.current_visit());
            self.show(visit.location, visit.selected, cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(visit) = self.forward.pop() {
            self.back.push(self.current_visit());
            self.show(visit.location, visit.selected, cx);
        }
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.parent() else {
            return;
        };
        let child = match &self.location {
            Location::Folder(path) => path.file_name().map(ToOwned::to_owned),
            Location::Demo => None,
        };
        self.navigate(Location::Folder(parent), cx);
        self.restore_selection = child;
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let visit = self.current_visit();
        self.show(visit.location, visit.selected, cx);
    }

    fn parent(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Folder(path) => path.parent().map(Path::to_path_buf),
            Location::Demo => None,
        }
    }

    fn current_visit(&self) -> Visit {
        Visit {
            location: self.location.clone(),
            // 載入中尚未還原的選取也要保留，連續重新整理才不會遺失。
            selected: self
                .selected_entry()
                .map(|entry| entry.file_name.clone())
                .or_else(|| self.restore_selection.clone()),
        }
    }

    fn show(&mut self, location: Location, selected: Option<OsString>, cx: &mut Context<Self>) {
        let same_place = location == self.location;
        self.location = location;
        self.restore_selection = selected;
        if !same_place {
            self.filter_input
                .update(cx, |input, cx| input.set_text("", cx));
            self.listing.set_filter("");
            self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        }
        self.load(cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel.cancel();
        self.cancel = CancelToken::default();
        self.selected = None;
        self.notice = None;
        self.timings = LoadTimings::start();
        self.sort_task = Task::ready(());
        let label = self.location_label();
        self.path_input
            .update(cx, |input, cx| input.set_text(label, cx));

        let generation = self.listing.begin();
        let cancel = self.cancel.clone();
        let location = self.location.clone();
        let (sender, mut receiver) = mpsc::unbounded();
        cx.background_spawn(async move {
            let sink = |batch| sender.unbounded_send(Update::Batch(batch)).is_ok();
            let outcome = match &location {
                Location::Folder(path) => enumerate_folder(path, &cancel, sink),
                Location::Demo => Ok(send_batches(demo::entries(), &cancel, sink)),
            };
            let last = match outcome {
                Ok(Some(summary)) => Update::Finished(summary),
                Ok(None) => return,
                Err(error) => Update::Failed(error),
            };
            // 接收端已離開代表使用者切換了資料夾，結果不再需要。
            let _ = sender.unbounded_send(last);
        })
        .detach();

        self.load_task = cx.spawn(async move |this, cx| {
            while let Some(update) = receiver.next().await {
                let accepted = this.update(cx, |this, cx| this.receive(generation, update, cx));
                if !accepted.unwrap_or(false) {
                    break;
                }
            }
        });
        cx.notify();
    }

    /// 套用背景載入的更新；過時的世代會被拒收。
    pub fn receive(&mut self, generation: u64, update: Update, cx: &mut Context<Self>) -> bool {
        let finished = matches!(update, Update::Finished(_));
        let failed = matches!(update, Update::Failed(_));
        if !self.listing.apply(generation, update) {
            return false;
        }
        let now = Instant::now();
        if finished || failed {
            self.timings.loaded = Some(now);
        } else {
            self.timings.first_batch.get_or_insert(now);
        }
        if finished {
            self.sort(cx);
        }
        cx.notify();
        true
    }

    fn sort(&mut self, cx: &mut Context<Self>) {
        self.timings.sort_requested = Some(Instant::now());
        self.timings.sorted = None;
        let request = self.listing.request_view();
        self.sort_task = cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { request.compute() }).await;
            this.update(cx, |this, cx| {
                if this.listing.apply_view(result) {
                    this.timings.sorted = Some(Instant::now());
                    this.after_sort();
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn after_sort(&mut self) {
        if !matches!(self.listing.status(), Status::Ready(_)) {
            return;
        }
        if let Some(name) = self.restore_selection.take() {
            let row = (0..self.listing.row_count()).find(|&row| {
                self.listing
                    .entry_at(row)
                    .is_some_and(|entry| entry.file_name == name)
            });
            if let Some(row) = row {
                self.select_row(row);
                return;
            }
        }
        if let Some(row) = self.selected_row() {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn location_label(&self) -> String {
        match &self.location {
            Location::Folder(path) => path.to_string_lossy().into_owned(),
            Location::Demo => "示範資料（記憶體，100,000 筆）".into(),
        }
    }

    // ---- 輸入事件 ----

    fn on_path_event(
        &mut self,
        input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed => {}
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
                window.focus(&self.list_focus, cx);
            }
            TextInputEvent::Cancelled => {
                let label = self.location_label();
                input.update(cx, |input, cx| input.set_text(label, cx));
                window.focus(&self.list_focus, cx);
            }
        }
    }

    /// 相對路徑以目前資料夾為起點。
    fn resolve_input(&self, text: &str) -> std::io::Result<PathBuf> {
        let is_relative = matches!(
            Path::new(text.trim().trim_matches('"')).components().next(),
            Some(Component::Normal(_) | Component::CurDir | Component::ParentDir)
        );
        match &self.location {
            Location::Folder(current) if is_relative => {
                paths::parse_input(current.join(text.trim().trim_matches('"')).as_os_str())
            }
            _ => paths::parse_input(text.as_ref()),
        }
    }

    fn on_filter_event(
        &mut self,
        input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextInputEvent::Changed => {
                let text = input.read(cx).text().clone();
                self.apply_filter(&text, cx);
            }
            TextInputEvent::Submitted => window.focus(&self.list_focus, cx),
            TextInputEvent::Cancelled => {
                input.update(cx, |input, cx| input.set_text("", cx));
                self.apply_filter("", cx);
                window.focus(&self.list_focus, cx);
            }
        }
    }

    fn apply_filter(&mut self, text: &str, cx: &mut Context<Self>) {
        self.listing.set_filter(text);
        self.drop_hidden_selection();
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        self.sort(cx);
    }

    pub fn toggle_sort(&mut self, cx: &mut Context<Self>) {
        self.listing.toggle_order();
        self.sort(cx);
        cx.notify();
    }

    // ---- 選取 ----

    fn selected_row(&self) -> Option<usize> {
        let selected = self.selected?;
        (0..self.listing.row_count())
            .find(|&row| self.listing.entry_index_at(row) == Some(selected))
    }

    /// 使用者在載入中自行選取時，放棄原本要還原的項目。
    /// 篩選剛改變而畫面仍是舊結果時，選到不符合的列視為沒有選取。
    fn set_selected(&mut self, index: Option<u32>) {
        self.selected = index.filter(|&index| self.listing.is_visible(index));
        self.restore_selection = None;
        self.notice = None;
    }

    /// 篩選改變時，立即放棄被隱藏的選取與待還原項目，之後清除篩選也不恢復。
    fn drop_hidden_selection(&mut self) {
        let listing = &self.listing;
        self.selected = self.selected.filter(|&index| listing.is_visible(index));
        self.restore_selection
            .take_if(|name| !listing.accepts(name));
    }

    fn select_row(&mut self, row: usize) {
        self.set_selected(self.listing.entry_index_at(row));
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(last) = self.listing.row_count().checked_sub(1) else {
            return;
        };
        let row = match self.selected_row() {
            Some(row) => row.saturating_add_signed(delta).min(last),
            None if delta < 0 => last,
            None => 0,
        };
        self.select_row(row);
        cx.notify();
    }

    /// 選取指定列，超出範圍時選取最後一列。
    fn jump_to(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(last) = self.listing.row_count().checked_sub(1) {
            self.select_row(row.min(last));
            cx.notify();
        }
    }

    fn page_rows(&self) -> isize {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((height / theme::ROW_HEIGHT) as isize - 1).max(1)
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let notice = match (&self.location, entry.is_folder()) {
            (Location::Folder(path), true) => {
                let target = path.join(&entry.file_name);
                self.navigate(Location::Folder(target), cx);
                return;
            }
            (Location::Demo, true) => "示範資料夾只存在於記憶體，無法進入",
            (_, false) => "這一版只供瀏覽，不會開啟檔案",
        };
        self.notice = Some(notice.into());
        cx.notify();
    }

    fn on_row_click(
        &mut self,
        index: u32,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        self.set_selected(Some(index));
        if event.click_count() == 2 {
            self.open_selected(cx);
        }
        cx.notify();
    }

    // ---- 捲軸 ----

    fn thumb(scroll: &UniformListScrollHandle) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        let state = scroll.0.borrow();
        let track = state.base_handle.bounds();
        let max = state.base_handle.max_offset().y;
        if max <= px(0.) || track.size.height <= MIN_THUMB {
            return None;
        }
        let visible_ratio = track.size.height / (track.size.height + max);
        let height = (track.size.height * visible_ratio).max(MIN_THUMB);
        let progress = (-state.base_handle.offset().y / max).clamp(0., 1.);
        let top = track.top() + (track.size.height - height) * progress;
        let origin = point(track.right() - SCROLLBAR_WIDTH + px(3.), top);
        Some((track, Bounds::new(origin, size(px(6.), height))))
    }

    fn on_scrollbar_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, thumb)) = Self::thumb(&self.scroll) {
            let y = event.position.y;
            let inside = y >= thumb.top() && y <= thumb.bottom();
            self.scrollbar_grab = Some(if inside {
                y - thumb.top()
            } else {
                thumb.size.height / 2.
            });
            self.drag_scrollbar(y);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.scrollbar_grab.is_some() {
            if event.pressed_button == Some(MouseButton::Left) {
                self.drag_scrollbar(event.position.y);
            } else {
                self.scrollbar_grab = None;
            }
            cx.notify();
        }
    }

    fn drag_scrollbar(&self, y: Pixels) {
        let (Some(grab), Some((track, thumb))) = (self.scrollbar_grab, Self::thumb(&self.scroll))
        else {
            return;
        };
        let travel = track.size.height - thumb.size.height;
        let progress = ((y - grab - track.top()) / travel).clamp(0., 1.);
        let handle = self.scroll.0.borrow().base_handle.clone();
        let offset = -handle.max_offset().y * progress;
        handle.set_offset(point(handle.offset().x, offset));
    }

    // ---- 繪製 ----

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let up = self.parent().is_some();
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .bg(theme::surface())
            .border_b_1()
            .border_color(theme::line())
            .child(
                tool_button("back", icon::BACK, "上一頁", !self.back.is_empty())
                    .when(!self.back.is_empty(), |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.go_back(cx)))
                    }),
            )
            .child(
                tool_button("forward", icon::FORWARD, "下一頁", !self.forward.is_empty())
                    .when(!self.forward.is_empty(), |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.go_forward(cx)))
                    }),
            )
            .child(
                tool_button("up", icon::UP, "上一層", up).when(up, |button| {
                    button.on_click(cx.listener(|this, _, _, cx| this.go_up(cx)))
                }),
            )
            .child(
                tool_button("reload", icon::REFRESH, "重新整理", true)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                div()
                    .id("path")
                    .flex_1()
                    .min_w_0()
                    .child(self.path_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .w(px(260.))
                    .child(glyph(icon::SEARCH, theme::label()))
                    .child(
                        div()
                            .id("filter")
                            .flex_1()
                            .min_w_0()
                            .child(self.filter_input.clone()),
                    ),
            )
            .when(self.updater.is_some(), |bar| {
                bar.child(
                    tool_button("settings", icon::SETTINGS, "設定", true)
                        .debug_selector(|| "open-settings".into())
                        .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                )
            })
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .aria_label("位置")
            .w(px(214.))
            .flex_shrink_0()
            .px(px(8.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .overflow_y_scroll()
            .child(sidebar_heading("常用位置"))
            .children(self.render_places("folder", &self.places.folders, cx))
            .child(sidebar_heading("本機"))
            .children(self.render_places("drive", &self.places.drives, cx))
    }

    fn render_places(
        &self,
        group: &'static str,
        places: &[Place],
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<gpui::Div>> {
        places
            .iter()
            .enumerate()
            .map(|(index, place)| {
                let target = Location::Folder(place.path.clone());
                let current = target == self.location;
                div()
                    .id((group, index))
                    .role(Role::Button)
                    .aria_label(place.label.clone())
                    // 按鈕若標示選取狀態，UIA 會失去 Invoke，改以說明表達。
                    .when(current, |item| item.aria_description("目前位置"))
                    .focusable()
                    .tab_stop(true)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|style| style.border_color(theme::accent()))
                    .cursor_pointer()
                    .map(|item| {
                        if current {
                            item.bg(theme::selected()).font_weight(FontWeight::SEMIBOLD)
                        } else {
                            item.hover(|style| style.bg(theme::hover()))
                        }
                    })
                    .child({
                        let line = if current {
                            theme::accent()
                        } else {
                            theme::file_line()
                        };
                        if group == "drive" {
                            glyph(icon::DRIVE, line)
                        } else {
                            folder_icon(theme::surface(), line)
                        }
                    })
                    .child(div().min_w_0().truncate().child(place.label.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.list_focus, cx);
                        this.navigate(target.clone(), cx);
                    }))
            })
            .collect()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (arrow, spoken) = match self.listing.order() {
            SortOrder::Ascending => ("↑", "名稱，目前遞增"),
            SortOrder::Descending => ("↓", "名稱，目前遞減"),
        };
        div()
            .flex()
            .items_center()
            .h(px(34.))
            .px(px(12.))
            .pr(px(12.) + SCROLLBAR_WIDTH)
            .text_size(px(12.))
            .text_color(theme::label())
            .border_b_1()
            .border_color(theme::line())
            .child(
                div().flex_1().min_w_0().flex().child(
                    div()
                        .id("sort-name")
                        .role(Role::Button)
                        .aria_label(spoken)
                        .aria_description("切換名稱排序方向")
                        .focusable()
                        .tab_stop(true)
                        .px(px(4.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .focus_visible(|style| style.bg(theme::selected()))
                        .child(format!("名稱 {arrow}"))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(cx))),
                ),
            )
            .child(div().w(theme::DATE_WIDTH).child("修改日期"))
            .child(div().w(theme::TYPE_WIDTH).child("類型"))
            .child(div().w(theme::SIZE_WIDTH).text_right().child("大小"))
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<gpui::Div>> {
        self.max_rows_built = self.max_rows_built.max(range.len());
        let focused = self.list_focus.is_focused(window);
        let accessible = window.is_a11y_active();
        let count = self.listing.row_count();
        range
            .filter_map(|row| Some((row, self.listing.entry_index_at(row)?)))
            .filter_map(|(row, index)| {
                let entry = self.listing.entry(index)?;
                let selected = self.selected == Some(index);
                let (kind, size, modified) = (
                    entry.type_label(),
                    entry.size_label(),
                    entry.modified_label(),
                );
                let spoken = accessible.then(|| {
                    let mut text = format!("{}，{kind}", entry.name);
                    for detail in [&size, &modified] {
                        if !detail.is_empty() {
                            text.push('，');
                            text.push_str(detail);
                        }
                    }
                    text
                });
                let cell = || div().flex_shrink_0().truncate().text_color(theme::muted());
                Some(
                    div()
                        .id(("row", index as usize))
                        .role(Role::ListBoxOption)
                        .when_some(spoken, |row, text| row.aria_label(text))
                        .aria_selected(selected)
                        .aria_position_in_set(row + 1)
                        .aria_size_of_set(count)
                        .when(selected, |row| row.aria_active_descendant())
                        .flex()
                        .items_center()
                        .w_full()
                        .h(theme::ROW_HEIGHT)
                        .pl(px(11.))
                        .pr(px(11.) + SCROLLBAR_WIDTH)
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if selected && focused {
                            theme::accent()
                        } else {
                            gpui::transparent_black()
                        })
                        .map(|row| {
                            if selected {
                                row.bg(theme::selected())
                            } else {
                                row.hover(|style| style.bg(theme::hover()))
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(10.))
                                .when(entry.hidden, |cell| cell.opacity(0.6))
                                .child(entry_icon(entry.is_folder()))
                                .child(div().min_w_0().truncate().child(entry.name.clone())),
                        )
                        .child(cell().w(theme::DATE_WIDTH).child(modified))
                        .child(cell().w(theme::TYPE_WIDTH).child(kind))
                        .child(cell().w(theme::SIZE_WIDTH).text_right().child(size))
                        .on_click(cx.listener(move |this, event, window, cx| {
                            this.on_row_click(index, event, window, cx)
                        })),
                )
            })
            .collect()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = self.scroll.clone();
        div()
            .id("file-list")
            .role(Role::ListBox)
            .aria_label("檔案清單")
            .key_context(LIST_CONTEXT)
            .track_focus(&self.list_focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPageUp, _, cx| {
                this.move_selection(-this.page_rows(), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                this.move_selection(this.page_rows(), cx)
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.jump_to(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.jump_to(usize::MAX, cx)))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_selected(cx)))
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "rows",
                    self.listing.row_count(),
                    cx.processor(Self::render_rows),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .child(
                div()
                    .id("scrollbar")
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(SCROLLBAR_WIDTH)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_scrollbar_down))
                    .child(
                        canvas(
                            move |_, _, _| Self::thumb(&scroll).map(|(_, thumb)| thumb),
                            |_, thumb, window, _| {
                                if let Some(thumb) = thumb {
                                    window.paint_quad(
                                        fill(thumb, theme::thumb()).corner_radii(px(3.)),
                                    );
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            .when_some(self.placeholder(), |list, message| {
                list.child(
                    div()
                        .absolute()
                        .top(px(56.))
                        .w_full()
                        .text_center()
                        .text_color(theme::muted())
                        .child(message),
                )
            })
    }

    /// 清單沒有任何列時的說明。
    fn placeholder(&self) -> Option<SharedString> {
        if self.listing.row_count() > 0 {
            return None;
        }
        Some(match self.listing.status() {
            Status::Loading => "載入中…".into(),
            Status::Failed(error) => {
                format!("{error}。可按「上一頁」返回，或修改上方路徑。").into()
            }
            Status::Ready(_) if self.listing.total() > 0 => {
                format!("沒有名稱包含「{}」的項目", self.listing.filter()).into()
            }
            Status::Ready(_) => "這個資料夾是空的".into(),
        })
    }

    /// 底部計數；篩選時同時顯示總數。
    pub fn count_label(&self) -> String {
        let (rows, total) = (self.listing.row_count(), self.listing.total());
        let count = if self.listing.filter().is_empty() {
            format!("{} 個項目", group_digits(total))
        } else {
            format!(
                "{} 個項目，共 {} 個",
                group_digits(rows),
                group_digits(total)
            )
        };
        match self.listing.status() {
            Status::Loading => format!("{count}，載入中…"),
            Status::Failed(_) => "無法讀取".into(),
            Status::Ready(summary) => {
                let mut text = count;
                if summary.skipped > 0 {
                    text.push_str(&format!("，{} 個項目無法讀取", summary.skipped));
                }
                if summary.truncated {
                    text.push_str("，清單可能不完整");
                }
                text
            }
        }
    }

    fn render_status(&self) -> impl IntoElement {
        let count = self.count_label();
        div()
            .flex()
            .items_center()
            .gap(px(20.))
            .h(px(30.))
            .px(px(16.))
            .text_size(px(12.))
            .text_color(theme::muted())
            .border_t_1()
            .border_color(theme::line())
            .child(
                div()
                    .id("count")
                    .role(Role::Status)
                    .aria_label(count.clone())
                    .child(count),
            )
            .when_some(self.selected_entry(), |bar, entry| {
                bar.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(format!("已選取：{}", entry.name)),
                )
            })
            .child(div().flex_1())
            .when_some(self.notice.clone(), |bar, notice| {
                bar.child(
                    div()
                        .id("notice")
                        .role(Role::Status)
                        .aria_label(notice.clone())
                        .text_color(theme::accent())
                        .child(notice),
                )
            })
    }
}

impl Focusable for Browser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Browser")
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go_back(cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.go_forward(cx)))
            .on_action(cx.listener(|this, _: &GoUp, _, cx| this.go_up(cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.reload(cx)))
            .on_action(cx.listener(|this, _: &FocusPath, window, cx| {
                this.path_input
                    .update(cx, |input, cx| input.select_all_text(cx));
                window.focus(&this.path_input.focus_handle(cx), cx);
            }))
            .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                window.focus(&this.filter_input.focus_handle(cx), cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.open_settings(cx)))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.scrollbar_grab = None),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::page())
            .font_family(theme::FONT)
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(theme::text())
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .px(px(8.))
                            .bg(theme::surface())
                            .child(self.render_header(cx))
                            .child(self.render_list(cx)),
                    ),
            )
            .child(self.render_status())
    }
}

fn glyph(symbol: &'static str, color: gpui::Hsla) -> gpui::Div {
    div()
        .flex_shrink_0()
        .font_family(theme::ICON_FONT)
        .text_size(px(15.))
        .text_color(color)
        .child(symbol)
}

fn entry_icon(is_folder: bool) -> gpui::Div {
    if is_folder {
        folder_icon(theme::folder_fill(), theme::folder_line())
    } else {
        glyph(icon::FILE, theme::file_line())
    }
}

/// 系統圖示字型沒有橫式資料夾，以標籤加本體兩個方塊繪製。
fn folder_icon(fill: gpui::Hsla, line: gpui::Hsla) -> gpui::Div {
    let part = || {
        div()
            .absolute()
            .left_0()
            .bg(fill)
            .border_1()
            .border_color(line)
    };
    div()
        .relative()
        .flex_shrink_0()
        .w(px(16.))
        .h(px(13.))
        .child(part().top_0().w(px(8.)).h(px(5.)).rounded_t(px(2.)))
        .child(part().top(px(2.)).w(px(16.)).h(px(11.)).rounded(px(2.)))
}

fn sidebar_heading(text: &'static str) -> gpui::Div {
    div()
        .flex_shrink_0()
        .px(px(10.))
        .pt(px(10.))
        .pb(px(4.))
        .text_size(px(12.))
        .text_color(theme::label())
        .child(text)
}

fn tool_button(
    id: &'static str,
    symbol: &'static str,
    label: &'static str,
    enabled: bool,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .child(glyph(symbol, theme::text()))
        .map(|button| {
            if enabled {
                button
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hover()))
                    .focus_visible(|style| style.border_color(theme::accent()))
            } else {
                button.aria_description("目前無法使用").opacity(0.4)
            }
        })
}

pub fn group_digits(number: usize) -> String {
    let digits = number.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}
