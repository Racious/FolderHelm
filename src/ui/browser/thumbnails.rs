//! 把縮圖接到畫面：每次繪製後提出需求，完成時重繪，並釋放不再顯示的貼圖。

use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
};

use gpui::{
    App, Bounds, Context, Corners, Global, Pixels, RenderImage, WeakEntity, Window, canvas, point,
    prelude::*, px, size,
};
use image::{Frame, RgbaImage};

use super::{Browser, Pane, ViewMode};
use crate::{
    cli::Location,
    entry::Entry,
    thumbnail::{
        Failure, Finished, Limits, Loaded, Loader, Place, Source, Stats, System, Usage, Want,
        supports,
    },
};

/// 所有分頁共用的縮圖。
pub struct Thumbnails {
    pub(super) source: Arc<dyn Source>,
    loader: Loader<Arc<RenderImage>>,
    /// 目前有需求的分頁。
    panes: HashMap<u64, WeakEntity<Pane>>,
    /// 這一幀到目前為止畫出的縮圖。
    drawing: Vec<DrawnThumbnail>,
}

impl Global for Thumbnails {}

impl Default for Thumbnails {
    fn default() -> Self {
        Self::new(Arc::new(System::default()), Limits::default())
    }
}

impl Thumbnails {
    /// 以其他來源或容量取代預設值，須在開啟視窗之前設定。
    pub fn new(source: Arc<dyn Source>, limits: Limits) -> Self {
        Self {
            source,
            loader: Loader::new(limits),
            panes: HashMap::new(),
            drawing: Vec::new(),
        }
    }

    pub fn stats(&self) -> Stats {
        self.loader.stats()
    }

    pub fn usage(&self) -> &Usage {
        self.loader.usage()
    }

    fn demand(pane: WeakEntity<Pane>, wants: Vec<Want>, cx: &mut App) {
        let owner = pane.entity_id().as_u64();
        let this = cx.default_global::<Self>();
        if wants.is_empty() {
            if this.panes.remove(&owner).is_none() {
                return;
            }
        } else {
            this.panes.insert(owner, pane);
        }
        this.loader.demand(owner, wants);
        Self::start_jobs(cx);
    }

    /// 分頁放棄所有需求。
    pub(super) fn release(pane: WeakEntity<Pane>, cx: &mut App) {
        Self::demand(pane, Vec::new(), cx);
    }

    fn start_jobs(cx: &mut App) {
        loop {
            let this = cx.global_mut::<Self>();
            let Some(job) = this.loader.next_job() else {
                break;
            };
            let load = this.source.load(job.request);
            let work = cx.background_spawn(async move {
                Ok(match load.await? {
                    Loaded::Unchanged => Finished::Unchanged,
                    Loaded::Image(version, pixels) => {
                        let bytes = pixels.bgra.capacity();
                        Finished::Image(version, render_image(pixels)?, bytes)
                    }
                })
            });
            cx.spawn(async move |cx| {
                let outcome = work.await;
                cx.update(|cx| Self::finish(job.id, outcome, cx));
            })
            .detach();
        }
    }

    fn finish(id: u64, outcome: Result<Finished<Arc<RenderImage>>, Failure>, cx: &mut App) {
        let this = cx.global_mut::<Self>();
        let owners = this.loader.finish(id, outcome);
        let panes: Vec<_> = owners
            .iter()
            .filter_map(|owner| this.panes.get(owner)?.upgrade())
            .collect();
        for pane in panes {
            pane.update(cx, |_, cx| cx.notify());
        }
        Self::start_jobs(cx);
    }
}

pub(super) fn render_image(pixels: crate::thumbnail::Pixels) -> Result<Arc<RenderImage>, Failure> {
    let image =
        RgbaImage::from_raw(pixels.width, pixels.height, pixels.bgra).ok_or(Failure::Invalid)?;
    Ok(Arc::new(RenderImage::new(vec![Frame::new(image)])))
}

/// 一張已畫在畫面上的縮圖。
#[derive(Clone)]
pub struct DrawnThumbnail {
    pub image: Arc<RenderImage>,
    pub bounds: Bounds<Pixels>,
}

/// 視窗持有的貼圖。GPUI 不會自行釋放。
#[derive(Default)]
pub(super) struct Textures {
    drawn: Vec<DrawnThumbnail>,
    peak_bytes: usize,
    released: u64,
}

/// 貼圖的內容大小，不含顯示卡自己的配置單位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureUse {
    pub count: usize,
    pub bytes: usize,
    pub peak_bytes: usize,
    pub released: u64,
}

fn texture_bytes(drawn: &[DrawnThumbnail]) -> usize {
    let bytes = drawn.iter().filter_map(|item| item.image.as_bytes(0));
    bytes.map(<[u8]>::len).sum()
}

impl Browser {
    /// 上一幀畫出的縮圖。
    pub fn drawn_thumbnails(&self) -> &[DrawnThumbnail] {
        &self.textures.drawn
    }

    pub fn texture_use(&self) -> TextureUse {
        TextureUse {
            count: self.textures.drawn.len(),
            bytes: texture_bytes(&self.textures.drawn),
            peak_bytes: self.textures.peak_bytes,
            released: self.textures.released,
        }
    }

    /// 放在整個視窗的最後，此時這一幀的縮圖都已畫出。
    pub(super) fn track_textures(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let browser = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let drawn = mem::take(&mut cx.default_global::<Thumbnails>().drawing);
                let before = browser.update(cx, |this, _| {
                    let bytes = texture_bytes(&drawn);
                    this.textures.peak_bytes = this.textures.peak_bytes.max(bytes);
                    mem::replace(&mut this.textures.drawn, drawn)
                });
                if before.is_empty() {
                    return;
                }
                // 上一幀的畫面仍可能再次呈現，等新的一幀完成後才能釋放。
                window.defer(cx, move |window, cx| {
                    browser.update(cx, |this, _| this.release_textures(before, window));
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn release_textures(&mut self, before: Vec<DrawnThumbnail>, window: &mut Window) {
        let mut kept: HashSet<_> = self
            .textures
            .drawn
            .iter()
            .map(|item| item.image.id)
            .collect();
        for DrawnThumbnail { image, .. } in before {
            if kept.insert(image.id) && window.drop_image(image).is_ok() {
                self.textures.released += 1;
            }
        }
    }
}

/// 一個分頁的縮圖狀態。
pub(super) struct PaneThumbnails {
    enabled: bool,
    /// 目前的內容在這個時間點載入，縮圖不得早於此時核對。
    fresh: u64,
    /// 使用者要求重新整理的時間點，縮圖的內容不得早於此時讀取。
    forced: u64,
}

impl Default for PaneThumbnails {
    fn default() -> Self {
        Self {
            enabled: true,
            fresh: 0,
            forced: 0,
        }
    }
}

impl Pane {
    /// 中圖示以上的檢視是否以縮圖代替圖示。
    pub fn thumbnails(&self) -> bool {
        self.thumbnails.enabled
    }

    pub fn set_thumbnails(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.thumbnails.enabled = enabled;
        if !enabled {
            self.release_thumbnails(cx);
        }
        cx.notify();
    }

    /// 放棄所有需求；再次繪製時才重新提出。
    pub(super) fn release_thumbnails(&mut self, cx: &mut Context<Self>) {
        Thumbnails::release(cx.weak_entity(), cx);
    }

    /// 重新載入後，先前的縮圖要再次核對檔案才能顯示。
    pub(super) fn renew_thumbnails(&mut self, cx: &mut Context<Self>) {
        self.release_thumbnails(cx);
        self.thumbnails.fresh = cx.default_global::<Thumbnails>().loader.stamp();
    }

    /// 不論檔案看來有沒有變動，下次都重讀內容，讀取失敗的也重試。
    pub(super) fn reread_thumbnails(&mut self, cx: &mut Context<Self>) {
        self.thumbnails.forced = cx.default_global::<Thumbnails>().loader.stamp();
    }

    /// 這個項目在目前檢視中的縮圖位置；不顯示縮圖時為 `None`。
    fn thumbnail_place(&self, entry: &Entry, window: &Window) -> Option<Place> {
        let mode = self.mode();
        let shown = self.thumbnails.enabled && mode.index() >= ViewMode::MediumIcons.index();
        let Location::Folder(folder) = self.location() else {
            return None;
        };
        (shown && supports(entry)).then(|| {
            let frame = f32::from(mode.frame()) * window.scale_factor();
            Place::new(&folder.join(entry.relative_path()), frame.round() as u32)
        })
    }

    pub(super) fn thumbnail(
        &self,
        entry: &Entry,
        window: &Window,
        cx: &App,
    ) -> Option<Arc<RenderImage>> {
        let place = self.thumbnail_place(entry, window)?;
        let loader = &cx.try_global::<Thumbnails>()?.loader;
        let PaneThumbnails { fresh, forced, .. } = self.thumbnails;
        loader.image(&place, fresh, forced).cloned()
    }

    /// 清單畫完後，依實際建立的列提出需求；上下各多取一列。
    pub(super) fn track_thumbnails(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let wants = pane.read(cx).thumbnail_wants(window);
                Thumbnails::demand(pane.downgrade(), wants, cx);
            },
        )
        .absolute()
        .size_0()
    }

    fn thumbnail_wants(&self, window: &Window) -> Vec<Want> {
        let Some(layout) = self.drawn_layout() else {
            return Vec::new();
        };
        let items = self.listing().row_count();
        let rows = layout.row_count(items);
        let built = self.built_rows();
        // 清單變短後，沒有任何列時不會更新紀錄。
        let visible = built.start.min(rows)..built.end.min(rows);
        if visible.is_empty() {
            return Vec::new();
        }
        let after = (visible.end < rows).then_some(visible.end);
        let before = visible.start.checked_sub(1);
        let prefetch = after.into_iter().chain(before).map(|row| (row, false));
        visible
            .map(|row| (row, true))
            .chain(prefetch)
            .flat_map(|(row, visible)| layout.items_in(row, items).map(move |item| (item, visible)))
            .filter_map(|(item, visible)| {
                Some(Want {
                    place: self.thumbnail_place(self.listing().entry_at(item)?, window)?,
                    fresh: self.thumbnails.fresh,
                    forced: self.thumbnails.forced,
                    visible,
                })
            })
            .collect()
    }
}

/// 在方框正中央以一個影像像素對一個螢幕像素繪製。
pub(super) fn draw(image: Arc<RenderImage>, frame: Pixels) -> impl IntoElement {
    draw_image(image, size(frame, frame), None)
}

pub(super) fn draw_image(
    image: Arc<RenderImage>,
    frame: gpui::Size<Pixels>,
    preview: Option<(u32, u32)>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let scale = window.scale_factor();
            let pixels = image.size(0);
            let (width, height) = preview
                .map_or((pixels.width.0 as f32, pixels.height.0 as f32), |(w, h)| {
                    (w as f32, h as f32)
                });
            let radius = if preview.is_some() { px(0.) } else { px(5.) };
            let start = |center: Pixels, side: f32| {
                px((f32::from(center) * scale - side / 2.).round() / scale)
            };
            let center = bounds.center();
            let bounds = Bounds::new(
                point(start(center.x, width), start(center.y, height)),
                size(px(width / scale), px(height / scale)),
            );
            let radius = radius.min(bounds.size.width.min(bounds.size.height) / 2.);
            let corners = Corners::all(radius);
            let painted = window.paint_image(bounds, bounds, corners, image.clone(), 0, false);
            if painted.is_ok() {
                let drawn = DrawnThumbnail { image, bounds };
                cx.default_global::<Thumbnails>().drawing.push(drawn);
            }
        },
    )
    .w(frame.width)
    .h(frame.height)
}
