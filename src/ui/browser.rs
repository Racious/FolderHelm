//! 一個分頁的瀏覽畫面：位置、歷史、清單、選取與捲動。視窗本身見 `tabs`。

mod confirm;
mod context_menu;
mod grid;
mod icons;
mod navigation;
mod open;
mod preview;
mod search;
mod tabs;
mod thumbnails;
mod view;
mod view_controls;

use std::{path::PathBuf, sync::Arc, time::Instant};

use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, KeyBinding,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Role, ScrollHandle,
    SharedString, Stateful, Task, Toggled, UniformListScrollHandle, Window, actions, canvas, div,
    fill, point, prelude::*, px, size, uniform_list,
};

pub use grid::split_name;
pub use icons::FileIcon;
pub use search::Scope;
pub use tabs::Browser;
pub use thumbnails::{DrawnThumbnail, TextureUse, Thumbnails};
pub use view::{Layout, ViewMode, moved};

use confirm::ConfirmFocus;
use grid::GridState;
use open::Opening;
use thumbnails::PaneThumbnails;
use view_controls::{ViewControls, column_label};

use super::{
    text_input::TextInput,
    theme::{self, icon},
};
use crate::{
    cli::Location,
    demo,
    entry::Entry,
    enumerate::{CancelToken, enumerate_folder, send_batches},
    listing::{Listing, SortColumn, SortOrder, Status, Update},
    open::Opener,
    paths::{Place, Places},
    search::search_folder,
};

actions!(
    browser,
    [
        SelectPrevious,
        SelectNext,
        SelectLeft,
        SelectRight,
        SelectPageUp,
        SelectPageDown,
        SelectFirst,
        SelectLast,
        GoBack,
        GoForward,
        GoUp,
        Reload,
        FocusPath,
        FocusFilter,
        FocusNext,
        FocusPrevious,
        OpenSettings,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
    ]
);

const LIST_CONTEXT: &str = "FileList";
const MIN_THUMB: Pixels = px(32.);

pub fn bind_keys(cx: &mut App) {
    let list = Some(LIST_CONTEXT);
    let browser = Some("Browser");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("left", SelectLeft, list),
        KeyBinding::new("right", SelectRight, list),
        KeyBinding::new("pageup", SelectPageUp, list),
        KeyBinding::new("pagedown", SelectPageDown, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("backspace", GoBack, list),
        KeyBinding::new("alt-left", GoBack, browser),
        KeyBinding::new("alt-right", GoForward, browser),
        KeyBinding::new("alt-up", GoUp, browser),
        KeyBinding::new("f5", Reload, browser),
        KeyBinding::new("ctrl-l", FocusPath, browser),
        KeyBinding::new("alt-d", FocusPath, browser),
        KeyBinding::new("ctrl-f", FocusFilter, browser),
        KeyBinding::new("ctrl-,", OpenSettings, browser),
        KeyBinding::new("ctrl-t", NewTab, browser),
        KeyBinding::new("ctrl-w", CloseTab, browser),
        KeyBinding::new("ctrl-tab", NextTab, browser),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, browser),
        KeyBinding::new("tab", FocusNext, browser),
        KeyBinding::new("shift-tab", FocusPrevious, browser),
        confirm::key_binding(),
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

/// 歷史紀錄中的一站，連同離開時的選取與搜尋。
#[derive(Clone, Debug)]
struct Visit {
    location: Location,
    /// 相對於 `location` 的路徑；搜尋結果可能位於子資料夾。
    selected: Option<PathBuf>,
    /// 離開時正在搜尋子資料夾的文字，返回後重新搜尋。只篩選目前資料夾時不保留。
    search: Option<SharedString>,
}

pub struct Pane {
    location: Location,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    listing: Listing,
    /// 選取項目在 `listing` 中的索引，排序後仍指向同一筆。
    /// 必定符合目前的篩選；只由 `load`、`set_selected` 與 `drop_hidden_selection` 寫入。
    selected: Option<u32>,
    restore_selection: Option<PathBuf>,
    notice: Option<SharedString>,
    places: Entity<Places>,
    path_input: Entity<TextInput>,
    /// 正在編輯路徑；否則顯示可點選的各層資料夾。
    editing_path: bool,
    /// 依序對應路徑的每一層。
    crumb_focus: Vec<FocusHandle>,
    crumb_scroll: ScrollHandle,
    filter_input: Entity<TextInput>,
    scope: Scope,
    /// 只屬於這個分頁，在分頁內前往其他位置時保留。
    mode: ViewMode,
    grid: GridState,
    /// 與檢視相同，只屬於這個分頁，並在分頁內保留。
    thumbnails: PaneThumbnails,
    preview: preview::Preview,
    /// 上一次單擊的項目，第二下落在同一項才算雙擊。畫面內容或排列改變時清除。
    pressed: Option<u32>,
    list_focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// 拖曳捲軸時，滑鼠與滑塊頂端的距離。
    scrollbar_grab: Option<Pixels>,
    cancel: CancelToken,
    load_task: Task<()>,
    sort_task: Task<()>,
    timings: LoadTimings,
    max_rows_built: usize,
    /// 沒有開檔功能的模式為 `None`。
    opener: Option<Arc<dyn Opener>>,
    opening: Opening,
    next_question: u64,
    confirm_focus: ConfirmFocus,
    controls: ViewControls,
    context: context_menu::ContextMenu,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Opening::Working { cancel, .. } = &self.opening {
            cancel.cancel();
        }
    }
}

impl Pane {
    fn new(
        location: Location,
        places: Entity<Places>,
        opener: Option<Arc<dyn Opener>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = Scope::default();
        let path_input = cx.new(|cx| TextInput::new("路徑", "輸入資料夾路徑", cx));
        let filter_input = cx.new(|cx| TextInput::new(scope.label(), scope.label(), cx));
        cx.subscribe_in(&path_input, window, Self::on_path_event)
            .detach();
        cx.subscribe_in(&filter_input, window, Self::on_filter_event)
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.stop_preview(cx)
            }
        })
        .detach();
        // 視窗變窄後，仍要看得見目前這一層。
        cx.observe_window_bounds(window, |this, _, cx| {
            this.stop_preview(cx);
            this.show_current_level()
        })
        .detach();
        let path_focus = path_input.focus_handle(cx);
        cx.on_blur(&path_focus, window, |_, window, cx| {
            // 只是切換到其他視窗時，保留輸入到一半的路徑。
            if window.is_window_active() {
                // 這時仍在繪製，通知不會觸發重繪，因此等繪製結束。
                cx.defer_in(window, |this, _, cx| this.stop_editing_path(cx));
            }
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
            places,
            path_input,
            editing_path: false,
            crumb_focus: Vec::new(),
            crumb_scroll: ScrollHandle::new(),
            filter_input,
            scope,
            mode: ViewMode::default(),
            grid: GridState::default(),
            thumbnails: PaneThumbnails::default(),
            preview: preview::Preview::default(),
            pressed: None,
            list_focus,
            scroll: UniformListScrollHandle::new(),
            scrollbar_grab: None,
            cancel: CancelToken::default(),
            load_task: Task::ready(()),
            sort_task: Task::ready(()),
            timings: LoadTimings::start(),
            max_rows_built: 0,
            opener,
            opening: Opening::Idle,
            next_question: 0,
            confirm_focus: ConfirmFocus::new(cx),
            controls: ViewControls::new(cx),
            context: context_menu::ContextMenu::new(cx),
        };
        let weak = cx.weak_entity();
        cx.on_release(move |_, cx| Thumbnails::release(weak, cx))
            .detach();
        this.load(cx);
        this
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

    /// 選取項目的完整路徑，由原始名稱組成；搜尋結果包含所在的子資料夾。
    ///
    /// 交給系統開啟之前須經過 [`Target::prepare`](crate::open::Target::prepare)，
    /// 否則名稱結尾的句點或空白會被去掉，開啟另一個項目。
    pub fn selected_path(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Folder(path) => Some(path.join(self.selected_entry()?.relative_path())),
            Location::Demo => None,
        }
    }

    /// 狀態列右側的訊息。
    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    pub fn filter_input(&self) -> &Entity<TextInput> {
        &self.filter_input
    }

    pub fn path_input(&self) -> &Entity<TextInput> {
        &self.path_input
    }

    pub fn mode(&self) -> ViewMode {
        self.mode
    }

    /// 只改變排列方式，不重新讀取，也不影響排序、搜尋與選取。等候開檔確認時不切換。
    pub fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if mode != self.mode && !matches!(self.opening, Opening::Asking(_)) {
            self.pressed = None;
            self.context.close();
            self.stop_preview(cx);
            self.mode = mode;
            cx.notify();
        }
    }

    // ---- 載入 ----

    fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel_opening(cx);
        self.cancel.cancel();
        self.cancel = CancelToken::default();
        self.selected = None;
        self.forget_anchor();
        self.notice = None;
        self.timings = LoadTimings::start();
        self.sort_task = Task::ready(());
        self.renew_thumbnails(cx);
        self.reset_path(cx);

        let generation = self.listing.begin();
        let cancel = self.cancel.clone();
        let location = self.location.clone();
        let query = self.searching().then(|| self.listing.filter().to_owned());
        let (sender, mut receiver) = mpsc::unbounded();
        cx.background_spawn(async move {
            let sink = |batch| sender.unbounded_send(Update::Batch(batch)).is_ok();
            let outcome = match (&location, query) {
                (Location::Folder(path), Some(query)) => search_folder(path, &query, &cancel, sink),
                (Location::Folder(path), None) => enumerate_folder(path, &cancel, sink),
                (Location::Demo, _) => Ok(send_batches(demo::entries(), &cancel, sink)),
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
        self.context.close();
        self.stop_preview(cx);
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
                    this.stop_preview(cx);
                    this.after_sort();
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn after_sort(&mut self) {
        self.context.close();
        self.pressed = None;
        self.forget_anchor();
        if !matches!(self.listing.status(), Status::Ready(_)) {
            return;
        }
        if let Some(path) = self.restore_selection.take() {
            let parent = path.parent().filter(|path| !path.as_os_str().is_empty());
            let row = (0..self.listing.row_count()).find(|&row| {
                self.listing.entry_at(row).is_some_and(|entry| {
                    path.file_name() == Some(&entry.file_name)
                        && entry.relative_parent.as_deref() == parent
                })
            });
            if let Some(row) = row {
                self.select_row(row);
                return;
            }
        }
        if let Some(row) = self.selected_row() {
            self.reveal(row);
        }
    }

    /// 換欄時由升冪開始，同一欄則反向。
    pub fn sort_by(&mut self, column: SortColumn, cx: &mut Context<Self>) {
        self.cancel_opening(cx);
        self.listing.sort_by(column);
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
        self.pressed = None;
    }

    /// 篩選改變時，立即放棄被隱藏的選取與待還原項目，之後清除篩選也不恢復。
    fn drop_hidden_selection(&mut self) {
        let listing = &self.listing;
        self.selected = self.selected.filter(|&index| listing.is_visible(index));
        self.restore_selection
            .take_if(|path| !path.file_name().is_some_and(|name| listing.accepts(name)));
    }

    pub fn select_row(&mut self, row: usize) {
        self.set_selected(self.listing.entry_index_at(row));
        self.reveal(row);
    }

    /// 選取指定列，超出範圍時選取最後一列。
    fn jump_to(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(last) = self.listing.row_count().checked_sub(1) {
            self.select_row(row.min(last));
            cx.notify();
        }
    }

    /// 進入選取的資料夾，或要求開啟選取的檔案。
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        match (self.selected_path(), entry.is_folder()) {
            (Some(target), true) => self.navigate(Location::Folder(target), cx),
            (Some(target), false) => self.open_file(target, window, cx),
            (None, _) => {
                self.notice = Some("示範資料只存在於記憶體，無法開啟".into());
                cx.notify();
            }
        }
    }

    /// 按住不放時只算一次，否則會連續開啟同一個檔案。按鍵設定無法分辨，因此在這裡處理。
    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_shortcut(event, window, cx) {
            return;
        }
        let keystroke = &event.keystroke;
        if keystroke.key == "enter" && !keystroke.modifiers.modified() {
            cx.stop_propagation();
            if !event.is_held {
                self.open_selected(window, cx);
            }
        }
    }

    fn on_row_click(
        &mut self,
        index: u32,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        // 兩下之間清單可能重排、重新載入或換了排列，兩下都落在同一筆才算開啟。
        let repeated = self.pressed == Some(index) && self.selected == Some(index);
        self.set_selected(Some(index));
        match event.click_count() {
            1 => self.pressed = Some(index),
            2 if repeated => self.open_selected(window, cx),
            _ => {}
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
        let origin = point(track.right() - theme::SCROLLBAR_WIDTH + px(3.), top);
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

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preview_move(event, window, cx);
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

    fn render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(self.render_path(window, cx))
            .child(self.render_search(window, cx))
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let places = self.places.read(cx).clone();
        div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .role(Role::Navigation)
            .aria_label("位置")
            .w(sidebar_width(window))
            .flex_shrink_0()
            .px(px(8.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .bg(theme::page())
            .border_r_1()
            .border_color(theme::line())
            .overflow_y_scroll()
            .child(sidebar_heading("常用位置"))
            .children(self.render_places("folder", &places.folders, cx))
            .child(sidebar_heading("本機"))
            .children(self.render_places("drive", &places.drives, cx))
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
                    .h(px(36.))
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
                            glyph(place_symbol(&place.label), line)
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

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let [date, kind, size] = column_widths(window);
        let cell = |width| div().flex().flex_shrink_0().w(width);
        div()
            .flex()
            .items_center()
            .h(px(34.))
            .flex_shrink_0()
            .pl(px(22.))
            .pr(px(22.) + theme::SCROLLBAR_WIDTH)
            .text_size(px(12.))
            .text_color(theme::label())
            .border_b_1()
            .border_color(theme::line())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(self.render_column(SortColumn::Name, cx)),
            )
            .child(cell(date).child(self.render_column(SortColumn::Modified, cx)))
            .child(cell(kind).child(self.render_column(SortColumn::Type, cx)))
            .child(
                cell(size)
                    .justify_end()
                    .child(self.render_column(SortColumn::Size, cx)),
            )
    }

    fn render_column(&self, column: SortColumn, cx: &mut Context<Self>) -> impl IntoElement {
        let id = match column {
            SortColumn::Name => "sort-name",
            SortColumn::Modified => "sort-modified",
            SortColumn::Type => "sort-type",
            SortColumn::Size => "sort-size",
        };
        let label = column_label(column);
        let active = self.listing.column() == column;
        let (arrow, spoken) = match self.listing.order() {
            _ if !active => ("", ""),
            SortOrder::Ascending => (" ↑", "，目前遞增"),
            SortOrder::Descending => (" ↓", "，目前遞減"),
        };
        div()
            .id(id)
            .debug_selector(|| id.into())
            .role(Role::Button)
            .aria_label(format!("{label}{spoken}"))
            .aria_description("依此欄排序；再按一次反向")
            .focusable()
            .tab_stop(true)
            // 讓欄名與下方內容對齊。
            .mx(px(-4.))
            .px(px(4.))
            .py(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .focus_visible(|style| style.bg(theme::selected()))
            .when(active, |header| {
                header
                    .text_color(theme::accent())
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .child(format!("{label}{arrow}"))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_by(column, cx)))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = self.scroll.clone();
        div()
            .id("file-list")
            .role(Role::ListBox)
            .aria_label("檔案清單")
            .key_context(LIST_CONTEXT)
            .track_focus(&self.list_focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_rows(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_rows(1, cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.move_selection(1, cx)))
            .on_action(
                cx.listener(|this, _: &SelectPageUp, _, cx| this.move_rows(-this.page_rows(), cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectPageDown, _, cx| this.move_rows(this.page_rows(), cx)),
            )
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.jump_to(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.jump_to(usize::MAX, cx)))
            .on_key_down(cx.listener(Self::on_list_key))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|pane, event, window, cx| pane.context_at(None, event, window, cx)),
            )
            .on_click(cx.listener(Self::on_blank_click))
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "rows",
                    self.drawn_layout()
                        .map_or(0, |layout| layout.row_count(self.listing.row_count())),
                    cx.processor(Self::render_rows),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .pt(self.mode.top_padding())
                .pl(self.mode.padding())
                .pr(self.mode.padding() + theme::SCROLLBAR_WIDTH),
            )
            .child(self.track_thumbnails(cx))
            .child(
                div()
                    .id("scrollbar")
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(theme::SCROLLBAR_WIDTH)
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
            Status::Loading if self.searching() => "搜尋子資料夾中…".into(),
            Status::Loading => "載入中…".into(),
            Status::Failed(error) => {
                format!("{error}。可按「上一頁」返回，或修改上方路徑。").into()
            }
            Status::Ready(_) if self.searching() => format!(
                "這裡與子資料夾都沒有名稱包含「{}」的項目",
                self.listing.filter()
            )
            .into(),
            Status::Ready(_) if self.listing.total() > 0 => {
                format!("沒有名稱包含「{}」的項目", self.listing.filter()).into()
            }
            Status::Ready(_) => "這個資料夾是空的".into(),
        })
    }

    /// 底部計數；篩選時同時顯示總數。
    pub fn count_label(&self) -> String {
        let (rows, total) = (self.listing.row_count(), self.listing.total());
        let searching = self.searching();
        let count = if searching {
            format!("找到 {} 個項目", group_digits(rows))
        } else if self.listing.filter().is_empty() {
            format!("{} 個項目", group_digits(total))
        } else {
            format!(
                "{} 個項目，共 {} 個",
                group_digits(rows),
                group_digits(total)
            )
        };
        match self.listing.status() {
            Status::Loading if searching => format!("{count}，搜尋中…"),
            Status::Loading => format!("{count}，載入中…"),
            Status::Failed(_) => "無法讀取".into(),
            Status::Ready(summary) => {
                let mut text = count;
                if summary.skipped > 0 {
                    let what = if searching { "位置" } else { "項目" };
                    text.push_str(&format!("，{} 個{what}無法讀取", summary.skipped));
                }
                if summary.truncated {
                    text.push_str("，清單可能不完整");
                }
                text
            }
        }
    }
}

impl Focusable for Pane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_context(window, cx);
        self.restore_list_focus(window, cx);
        self.close_unfocused_menu(window);
        self.sync_layout(window);
        let header = (self.mode == ViewMode::Details)
            .then(|| self.render_header(window, cx).into_any_element());
        let sidebar = (sidebar_width(window) > px(0.))
            .then(|| self.render_sidebar(window, cx).into_any_element());
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(window, cx))
            .child(
                div().flex().flex_1().min_h_0().children(sidebar).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .bg(theme::surface())
                        .child(self.render_tools(cx))
                        .child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_h_0()
                                .children(header)
                                .child(self.render_list(cx))
                                .child(self.wheel_area(cx)),
                        ),
                ),
            )
            .child(self.render_status(window, cx))
            .children(self.render_menu_backdrop(cx))
            .children(self.render_context(window, cx))
            .children(self.render_confirm(cx))
    }
}

/// 接近視窗的最小寬度時，縮減側邊欄與欄寬，把空間留給名稱。
fn is_narrow(window: &Window) -> bool {
    window.viewport_size().width < px(960.)
}

/// 空間不足，隱藏左側導覽與次要文字。
fn window_is_compact(window: &Window) -> bool {
    window.viewport_size().width <= px(800.)
}

/// 左側導覽的寬度，與樣稿相同；0 為不顯示。
fn sidebar_width(window: &Window) -> Pixels {
    if window_is_compact(window) {
        px(0.)
    } else if window.viewport_size().width <= px(1050.) {
        px(165.)
    } else {
        px(202.)
    }
}

/// 常用位置的圖示。
fn place_symbol(label: &str) -> &'static str {
    match label {
        "桌面" => icon::DESKTOP,
        "下載" => icon::DOWNLOAD,
        "圖片" => icon::PICTURES,
        "音樂" => icon::MUSIC,
        "影片" => icon::VIDEO,
        _ => icon::DOCUMENT,
    }
}

/// 修改日期、類型與大小的欄寬。
fn column_widths(window: &Window) -> [Pixels; 3] {
    if is_narrow(window) {
        [px(126.), px(90.), px(72.)]
    } else {
        [theme::DATE_WIDTH, theme::TYPE_WIDTH, theme::SIZE_WIDTH]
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

/// 可用鍵盤切換的核取方塊。
fn check_box(
    id: &'static str,
    text: &'static str,
    label: &'static str,
    checked: bool,
) -> Stateful<gpui::Div> {
    let (toggled, mark, color) = if checked {
        (Toggled::True, icon::CHECKED, theme::accent())
    } else {
        (Toggled::False, icon::UNCHECKED, theme::label())
    };
    div()
        .id(id)
        .debug_selector(|| id.into())
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(toggled)
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.))
        .h(px(32.))
        .px(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .focus_visible(|style| style.border_color(theme::accent()))
        .child(glyph(mark, color))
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
