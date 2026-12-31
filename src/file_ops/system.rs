use super::{Error, FileOps, Item, Key, Result, validate};
use crate::{
    open::{OpenError, file_key},
    paths,
};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, FileRenameInfo, SetFileInformationByHandle,
    },
    System::Com::CoTaskMemFree,
    UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
        FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86, FOLDERID_Videos, FOLDERID_Windows, KF_FLAG_DONT_VERIFY,
        SHGetKnownFolderPath,
    },
};

pub mod copy;
pub(crate) mod identity;
mod recycle;
mod volume;
pub(crate) use recycle::{Receipt, Recycler, system_recycler};

pub struct Local;

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.raw_os_error() {
            Some(2 | 3) => Self::Missing,
            Some(5 | 19 | 1314) => Self::Denied,
            Some(15 | 21 | 55 | 1167) => Self::Offline,
            Some(32 | 33 | 1224) => Self::Busy,
            Some(39 | 112 | 1295) => copy::SPACE,
            Some(80 | 183) => Self::Exists,
            Some(145) => Self::NotEmpty,
            _ => Self::Other(e.to_string()),
        }
    }
}

fn win(e: windows::core::Error) -> Error {
    io::Error::from_raw_os_error(e.code().0 & 0xffff).into()
}

fn key(f: &File, folder: bool) -> Result<Key> {
    file_key(f, folder)
        .map(|(vol, id, time)| {
            #[cfg(test)]
            let id = if identity::simulated(f) {
                id ^ (identity::GENERATION.get() << 96)
            } else {
                id
            };
            #[cfg(test)]
            let time = if identity::UPLOADED.get().is_some() && identity::simulated(f) {
                identity::created(&f.metadata().unwrap())
            } else {
                time
            };
            Key(vol, id, time)
        })
        .map_err(|e| match e {
            OpenError::Redirected => Error::Link,
            OpenError::NotAFile => identity::mismatch(f),
            OpenError::AccessDenied => Error::Denied,
            OpenError::InUse => Error::Busy,
            _ => Error::Other(e.to_string()),
        })
}

fn open(path: &Path, extra_access: u32) -> Result<File> {
    let mut options = OpenOptions::new();
    options
        .access_mode(FILE_READ_ATTRIBUTES.0 | extra_access)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0);
    Ok(options.open(path)?)
}

/// 直接父層以列舉權限開啟，且不共用 DELETE，持有期間禁止改名。
/// 更上層若無列舉權限，只讀屬性來排除連結，該層不保證鎖定。
fn parents(parent: &Path) -> Result<Vec<File>> {
    paths::check_local(parent).map_err(|e| match OpenError::from(e) {
        OpenError::NotLocal => Error::Offline,
        OpenError::NotFound => Error::Missing,
        OpenError::AccessDenied => Error::Denied,
        OpenError::Redirected => Error::Link,
        other => Error::Other(other.to_string()),
    })?;
    let mut held = Vec::new();
    let mut current = PathBuf::new();
    for component in parent.components() {
        current.push(component);
        if current.parent().is_none() && current != parent {
            continue;
        }
        let f = match open(&current, FILE_LIST_DIRECTORY.0) {
            Err(Error::Denied) if current != parent => open(&current, 0)?,
            result => result?,
        };
        key(&f, true)?;
        held.push(f);
    }
    Ok(held)
}

fn exact(path: &Path) -> Result<PathBuf> {
    paths::exact(path).map_err(|_| Error::Invalid("需要完整的本機路徑"))
}

fn protected_locations() -> impl Iterator<Item = PathBuf> {
    [
        FOLDERID_Windows,
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86,
        FOLDERID_ProgramData,
        FOLDERID_Profile,
        FOLDERID_Desktop,
        FOLDERID_Documents,
        FOLDERID_Downloads,
        FOLDERID_Pictures,
        FOLDERID_Music,
        FOLDERID_Videos,
    ]
    .into_iter()
    .filter_map(|id| {
        // SAFETY: 系統配置的字串在複製後釋放一次。
        let path = unsafe {
            let raw = SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
            CoTaskMemFree(Some(raw.as_ptr().cast()));
            path
        };
        Some(path)
    })
}

fn folder_key(path: &Path) -> Result<Key> {
    key(&open(path, 0)?, true)
}

/// 只略過無法取得、離線或本身是連結的那一層，其他層仍須核對。
fn check_protected(
    candidate: Key,
    locations: impl IntoIterator<Item = PathBuf>,
    read_key: impl Fn(&Path) -> Result<Key>,
) -> Result<()> {
    for path in locations {
        if !paths::is_local(&path) {
            continue;
        }
        for p in exact(&path)?.ancestors().filter(|p| p.parent().is_some()) {
            match read_key(p) {
                Ok(id) if id == candidate => return Err(Error::Protected),
                Ok(_) | Err(Error::Missing | Error::Link | Error::Offline) => continue,
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

struct Checked {
    _parents: Vec<File>,
    file: File,
    id: Key,
}

fn checked(path: &Path, folder: bool, expected: Option<Key>) -> Result<Checked> {
    checked_inner(path, folder, expected, true)
}
fn checked_inner(
    path: &Path,
    folder: bool,
    expected: Option<Key>,
    strict: bool,
) -> Result<Checked> {
    let path = exact(path)?;
    let held = parents(path.parent().ok_or(Error::Protected)?)?;
    let file = open(&path, if expected.is_some() { DELETE.0 } else { 0 })?;
    // 可編輯的原項目不會是連結。同一位置已變成連結時，舊紀錄也不再適用。
    let id = match key(&file, folder) {
        Err(Error::Link) if expected.is_some() => return Err(identity::mismatch(&file)),
        result => result?,
    };
    if strict && expected.is_some_and(|old| old != id) {
        return Err(identity::mismatch(&file));
    }
    if folder {
        check_protected(id, protected_locations(), folder_key)?;
    }
    Ok(Checked {
        _parents: held,
        file,
        id,
    })
}

/// 查詢檔案系統實際保存的長名稱，區分同一目錄項目的大小寫與不同硬連結。
fn entry_name(path: &Path) -> Result<OsString> {
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};
    let mut data = WIN32_FIND_DATAW::default();
    let name = windows::core::HSTRING::from(path.as_os_str());
    // SAFETY: 完整路徑與輸出緩衝區在呼叫期間有效，成功時關閉一次搜尋控制代碼。
    unsafe {
        let search = FindFirstFileW(&name, &mut data).map_err(win)?;
        FindClose(search).map_err(win)?;
    }
    let len = data
        .cFileName
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(data.cFileName.len());
    Ok(OsString::from_wide(&data.cFileName[..len]))
}

/// NTFS 可能把改到同檔另一個硬連結視為成功並移除原名稱。
/// 直接父層的鎖防止該層改名，並不凍結其子項。查詢與改名並非原子操作，
/// 系統仍以不覆寫模式保護不同檔案，但無法排除期間新出現的同檔硬連結。
fn guard_links(file: &File, source: &Path, destination: &Path) -> Result<()> {
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: 借用已核對身分的控制代碼，info 是可寫的完整結構。
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).map_err(win)? };
    if info.nNumberOfLinks <= 1 {
        return Ok(());
    }
    match entry_name(destination) {
        Err(Error::Missing) => Ok(()),
        Err(e) => Err(e),
        Ok(found) => {
            let new_name = destination
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or(Error::Changed)?;
            if found
                .to_str()
                .is_some_and(|s| s.to_uppercase() == new_name.to_uppercase())
                && found == entry_name(&exact(source)?)?
            {
                Ok(())
            } else {
                Err(Error::Exists)
            }
        }
    }
}

fn rename_handle(file: &File, destination: &Path, folder: bool) -> Result<()> {
    let name: Vec<u16> = destination.as_os_str().encode_wide().collect();
    let bytes = name.len() * 2;
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    let length = u32::try_from(len).map_err(|_| Error::Invalid("路徑過長"))?;
    // 以結構本身配置對齊的可變長緩衝區。全零使 ReplaceIfExists 為 false。
    let mut buffer = vec![FILE_RENAME_INFO::default(); len.div_ceil(size_of::<FILE_RENAME_INFO>())];
    buffer[0].FileNameLength = bytes as u32;
    let ptr = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: 緩衝區至少 len bytes，尾端空間可容納完整 UTF-16，呼叫期間控制代碼有效。
    unsafe {
        std::ptr::copy_nonoverlapping(
            name.as_ptr().cast::<u8>(),
            ptr.add(offset_of!(FILE_RENAME_INFO, FileName)),
            bytes,
        );
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileRenameInfo,
            ptr.cast(),
            length,
        )
        .map_err(|error| {
            if folder
                && error.code() == windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult()
            {
                Error::FolderRenameDenied
            } else {
                win(error)
            }
        })
    }
}

/// 只接受 exact 產生的本機完整路徑。建立時即鎖住目錄，不能再按名稱認領。
fn create_directory(path: &Path, preserve_attributes: bool) -> Result<File> {
    use std::os::windows::io::FromRawHandle;
    use windows::{
        Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::*},
        Win32::{
            Foundation::{OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING},
            Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_WRITE_ATTRIBUTES, SYNCHRONIZE},
            System::IO::IO_STATUS_BLOCK,
        },
        core::PWSTR,
    };
    let mut text: Vec<_> = path.as_os_str().encode_wide().collect();
    if !text.starts_with(&[92, 92, 63, 92]) {
        return Err(Error::Changed);
    }
    text[1] = 63; // \\?\ → \??\
    let length = u16::try_from(text.len() * 2).map_err(|_| Error::Invalid("路徑太長"))?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: PWSTR(text.as_mut_ptr()),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as _,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut io_status = IO_STATUS_BLOCK::default();
    let mut handle = HANDLE::default();
    let mut access = FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY | SYNCHRONIZE;
    if preserve_attributes {
        access |= FILE_WRITE_ATTRIBUTES;
    }
    // SAFETY: 名稱、屬性、輸出皆在同步呼叫期間有效，成功才接管新控制代碼。
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attrs,
            &mut io_status,
            None,
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            None,
            0,
        )
    };
    if status.is_err() {
        return Err(
            io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32).into(),
        );
    }
    Ok(unsafe { File::from_raw_handle(handle.0) })
}
fn created_key(file: &File) -> Result<Key> {
    key(file, true).map_err(|_| Error::Invalid("資料夾已建立但無法確認身分，未加入復原"))
}

impl FileOps for Local {
    fn inspect(&self, path: &Path, folder: bool) -> Result<Item> {
        if path.file_name().is_some_and(|n| n.to_str().is_none()) {
            return Err(Error::Invalid("原名稱無法以 Unicode 表示"));
        }
        let handle = checked(path, folder, None)?;
        let id = handle.id;
        Ok(Item {
            path: path.to_owned(),
            proof: identity::snapshot(&handle.file, path, id, folder)?,
            key: id,
            folder,
        })
    }
    fn create(&self, parent: &Path, name: &str) -> Result<Item> {
        validate(name)?;
        let full = exact(parent)?;
        let _held = parents(&full)?;
        let path = full.join(name);
        let directory = create_directory(&path, false)?;
        let id = created_key(&directory)?;
        Ok(Item {
            path: parent.join(name),
            proof: identity::snapshot(&directory, &path, id, true)?,
            key: id,
            folder: true,
        })
    }
    fn rename(&self, item: &Item, name: &str, restore: bool) -> Result<Item> {
        if !restore {
            validate(name)?;
        }
        if name.is_empty() || name.contains(['\\', '/', ':', '\0']) || matches!(name, "." | "..") {
            return Err(Error::Invalid("只允許單一名稱"));
        }
        let (target, latest) = identity::confirm(item, false)?;
        let path = item.path.with_file_name(name);
        if path.as_os_str() != item.path.as_os_str() {
            let destination = exact(&path)?;
            if !item.folder {
                guard_links(&target.file, &item.path, &destination)?;
            }
            rename_handle(&target.file, &destination, item.folder)?;
        } else {
            return Ok(latest);
        }
        Ok(identity::renamed(&latest, path, &target.file))
    }
    fn undo_create(&self, item: &Item) -> Result<()> {
        if !item.folder {
            return Err(Error::Changed);
        }
        let (target, _) = identity::confirm(item, true)?;
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: 與身分核對共用同一控制代碼。核心拒絕非空資料夾，不列舉內容。
        unsafe {
            SetFileInformationByHandle(
                HANDLE(target.file.as_raw_handle()),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
            .map_err(win)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "folderhelm-guard-{:032x}",
                windows::core::GUID::new().unwrap().to_u128()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap()
        }
    }

    #[test]
    fn created_directory_cannot_be_substituted() {
        let t = Temp::new();
        let path = t.0.join("new");
        let old = t.0.join("old");
        fs::create_dir(&old).unwrap();
        let old_key = folder_key(&old).unwrap();
        let file = create_directory(&exact(&path).unwrap(), false).unwrap();
        let replace = || fs::rename(&path, t.0.join("away")).and_then(|_| fs::rename(&old, &path));
        assert!(replace().is_err());
        let item = Item {
            path: path.clone(),
            key: created_key(&file).unwrap(),
            proof: None,
            folder: true,
        };
        assert!(replace().is_err());
        drop(file);
        replace().unwrap();
        assert_eq!(Local.undo_create(&item), Err(Error::Changed));
        assert_eq!(folder_key(&path).unwrap(), old_key);
    }

    #[test]
    fn direct_parent_lock() {
        let temp = Temp::new();
        let parent = temp.0.join("parent");
        let moved = temp.0.join("moved");
        fs::create_dir(&parent).unwrap();
        let held = parents(&exact(&parent).unwrap()).unwrap();
        assert_eq!(
            fs::rename(&parent, &moved).unwrap_err().raw_os_error(),
            Some(32)
        );
        drop(held);
        fs::rename(&parent, &moved).unwrap();
        assert!(moved.is_dir());
    }

    #[test]
    fn protected_layers() {
        let temp = Temp::new();
        let parent = temp.0.join("parent");
        let known = temp.0.join("known");
        let plain = temp.0.join("plain");
        for p in [&parent, &known, &plain] {
            fs::create_dir(p).unwrap()
        }
        let status = Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J", "docs", "..\\plain"])
            .current_dir(&parent)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let docs = parent.join("docs");
        let locations = [docs.clone(), known.clone()];
        let check =
            |path: &Path| check_protected(folder_key(path).unwrap(), locations.clone(), folder_key);
        assert_eq!(folder_key(&docs), Err(Error::Link));
        assert_eq!(check(&plain), Ok(()));
        assert_eq!(check(&parent), Err(Error::Protected));
        assert_eq!(check(&known), Err(Error::Protected));
        fs::remove_dir(&docs).unwrap();
        let offline = |path: &Path| {
            if path == exact(&docs).unwrap() {
                Err(Error::Offline)
            } else {
                folder_key(path)
            }
        };
        assert_eq!(
            check_protected(folder_key(&plain).unwrap(), locations.clone(), offline),
            Ok(())
        );
        assert_eq!(
            check_protected(folder_key(&parent).unwrap(), locations.clone(), offline),
            Err(Error::Protected)
        );
        assert_eq!(
            check_protected(folder_key(&known).unwrap(), locations.clone(), offline),
            Err(Error::Protected)
        );
        assert_eq!(
            check_protected(folder_key(&plain).unwrap(), locations, |_| Err(
                Error::Denied
            )),
            Err(Error::Denied)
        );
    }
}
