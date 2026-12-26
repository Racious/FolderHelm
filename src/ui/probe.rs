//! `--probe`：平台能力探測視窗。改名只改記憶體，拖出只允許複製樣本檔。

use std::{
    fs,
    path::{Path, PathBuf},
};

use gpui::{
    Context, Entity, ExternalPaths, MouseButton, MouseMoveEvent, Pixels, Role, SharedString, Task,
    Window, div, prelude::*, px,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_SHIFT,
};

use super::{
    text_input::{TextInput, TextInputEvent},
    theme,
};
use crate::{enumerate::ListError, ole_drag, paths};

/// 樣本資料夾必須含這個標記檔，才允許拖出，避免誤拖使用者的檔案。
pub const MARKER: &str = ".folderhelm-probe";
pub const SAMPLE: &str = "probe-sample.txt";
const LOG_LINES: usize = 14;

pub struct Probe {
    folder: PathBuf,
    /// 通過檢查的樣本；`None` 表示檢查中或已停用拖出。
    sample: Option<PathBuf>,
    name: SharedString,
    rename: Entity<TextInput>,
    /// 左鍵在拖出區按下後才為真，避免由別處拖曳經過時誤啟動。
    armed: bool,
    dragging: bool,
    placement: Option<(f32, Pixels)>,
    log: Vec<SharedString>,
}

impl Probe {
    pub fn new(folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rename = cx.new(|cx| TextInput::new("新名稱", "輸入新名稱", cx));
        rename.update(cx, |input, cx| input.set_text("相片 旅.txt", cx));
        window.focus(&gpui::Focusable::focus_handle(rename.read(cx), cx), cx);
        cx.subscribe(&rename, Self::on_rename_event).detach();
        cx.observe_window_bounds(window, |this, window, cx| this.check_scale(window, cx))
            .detach();
        let mut this = Self {
            folder,
            sample: None,
            name: "相片 旅.txt".into(),
            rename,
            armed: false,
            dragging: false,
            placement: None,
            log: Vec::new(),
        };
        this.check_scale(window, cx);
        let verified = this.verify_in_background(cx);
        cx.spawn(async move |this, cx| {
            let result = verified.await;
            this.update(cx, |this, cx| this.apply_verification(result, cx))
                .ok();
        })
        .detach();
        this
    }

    fn verify_in_background(&self, cx: &Context<Self>) -> Task<Result<PathBuf, String>> {
        let folder = self.folder.clone();
        cx.background_spawn(async move { verify_sample(&folder) })
    }

    /// 回傳是否仍可拖出。
    fn apply_verification(
        &mut self,
        result: Result<PathBuf, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        match result {
            Ok(sample) => self.sample = Some(sample),
            Err(reason) => {
                self.sample = None;
                self.record(format!("{reason}，拖出已停用"), cx);
            }
        }
        cx.notify();
        self.sample.is_some()
    }

    pub fn can_drag_out(&self) -> bool {
        self.sample.is_some()
    }

    pub fn last_record(&self) -> Option<SharedString> {
        self.log.last().cloned()
    }

    fn record(&mut self, line: impl Into<SharedString>, cx: &mut Context<Self>) {
        let line = line.into();
        println!("{line}");
        self.log.push(line);
        cx.notify();
    }

    fn check_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = (window.scale_factor(), window.viewport_size().width);
        if self.placement != Some(current) {
            self.placement = Some(current);
            self.record(format!("縮放 {:.2}，邏輯寬度 {}", current.0, current.1), cx);
        }
    }

    fn on_rename_event(
        &mut self,
        input: Entity<TextInput>,
        event: &TextInputEvent,
        cx: &mut Context<Self>,
    ) {
        let input = input.read(cx);
        let line = match event {
            TextInputEvent::Changed => format!(
                "改名欄「{}」，組字中「{}」",
                input.text(),
                input.marked_text().unwrap_or("")
            ),
            TextInputEvent::Submitted => {
                self.name = input.text().clone();
                format!("記憶體中的名稱改為「{}」", self.name)
            }
            TextInputEvent::Cancelled => "取消改名".into(),
        };
        self.record(line, cx);
    }

    fn on_files_dropped(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let intent = match (is_pressed(VK_CONTROL), is_pressed(VK_SHIFT)) {
            (true, true) => "建立捷徑",
            (true, false) => "複製",
            (false, true) => "移動",
            (false, false) => "未指定",
        };
        let gpui = window.modifiers();
        let names: Vec<_> = paths
            .paths()
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy())
            .collect();
        self.record(
            format!(
                "拖入 {} 項 {names:?}，按鍵意圖「{intent}」，GPUI 修飾鍵 ctrl={} shift={}（未更動檔案）",
                names.len(),
                gpui.control,
                gpui.shift
            ),
            cx,
        );
    }

    /// 拖放迴圈會佔住 UI 執行緒並處理訊息，必須等事件處理結束、App 未被借用時才進入。
    fn start_ole_drag(&mut self, _: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.armed || self.dragging || self.sample.is_none() {
            return;
        }
        self.dragging = true;
        let verified = self.verify_in_background(cx);
        cx.spawn(async move |this, cx| {
            // 開啟視窗後樣本可能已被移走或換成連結，每次拖出前都重新檢查。
            let result = verified.await;
            let sample = result.clone().ok();
            let ready = this.update(cx, |this, cx| {
                let ready = this.apply_verification(result, cx);
                // 等待期間若已放開左鍵，系統會立刻在游標處放下，因此不進入拖放迴圈。
                std::mem::take(&mut this.armed) && ready && is_pressed(VK_LBUTTON)
            });
            let Some(sample) = sample.filter(|_| ready.unwrap_or(false)) else {
                this.update(cx, |this, _| this.dragging = false).ok();
                return;
            };
            this.update(cx, |this, cx| this.record("OLE 拖出開始（只允許複製）", cx))
                .ok();
            let outcome = ole_drag::drag_copy_only(&sample);
            let line = match outcome {
                Ok(true) => "OLE 拖出結束：目標端接受複製".to_string(),
                Ok(false) => "OLE 拖出結束：取消或目標端拒絕".to_string(),
                Err(error) => format!("OLE 拖出失敗：{error}"),
            };
            this.update(cx, |this, cx| {
                this.dragging = false;
                this.record(line, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// 標記檔與樣本都必須是本機上的一般檔案，且路徑不經過任何連結。
fn verify_sample(folder: &Path) -> Result<PathBuf, String> {
    for name in [MARKER, SAMPLE] {
        let file = folder.join(name);
        let is_file = paths::check_local(&file)
            .and_then(|()| Ok(fs::symlink_metadata(&file)?.is_file()))
            .or_else(|error| match error {
                ListError::NotFound => Ok(false),
                other => Err(other.to_string()),
            })?;
        if !is_file {
            return Err(format!("資料夾缺少 {name}"));
        }
    }
    Ok(folder.join(SAMPLE))
}

fn is_pressed(key: VIRTUAL_KEY) -> bool {
    // SAFETY: 只讀取目前執行緒的按鍵狀態。
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .role(Role::Group)
                .aria_label(text)
                .flex_1()
                .h(px(90.))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme::accent())
                .bg(theme::surface())
                .child(text)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(18.))
            .bg(theme::page())
            .font_family(theme::FONT)
            .text_size(px(13.))
            .text_color(theme::text())
            .child(format!("改名（只改記憶體）。目前名稱：{}", self.name))
            .child(self.rename.clone())
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .child(
                        panel("drop", "把樣本檔拖到這裡，可按住 Ctrl 或 Shift")
                            .debug_selector(|| "probe-drop".into())
                            .drag_over::<ExternalPaths>(|style, _, _, _| {
                                style.bg(theme::selected())
                            })
                            .on_drop(cx.listener(Self::on_files_dropped)),
                    )
                    .when(self.sample.is_some(), |row| {
                        row.child(
                            panel("ole", "由此拖出樣本檔（Windows OLE，只複製）")
                                .debug_selector(|| "probe-ole".into())
                                .cursor_grab()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, _| this.armed = true),
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, _| this.armed = false),
                                )
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, _| this.armed = false),
                                )
                                .on_mouse_move(cx.listener(|this, event, window, cx| {
                                    let event: &MouseMoveEvent = event;
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        this.start_ole_drag(event, window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_color(theme::muted())
                    .children(self.log.iter().rev().take(LOG_LINES).cloned()),
            )
    }
}
