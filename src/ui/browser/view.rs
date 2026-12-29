//! 六種檢視的尺寸與格狀排列的位置計算。只有數值運算，不接觸畫面與檔案。
//! 所有檢視共用清單原本的順序，位置一律由 0 開始。

use std::ops::Range;

use gpui::{Pixels, Size, px, size};

use crate::ui::theme;

/// 同一列中，格子之間的距離。
const COLUMN_GAP: Pixels = px(8.);
/// 十萬列的捲動距離有浮點誤差，超出界線不到半個像素不算看得見。
const EDGE: Pixels = px(0.5);
/// 搜尋結果多一行顯示所在位置。
const PLACE_HEIGHT: Pixels = px(16.);

/// 由小到大排列，順序即為按鈕、滑桿與 Ctrl+滾輪的順序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Details,
    List,
    SmallIcons,
    MediumIcons,
    LargeIcons,
    ExtraLargeIcons,
}

impl ViewMode {
    pub const ALL: [Self; 6] = [
        Self::Details,
        Self::List,
        Self::SmallIcons,
        Self::MediumIcons,
        Self::LargeIcons,
        Self::ExtraLargeIcons,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Details => "詳細資料",
            Self::List => "清單",
            Self::SmallIcons => "小圖示",
            Self::MediumIcons => "中圖示",
            Self::LargeIcons => "大圖示",
            Self::ExtraLargeIcons => "特大圖示",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    /// 往大或往小移動，到兩端停止。
    pub fn stepped(self, steps: isize) -> Self {
        let last = Self::ALL.len() - 1;
        Self::ALL[self.index().saturating_add_signed(steps).min(last)]
    }

    /// 圖示框的邊長。
    pub fn frame(self) -> Pixels {
        px([20., 18., 25., 64., 128., 192.][self.index()])
    }

    /// 內建圖示的邊長。框再大也不超過 96，與樣稿相同。
    pub(super) fn icon(self) -> Pixels {
        self.frame().min(px(96.))
    }

    /// 圖示在上、名稱在下。
    pub(super) fn is_stacked(self) -> bool {
        self.index() >= Self::MediumIcons.index()
    }

    /// 多欄檢視每格的最小寬度；`None` 為單欄。
    fn min_cell_width(self) -> Option<Pixels> {
        match self {
            Self::Details | Self::List => None,
            Self::SmallIcons => Some(px(205.)),
            Self::MediumIcons => Some(px(116.)),
            Self::LargeIcons => Some(px(181.)),
            Self::ExtraLargeIcons => Some(px(262.)),
        }
    }

    /// 內容與清單左右邊緣的距離。
    pub(super) fn padding(self) -> Pixels {
        match self {
            Self::Details => px(12.),
            Self::List | Self::SmallIcons => px(15.),
            _ => px(18.),
        }
    }

    /// 第一列上方的留白。
    pub(super) fn top_padding(self) -> Pixels {
        match self {
            Self::Details => px(0.),
            Self::List | Self::SmallIcons => px(9.),
            _ => px(16.),
        }
    }
}

/// 某個寬度下的排列方式。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub mode: ViewMode,
    pub columns: usize,
    pub cell: Size<Pixels>,
    /// 相鄰兩列頂端的距離。
    pub stride: Pixels,
}

impl Layout {
    /// `width` 為整個清單區的寬度，包含左右留白與捲軸。
    pub fn new(mode: ViewMode, width: Pixels, searching: bool) -> Self {
        let content = (width - mode.padding() * 2. - theme::SCROLLBAR_WIDTH).max(px(1.));
        let columns = mode.min_cell_width().map_or(1, |min| {
            (((content + COLUMN_GAP) / (min + COLUMN_GAP)) as usize).max(1)
        });
        let gaps = COLUMN_GAP * (columns - 1) as f32;
        let (height, row_gap) = match mode {
            ViewMode::Details if searching => (theme::RESULT_HEIGHT, px(0.)),
            ViewMode::Details => (theme::ROW_HEIGHT, px(0.)),
            _ => {
                let place = if searching { PLACE_HEIGHT } else { px(0.) };
                match mode {
                    ViewMode::List => (px(28.) + place, px(2.)),
                    ViewMode::SmallIcons => (px(35.) + place, px(2.)),
                    // 上下留白與框線 22、圖示與名稱的距離 8、名稱 20。
                    _ => (mode.frame() + px(50.) + place, px(8.)),
                }
            }
        };
        Self {
            mode,
            columns,
            cell: size((content - gaps) / columns as f32, height),
            stride: height + row_gap,
        }
    }

    pub(super) fn column_gap(&self) -> Pixels {
        COLUMN_GAP
    }

    pub fn row_count(&self, items: usize) -> usize {
        items.div_ceil(self.columns)
    }

    /// 項目所在的列與欄。
    pub fn position(&self, item: usize) -> (usize, usize) {
        (item / self.columns, item % self.columns)
    }

    /// 某一列包含的項目；最後一列可能不滿。
    pub fn items_in(&self, row: usize, items: usize) -> Range<usize> {
        let start = (row * self.columns).min(items);
        start..(start + self.columns).min(items)
    }

    /// 沒有捲動時，格子頂端與清單頂端的距離。
    fn cell_top(&self, item: usize) -> Pixels {
        self.mode.top_padding() + self.stride * self.position(item).0 as f32
    }

    /// 捲動 `scrolled` 之後，格子頂端與畫面頂端的距離；負值表示已超出頂端。
    pub fn distance(&self, item: usize, scrolled: Pixels) -> Pixels {
        self.cell_top(item) - scrolled
    }

    /// 捲動 `scrolled` 之後，最上方看得見格子的列。上方留白與列間空隙不算。
    pub fn first_row(&self, scrolled: Pixels) -> usize {
        let hidden = scrolled + EDGE - self.mode.top_padding() - self.cell.height;
        if hidden < px(0.) {
            0
        } else {
            (hidden / self.stride) as usize + 1
        }
    }

    /// 格子是否有任何部分在高度為 `height` 的畫面內。
    pub fn shows(&self, item: usize, scrolled: Pixels, height: Pixels) -> bool {
        let top = self.distance(item, scrolled);
        top < height - EDGE && top + self.cell.height > EDGE
    }

    /// 換成這個排列後的捲動距離，讓格子與畫面頂端維持原本的距離。
    pub fn scroll_keeping(&self, item: usize, distance: Pixels) -> Pixels {
        (self.cell_top(item) - distance).max(px(0.))
    }

    /// 讓項目所在的列成為最上方那一列的捲動距離。
    pub fn scroll_to_first(&self, item: usize) -> Pixels {
        if self.position(item).0 == 0 {
            px(0.)
        } else {
            self.cell_top(item)
        }
    }
}

/// 由 `from` 移動 `delta` 個項目，超出時停在第一個或最後一個。
pub fn moved(from: Option<usize>, delta: isize, items: usize) -> Option<usize> {
    let last = items.checked_sub(1)?;
    Some(match from {
        Some(item) => item.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    })
}
