//! 判定兩端是否都在一般 NTFS 硬碟，而且不是同一個磁碟區。
//! 只由持有的控制代碼查起，掛載到資料夾的磁碟也會得到實際的磁碟區。
use super::*;
use windows::Win32::{
    Foundation::ERROR_MORE_DATA,
    Storage::FileSystem::{
        FILE_NAME_OPENED, GETFINALPATHNAMEBYHANDLE_FLAGS, GetFinalPathNameByHandleW,
        GetVolumeInformationByHandleW, VOLUME_NAME_GUID,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{DISK_EXTENT, VOLUME_DISK_EXTENTS},
    },
};

/// windows 0.61 沒有提供這個常數。CTL_CODE('V', 0, METHOD_BUFFERED, FILE_ANY_ACCESS)。
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = (b'V' as u32) << 16;

/// 一端的查詢結果。查不到的欄位為 None，不以其他欄位推測。
#[derive(Clone, Debug)]
pub(super) struct Facts {
    /// `\\?\Volume{…}`，結尾沒有反斜線。
    volume: Option<String>,
    serial: Option<u64>,
    filesystem: Option<String>,
    extents: Option<Vec<Extent>>,
}
#[derive(Clone, Copy, Debug)]
struct Extent {
    offset: i64,
    length: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unfit {
    Unknown,
    NotNtfs,
    NoDisk,
    SameVolume,
}

/// 兩端都符合直接刪除條件的證明，只能由 [`qualify`] 取得。
#[derive(Clone, Debug)]
pub(super) struct Qualified {
    pub(super) source: u64,
    pub(super) target: u64,
}

fn side(facts: &Facts) -> std::result::Result<(&str, u64), Unfit> {
    let filesystem = facts.filesystem.as_deref().ok_or(Unfit::Unknown)?;
    if filesystem.trim().is_empty() {
        return Err(Unfit::Unknown);
    }
    if !filesystem.eq_ignore_ascii_case("NTFS") {
        return Err(Unfit::NotNtfs);
    }
    let volume = facts.volume.as_deref().ok_or(Unfit::Unknown)?;
    let serial = facts.serial.ok_or(Unfit::Unknown)?;
    // 有些虛擬磁碟自稱 NTFS，但沒有對應的實體範圍。
    let extents = facts.extents.as_deref().ok_or(Unfit::NoDisk)?;
    if !extents.iter().any(|e| e.offset >= 0 && e.length > 0) {
        return Err(Unfit::NoDisk);
    }
    Ok((volume, serial))
}

fn judge(source: &Facts, target: &Facts) -> std::result::Result<Qualified, Unfit> {
    let (from, source) = side(source)?;
    let (to, target) = side(target)?;
    // 複製出來的磁碟可能沿用序號。任一項相同都不當成不同磁碟。
    if from.eq_ignore_ascii_case(to) || source == target {
        return Err(Unfit::SameVolume);
    }
    Ok(Qualified { source, target })
}

/// `source` 為來源項目，`target` 為目的資料夾，皆須在操作期間持有。
/// 查詢失敗一律視為不符合。
#[allow(dead_code, reason = "C1 只提供判定，C3 決定走直接刪除或回收筒時才接線")]
pub(super) fn qualify(source: &File, target: &File) -> std::result::Result<Qualified, Unfit> {
    judge(&facts(source), &facts(target))
}

fn facts(file: &File) -> Facts {
    let volume = volume_name(file);
    Facts {
        serial: file
            .metadata()
            .ok()
            .and_then(|m| key(file, m.is_dir()).ok())
            .map(|k| k.0),
        filesystem: filesystem(file),
        extents: volume.as_deref().and_then(disk_extents),
        volume,
    }
}

fn volume_name(file: &File) -> Option<String> {
    let flags = GETFINALPATHNAMEBYHANDLE_FLAGS(VOLUME_NAME_GUID.0 | FILE_NAME_OPENED.0);
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: 借用的控制代碼與輸出緩衝區在呼叫期間有效。
        let n =
            unsafe { GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut buffer, flags) }
                as usize;
        if n == 0 {
            return None;
        }
        if n < buffer.len() {
            buffer.truncate(n);
            break;
        }
        buffer.resize(n + 1, 0);
    }
    volume_prefix(&buffer)
}

fn volume_prefix(path: &[u16]) -> Option<String> {
    let end = path.iter().position(|&u| u == u16::from(b'}'))?;
    let name = String::from_utf16(&path[..=end]).ok()?;
    name.starts_with(r"\\?\Volume{").then_some(name)
}

fn filesystem(file: &File) -> Option<String> {
    let mut name = [0u16; 64];
    // SAFETY: 同 identity::portable，只查詢控制代碼所屬的磁碟區。
    unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            None,
            None,
            None,
            Some(&mut name),
        )
    }
    .ok()?;
    let len = name.iter().position(|&u| u == 0)?;
    String::from_utf16(&name[..len]).ok()
}

/// 以存取權 0 開啟磁碟區，不需要系統管理員權限，也不能讀寫內容。
fn disk_extents(volume: &str) -> Option<Vec<Extent>> {
    let device = OpenOptions::new()
        .access_mode(0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .open(volume)
        .ok()?;
    let first = offset_of!(VOLUME_DISK_EXTENTS, Extents);
    let mut count = 1;
    // 跨硬碟的磁碟區會要求較大的緩衝區。數量每次重新由系統回報，只重試有限次數。
    for _ in 0..4 {
        let bytes = first + count * size_of::<DISK_EXTENT>();
        let mut buffer = vec![0u64; bytes.div_ceil(size_of::<u64>())];
        let mut returned = 0;
        // SAFETY: 緩衝區以 u64 對齊且至少 bytes 長，同步呼叫期間控制代碼與輸出皆有效。
        let result = unsafe {
            DeviceIoControl(
                HANDLE(device.as_raw_handle()),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                0,
                Some(buffer.as_mut_ptr().cast()),
                u32::try_from(bytes).ok()?,
                Some(&mut returned),
                None,
            )
        };
        // SAFETY: 緩衝區至少容納完整表頭，內容全為整數，任何位元皆有效。
        let reported =
            unsafe { (*buffer.as_ptr().cast::<VOLUME_DISK_EXTENTS>()).NumberOfDiskExtents }
                as usize;
        match result {
            Ok(()) => {
                if reported > count
                    || (returned as usize) < first + reported * size_of::<DISK_EXTENT>()
                {
                    return None;
                }
                return Some(
                    (0..reported)
                        .map(|i| {
                            // SAFETY: 上方已確認系統寫入 reported 個範圍，且都在緩衝區內。
                            let e = unsafe {
                                buffer
                                    .as_ptr()
                                    .cast::<u8>()
                                    .add(first)
                                    .cast::<DISK_EXTENT>()
                                    .add(i)
                                    .read()
                            };
                            Extent {
                                offset: e.StartingOffset,
                                length: e.ExtentLength,
                            }
                        })
                        .collect(),
                );
            }
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && reported > count => {
                count = reported.min(4096);
            }
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
impl Qualified {
    /// 本機測試只用一個磁碟，略過「不同磁碟區」這一項，其餘照常核對身分。
    pub(super) fn simulated(source: &File, target: &File) -> Self {
        let serial = |f: &File| facts(f).serial.unwrap();
        Self {
            source: serial(source),
            target: serial(target),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ntfs(volume: &str, serial: u64) -> Facts {
        Facts {
            volume: Some(volume.into()),
            serial: Some(serial),
            filesystem: Some("NTFS".into()),
            extents: Some(vec![Extent {
                offset: 1 << 20,
                length: 1 << 30,
            }]),
        }
    }

    #[test]
    fn only_two_real_ntfs_volumes_qualify() {
        let good = ntfs("A", 1);
        let other = ntfs("B", 2);
        assert!(judge(&good, &other).is_ok());
        let cases = [
            (
                Unfit::NotNtfs,
                Facts {
                    filesystem: Some("exFAT".into()),
                    ..other.clone()
                },
            ),
            (
                Unfit::NotNtfs,
                Facts {
                    filesystem: Some("ReFS".into()),
                    ..other.clone()
                },
            ),
            (
                Unfit::Unknown,
                Facts {
                    filesystem: Some(String::new()),
                    ..other.clone()
                },
            ),
            (
                Unfit::Unknown,
                Facts {
                    filesystem: None,
                    ..other.clone()
                },
            ),
            (
                Unfit::Unknown,
                Facts {
                    volume: None,
                    ..other.clone()
                },
            ),
            (
                Unfit::Unknown,
                Facts {
                    serial: None,
                    ..other.clone()
                },
            ),
            // 自稱 NTFS，但查詢失敗、沒有範圍，或範圍無效。
            (
                Unfit::NoDisk,
                Facts {
                    extents: None,
                    ..other.clone()
                },
            ),
            (
                Unfit::NoDisk,
                Facts {
                    extents: Some(vec![]),
                    ..other.clone()
                },
            ),
            (
                Unfit::NoDisk,
                Facts {
                    extents: Some(vec![Extent {
                        offset: 0,
                        length: 0,
                    }]),
                    ..other.clone()
                },
            ),
        ];
        for (expected, bad) in cases {
            assert_eq!(judge(&good, &bad).unwrap_err(), expected, "目的 {bad:?}");
            assert_eq!(judge(&bad, &good).unwrap_err(), expected, "來源 {bad:?}");
            assert!(judge(&bad, &bad).is_err());
        }
        for same in [ntfs("a", 9), ntfs("C", 1), good.clone()] {
            assert_eq!(judge(&good, &same).unwrap_err(), Unfit::SameVolume);
        }
    }

    #[test]
    fn volume_name_ignores_the_path() {
        let parse = |s: &str| volume_prefix(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            parse(r"\\?\Volume{12-ab}\掛載\{x}").as_deref(),
            Some(r"\\?\Volume{12-ab}")
        );
        for bad in ["", r"\\?\C:\{a}", r"\\?\UNC\server\share", r"\\?\Volume{12"] {
            assert_eq!(parse(bad), None);
        }
    }

    #[test]
    fn same_real_volume_is_refused() {
        let dir = std::env::temp_dir();
        let a = open(&dir, 0).unwrap();
        let b = open(&dir, 0).unwrap();
        assert!(facts(&a).volume.is_some());
        assert!(qualify(&a, &b).is_err());
    }

    /// 唯讀查詢這台電腦的磁碟，結果只供施工紀錄，換機器會不同。
    #[test]
    #[ignore = "需要指定磁碟，手動執行"]
    fn show_real_volumes() {
        let handles = [r"\\?\C:\", r"\\?\E:\"].map(|p| open(Path::new(p), 0).unwrap());
        for f in &handles {
            println!("{:?}", facts(f));
        }
        println!("C→E {:?}", qualify(&handles[0], &handles[1]));
        println!("E→C {:?}", qualify(&handles[1], &handles[0]));
        println!("C→C {:?}", qualify(&handles[0], &handles[0]));
    }
}
