//! 「靜水」配色與共用尺寸。

use gpui::{Hsla, Pixels, px, rgb};

pub const FONT: &str = "Microsoft JhengHei UI";
pub const ICON_FONT: &str = "Segoe MDL2 Assets";

pub const ROW_HEIGHT: Pixels = px(32.);
/// 搜尋結果的列高，容納名稱與所在位置兩行。
pub const RESULT_HEIGHT: Pixels = px(46.);
pub const DATE_WIDTH: Pixels = px(150.);
pub const TYPE_WIDTH: Pixels = px(130.);
pub const SIZE_WIDTH: Pixels = px(96.);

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
}
