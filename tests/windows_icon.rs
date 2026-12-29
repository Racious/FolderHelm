//! 執行檔內的圖示必須與 `assets/icon/FolderHelm.ico` 完全相同。

use std::path::Path;

use windows::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{
            FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE,
            LoadLibraryExW, LoadResource, LockResource, SizeofResource,
        },
        UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_ICON},
    },
    core::{HSTRING, PCWSTR},
};

const ICON: &[u8] = include_bytes!("../assets/icon/FolderHelm.ico");
const SIDES: [usize; 17] = [
    16, 20, 24, 28, 32, 36, 40, 44, 48, 56, 60, 64, 72, 80, 96, 128, 256,
];

fn resource(module: HMODULE, kind: PCWSTR, id: u16) -> Vec<u8> {
    unsafe {
        let found = FindResourceW(Some(module), PCWSTR(id as _), kind);
        assert!(!found.is_invalid(), "沒有編號 {id} 的資源");
        let size = SizeofResource(Some(module), found) as usize;
        let data = LockResource(LoadResource(Some(module), found).unwrap());
        assert!(!data.is_null() && size > 0);
        std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec()
    }
}

fn number(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rev()
        .fold(0, |value, byte| value << 8 | usize::from(*byte))
}

fn side(byte: u8) -> usize {
    if byte == 0 { 256 } else { byte.into() }
}

#[test]
fn the_program_contains_every_size() {
    let program = Path::new(env!("CARGO_BIN_EXE_folderhelm"));
    let flags = LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE;
    let module = unsafe { LoadLibraryExW(&HSTRING::from(program), None, flags) }.unwrap();
    // GPUI 與視窗圖示都讀取編號 1。
    let group = resource(module, RT_GROUP_ICON, 1);
    assert_eq!(group[..6], ICON[..6]);
    assert_eq!(number(&ICON[4..6]), SIDES.len());
    assert_eq!(group.len(), 6 + SIDES.len() * 14);
    for (index, expected) in SIDES.into_iter().enumerate() {
        // 兩種目錄的前 12 個位元組相同，最後分別是檔案位置與資源編號。
        let source = &ICON[6 + index * 16..][..16];
        let entry = &group[6 + index * 14..][..14];
        assert_eq!(entry[..12], source[..12], "{expected}");
        assert_eq!((side(entry[0]), side(entry[1])), (expected, expected));
        let start = number(&source[12..]);
        let frame = resource(module, RT_ICON, number(&entry[12..]) as u16);
        assert_eq!(frame, ICON[start..][..number(&source[8..12])], "{expected}");
        assert!(frame.starts_with(b"\x89PNG"));
        let pixels = |at: usize| u32::from_be_bytes(frame[at..at + 4].try_into().unwrap()) as usize;
        assert_eq!((pixels(16), pixels(20)), (expected, expected));
    }
    unsafe { FreeLibrary(module) }.unwrap();
}
