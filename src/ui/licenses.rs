//! 授權資訊視窗。全文編譯進執行檔，離線即可閱讀；開啟視窗前不處理內容。

use std::rc::Rc;

use gpui::{
    App, Context, FocusHandle, ListAlignment, ListOffset, ListState, Pixels, Role, Subscription,
    Window, div, list, prelude::*, px, size,
};

use super::{
    browser::Browser,
    open_window_with, theme,
    update::{
        ScrollDown, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop, ScrollUp, button,
        dialog,
    },
};

/// 與更新說明共用捲動按鍵。
const SCROLL_CONTEXT: &str = "ReleaseNotes";
const LINE: Pixels = px(20.);
/// 清單只知道已排版內容的高度，須大於一頁，翻頁才不會提早停下。
const MEASURED_AHEAD: Pixels = px(2400.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Document {
    Project,
    ThirdParty,
}

impl Document {
    pub const ALL: [Self; 2] = [Self::Project, Self::ThirdParty];

    /// 專案根目錄中同名檔案的全文。
    pub fn text(self) -> &'static str {
        match self {
            Self::Project => include_str!("../../LICENSE"),
            Self::ThirdParty => include_str!("../../THIRD-PARTY-NOTICES.md"),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Project => "FolderHelm 授權",
            Self::ThirdParty => "第三方聲明",
        }
    }

    fn button(self) -> &'static str {
        match self {
            Self::Project => "show-project-license",
            Self::ThirdParty => "show-third-party",
        }
    }
}

/// 開啟授權資訊；已開啟則移到最前面。
pub fn open(cx: &mut App) {
    let mut windows = cx.windows().into_iter();
    if let Some(open) = windows.find_map(|window| window.downcast::<LicensesWindow>())
        && open
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let opened = open_window_with(
        "FolderHelm 授權資訊",
        size(px(760.), px(600.)),
        size(px(400.), px(320.)),
        true,
        cx,
        |window, cx| cx.new(|cx| LicensesWindow::new(window, cx)),
    );
    if let Err(error) = opened {
        eprintln!("無法開啟授權資訊：{error:#}");
    }
}

/// 逐行顯示的全文，只排版看得到的部分。
struct Page {
    lines: Rc<[&'static str]>,
    scroll: ListState,
}

impl Page {
    fn new(document: Document) -> Self {
        let lines: Rc<[_]> = document.text().lines().collect();
        Self {
            scroll: ListState::new(lines.len(), ListAlignment::Top, MEASURED_AHEAD),
            lines,
        }
    }
}

pub struct LicensesWindow {
    document: Document,
    pages: [Page; 2],
    text_focus: FocusHandle,
    _closed: Subscription,
}

impl LicensesWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text_focus = cx.focus_handle().tab_stop(true);
        window.focus(&text_focus, cx);
        // 主視窗關閉後不單獨留下，否則程式不會結束，也會擋住更新。
        let this = window.window_handle();
        let closed = cx.on_window_closed(move |cx, _| {
            let main = |window: &gpui::AnyWindowHandle| window.downcast::<Browser>().is_some();
            if !cx.windows().iter().any(main) {
                cx.defer(move |cx| {
                    // 使用者可能已自行關閉。
                    this.update(cx, |_, window, _| window.remove_window()).ok();
                });
            }
        });
        Self {
            document: Document::Project,
            pages: Document::ALL.map(Page::new),
            text_focus,
            _closed: closed,
        }
    }

    pub fn document(&self) -> Document {
        self.document
    }

    fn page(&self) -> &Page {
        &self.pages[self.document as usize]
    }

    fn show(&mut self, document: Document, window: &mut Window, cx: &mut Context<Self>) {
        self.document = document;
        // 切換後可以直接用鍵盤捲動。
        window.focus(&self.text_focus, cx);
        cx.notify();
    }

    fn scroll_by(&self, distance: Pixels, cx: &mut Context<Self>) {
        let scroll = &self.page().scroll;
        // 超出已知高度時清單會直接跳到結尾，因此先限制範圍。
        let current = -scroll.scroll_px_offset_for_scrollbar().y;
        let target = (current + distance)
            .min(scroll.max_offset_for_scrollbar().y)
            .max(px(0.));
        scroll.scroll_by(target - current);
        cx.notify();
    }

    fn page_height(&self) -> Pixels {
        // 留一行重疊，方便接續閱讀。
        (self.page().scroll.viewport_bounds().size.height - LINE).max(LINE)
    }

    fn render_text(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = self.page().lines.clone();
        div()
            .id("license-text")
            .debug_selector(|| "license-text".into())
            .role(Role::Document)
            .aria_label(self.document.label())
            .key_context(SCROLL_CONTEXT)
            .track_focus(&self.text_focus)
            .on_action(cx.listener(|this, _: &ScrollUp, _, cx| this.scroll_by(-LINE * 2., cx)))
            .on_action(cx.listener(|this, _: &ScrollDown, _, cx| this.scroll_by(LINE * 2., cx)))
            .on_action(
                cx.listener(|this, _: &ScrollPageUp, _, cx| {
                    this.scroll_by(-this.page_height(), cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &ScrollPageDown, _, cx| {
                    this.scroll_by(this.page_height(), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ScrollToTop, _, cx| {
                this.page().scroll.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ScrollToBottom, _, cx| {
                this.page().scroll.scroll_to_end();
                cx.notify();
            }))
            .flex_1()
            .min_h(px(60.))
            .py(px(8.))
            .rounded(px(6.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::line())
            .focus(|style| style.border_color(theme::accent()))
            .child(
                list(self.page().scroll.clone(), move |index, _, _| {
                    let line = lines[index];
                    div()
                        .id(index)
                        .debug_selector(move || format!("license-line-{index}"))
                        .role(Role::Label)
                        .aria_value(line)
                        .w_full()
                        .min_h(LINE)
                        .px(px(12.))
                        .child(line)
                        .into_any_element()
                })
                .size_full(),
            )
    }
}

impl Render for LicensesWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dialog("licenses-window", "授權資訊")
            .child(self.render_text(cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .children(Document::ALL.map(|document| {
                        let selected = document == self.document;
                        button(document.button(), document.label(), selected, true).on_click(
                            cx.listener(move |this, _, window, cx| this.show(document, window, cx)),
                        )
                    }))
                    .child(
                        button("close-licenses", "關閉", false, true)
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }
}
