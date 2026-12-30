//! 本機圖片的縮圖：安全讀取、縮小，以及全程式共用的調度與快取。不接觸畫面。

mod cache;
mod decode;
mod loader;
#[cfg(test)]
mod tests;
mod windows;

use std::{
    ffi::OsStr,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use futures::{FutureExt, future::BoxFuture};

pub(crate) use decode::preview_fit;
pub use decode::{Pixels, check_size, fit};
pub use loader::{Finished, Job, Limits, Loader, Stats, Want};

use crate::{
    entry::{Entry, EntryKind},
    enumerate::CancelToken,
};

/// 單一檔案的位元組上限。
pub const MAX_FILE_BYTES: u64 = 32 << 20;
/// 寬與高各自的上限。
pub const MAX_SIDE: u32 = 16_384;
pub const MAX_PIXELS: u64 = 40_000_000;
/// 解碼暫存估計超過這個大小的圖片，全程式一次只處理一張。
///
/// 因此兩件工作同時解碼時，估計合計不超過單張的上限加上這個大小。
/// 讀入的檔案內容、縮好的結果與快取另計。
const LIGHT_DECODE: u64 = 128 << 20;

/// 這個項目可能有縮圖。只看名稱與種類，不讀取磁碟；實際格式由檔案內容決定。
pub fn supports(entry: &Entry) -> bool {
    entry.kind == EntryKind::File && matches!(entry.type_key().1, "jpg" | "jpeg" | "png" | "webp")
}

/// 一張縮圖的位置：原生的完整路徑，以及邊框的實體像素。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub path: Arc<OsStr>,
    pub frame: u32,
}

impl Place {
    pub fn new(path: &Path, frame: u32) -> Self {
        Self {
            path: path.as_os_str().into(),
            frame,
        }
    }
}

/// 由開啟中的檔案取得的身分與版本。任何一項不同，就不能沿用先前的縮圖。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Version {
    pub volume: u64,
    pub file: u128,
    pub size: u64,
    pub created: i64,
    pub written: i64,
    /// 檔案系統記錄的最後變動。改回修改時間後，這個值仍會不同。
    pub changed: i64,
}

/// 沒有縮圖的原因。畫面一律顯示原本的圖示，不另外通知。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// 網路、連結、雲端、裝置等不讀取的項目。
    NotLocalFile,
    Unreadable,
    /// 讀取途中檔案有變動。
    Changed,
    TooLarge,
    Invalid,
    Animated,
    Cancelled,
}

pub struct Request {
    pub place: Place,
    /// 已有縮圖的版本；相同時不必讀取內容。
    pub known: Option<Version>,
    pub cancel: CancelToken,
    pub usage: Arc<Usage>,
}

#[derive(Debug)]
pub enum Loaded {
    /// 檔案與 `Request::known` 完全相同。
    Unchanged,
    Image(Version, Pixels),
}

pub struct PreviewRequest {
    pub path: std::path::PathBuf,
    /// 分別是左右、上下兩組中較大一側能提供的實體像素。
    pub frames: [(u32, u32); 2],
    pub cancel: CancelToken,
}

#[derive(Debug)]
pub struct PreviewImage {
    pub pixels: Pixels,
    pub original: (u32, u32),
    pub bytes: u64,
}

/// 讀取圖片的來源。測試以替身控制完成順序。
pub trait Source: Send + Sync {
    fn load(&self, request: Request) -> BoxFuture<'static, Result<Loaded, Failure>>;

    /// 僅提供縮圖的來源不支援預覽。
    fn preview(
        &self,
        _request: PreviewRequest,
    ) -> BoxFuture<'static, Result<PreviewImage, Failure>> {
        futures::future::ready(Err(Failure::Unreadable)).boxed()
    }
}

/// 目前與最高的位元組數。
#[derive(Debug, Default)]
pub struct Gauge {
    now: AtomicU64,
    peak: AtomicU64,
}

impl Gauge {
    pub fn now(&self) -> u64 {
        self.now.load(Ordering::Relaxed)
    }

    pub fn peak(&self) -> u64 {
        self.peak.load(Ordering::Relaxed)
    }

    fn hold(&self, bytes: u64) -> Held<'_> {
        let now = self.now.fetch_add(bytes, Ordering::Relaxed) + bytes;
        self.peak.fetch_max(now, Ordering::Relaxed);
        Held(self, bytes)
    }
}

struct Held<'a>(&'a Gauge, u64);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.now.fetch_sub(self.1, Ordering::Relaxed);
    }
}

/// 不屬於快取的暫存。
#[derive(Debug, Default)]
pub struct Usage {
    /// 讀入的檔案內容。
    pub input: Gauge,
    /// 解碼器的暫存，依檔頭估算。
    pub decoding: Gauge,
}

/// 讀取本機磁碟。
#[derive(Default)]
pub struct System {
    heavy: Arc<Mutex<()>>,
}

impl Source for System {
    fn preview(
        &self,
        request: PreviewRequest,
    ) -> BoxFuture<'static, Result<PreviewImage, Failure>> {
        let heavy = self.heavy.clone();
        async move {
            let (version, bytes) =
                windows::read(&windows::Local, &request.path, None, &request.cancel)?
                    .ok_or(Failure::Changed)?;
            let (pixels, original) =
                process(&bytes, &request.cancel, &heavy, &Usage::default(), |plan| {
                    decode::render(&bytes, plan, decode::Target::Preview(request.frames))
                })?;
            Ok(PreviewImage {
                pixels,
                original,
                bytes: version.size,
            })
        }
        .boxed()
    }

    fn load(&self, request: Request) -> BoxFuture<'static, Result<Loaded, Failure>> {
        let heavy = self.heavy.clone();
        async move { load(&windows::Local, &request, &heavy) }.boxed()
    }
}

/// 檢查、讀取、解碼並縮小。會讀取磁碟並耗用 CPU，不可在 UI 執行緒呼叫。
fn load(
    disk: &impl windows::Disk,
    request: &Request,
    heavy: &Mutex<()>,
) -> Result<Loaded, Failure> {
    let path = Path::new(&request.place.path);
    let Some((version, bytes)) = windows::read(disk, path, request.known, &request.cancel)? else {
        return Ok(Loaded::Unchanged);
    };
    let _input = request.usage.input.hold(bytes.capacity() as u64);
    let pixels = process(&bytes, &request.cancel, heavy, &request.usage, |plan| {
        decode::decode(&bytes, plan, request.place.frame)
    })?;
    Ok(Loaded::Image(version, pixels))
}

fn process<T>(
    bytes: &[u8],
    cancel: &CancelToken,
    heavy: &Mutex<()>,
    usage: &Usage,
    render: impl FnOnce(&decode::Plan) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let plan = decode::plan(bytes)?;
    let _turn =
        (plan.buffers > LIGHT_DECODE).then(|| heavy.lock().unwrap_or_else(PoisonError::into_inner));
    if cancel.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let _decoding = usage.decoding.hold(plan.buffers);
    // 解碼器遇到刻意破壞的檔案時可能中止，不能連帶結束程式。
    catch_unwind(AssertUnwindSafe(|| render(&plan))).unwrap_or(Err(Failure::Invalid))
}
