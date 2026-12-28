//! 只替換已簽清單指定的完整包，並保留讀鎖到主程式結束。
use super::{plain, staging};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
};

const PREFIX: &str = ".folderhelm-";
const SUFFIX: &str = ".pending";

fn single_file(f: &File) -> anyhow::Result<()> {
    let details = staging::Details::read(f)?;
    anyhow::ensure!(
        details.is_plain_file() && details.links == 1,
        "更新檔不是獨立的一般檔案"
    );
    Ok(())
}

// 不跟隨連結，只透過獨占控制代碼刪除本程式專用格式且無人使用的暫存檔。
fn discard(path: &Path) {
    if let Ok(file) = staging::open_for_removal(path)
        && single_file(&file).is_ok()
    {
        let _ = staging::dispose(&file);
    }
}

pub(super) fn cleanup(dir: &Path) {
    if plain(dir, true).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(id) = name
            .to_str()
            .and_then(|n| n.strip_prefix(PREFIX)?.strip_suffix(SUFFIX))
            && id.len() == 32
            && id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            discard(&entry.path());
        }
    }
}

fn cached(path: &Path, bytes: &[u8]) -> anyhow::Result<Option<File>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    single_file(&file)?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(None);
    }
    let mut buf = [0; 32768];
    for chunk in bytes.chunks(buf.len()) {
        file.read_exact(&mut buf[..chunk.len()])?;
        if &buf[..chunk.len()] != chunk {
            return Ok(None);
        }
    }
    Ok(Some(file))
}

// 保持寫入控制代碼到換名完成，避免同時啟動的另一份程式誤清暫存。
pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("找不到更新路徑"))?;
    plain(dir, true)?;
    let tmp = dir.join(format!("{PREFIX}{}{SUFFIX}", staging::random_name()?));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_DELETE.0)
        .open(&tmp)?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    drop(file);
    if result.is_err() {
        discard(&tmp);
    }
    Ok(result?)
}

pub(super) fn stage(path: &Path, bytes: &[u8]) -> anyhow::Result<File> {
    if let Some(guard) = cached(path, bytes)? {
        return Ok(guard);
    }
    atomic_write(path, bytes)?;
    cached(path, bytes)?.ok_or_else(|| anyhow::anyhow!("寫入後套件與驗證結果不符，已停止更新"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_update_recovers_but_links_and_live_files_are_preserved() {
        let dir = std::env::temp_dir().join(staging::random_name().unwrap());
        fs::create_dir(&dir).unwrap();
        let p = dir.join("package.nupkg");
        fs::write(&p, b"app").unwrap();
        let guard = stage(&p, b"approved").unwrap();
        assert!(fs::write(&p, b"other").is_err());
        assert!(stage(&p, b"overrule").is_err());
        drop(guard);
        drop(stage(&p, b"approved").unwrap());
        assert_eq!(fs::read(&p).unwrap(), b"approved");
        fs::write(&p, b"tampered").unwrap();
        drop(stage(&p, b"approved").unwrap());
        assert_eq!(fs::read(&p).unwrap(), b"approved");
        let other = dir.join("keep");
        fs::hard_link(&p, &other).unwrap();
        assert!(stage(&p, b"other").is_err());
        assert_eq!(fs::read(&other).unwrap(), b"approved");
        let tmp = || {
            dir.join(format!(
                "{PREFIX}{}{SUFFIX}",
                staging::random_name().unwrap()
            ))
        };
        let old = tmp();
        let live = tmp();
        let linked = tmp();
        let unrelated = dir.join(".folderhelm-other.pending");
        fs::write(&old, b"unfinished").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        fs::hard_link(&p, &linked).unwrap();
        let held = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_DELETE.0)
            .open(&live)
            .unwrap();
        cleanup(&dir);
        assert!(!old.exists() && live.exists() && linked.exists() && unrelated.exists());
        drop(held);
        cleanup(&dir);
        assert!(!live.exists());
        for path in [linked, p, other, unrelated] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}
