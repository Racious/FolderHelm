//! 外殼檔案清單。只在正式視窗安裝 Windows 後端。
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL},
        System::{DataExchange::*, Memory::*},
        UI::Input::KeyboardAndMouse::GetActiveWindow,
    },
    core::w,
};
const DROP: u32 = 15;
const COPY: u32 = 1;
const MOVE: u32 = 2;
const BUSY: &str = "剪貼簿正由其他程式使用，請稍後再試";
const BAD: &str = "剪貼簿的檔案清單格式無效";
const EMPTY: &str = "剪貼簿沒有檔案";
const UNSAFE: &str = "路徑無法安全轉成一般 Windows 格式，未更動剪貼簿";
type Result<T> = std::result::Result<T, &'static str>;
pub struct Data {
    pub files: Vec<u8>,
    pub effect: Option<Vec<u8>>,
}
pub trait Clipboard: Send + Sync {
    fn available(&self) -> bool;
    fn read(&self) -> Result<Data>;
    fn write(&self, data: Data) -> Result<()>;
    fn sequence(&self) -> Option<u32> {
        None
    }
    fn write_marked(&self, data: Data) -> Result<Option<u32>> {
        self.write(data)?;
        Ok(None)
    }
    fn clear_if(&self, _sequence: u32) -> Result<()> {
        Err(BUSY)
    }
}
fn ordinary(p: &Path) -> Result<PathBuf> {
    let exact = crate::paths::exact(p).map_err(|_| UNSAFE)?;
    let path = PathBuf::from(
        exact
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .ok_or(UNSAFE)?,
    );
    if path.file_name().is_none() || path.as_os_str().encode_wide().count() > 259 {
        return Err(UNSAFE);
    }
    for c in path.components().skip(2) {
        super::validate(c.as_os_str().to_str().ok_or(UNSAFE)?).map_err(|_| UNSAFE)?;
    }
    Ok(path)
}
pub fn put(board: &dyn Clipboard, paths: &[PathBuf]) -> Result<()> {
    send(board, paths, COPY).map(|_| ())
}
pub fn cut(board: &dyn Clipboard, paths: &[PathBuf]) -> Result<Option<u32>> {
    send(board, paths, MOVE)
}
fn send(board: &dyn Clipboard, paths: &[PathBuf], effect: u32) -> Result<Option<u32>> {
    if paths.is_empty() {
        return Err(if effect == COPY {
            "請先選取要複製的項目"
        } else {
            "請先選取要剪下的項目"
        });
    }
    // DROPFILES: pFiles、POINT、fNC、fWide，接雙 NUL 結尾的 UTF-16。
    let mut files = vec![0; 20];
    files[0] = 20;
    files[16] = 1;
    for path in paths {
        for u in ordinary(path)?.as_os_str().encode_wide().chain([0]) {
            files.extend(u.to_le_bytes())
        }
    }
    files.extend([0, 0]);
    board.write_marked(Data {
        files,
        effect: Some(effect.to_le_bytes().to_vec()),
    })
}
pub fn get(board: &dyn Clipboard) -> Result<Vec<PathBuf>> {
    paste(board).map(|v| v.0)
}
pub fn paste(board: &dyn Clipboard) -> Result<(Vec<PathBuf>, bool, Option<u32>)> {
    let seq = board.sequence();
    let data = board.read()?;
    if seq != board.sequence() {
        return Err("剪貼簿內容已變更，請重新貼上");
    }
    let mut moving = false;
    if let Some(effect) = data.effect {
        let bits = u32::from_le_bytes(effect.get(..4).ok_or(BAD)?.try_into().unwrap());
        if bits & (MOVE | COPY) == 0 {
            return Err("只支援複製與移動");
        }
        moving = bits & COPY == 0;
    }
    let b = data.files;
    if b.len() < 24 || b[16..20] == [0; 4] {
        return Err(BAD);
    }
    let at = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
    if at < 20 || at % 2 != 0 {
        return Err(BAD);
    }
    let mut paths = vec![];
    let mut name = vec![];
    for u in b.get(at..).ok_or(BAD)?.chunks_exact(2) {
        let unit = u16::from_le_bytes([u[0], u[1]]);
        if unit != 0 {
            name.push(unit);
            continue;
        }
        if name.is_empty() {
            return if paths.is_empty() {
                Err(EMPTY)
            } else {
                Ok((paths, moving, seq))
            };
        }
        paths.push(PathBuf::from(OsString::from_wide(&name)));
        name.clear()
    }
    Err(BAD)
}

pub(crate) struct System;
struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
fn retry(mut attempt: impl FnMut() -> bool) -> Result<()> {
    for i in 0..4 {
        if attempt() {
            return Ok(());
        }
        if i < 3 {
            std::thread::sleep(std::time::Duration::from_millis(5))
        }
    }
    Err(BUSY)
}
fn open() -> Result<Open> {
    let owner = unsafe { GetActiveWindow() };
    if owner.is_invalid() {
        return Err(BUSY);
    }
    retry(|| unsafe { OpenClipboard(Some(owner)).is_ok() })?;
    Ok(Open)
}
fn effect() -> Result<u32> {
    let id = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
    if id == 0 { Err(BAD) } else { Ok(id) }
}
struct Block(HGLOBAL);
impl Drop for Block {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(Some(self.0));
        }
    }
}
impl Block {
    fn new(bytes: &[u8]) -> Result<Self> {
        // SAFETY: 先配置所有資料再清空剪貼簿，傳給系統之前仍由本物件負責釋放。
        unsafe {
            let m = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|_| BAD)?);
            let ptr = GlobalLock(m.0);
            if ptr.is_null() {
                return Err(BAD);
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            let _ = GlobalUnlock(m.0);
            Ok(m)
        }
    }
    fn send(self, format: u32) -> Result<()> {
        unsafe {
            SetClipboardData(format, Some(HANDLE(self.0.0))).map_err(|_| BAD)?;
        }
        std::mem::forget(self);
        Ok(())
    }
}
fn bytes(_guard: &Open, format: u32) -> Result<Vec<u8>> {
    // SAFETY: 只在剪貼簿開啟並鎖定全域記憶體期間，依實際配置長度複製。
    unsafe {
        let data = HGLOBAL(GetClipboardData(format).map_err(|_| BAD)?.0);
        let n = GlobalSize(data);
        if n == 0 || n > 64 * 1024 * 1024 {
            return Err(BAD);
        }
        let ptr = GlobalLock(data);
        if ptr.is_null() {
            return Err(BAD);
        }
        let v = std::slice::from_raw_parts(ptr.cast::<u8>(), n).to_vec();
        let _ = GlobalUnlock(data);
        Ok(v)
    }
}
impl Clipboard for System {
    fn available(&self) -> bool {
        unsafe { IsClipboardFormatAvailable(DROP).is_ok() }
    }
    fn read(&self) -> Result<Data> {
        let id = effect()?;
        let guard = open()?;
        if !self.available() {
            return Err(EMPTY);
        }
        let effect = if unsafe { IsClipboardFormatAvailable(id) }.is_ok() {
            Some(bytes(&guard, id)?)
        } else {
            None
        };
        Ok(Data {
            files: bytes(&guard, DROP)?,
            effect,
        })
    }
    fn sequence(&self) -> Option<u32> {
        let n = unsafe { GetClipboardSequenceNumber() };
        (n != 0).then_some(n)
    }
    fn clear_if(&self, seq: u32) -> Result<()> {
        let _guard = open()?;
        if self.sequence() == Some(seq) {
            unsafe {
                EmptyClipboard().map_err(|_| BUSY)?;
            }
        }
        Ok(())
    }
    fn write(&self, data: Data) -> Result<()> {
        self.write_marked(data).map(|_| ())
    }
    fn write_marked(&self, data: Data) -> Result<Option<u32>> {
        let id = effect()?;
        let list = Block::new(&data.files)?;
        let value = Block::new(data.effect.as_deref().ok_or(BAD)?)?;
        let _guard = open()?;
        unsafe {
            EmptyClipboard().map_err(|_| BUSY)?;
        }
        list.send(DROP)?;
        value.send(id)?;
        Ok(self.sequence())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[derive(Default)]
    struct Fake(Mutex<Option<Data>>);
    impl Clipboard for Fake {
        fn available(&self) -> bool {
            self.0.lock().unwrap().is_some()
        }
        fn read(&self) -> Result<Data> {
            let lock = self.0.lock().unwrap();
            let d = lock.as_ref().ok_or(EMPTY)?;
            Ok(Data {
                files: d.files.clone(),
                effect: d.effect.clone(),
            })
        }
        fn write(&self, d: Data) -> Result<()> {
            *self.0.lock().unwrap() = Some(d);
            Ok(())
        }
    }
    #[test]
    fn clipboard_contract() {
        let f = Fake::default();
        let p = [PathBuf::from(r"\\?\C:\a"), PathBuf::from(r"C:\中🧭")];
        put(&f, &p).unwrap();
        let mut expected = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0];
        expected.extend(
            "C:\\a\0C:\\中🧭\0\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        assert_eq!(f.read().unwrap().files, expected);
        assert_eq!(f.read().unwrap().effect, Some(vec![1, 0, 0, 0]));
        for bad in [r"C:\bad.", r"C:\a ", r"C:\COM1.txt", r"C:\bad.\x"] {
            assert!(put(&f, &[p[0].clone(), bad.into()]).is_err());
            assert_eq!(f.read().unwrap().files, expected);
        }
        for effect in [None, Some(vec![1, 0, 0, 0])] {
            f.write(Data {
                files: expected.clone(),
                effect,
            })
            .unwrap();
            assert_eq!(get(&f).unwrap(), [PathBuf::from(r"C:\a"), p[1].clone()]);
        }
        f.write(Data {
            files: expected.clone(),
            effect: Some(vec![2, 0, 0, 0]),
        })
        .unwrap();
        assert!(paste(&f).unwrap().1);
        f.write(Data {
            files: expected.clone(),
            effect: Some(vec![3, 0, 0, 0]),
        })
        .unwrap();
        assert!(!paste(&f).unwrap().1);
        cut(&f, &p).unwrap();
        assert_eq!(f.read().unwrap().files, expected);
        assert_eq!(f.read().unwrap().effect, Some(vec![2, 0, 0, 0]));
        for i in 0..expected.len() {
            f.write(Data {
                files: expected[..i].to_vec(),
                effect: None,
            })
            .unwrap();
            assert!(get(&f).is_err())
        }
        let mut n = 0;
        assert_eq!(
            retry(|| {
                n += 1;
                false
            }),
            Err(BUSY)
        );
        assert_eq!(n, 4)
    }
}
