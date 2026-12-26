//! 以 Windows OLE 把檔案拖出視窗。GPUI 的 Windows 後端尚未實作拖出，
//! 這裡驗證替代做法是否可行，只供探測模式使用。

use std::path::Path;

use windows::{
    Win32::{
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, IDropSource},
        },
        UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
    },
    core::{HSTRING, Result},
};

/// 進入系統拖放迴圈，直到放開或取消。只提供「複製」，目標端無法要求搬移。
///
/// 必須在已初始化 OLE 的 UI 執行緒、滑鼠左鍵按下期間呼叫。
/// 回傳值表示目標端是否接受了複製。
pub fn drag_copy_only(path: &Path) -> Result<bool> {
    let path = HSTRING::from(path);
    // SAFETY: path 在呼叫期間存活；介面指標由 windows crate 管理參考計數。
    let effect: DROPEFFECT = unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&path, None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        SHDoDragDrop(None, &data, None::<&IDropSource>, DROPEFFECT_COPY)?
    };
    Ok(effect != DROPEFFECT_NONE)
}
