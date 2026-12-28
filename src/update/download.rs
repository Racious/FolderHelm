//! 從官方發行頁下載使用者選定的版本，驗證後交出鎖定的安裝套件。不啟動安裝。
//!
//! 順序固定：公鑰與版本 → 安裝狀態 → 清單與簽章 → 套件。前一項不通過，就不會進行下一項。
//! 錯誤訊息不包含網址，因為 GitHub 的附件網址帶有暫時的存取簽名。

pub(super) mod origin;
#[cfg(test)]
pub(super) mod tests;

use std::{
    fmt,
    io::Write,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use origin::{Origin, WinHttp};

pub use super::staging::{FileIdentity, ReadyPackage, StagingError};
use super::{
    CheckError, Version,
    http::Exchange,
    installed::{self, NotInstalled},
    staging::{self, FinishError, Folder, Proof},
    verify::{
        MAX_MANIFEST_SIZE, ManifestError, PackageError, Selection, VerifiedManifest,
        production::PUBLIC_KEY, verify_manifest,
    },
};

/// 僅限舊 MSI 更新的開關。關閉時不提供公鑰，下載、安裝交接與清理都會在開始前停止。
/// 完成隔離環境的實裝驗收之前不可改為 `true`，也不能由參數、環境變數或設定更改。
const ENABLED: bool = false;

/// 驗證更新清單的正式公鑰，隨程式編譯。更新尚未開放，因此目前是 `None`。
pub(super) const TRUSTED_KEY: Option<&[u8]> = if ENABLED { Some(&PUBLIC_KEY) } else { None };

/// 更新是否已開放，而且內建的公鑰可用。否則下載與安裝都會在開始前停止。
pub fn trust_available() -> bool {
    is_usable(TRUSTED_KEY)
}

pub(super) fn is_usable(key: Option<&[u8]>) -> bool {
    let newer = Selection {
        current: Version::new(0, 0, 0),
        chosen: Version::new(0, 0, 1),
    };
    check_before_connecting(key, newer).is_ok()
}

const MANIFEST_NAME: &str = "FolderHelm-update.json";
const SIGNATURE_NAME: &str = "FolderHelm-update.json.sig";
const SIGNATURE_SIZE: usize = 64;
const CHUNK: usize = 64 * 1024;

const LIMITS: Limits = Limits {
    step: Duration::from_secs(15),
    documents: Duration::from_secs(60),
    package: Duration::from_secs(30 * 60),
};

struct Limits {
    /// 每個網路階段的上限。取消與總期限在呼叫返回後生效；建立連線一次呼叫包含
    /// 查詢名稱、連線、送出與等待回應，各有這個上限。
    step: Duration,
    /// 清單與簽章合計的期限。
    documents: Duration,
    /// 下載套件的期限。
    package: Duration,
}

/// 由其他執行緒要求停止下載。
#[derive(Clone, Debug, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// 正在取得並驗證更新清單。
    CheckingManifest,
    /// 已寫入的位元組數；`total` 取自驗證過的清單。
    Downloading { received: u64, total: u64 },
    /// 下載完成，正在重驗整個檔案。
    Verifying,
}

#[derive(Debug)]
pub enum DownloadError {
    /// 不是安裝版，只能使用免安裝流程。
    NotInstalled(NotInstalled),
    Connection(CheckError),
    Manifest(ManifestError),
    Package(PackageError),
    Staging(StagingError),
    Cancelled,
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled(reason) => write!(f, "無法自動更新：{reason}。"),
            Self::Connection(error) => error.fmt(f),
            Self::Manifest(error) => error.fmt(f),
            Self::Package(error) => error.fmt(f),
            Self::Staging(error) => error.fmt(f),
            Self::Cancelled => f.write_str("已取消下載。"),
        }
    }
}

impl std::error::Error for DownloadError {}

impl From<CheckError> for DownloadError {
    fn from(error: CheckError) -> Self {
        Self::Connection(error)
    }
}

impl From<ManifestError> for DownloadError {
    fn from(error: ManifestError) -> Self {
        Self::Manifest(error)
    }
}

impl From<FinishError> for DownloadError {
    fn from(error: FinishError) -> Self {
        match error {
            FinishError::Staging(error) => Self::Staging(error),
            FinishError::Package(error) => Self::Package(error),
        }
    }
}

/// 下載失敗。沒有交出任何套件，可以重試。
pub type Failure = staging::Failure<DownloadError>;

fn stopped(reason: impl Into<DownloadError>) -> Failure {
    Failure {
        reason: reason.into(),
        leftover: None,
    }
}

/// 下載並驗證使用者選定的版本。會連線、寫檔並長時間等待，只能在背景執行緒呼叫。
///
/// 只有安裝版可以使用；公鑰、來源與存放位置都固定在程式內。`progress` 在同一個執行緒上呼叫，
/// 應盡快返回。
///
/// 套件只能由這裡取得，不能自行組成：
///
/// ```compile_fail,E0451
/// use folderhelm::update::download::ReadyPackage;
/// fn forge(real: ReadyPackage) -> ReadyPackage {
///     let ReadyPackage { package, place, proof } = real;
///     ReadyPackage { package, place, proof }
/// }
/// ```
pub fn download(
    chosen: Version,
    cancellation: &Cancellation,
    progress: &mut dyn FnMut(Progress),
) -> Result<ReadyPackage, Failure> {
    let selection = Selection {
        current: Version::current(),
        chosen,
    };
    check_before_connecting(TRUSTED_KEY, selection).map_err(stopped)?;
    let installation =
        installed::identify().map_err(|reason| stopped(DownloadError::NotInstalled(reason)))?;
    // `identify` 只接受與執行中程式同版的安裝，這裡再確認一次比較版本的基準。
    if installation.version() != selection.current {
        return Err(stopped(DownloadError::NotInstalled(
            NotInstalled::VersionMismatch,
        )));
    }
    let root =
        staging::local_app_data().map_err(|error| stopped(DownloadError::Staging(error.into())))?;
    let job = Job {
        origin: &WinHttp,
        trusted_key: TRUSTED_KEY,
        root: &root,
        selection,
        limits: LIMITS,
        cancellation,
    };
    job.run(progress)
}

/// 沿用固定的 GitHub 來源、HTTPS 轉址限制與取消機制讀取 Velopack 附件。
#[cfg(not(feature = "acceptance"))]
pub(super) fn attachment(
    origin: &dyn Origin,
    chosen: Version,
    name: &str,
    limit: u64,
    cancellation: &Cancellation,
    document_deadline: Option<Instant>,
    mut notify: impl FnMut(u64),
) -> Result<Vec<u8>, DownloadError> {
    let job = Job {
        origin,
        trusted_key: None,
        root: Path::new(""),
        selection: Selection {
            current: Version::current(),
            chosen,
        },
        limits: LIMITS,
        cancellation,
    };
    let mut bytes = Vec::new();
    let deadline = document_deadline.unwrap_or_else(|| Instant::now() + LIMITS.package);
    let received = job.receive(name, limit, deadline, &mut |chunk| {
        bytes.extend_from_slice(chunk);
        notify(bytes.len() as u64);
        Ok(())
    })?;
    if received.more {
        return Err(CheckError::TooLarge.into());
    }
    Ok(bytes)
}

fn check_before_connecting(
    trusted_key: Option<&[u8]>,
    selection: Selection,
) -> Result<(), ManifestError> {
    // 驗證程式最先檢查公鑰；以空的內容呼叫，只看公鑰是否可用。
    match verify_manifest(trusted_key, &[], &[], selection) {
        Err(error @ (ManifestError::MissingKey | ManifestError::UnusableKey)) => return Err(error),
        _ => {}
    }
    if selection.chosen <= selection.current {
        return Err(ManifestError::NotNewer);
    }
    Ok(())
}

/// 一次下載。連線、公鑰與資料夾由 [`download`] 填入固定值；只有模組內的測試會換掉。
struct Job<'a> {
    origin: &'a dyn Origin,
    trusted_key: Option<&'a [u8]>,
    root: &'a Path,
    selection: Selection,
    limits: Limits,
    cancellation: &'a Cancellation,
}

/// 讀取一份附件的結果。
struct Received {
    count: u64,
    /// 內容比允許的更長，已停止讀取。
    more: bool,
}

impl Job<'_> {
    fn run(&self, progress: &mut dyn FnMut(Progress)) -> Result<ReadyPackage, Failure> {
        if self.cancellation.is_cancelled() {
            return Err(stopped(DownloadError::Cancelled));
        }
        progress(Progress::CheckingManifest);
        let (manifest, proof) = self.manifest().map_err(stopped)?;

        let mut draft = Folder::open(self.root)
            .map_err(|error| stopped(DownloadError::Staging(error)))?
            .create(|| {
                let stem = manifest.asset();
                let stem = stem.trim_end_matches(".msi");
                Ok(format!("{stem}-{}.msi", staging::random_name()?))
            })
            .map_err(|failure| Failure {
                reason: DownloadError::Staging(failure.reason),
                leftover: failure.leftover,
            })?;
        if let Err(reason) = self.package(&manifest, &mut draft, progress) {
            return Err(draft.discard(reason));
        }
        progress(Progress::Verifying);
        if self.cancellation.is_cancelled() {
            return Err(draft.discard(DownloadError::Cancelled));
        }
        let package = draft.finish(&manifest).map_err(|failure| Failure {
            reason: failure.reason.into(),
            leftover: failure.leftover,
        })?;
        // 驗證大檔案需要時間；期間取消就不再交出。
        if self.cancellation.is_cancelled() {
            return Err(Failure {
                reason: DownloadError::Cancelled,
                leftover: package.discard().err(),
            });
        }
        let package = package.with_proof(proof);
        // 只供日後清理。寫不進去時，檔案若刪不掉就會留下，不影響更新。
        let _ = package.record(self.selection);
        Ok(package)
    }

    fn manifest(&self) -> Result<(VerifiedManifest, Proof), DownloadError> {
        check_before_connecting(self.trusted_key, self.selection)?;
        let deadline = Instant::now() + self.limits.documents;
        let fetch = |name, limit: usize| {
            let mut bytes = Vec::new();
            let received = self.receive(name, limit as u64, deadline, &mut |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            })?;
            Ok::<_, DownloadError>((bytes, received.more))
        };
        let (manifest, more) = fetch(MANIFEST_NAME, MAX_MANIFEST_SIZE)?;
        if more {
            return Err(ManifestError::TooLarge.into());
        }
        let (signature, more) = fetch(SIGNATURE_NAME, SIGNATURE_SIZE)?;
        if more {
            return Err(ManifestError::SignatureLength.into());
        }
        let verified = verify_manifest(self.trusted_key, &manifest, &signature, self.selection)?;
        let proof = Proof {
            manifest,
            signature,
        };
        Ok((verified, proof))
    }

    fn package(
        &self,
        manifest: &VerifiedManifest,
        file: &mut impl Write,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), DownloadError> {
        let total = manifest.size();
        let deadline = Instant::now() + self.limits.package;
        let mut written = 0;
        self.remaining(deadline)?;
        progress(Progress::Downloading { received: 0, total });
        let received = self.receive(&manifest.asset(), total, deadline, &mut |chunk| {
            file.write_all(chunk)
                .map_err(|error| DownloadError::Staging(error.into()))?;
            self.remaining(deadline)?;
            written += chunk.len() as u64;
            progress(Progress::Downloading {
                received: written,
                total,
            });
            Ok(())
        })?;
        // 內容在落地後由整檔驗證核對；這裡只先擋下長度不對的情況。
        if received.more {
            return Err(DownloadError::Package(PackageError::TooLong));
        }
        if received.count < total {
            let actual = received.count;
            return Err(DownloadError::Package(PackageError::Truncated { actual }));
        }
        Ok(())
    }

    /// 取得一份附件，把不超過 `limit` 的內容交給 `sink`。最多多讀一個位元組，用來確認已到結尾。
    fn receive(
        &self,
        name: &str,
        limit: u64,
        deadline: Instant,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), DownloadError>,
    ) -> Result<Received, DownloadError> {
        let mut exchange = self.connect(name, deadline)?;
        // 宣告的長度只用來提早拒絕；沒有宣告或宣告不實，都由下面的實際計數把關。
        if exchange
            .content_length()
            .is_some_and(|length| length > limit)
        {
            return Ok(Received {
                count: 0,
                more: true,
            });
        }
        let mut buffer = vec![0; CHUNK];
        let mut count = 0;
        loop {
            let left = limit - count;
            let wanted = buffer.len().min(left as usize + 1);
            let read = self.after_wait(deadline, exchange.read(&mut buffer[..wanted]))?;
            if read == 0 {
                return Ok(Received { count, more: false });
            }
            if read as u64 > left {
                return Ok(Received { count, more: true });
            }
            sink(&buffer[..read])?;
            self.remaining(deadline)?;
            count += read as u64;
        }
    }

    /// 由官方網址開始，逐次檢查轉址，直到取得完整的成功回應。
    fn connect(&self, name: &str, deadline: Instant) -> Result<Exchange, DownloadError> {
        let mut place = origin::asset(self.selection.chosen, name);
        for _ in 0..=origin::MAX_REDIRECTS {
            let step = self.limits.step.min(self.remaining(deadline)?);
            let exchange = self.after_wait(deadline, self.origin.open(&place, step))?;
            match exchange.status {
                200 => return Ok(exchange),
                301 | 302 | 303 | 307 | 308 => {
                    place = exchange
                        .location()
                        .and_then(|location| origin::redirect(&location))
                        .ok_or(CheckError::Redirected)?;
                }
                403 | 429 => return Err(CheckError::RateLimited.into()),
                code => return Err(CheckError::Status(code).into()),
            }
        }
        Err(CheckError::Redirected.into())
    }

    /// 網路等待返回後，先確認沒有取消或逾時，才採用結果。
    ///
    /// 等待無法中途打斷，因此期間發生的取消與逾時都在這裡生效，並優先於連線錯誤。
    fn after_wait<T>(
        &self,
        deadline: Instant,
        result: Result<T, CheckError>,
    ) -> Result<T, DownloadError> {
        self.remaining(deadline)?;
        Ok(result?)
    }

    /// 距離期限的時間；已取消或已到期則為錯誤。
    fn remaining(&self, deadline: Instant) -> Result<Duration, DownloadError> {
        if self.cancellation.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(CheckError::Timeout.into());
        }
        // WinHTTP 以毫秒計時，且把 0 當成不限時間。
        Ok(left.max(Duration::from_millis(1)))
    }
}
