//! 內建圖示。以簡單的方塊與線條繪製，放大後仍然清晰，也不需要圖檔。

use gpui::{
    BorderStyle, Bounds, Hsla, PathBuilder, Pixels, Point, Window, bounds, canvas, div, point,
    prelude::*, px, quad, size,
};

use super::ViewMode;
use crate::{
    entry::{Entry, EntryKind},
    open::Risk,
    ui::theme,
};

/// 圖形座標的邊長，繪製時再依實際大小縮放。
const SIDE: f32 = 24.;

struct Pen<'a> {
    origin: Point<Pixels>,
    unit: f32,
    line: Pixels,
    color: Hsla,
    window: &'a mut Window,
}

impl Pen<'_> {
    fn at(&self, (x, y): (f32, f32)) -> Point<Pixels> {
        self.origin + point(px(x * self.unit), px(y * self.unit))
    }

    fn area(&self, [x, y, width, height]: [f32; 4]) -> Bounds<Pixels> {
        bounds(
            self.at((x, y)),
            size(px(width * self.unit), px(height * self.unit)),
        )
    }

    /// 圓角外框；`fill` 為內部的顏色。
    fn frame(&mut self, area: [f32; 4], radius: f32, fill: Hsla) {
        let frame = quad(
            self.area(area),
            px(radius * self.unit),
            fill,
            self.line,
            self.color,
            BorderStyle::default(),
        );
        self.window.paint_quad(frame);
    }

    /// 以線條顏色填滿的方塊。
    fn block(&mut self, area: [f32; 4], radius: f32) {
        let block = gpui::fill(self.area(area), self.color).corner_radii(px(radius * self.unit));
        self.window.paint_quad(block);
    }

    fn stroke(&mut self, points: &[(f32, f32)], closed: bool) {
        self.path(PathBuilder::stroke(self.line), points, closed, self.color);
    }

    fn polygon(&mut self, points: &[(f32, f32)], fill: Hsla) {
        self.path(PathBuilder::fill(), points, true, fill);
    }

    fn path(&mut self, mut path: PathBuilder, points: &[(f32, f32)], closed: bool, color: Hsla) {
        let points: Vec<_> = points.iter().map(|&at| self.at(at)).collect();
        path.add_polygon(&points, closed);
        // 只有大小為零時才會失敗，此時本來就沒有東西可畫。
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }
}

/// `weight` 為線條粗細，以圖形座標計算。
fn drawing(side: Pixels, color: Hsla, weight: f32, draw: impl Fn(&mut Pen) + 'static) -> gpui::Div {
    div().flex_shrink_0().size(side).child(
        canvas(
            |_, _, _| {},
            move |area, _, window, _| {
                let unit = f32::from(area.size.width) / SIDE;
                draw(&mut Pen {
                    origin: area.origin,
                    unit,
                    line: px((weight * unit).max(1.)),
                    color,
                    window,
                })
            },
        )
        .size_full(),
    )
}

/// 名稱左側的羅盤。
pub(super) fn compass() -> gpui::Div {
    drawing(px(25.), theme::accent(), 1.7, |pen| {
        let color = pen.color;
        pen.frame([2., 2., 20., 20.], 10., gpui::transparent_black());
        pen.polygon(&[(16.6, 7.4), (13.6, 13.6), (10.4, 10.4)], color);
        pen.stroke(
            &[(16.6, 7.4), (13.6, 13.6), (7.4, 16.6), (10.4, 10.4)],
            true,
        );
    })
}

/// 檢視按鈕上的圖示。
pub(super) fn mode_icon(mode: ViewMode, color: Hsla) -> gpui::Div {
    let clear = gpui::transparent_black();
    drawing(px(17.), color, 1.7, move |pen| match mode {
        ViewMode::Details => {
            pen.frame([2., 3., 20., 18.], 2., clear);
            pen.stroke(&[(2., 9.), (22., 9.)], false);
            pen.stroke(&[(2., 15.), (22., 15.)], false);
            pen.stroke(&[(15., 3.), (15., 21.)], false);
        }
        ViewMode::List => {
            for y in [5., 11., 17.] {
                pen.block([2., y, 2.5, 2.5], 1.);
                pen.block([8., y + 0.4, 14., 1.7], 0.5);
            }
        }
        ViewMode::SmallIcons => {
            pen.frame([2., 3., 20., 18.], 2., clear);
            pen.stroke(&[(12., 3.), (12., 21.)], false);
        }
        ViewMode::MediumIcons => {
            for (x, y) in (0..9).map(|index| ((index % 3) as f32, (index / 3) as f32)) {
                pen.block([2. + x * 7.5, 2. + y * 7.5, 5., 5.], 1.);
            }
        }
        ViewMode::LargeIcons => {
            for (x, y) in [(2., 2.), (13., 2.), (2., 13.), (13., 13.)] {
                pen.frame([x, y, 9., 9.], 1.5, clear);
            }
        }
        ViewMode::ExtraLargeIcons => pen.frame([3., 3., 18., 18.], 2., clear),
    })
}

/// 清單中的檔案種類，只依項目類型與副檔名分辨，不讀取內容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIcon {
    Folder,
    Image,
    Text,
    Sheet,
    Pdf,
    Archive,
    Program,
    Script,
    Shortcut,
    Unknown,
}

const IMAGES: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "dib", "webp", "tif", "tiff", "ico", "cur",
    "svg", "heic", "heif", "avif", "jxl", "psd", "raw", "dng", "cr2", "cr3", "nef", "arw", "orf",
    "rw2",
];
const TEXTS: &[&str] = &[
    "txt", "md", "markdown", "log", "rtf", "doc", "docx", "docm", "dot", "dotx", "odt", "pages",
    "tex", "json", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf", "htm", "html", "css", "srt",
];
const SHEETS: &[&str] = &[
    "xls", "xlsx", "xlsm", "xlsb", "xlt", "xltx", "xltm", "ods", "csv", "tsv", "numbers",
];
const ARCHIVES: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz", "xz", "txz", "zst", "lz", "lz4", "lzh",
    "cab", "iso", "img",
];

impl FileIcon {
    pub fn of(entry: &Entry) -> Self {
        match entry.kind {
            EntryKind::Folder | EntryKind::FolderLink => return Self::Folder,
            EntryKind::FileLink => return Self::Shortcut,
            EntryKind::File => {}
        }
        // 與開檔前的詢問共用同一份分類；這裡不查詢系統。
        match Risk::of(&entry.file_name, |_| false) {
            Some(Risk::Program | Risk::Installer) => return Self::Program,
            Some(Risk::Script) => return Self::Script,
            Some(Risk::Shortcut) => return Self::Shortcut,
            _ => {}
        }
        let (_, extension) = entry.type_key();
        let is = |list: &[&str]| list.contains(&extension);
        if is(IMAGES) {
            Self::Image
        } else if is(TEXTS) {
            Self::Text
        } else if is(SHEETS) {
            Self::Sheet
        } else if extension == "pdf" {
            Self::Pdf
        } else if is(ARCHIVES) {
            Self::Archive
        } else {
            Self::Unknown
        }
    }

    /// 線條與底色。
    fn colors(self) -> (Hsla, Hsla) {
        match self {
            Self::Folder => (theme::folder_line(), theme::folder_fill()),
            Self::Image => (theme::image_line(), theme::image_fill()),
            Self::Text => (theme::text_line(), theme::text_fill()),
            Self::Sheet => (theme::sheet_line(), theme::sheet_fill()),
            Self::Pdf => (theme::pdf_line(), theme::pdf_fill()),
            Self::Archive => (theme::archive_line(), theme::archive_fill()),
            Self::Script => (theme::script_line(), theme::script_fill()),
            Self::Program | Self::Shortcut => (theme::accent(), theme::selected()),
            Self::Unknown => (theme::file_line(), theme::surface()),
        }
    }

    pub(super) fn draw(self, side: Pixels) -> gpui::Div {
        let (line, fill) = self.colors();
        drawing(side, line, 1.3, move |pen| match self {
            Self::Folder => {
                pen.frame([2., 4., 10., 8.], 2., fill);
                pen.frame([2., 7., 20., 13.], 2., fill);
            }
            Self::Image => {
                pen.frame([2., 4., 20., 16.], 2., fill);
                pen.block([5.5, 7., 3.4, 3.4], 1.7);
                pen.stroke(
                    &[
                        (3.5, 18.),
                        (9.5, 12.),
                        (13., 15.5),
                        (16., 12.5),
                        (20.5, 17.),
                    ],
                    false,
                );
            }
            Self::Program => {
                pen.frame([2., 4., 20., 16.], 2., fill);
                pen.block([2., 4., 20., 4.], 1.);
                pen.block([5., 11., 6., 6.], 1.);
                pen.stroke(&[(13.5, 12.), (19., 12.)], false);
                pen.stroke(&[(13.5, 16.), (17., 16.)], false);
            }
            Self::Shortcut => {
                pen.frame([3., 3., 18., 18.], 2.5, fill);
                pen.stroke(&[(7.5, 16.5), (16., 8.)], false);
                pen.stroke(&[(9.5, 8.), (16., 8.), (16., 14.5)], false);
            }
            Self::Text => {
                page(pen, fill);
                for (y, right) in [(11.5, 16.5), (15., 16.5), (18.5, 13.)] {
                    pen.stroke(&[(7.5, y), (right, y)], false);
                }
            }
            Self::Sheet => {
                page(pen, fill);
                pen.frame([7.5, 11., 9., 8.], 0., gpui::transparent_black());
                pen.stroke(&[(12., 11.), (12., 19.)], false);
                pen.stroke(&[(7.5, 15.), (16.5, 15.)], false);
            }
            Self::Pdf => {
                page(pen, fill);
                pen.block([2.5, 12., 14., 7.], 1.);
            }
            Self::Archive => {
                page(pen, fill);
                for (x, y) in [(8., 4.), (10., 6.5), (8., 9.), (10., 11.5)] {
                    pen.block([x, y, 2., 1.8], 0.3);
                }
                pen.frame([8., 14.5, 4., 4.5], 0.8, gpui::transparent_black());
            }
            Self::Script => {
                page(pen, fill);
                pen.stroke(&[(7.5, 11.5), (10.5, 14.5), (7.5, 17.5)], false);
                pen.stroke(&[(12.5, 18.), (16.5, 18.)], false);
            }
            Self::Unknown => page(pen, fill),
        })
    }
}

/// 右上角摺起的紙張。
fn page(pen: &mut Pen, fill: Hsla) {
    let sheet = [(4., 2.), (14., 2.), (20., 8.), (20., 22.), (4., 22.)];
    pen.polygon(&sheet, fill);
    pen.stroke(&sheet, true);
    pen.stroke(&[(14., 2.), (14., 8.), (20., 8.)], false);
}
