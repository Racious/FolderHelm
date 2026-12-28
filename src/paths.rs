//! 路徑輸入的整理、本機磁碟判斷，以及側邊欄的位置。

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
};

use windows::{
    Win32::{
        Storage::FileSystem::{
            GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, QueryDosDeviceW,
        },
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
        },
    },
    core::{GUID, HSTRING},
};

use crate::enumerate::ListError;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    pub folders: Vec<Place>,
    pub drives: Vec<Place>,
}

/// 把使用者輸入轉成絕對路徑：去掉外層引號與空白，`C:` 視為磁碟根目錄。
pub fn parse_input(input: &OsStr) -> io::Result<PathBuf> {
    let wide: Vec<u16> = input
        .encode_wide()
        .filter(|&unit| unit != u16::from(b'"'))
        .collect();
    let blank = |unit: &u16| matches!(*unit, 0x20 | 0x09 | 0x0a | 0x0d);
    let start = wide
        .iter()
        .position(|unit| !blank(unit))
        .unwrap_or(wide.len());
    let end = wide
        .iter()
        .rposition(|unit| !blank(unit))
        .map_or(start, |last| last + 1);
    let mut text = OsString::from_wide(&wide[start..end]);
    if text.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "路徑是空的"));
    }
    let is_bare_drive = matches!(&wide[start..end], [letter, colon]
        if *colon == u16::from(b':') && u8::try_from(*letter).is_ok_and(|b| b.is_ascii_alphabetic()));
    if is_bare_drive {
        text.push("\\");
    }
    std::path::absolute(PathBuf::from(text))
}

/// 把相對於 `base` 的輸入轉成絕對路徑，整理方式與 [`parse_input`] 相同。
///
/// `base` 原樣保留。整條一起整理會去掉其中資料夾名稱結尾的句點，換成另一個資料夾。
pub fn parse_relative(base: &Path, input: &OsStr) -> io::Result<PathBuf> {
    let mut base = base.to_path_buf();
    let mut typed = PathBuf::new();
    for component in Path::new(input).components() {
        match component {
            Component::ParentDir => {
                if !typed.pop() {
                    base.pop();
                }
            }
            // 追加像 `C:` 的名稱會取代整條路徑。
            Component::Normal(name) if name.as_encoded_bytes().contains(&b':') => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "名稱不能包含冒號",
                ));
            }
            Component::Normal(name) => typed.push(name),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    // 只借用磁碟根目錄來整理輸入的部分，不讀取磁碟。
    let root = Path::new("C:\\");
    let parsed = parse_input(root.join(typed).as_os_str())?;
    match parsed.strip_prefix(root) {
        Ok(typed) => {
            base.extend(typed.components());
            Ok(base)
        }
        // 裝置名稱會被轉成其他位置，由開啟前的檢查拒絕。
        Err(_) => Ok(parsed),
    }
}

/// 轉成 `\\?\` 完整格式，讓系統照原樣使用每個名稱。只看文字，不讀取磁碟。
///
/// 一般格式會去掉名稱結尾的句點與空白，因而開啟相鄰的另一個資料夾。
/// 不是由磁碟根目錄開始，或含有上層符號、不能用於名稱的字元時一律拒絕，不猜測它的意思。
pub fn exact(path: &Path) -> Result<PathBuf, ListError> {
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(ListError::NotLocal);
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(ListError::NotLocal);
    };
    let mut result = OsString::from(format!("\\\\?\\{}:", letter as char));
    let mut is_root = true;
    for component in components {
        // 完整格式不把「/」當成分隔符號，但之後組路徑時會，因此同樣拒絕。
        let name = match component {
            Component::Normal(name)
                if !name
                    .as_encoded_bytes()
                    .iter()
                    .any(|byte| b":/".contains(byte)) =>
            {
                name
            }
            _ => return Err(ListError::NotFound),
        };
        result.push("\\");
        result.push(name);
        is_root = false;
    }
    if is_root {
        result.push("\\");
    }
    Ok(result.into())
}

/// 確認整條路徑都留在本機，必須在開啟路徑之前呼叫。檢查與開啟須使用同一個路徑值。
///
/// 由磁碟根目錄往下逐層檢查，每層只看該項目本身、不跟隨。遇到連結或掛接點
/// 一律拒絕，因為不連線就無法確認它的去向。會讀取磁碟，不可在 UI 執行緒呼叫。
pub fn check_local(path: &Path) -> Result<(), ListError> {
    check_local_with(path, is_local_drive, |step| {
        Ok(fs::symlink_metadata(step)?.file_type().is_symlink())
    })
}

/// `check_local` 的判斷流程；磁碟與檔案系統的查詢由外部提供，方便模擬。
pub fn check_local_with(
    path: &Path,
    is_local_drive: impl FnOnce(u8) -> bool,
    mut is_redirect: impl FnMut(&Path) -> io::Result<bool>,
) -> Result<(), ListError> {
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(ListError::NotLocal);
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return Err(ListError::NotLocal);
    };
    if !is_local_drive(letter) {
        return Err(ListError::NotLocal);
    }
    let mut step = PathBuf::from(prefix.as_os_str());
    step.push("\\");
    for component in components {
        // 冒號不能用於名稱；放行會讓 `push` 改以另一個磁碟代號為起點。
        let name = match component {
            Component::Normal(name) if !name.as_encoded_bytes().contains(&b':') => name,
            _ => return Err(ListError::NotFound),
        };
        step.push(name);
        if is_redirect(&step)? {
            return Err(ListError::Redirected);
        }
    }
    Ok(())
}

/// 只看磁碟代號的類型，不連線，也不檢查路徑中的連結。
pub fn is_local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => is_local_drive(letter),
        _ => false,
    }
}

fn is_local_drive(letter: u8) -> bool {
    dos_device(letter).is_some_and(|device| is_local_device(&device, || drive_type(letter)))
}

/// 以 `subst` 指向其他路徑的磁碟代號（`\??\` 開頭）可能通往任何位置，視為非本機。
pub fn is_local_device(device: &str, drive_type: impl FnOnce() -> u32) -> bool {
    device.starts_with("\\Device\\")
        && matches!(
            drive_type(),
            DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_CDROM | DRIVE_RAMDISK
        )
}

/// 磁碟代號對應的系統裝置名稱。只查對應表，不接觸裝置。
fn dos_device(letter: u8) -> Option<String> {
    let name = HSTRING::from(format!("{}:", letter as char));
    let mut buffer = [0u16; 1024];
    // SAFETY: name 以 NUL 結尾且在呼叫期間存活，緩衝區長度由 slice 帶入。
    if unsafe { QueryDosDeviceW(&name, Some(&mut buffer)) } == 0 {
        return None;
    }
    let length = buffer.iter().position(|&unit| unit == 0)?;
    Some(String::from_utf16_lossy(&buffer[..length]))
}

fn drive_type(letter: u8) -> u32 {
    let root = HSTRING::from(format!("{}:\\", letter as char));
    // SAFETY: root 是以 NUL 結尾的有效字串，且在呼叫期間存活。
    unsafe { GetDriveTypeW(&root) }
}

pub fn load_places() -> Places {
    let folders = [
        ("桌面", FOLDERID_Desktop),
        ("下載", FOLDERID_Downloads),
        ("文件", FOLDERID_Documents),
        ("圖片", FOLDERID_Pictures),
        ("音樂", FOLDERID_Music),
        ("影片", FOLDERID_Videos),
    ]
    .into_iter()
    .filter_map(|(label, id)| {
        let path = known_folder(&id).filter(|path| is_local(path))?;
        Some(Place {
            label: label.into(),
            path,
        })
    })
    .collect();

    // SAFETY: 無參數，只回傳磁碟代號的位元遮罩。
    let mask = unsafe { GetLogicalDrives() };
    let drives = (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| b'A' + bit)
        .filter(|&letter| is_local_drive(letter))
        .map(|letter| Place {
            label: drive_label(letter),
            path: PathBuf::from(format!("{}:\\", letter as char)),
        })
        .collect();
    Places { folders, drives }
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: 成功時回傳的緩衝區由本函式讀完後釋放一次。
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        Some(path)
    }
}

fn drive_label(letter: u8) -> String {
    let drive = letter as char;
    let fallback = match drive_type(letter) {
        // 只向固定磁碟查詢名稱，避免喚醒空的讀卡機或光碟機。
        DRIVE_FIXED => volume_name(letter).unwrap_or_else(|| "本機磁碟".into()),
        DRIVE_CDROM => "光碟機".into(),
        DRIVE_REMOVABLE => "卸除式磁碟".into(),
        _ => "本機磁碟".into(),
    };
    format!("{fallback} ({drive}:)")
}

fn volume_name(letter: u8) -> Option<String> {
    let root = HSTRING::from(format!("{}:\\", letter as char));
    let mut buffer = [0u16; 261];
    // SAFETY: 緩衝區長度由 slice 帶入，其餘輸出參數不使用。
    unsafe { GetVolumeInformationW(&root, Some(&mut buffer), None, None, None, None).ok()? };
    let length = buffer.iter().position(|&unit| unit == 0)?;
    (length > 0).then(|| String::from_utf16_lossy(&buffer[..length]))
}
