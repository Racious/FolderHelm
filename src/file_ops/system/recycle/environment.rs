use super::{Environment, Error, Result};
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE},
        Security::{
            GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount,
            GetTokenInformation, IsValidSid, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{GetVolumeInformationW, GetVolumeNameForVolumeMountPointW},
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, REG_VALUE_TYPE,
                RRF_NOEXPAND, RRF_RT_REG_DWORD, RegGetValueW,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::HSTRING,
};

pub(super) struct Windows;

fn sid() -> Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: 只查詢目前程序的使用者。緩衝區對齊 TOKEN_USER，SID 指標僅在區內使用。
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|_| Error::RecycleSettings)?;
        let mut data = [0usize; 128];
        let mut len = 0;
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(data.as_mut_ptr().cast()),
            size_of_val(&data) as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        result.map_err(|_| Error::RecycleSettings)?;
        let sid = (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        sid_text(sid)
    }
}

// SAFETY: sid 必須指向呼叫端持有的 Windows SID 緩衝區。
unsafe fn sid_text(sid: windows::Win32::Security::PSID) -> Result<String> {
    unsafe {
        if sid.0.is_null() || !IsValidSid(sid).as_bool() {
            return Err(Error::RecycleSettings);
        }
        let authority = (*GetSidIdentifierAuthority(sid))
            .Value
            .into_iter()
            .fold(0u64, |n, b| (n << 8) | u64::from(b));
        let mut text = format!("S-1-{authority}");
        for i in 0..u32::from(*GetSidSubAuthorityCount(sid)) {
            text.push_str(&format!("-{}", *GetSidSubAuthority(sid, i)));
        }
        Ok(text)
    }
}

fn dword(hive: HKEY, path: &str, name: &str) -> Result<Option<u32>> {
    let mut data = 0u32;
    let mut kind = REG_VALUE_TYPE::default();
    let mut bytes = 4;
    // SAFETY: 只讀 DWORD，資料與型別緩衝區有效。只有找不到才視為未設定。
    let code = unsafe {
        RegGetValueW(
            hive,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD | RRF_NOEXPAND,
            Some(&mut kind),
            Some((&raw mut data).cast()),
            Some(&mut bytes),
        )
    };
    decode(code.0, kind == REG_DWORD, bytes, data)
}

fn decode(status: u32, dword: bool, len: u32, value: u32) -> Result<Option<u32>> {
    if status == ERROR_FILE_NOT_FOUND.0 {
        return Ok(None);
    }
    if status != ERROR_SUCCESS.0 || !dword || len != 4 {
        return Err(Error::RecycleSettings);
    }
    Ok(Some(value))
}

fn capacity(volume: &str, read: impl Fn(HKEY, &str, &str) -> Result<Option<u32>>) -> Result<u64> {
    let policy = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if read(hive, policy, "NoRecycleFiles")?.is_some_and(|v| v != 0) {
            return Err(Error::Invalid("原則設定為直接刪除，未移動"));
        }
        if read(hive, policy, "RecycleBinSize")?.is_some() {
            return Err(Error::RecycleSettings);
        }
    }
    let path =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{volume}");
    let required = |name: &str| read(HKEY_CURRENT_USER, &path, name)?.ok_or(Error::RecycleSettings);
    if required("NukeOnDelete")? != 0 {
        return Err(Error::Invalid("此磁碟設定為直接刪除，未移動"));
    }
    let mb = required("MaxCapacity")?;
    if mb == 0 {
        return Err(Error::RecycleSettings);
    }
    Ok(u64::from(mb) * 1024 * 1024)
}

fn text(buf: &[u16]) -> Result<String> {
    let end = buf
        .iter()
        .position(|&c| c == 0)
        .ok_or(Error::RecycleSettings)?;
    String::from_utf16(&buf[..end]).map_err(|_| Error::RecycleSettings)
}

pub(super) fn trusted(owner: &str, user: &str) -> bool {
    owner == user || matches!(owner, "S-1-5-18" | "S-1-5-32-544")
}

pub(super) fn owner(file: &std::fs::File) -> Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Security::{
        GetKernelObjectSecurity, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID,
    };
    let mut data = [0usize; 128];
    let descriptor = PSECURITY_DESCRIPTOR(data.as_mut_ptr().cast());
    let mut bytes = 0;
    let mut owner = PSID::default();
    // SAFETY: 查詢已開啟目錄的擁有者；只於描述元緩衝區有效時讀取 SID。
    unsafe {
        GetKernelObjectSecurity(
            HANDLE(file.as_raw_handle()),
            OWNER_SECURITY_INFORMATION.0,
            Some(descriptor),
            size_of_val(&data) as u32,
            &mut bytes,
        )
        .map_err(|_| Error::RecycleSettings)?;
        GetSecurityDescriptorOwner(descriptor, &mut owner, &mut Default::default())
            .map_err(|_| Error::RecycleSettings)?;
        sid_text(owner)
    }
}

impl Environment for Windows {
    fn authorize(&self, file: &std::fs::File) -> Result<()> {
        if trusted(&owner(file)?, &sid()?) {
            Ok(())
        } else {
            Err(Error::Invalid("資源回收筒的擁有者不符"))
        }
    }
    fn notify(&self) {
        use windows::Win32::{
            System::Com::CoTaskMemFree,
            UI::Shell::{
                FOLDERID_RecycleBinFolder, SHCNE_UPDATEITEM, SHCNF_IDLIST, SHChangeNotify,
                SHGetKnownFolderIDList,
            },
        };
        // SAFETY: 只傳入系統回傳的回收筒識別清單，通知後釋放，不影響搬移結果。
        unsafe {
            if let Ok(pidl) = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, 0, None) {
                SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_IDLIST, Some(pidl.cast()), None);
                CoTaskMemFree(Some(pidl.cast()));
            }
        }
    }
    fn location(&self, root: &Path) -> Result<PathBuf> {
        let mut fs = [0u16; 32];
        // SAFETY: 絕對磁碟根路徑與可寫的檔案系統名稱緩衝區。
        unsafe {
            GetVolumeInformationW(
                &HSTRING::from(root.as_os_str()),
                None,
                None,
                None,
                None,
                Some(&mut fs),
            )
        }
        .map_err(|_| Error::RecycleSettings)?;
        if !text(&fs)?.eq_ignore_ascii_case("NTFS") {
            return Err(Error::Invalid("只支援 NTFS 磁碟的資源回收筒"));
        }
        Ok(root.join("$RECYCLE.BIN").join(sid()?))
    }
    fn limit(&self, root: &Path) -> Result<u64> {
        let mut buf = [0u16; 64];
        // SAFETY: 以帶反斜線的根路徑查詢磁碟 GUID，未寫入登錄。
        unsafe { GetVolumeNameForVolumeMountPointW(&HSTRING::from(root.as_os_str()), &mut buf) }
            .map_err(|_| Error::RecycleSettings)?;
        let volume = text(&buf)?;
        let id = volume
            .strip_prefix(r"\\?\Volume")
            .and_then(|v| v.strip_suffix('\\'))
            .filter(|s| s.starts_with('{') && s.ends_with('}'))
            .ok_or(Error::RecycleSettings)?;
        capacity(id, dword)
    }
}

#[cfg(test)]
#[test]
fn recycle_policy() {
    assert_eq!(decode(0, false, 4, 0), Err(Error::RecycleSettings));
    assert_eq!(decode(0, true, 2, 0), Err(Error::RecycleSettings));
    assert_eq!(decode(5, true, 4, 0), Err(Error::RecycleSettings));
    assert_eq!(decode(2, false, 0, 0), Ok(None));
    let normal = |_: HKEY, _: &str, n: &str| {
        Ok(match n {
            "MaxCapacity" => Some(2),
            "NukeOnDelete" => Some(0),
            _ => None,
        })
    };
    assert_eq!(capacity("id", normal), Ok(2097152));
    for (key, value) in [
        ("MaxCapacity", None),
        ("MaxCapacity", Some(0)),
        ("NukeOnDelete", None),
        ("NukeOnDelete", Some(1)),
        ("RecycleBinSize", Some(0)),
        ("NoRecycleFiles", Some(1)),
    ] {
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            if hive == HKEY_LOCAL_MACHINE && matches!(key, "MaxCapacity" | "NukeOnDelete") {
                continue;
            }
            assert!(
                capacity("id", |h, p, n| if h == hive && n == key {
                    Ok(value)
                } else {
                    normal(h, p, n)
                })
                .is_err()
            );
        }
    }
    assert!(capacity("id", |_, _, _| Err(Error::RecycleSettings)).is_err());
}
