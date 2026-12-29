//! 「靜水」配色與共用尺寸。

use gpui::{Hsla, Pixels, px, rgb};

pub const FONT: &str = "Microsoft JhengHei UI";
pub const ICON_FONT: &str = "Segoe MDL2 Assets";

pub const SCROLLBAR_WIDTH: Pixels = px(12.);
pub const ROW_HEIGHT: Pixels = px(36.);
/// 搜尋結果的列高，容納名稱與所在位置兩行。
pub const RESULT_HEIGHT: Pixels = px(46.);
pub const DATE_WIDTH: Pixels = px(165.);
pub const TYPE_WIDTH: Pixels = px(113.);
pub const SIZE_WIDTH: Pixels = px(90.);

pub mod icon {
    pub const BACK: &str = "\u{E72B}";
    pub const FORWARD: &str = "\u{E72A}";
    pub const UP: &str = "\u{E74A}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const SEARCH: &str = "\u{E721}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const EDIT: &str = "\u{E70F}";
    pub const ADD: &str = "\u{E710}";
    pub const CLOSE: &str = "\u{E711}";
    pub const UNCHECKED: &str = "\u{E739}";
    pub const CHECKED: &str = "\u{E73A}";
    pub const FILE: &str = "\u{E7C3}";
    pub const DRIVE: &str = "\u{EDA2}";
    pub const DOWN: &str = "\u{E74B}";
    pub const EXPAND: &str = "\u{E70D}";
    pub const REMOVE: &str = "\u{E738}";
    pub const DESKTOP: &str = "\u{E7F4}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const DOCUMENT: &str = "\u{E8A5}";
    pub const PICTURES: &str = "\u{E8B9}";
    pub const MUSIC: &str = "\u{E8D6}";
    pub const VIDEO: &str = "\u{E714}";
}

macro_rules! colors {
    ($($name:ident = $value:literal;)*) => {
        $(pub fn $name() -> Hsla { rgb($value).into() })*
    };
}

colors! {
    page = 0xe9eff2;
    surface = 0xfbfcfd;
    field = 0xeef2f5;
    line = 0xdde5ea;
    text = 0x1b2a32;
    muted = 0x405660;
    label = 0x4f6570;
    accent = 0x0b5f80;
    selected = 0xd5e3ea;
    hover = 0xeef4f7;
    folder_fill = 0xffd98a;
    folder_line = 0xa86a00;
    file_line = 0x4a6470;
    thumb = 0xa9bbc4;
    image_line = 0x217f9d;
    image_fill = 0xe0f3ff;
    text_line = 0x5470a8;
    text_fill = 0xedf2ff;
    sheet_line = 0x268468;
    sheet_fill = 0xd7f4e7;
    pdf_line = 0xbf5353;
    pdf_fill = 0xffebeb;
    archive_line = 0xac6e28;
    archive_fill = 0xffefc4;
    script_line = 0x6b5aa0;
    script_fill = 0xf0ecff;
}
