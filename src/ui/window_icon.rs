//! 視窗的大小圖示。
//!
//! GPUI 只在視窗類別設定一張圖示，標題列等較小的位置由系統縮放，換到不同縮放比例的螢幕也不更新。
//! 這裡依視窗目前的 DPI，從執行檔的多尺寸圖示分別取出大小兩張。

use std::{cell::RefCell, collections::HashMap};

use gpui::{App, Entity, Window};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                EnumThreadWindows, GetClassNameW, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON,
                LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_GETICON,
                WM_SETICON,
            },
        },
    },
    core::{BOOL, PCWSTR},
};

/// `assets/icon/FolderHelm.rc` 中的編號；GPUI 也讀取這一個。
const ICON_ID: u16 = 1;
/// GPUI 的視窗類別。
const WINDOW_CLASS: &str = "Zed::Window";

thread_local! {
    /// 依邊長保存已載入的圖示。所有視窗共用並保留到程式結束，因此視窗不會用到已釋放的圖示；
    /// 數量只隨遇過的縮放比例增加。
    static ICONS: RefCell<HashMap<i32, Option<HICON>>> = RefCell::default();
}

/// 視窗移到縮放比例不同的螢幕時，換成對應大小的圖示。
pub(super) fn follow_scale<V: 'static>(view: &Entity<V>, window: &mut Window, cx: &mut App) {
    let mut scale = window.scale_factor();
    view.update(cx, |_, cx| {
        cx.observe_window_bounds(window, move |_, window, _| {
            if scale != window.scale_factor() {
                scale = window.scale_factor();
                apply();
            }
        })
        .detach();
    });
}

/// 設定目前執行緒上所有 GPUI 視窗的圖示；重複呼叫沒有影響。
pub(super) fn apply() {
    unsafe extern "system" fn visit(window: HWND, _: LPARAM) -> BOOL {
        let mut name = [0; 32];
        let length = unsafe { GetClassNameW(window, &mut name) } as usize;
        if String::from_utf16_lossy(&name[..length]) == WINDOW_CLASS {
            let dpi = unsafe { GetDpiForWindow(window) };
            for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
                set(window, kind, unsafe { GetSystemMetricsForDpi(metric, dpi) });
            }
        }
        true.into()
    }
    // 沒有視窗時傳回失敗，不需處理。
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(visit), LPARAM(0)) };
}

/// 載入失敗時不更動，視窗沿用類別的圖示。
fn set(window: HWND, kind: u32, side: i32) {
    let Some(icon) = icon(side) else { return };
    let (kind, icon) = (WPARAM(kind as usize), LPARAM(icon.0 as isize));
    unsafe {
        if SendMessageW(window, WM_GETICON, Some(kind), None).0 != icon.0 {
            SendMessageW(window, WM_SETICON, Some(kind), Some(icon));
        }
    }
}

fn icon(side: i32) -> Option<HICON> {
    ICONS.with_borrow_mut(|icons| *icons.entry(side).or_insert_with(|| load(side)))
}

/// 不使用 `LR_SHARED`：共用的圖示只依編號快取，會拿到 GPUI 先載入的另一種尺寸。
fn load(side: i32) -> Option<HICON> {
    // 尺寸為 0 時系統會改用圖示原本的大小。
    if side <= 0 {
        return None;
    }
    let handle = unsafe {
        LoadImageW(
            Some(GetModuleHandleW(None).ok()?.into()),
            PCWSTR(ICON_ID as _),
            IMAGE_ICON,
            side,
            side,
            LR_DEFAULTCOLOR,
        )
    };
    handle.ok().map(|handle| HICON(handle.0))
}
