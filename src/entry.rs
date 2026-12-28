//! 清單中的一筆項目，以及名稱排序與顯示格式。

use std::{
    cmp::Ordering,
    ffi::OsString,
    fs::DirEntry,
    io,
    os::windows::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    FolderLink,
    File,
    FileLink,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// 原始檔名。含無法轉成 UTF-8 的字元時，仍以此值組出正確路徑。
    pub file_name: OsString,
    /// 只有跨資料夾搜尋才需要，兄弟項目共用這段路徑。
    pub relative_parent: Option<Arc<Path>>,
    pub name: String,
    /// 小寫名稱，供篩選與排序使用。
    pub key: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
}

impl Entry {
    pub fn new(
        file_name: OsString,
        kind: EntryKind,
        size: Option<u64>,
        modified: Option<SystemTime>,
    ) -> Self {
        let name = file_name.to_string_lossy().into_owned();
        Self {
            key: name.to_lowercase(),
            name,
            file_name,
            relative_parent: None,
            kind,
            size,
            modified,
            hidden: false,
        }
    }

    /// 只用列舉時已取得的資料，不另外開檔，也不跟隨連結。
    pub fn from_dir_entry(entry: &DirEntry) -> io::Result<Self> {
        let metadata = entry.metadata()?;
        let file_type = metadata.file_type();
        let kind = if file_type.is_symlink_dir() {
            EntryKind::FolderLink
        } else if file_type.is_symlink_file() {
            EntryKind::FileLink
        } else if file_type.is_dir() {
            EntryKind::Folder
        } else {
            EntryKind::File
        };
        let size = (kind == EntryKind::File).then(|| metadata.len());
        let mut result = Self::new(entry.file_name(), kind, size, metadata.modified().ok());
        result.hidden = metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0;
        Ok(result)
    }

    pub fn relative_path(&self) -> PathBuf {
        self.relative_parent
            .as_deref()
            .unwrap_or(Path::new(""))
            .join(&self.file_name)
    }

    /// 用已有的小寫字串比較副檔名，排序時不用反覆配置顯示用文字。
    pub(crate) fn type_key(&self) -> (u8, &str) {
        match self.kind {
            EntryKind::Folder => (0, ""),
            EntryKind::FolderLink => (1, ""),
            EntryKind::FileLink => (2, ""),
            EntryKind::File => (
                3,
                self.key
                    .rsplit_once('.')
                    .filter(|(stem, _)| !stem.is_empty())
                    .map_or("", |(_, ext)| ext),
            ),
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, EntryKind::Folder | EntryKind::FolderLink)
    }

    pub fn type_label(&self) -> String {
        match self.kind {
            EntryKind::Folder => "檔案資料夾".into(),
            EntryKind::FolderLink => "資料夾連結".into(),
            EntryKind::FileLink => "檔案連結".into(),
            EntryKind::File => match self.name.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
                    format!("{} 檔案", ext.to_uppercase())
                }
                _ => "檔案".into(),
            },
        }
    }

    pub fn size_label(&self) -> String {
        self.size.map(format_size).unwrap_or_default()
    }

    pub fn modified_label(&self) -> String {
        self.modified
            .and_then(format_local_time)
            .unwrap_or_default()
    }
}

/// 資料夾在前，其餘依名稱自然排序（數字比大小，不分大小寫）。
pub fn compare_entries(a: &Entry, b: &Entry) -> Ordering {
    b.is_folder()
        .cmp(&a.is_folder())
        .then_with(|| natural_cmp(&a.key, &b.key))
        .then_with(|| a.file_name.cmp(&b.file_name))
        .then_with(|| a.relative_parent.cmp(&b.relative_parent))
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(ca), Some(cb)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let (da, rest_a) = split_digits(a);
            let (db, rest_b) = split_digits(b);
            let (ta, tb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
            let order = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if order != Ordering::Equal {
                return order;
            }
            (a, b) = (rest_a, rest_b);
        } else {
            if ca != cb {
                return ca.cmp(&cb);
            }
            (a, b) = (&a[ca.len_utf8()..], &b[cb.len_utf8()..]);
        }
    }
}

fn split_digits(text: &str) -> (&str, &str) {
    let end = text
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(text.len());
    text.split_at(end)
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

fn format_local_time(time: SystemTime) -> Option<String> {
    // 1601-01-01 到 1970-01-01 的秒數；FILETIME 以前者為起點、100 奈秒為單位。
    const EPOCH_GAP_SECS: i128 = 11_644_473_600;
    let nanos = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    let ticks = u64::try_from(nanos / 100 + EPOCH_GAP_SECS * 10_000_000).ok()?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: 三個指標都指向本函式內有效的區域變數。
    unsafe {
        FileTimeToSystemTime(&file_time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(format!(
        "{:04}/{:02}/{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}
