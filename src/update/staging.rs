//! 下載檔案的落地處：每次建立獨立的新檔，寫完後鎖住並從頭重驗，再連同控制代碼交出。
//!
//! 檔案從建立起就一直有控制代碼指著它，之後的重開與刪除都透過控制代碼進行，
//! 不再依路徑尋找，因此路徑被換掉也不會讀到或刪到別的檔案。

pub(super) mod records;
mod system;
#[cfg(test)]
pub(super) mod tests;

use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    io::{self, Seek, SeekFrom, Write},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

pub use system::FileIdentity;
#[cfg(test)]
pub(super) use system::system_time;
pub(super) use system::{
    Details, LowPriority, dispose, is_in_use, last_activity, local_app_data, open_for_removal,
    random_name,
};

use super::{
    Version,
    verify::{PackageError, Selection, VerifiedManifest, VerifiedPackage},
};
use crate::{enumerate::ListError, paths};
use records::{Origin, Record};

/// `LocalAppData` 之下的專用位置，逐層建立與檢查。
const PRODUCT: &str = "FolderHelm";
const UPDATES: &str = "updates";
/// 建檔紀錄與暫存檔分開存放，見 `records`。
const RECORDS: &str = "update-records";
/// 更新進行期間由主程式與交接程序持有。內容沒有意義，檔案會一直留著。
const LOCK_FILE: &str = "install.lock";
/// 讀寫更新結果時短暫持有。與更新專用的鎖分開，交接程序持鎖期間仍可領取結果。
const RECORD_LOCK_FILE: &str = "install-result.lock";
/// 撞名時最多換名的次數。
const MAX_NAMES: u32 = 10;

#[derive(Debug)]
pub enum StagingError {
    /// 路徑不在本機，或中途經過連結、掛接點等重解析點。
    UnsafePath,
    /// 檔案不再是當初建立的那一個，或多了其他名稱。
    Replaced,
    Io(io::Error),
}

impl fmt::Display for StagingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsafePath => f.write_str("更新暫存位置不在本機或經過連結，已停止更新。"),
            Self::Replaced => f.write_str("更新暫存檔遭到更動，已停止更新。"),
            Self::Io(error) => write!(f, "無法存放更新套件：{error}"),
        }
    }
}

impl std::error::Error for StagingError {}

impl From<io::Error> for StagingError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// 專用資料夾。持有期間，自己的兩層資料夾都不能被改名或刪除。
#[derive(Debug)]
pub struct Folder {
    root: PathBuf,
    path: PathBuf,
    /// 系統回報的實際路徑，用來確認檔案真的建立在這裡。
    actual: Vec<u16>,
    _guards: [File; 2],
}

impl Folder {
    /// 在 `root`（正式流程為 `LocalAppData`）之下開啟專用資料夾，沒有就建立。
    pub fn open(root: &Path) -> Result<Self, StagingError> {
        Self::enter(root, UPDATES, true)
    }

    /// 開啟既有的專用資料夾，檢查與 [`open`](Self::open) 相同；不存在時為 `None`，不會建立。
    pub(super) fn open_existing(root: &Path) -> Result<Option<Self>, StagingError> {
        Self::enter_existing(root, UPDATES)
    }

    /// 保留建檔紀錄的資料夾，沒有就建立。
    fn open_records(root: &Path) -> Result<Self, StagingError> {
        Self::enter(root, RECORDS, true)
    }

    fn open_existing_records(root: &Path) -> Result<Option<Self>, StagingError> {
        Self::enter_existing(root, RECORDS)
    }

    fn enter_existing(root: &Path, name: &str) -> Result<Option<Self>, StagingError> {
        match Self::enter(root, name, false) {
            Err(StagingError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            opened => opened.map(Some),
        }
    }

    fn enter(root: &Path, name: &str, create: bool) -> Result<Self, StagingError> {
        check_path(root)?;
        let mut path = root.to_path_buf();
        // 每一層都先鎖住、確認不是連結，才往下建立，避免在連結的目的地留下資料夾。
        let mut enter = |name| {
            path.push(name);
            if create {
                match std::fs::create_dir(&path) {
                    Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                        return Err(StagingError::Io(error));
                    }
                    _ => {}
                }
            }
            let guard = system::hold_folder(&path)?;
            if !system::Details::read(&guard)?.is_plain_folder() {
                return Err(StagingError::UnsafePath);
            }
            Ok(guard)
        };
        let guards = [enter(PRODUCT)?, enter(name)?];
        // 上層在鎖住之前可能被換過，因此鎖住後再檢查一次整條路徑。
        check_path(&path)?;
        Ok(Self {
            actual: system::actual_path(&guards[1])?,
            root: root.into(),
            path,
            _guards: guards,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 取得更新專用的鎖。其他程式持有時為 `None`；持有者結束後由系統自動釋放。
    pub fn lock(&self) -> Result<Option<File>, StagingError> {
        self.try_lock(LOCK_FILE)
    }

    /// 不等待地同時取得兩個鎖；任何一個有人持有時為 `None`。只能短暫持有。
    ///
    /// 領取結果的程式若只拿不到更新專用的鎖，會以為更新正在進行。同時持有結果的鎖，
    /// 它就會等待而不會誤判。順序與其他流程相同，先取得結果的鎖。
    pub(super) fn try_lock_both(&self) -> Result<Option<Locks>, StagingError> {
        let Some(record) = self.try_lock(RECORD_LOCK_FILE)? else {
            return Ok(None);
        };
        let update = self.lock()?;
        Ok(update.map(|update| Locks {
            _update: update,
            _record: record,
        }))
    }

    /// `file` 目前是否正好是這個資料夾之下名為 `name` 的項目。
    pub(super) fn holds(&self, file: &File, name: &OsStr) -> io::Result<bool> {
        Ok(system::is_child(
            &system::actual_path(file)?,
            &self.actual,
            name,
        ))
    }

    /// 等待並取得更新結果的鎖。持有期間只能讀寫結果，不可等待其他鎖或程序。
    pub fn lock_record(&self, limit: Duration) -> Result<File, StagingError> {
        let deadline = Instant::now() + limit;
        loop {
            let lock = self.try_lock(RECORD_LOCK_FILE)?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            if let Some(lock) = lock {
                return Ok(lock);
            }
            thread::sleep(left.min(Duration::from_millis(10)));
        }
    }

    fn try_lock(&self, name: &str) -> Result<Option<File>, StagingError> {
        let file = match system::open_exclusive(&self.path.join(name)) {
            Err(error) if is_in_use(&error) => return Ok(None),
            opened => opened?,
        };
        self.check_lock(&file, name)?;
        Ok(Some(file))
    }

    /// `file` 就是更新專用的鎖，而且確實沒有與別人共用。
    pub fn confirm_lock(&self, file: &File) -> Result<(), StagingError> {
        self.check_lock(file, LOCK_FILE)?;
        // 持有者若允許共用，這裡就能開啟；獨占開啟則無法分辨兩者。
        match File::open(self.path.join(LOCK_FILE)) {
            Err(error) if is_in_use(&error) => Ok(()),
            _ => Err(StagingError::Replaced),
        }
    }

    fn check_lock(&self, file: &File, name: &str) -> Result<(), StagingError> {
        let details = system::Details::read(file)?;
        let place = system::actual_path(file)?;
        let expected = system::is_child(&place, &self.actual, name.as_ref());
        if !details.is_plain_file() || details.links != 1 || !expected {
            return Err(StagingError::UnsafePath);
        }
        Ok(())
    }

    /// 獨占建立新檔。同名項目不論是什麼都不碰，改用下一個名稱。
    pub fn create(
        self,
        mut next_name: impl FnMut() -> io::Result<String>,
    ) -> Result<Draft, Failure> {
        let mut attempt = 1;
        let (path, file) = loop {
            let path = self.path.join(next_name().map_err(Failure::clean)?);
            match system::create_new(&path) {
                Ok(file) => break (path, file),
                // 同名的是資料夾時，系統回報的是「拒絕存取」而不是「已存在」。
                Err(_) if attempt < MAX_NAMES && std::fs::symlink_metadata(&path).is_ok() => {
                    attempt += 1;
                }
                Err(error) => return Err(Failure::clean(error)),
            }
        };
        // 取得錨點失敗時檔案還沒有內容，但已無法安全確認身分，只能記下位置。
        let anchored = system::reopen_for_attributes(&file)
            .and_then(|anchor| Ok((system::Details::read(&anchor)?, anchor)));
        let (details, anchor) = match anchored {
            Ok(anchored) => anchored,
            Err(error) => {
                return Err(Failure {
                    reason: error.into(),
                    leftover: Some(path),
                });
            }
        };
        let place = Place {
            folder: self,
            path,
            identity: details.identity,
            created: details.created,
            anchor,
        };
        match place.check(&file) {
            Ok(()) => Ok(Draft { file, place }),
            Err(reason) => {
                drop(file);
                Err(place.abandon(reason))
            }
        }
    }
}

/// 兩個鎖。先放開更新專用的鎖，再放開結果的鎖。
pub(super) struct Locks {
    _update: File,
    _record: File,
}

/// 檔案由哪個步驟建立。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    /// 依簽章清單驗證過的安裝套件。
    Package,
    /// 交接程式的副本。
    Updater,
}

/// 建立檔案時取得的證據：來源、名稱、檔案身分、建立時間、長度與整檔 SHA-256。
///
/// 只有兩種來源：仍握有該檔案的 [`ReadyPackage`] 或 [`Sealed`]，或 `cleanup::startup` 重新驗證過
/// 來源的紀錄。其他模組無法組成，也不能只憑路徑、檔名或紀錄檔取得。
///
/// ```compile_fail,E0451
/// use folderhelm::update::cleanup::Evidence;
/// fn forge(real: Evidence) -> Evidence {
///     Evidence { name: "別的檔案.msi".into(), ..real }
/// }
/// ```
#[derive(Clone, Debug)]
pub struct Evidence {
    pub(super) source: Source,
    pub(super) name: OsString,
    pub(super) identity: FileIdentity,
    pub(super) created: u64,
    pub(super) size: u64,
    pub(super) sha256: [u8; 32],
}

/// 失敗的原因，以及沒能安全刪除的檔案。
#[derive(Debug)]
pub struct Failure<E = StagingError> {
    pub reason: E,
    /// 本次建立、但無法確認後刪除的檔案，留待日後清理。
    pub leftover: Option<PathBuf>,
}

impl Failure {
    fn clean(error: impl Into<StagingError>) -> Self {
        Self {
            reason: error.into(),
            leftover: None,
        }
    }
}

/// 本次建立的檔案，以及證明它身分的控制代碼。
#[derive(Debug)]
struct Place {
    path: PathBuf,
    identity: FileIdentity,
    created: u64,
    /// 只能讀取屬性，不妨礙其他程式開啟；持有期間檔案識別碼不會被重複使用。
    anchor: File,
    folder: Folder,
}

impl Place {
    /// 確認控制代碼指的是本次建立的檔案，仍在原位，而且只有一個名稱。
    fn check(&self, file: &File) -> Result<(), StagingError> {
        let details = system::Details::read(file)?;
        if details.identity != self.identity || !details.is_plain_file() || details.links != 1 {
            return Err(StagingError::Replaced);
        }
        let name = self.path.file_name().unwrap_or_default();
        if !system::is_child(&system::actual_path(file)?, &self.folder.actual, name) {
            return Err(StagingError::Replaced);
        }
        Ok(())
    }

    fn evidence(&self, source: Source, size: u64, sha256: [u8; 32]) -> Evidence {
        Evidence {
            source,
            name: self.path.file_name().unwrap_or_default().into(),
            identity: self.identity,
            created: self.created,
            size,
            sha256,
        }
    }

    /// 留下紀錄，讓之後的啟動能證明這個檔案的來源。
    fn record(&self, evidence: Evidence, origin: Origin) -> Result<(), StagingError> {
        let name = evidence.name.into_string();
        let record = Record {
            name: name.map_err(|_| io::Error::from(io::ErrorKind::InvalidFilename))?,
            identity: evidence.identity,
            created: evidence.created,
            size: evidence.size,
            sha256: evidence.sha256,
            origin,
        };
        records::save(&self.folder.root, &record)
    }

    /// 刪除檔案，成功後一併回收紀錄。回傳留下的檔案。
    fn remove(self) -> Option<PathBuf> {
        let (root, identity) = (self.folder.root.clone(), self.identity);
        let name = self.path.file_name().and_then(OsStr::to_str);
        let name = name.map(ToOwned::to_owned);
        let leftover = self.abandon(()).leftover;
        if leftover.is_none()
            && let Some(name) = name
        {
            // 留下的紀錄沒有作用，清理時會再回收。
            let _ = records::forget(&root, &name, identity);
        }
        leftover
    }

    /// 刪除本次建立的檔案；其他控制代碼必須先關閉。
    fn abandon<E>(self, reason: E) -> Failure<E> {
        let removed = system::delete(&self.anchor);
        Failure {
            reason,
            leftover: removed.is_err().then_some(self.path),
        }
    }
}

/// 尚在寫入的檔案。寫入期間其他程式不能寫入、改名或刪除。
#[derive(Debug)]
pub struct Draft {
    file: File,
    place: Place,
}

impl Write for Draft {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Draft {
    /// 落盤後改為唯讀鎖定。鎖定後的內容仍須由呼叫端驗證。
    fn lock_down(self) -> Result<(File, Place), Failure> {
        let Self { file, place } = self;
        let written = file.sync_all();
        // 安裝程式開啟檔案時不允許別人握有寫入權，因此必須先放掉寫入用的控制代碼。
        // 兩者之間雖有空檔，但鎖定後才驗證，期間的任何更動都會被發現。
        drop(file);
        let locked = written
            .and_then(|()| system::reopen_locked(&place.anchor))
            .map_err(StagingError::from)
            .and_then(|locked| place.check(&locked).map(|()| locked));
        match locked {
            Ok(locked) => Ok((locked, place)),
            Err(reason) => Err(place.abandon(reason)),
        }
    }

    /// 落盤、鎖定，並確認整個檔案的 SHA-256。
    pub fn seal(self, sha256: &[u8; 32]) -> Result<Sealed, Failure> {
        let (mut file, place) = self.lock_down()?;
        match hash_file(&mut file) {
            Ok(actual) if actual == *sha256 => Ok(Sealed {
                file,
                place,
                sha256: actual,
            }),
            Ok(_) => {
                drop(file);
                Err(place.abandon(StagingError::Replaced))
            }
            Err(error) => {
                drop(file);
                Err(place.abandon(error.into()))
            }
        }
    }

    /// 落盤後改為唯讀鎖定，並從頭重驗整個檔案。
    pub fn finish(self, manifest: &VerifiedManifest) -> Result<ReadyPackage, Failure<FinishError>> {
        let (file, place) = self.lock_down().map_err(|failure| Failure {
            reason: FinishError::Staging(failure.reason),
            leftover: failure.leftover,
        })?;
        match VerifiedPackage::from_start(manifest, file) {
            Ok(package) => Ok(ReadyPackage {
                package,
                place,
                proof: None,
            }),
            Err(reason) => Err(place.abandon(FinishError::Package(reason))),
        }
    }

    pub fn discard<E>(self, reason: E) -> Failure<E> {
        drop(self.file);
        self.place.abandon(reason)
    }
}

/// 從頭計算整個檔案的 SHA-256。
pub(super) fn hash_file(file: &mut File) -> io::Result<[u8; 32]> {
    file.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    io::copy(file, &mut hasher)?;
    Ok(hasher.finalize().into())
}

/// 內容已核對並鎖住的輔助檔案。持有期間不能被寫入、改名或刪除。
#[derive(Debug)]
pub struct Sealed {
    file: File,
    place: Place,
    sha256: [u8; 32],
}

impl Sealed {
    pub fn path(&self) -> &Path {
        &self.place.path
    }

    /// 日後清理所需的證據。必須在放掉檔案之前取得。
    pub fn evidence(&self) -> io::Result<Evidence> {
        let size = system::Details::read(&self.file)?.size;
        Ok(self.place.evidence(Source::Updater, size, self.sha256))
    }

    /// 這是 `version` 安裝版程式的副本，留下紀錄供日後清理。失敗不影響更新。
    pub(super) fn record_updater(&self, version: Version) -> Result<(), StagingError> {
        let version = version.to_string();
        let origin = Origin::Updater { version };
        self.place.record(self.evidence()?, origin)
    }

    /// 解除鎖定並刪除。無法刪除時回傳留下的檔案。
    pub fn discard(self) -> Option<PathBuf> {
        drop(self.file);
        self.place.remove()
    }
}

/// 更新清單與簽章的原始內容，讓接手的程序可以自行重新驗簽。
#[derive(Clone, Debug)]
pub(super) struct Proof {
    pub manifest: Vec<u8>,
    pub signature: Vec<u8>,
}

#[derive(Debug)]
pub enum FinishError {
    Staging(StagingError),
    Package(PackageError),
}

/// 可以交給安裝程式的套件。持有期間檔案不能被寫入、改名或刪除，其他程式仍可讀取。
///
/// **必須持有到安裝程式使用完畢**；先放掉再依路徑使用，等於沒有驗證過。
/// 放掉時不會刪除檔案，不再需要時請呼叫 [`discard`](Self::discard)。
#[derive(Debug)]
pub struct ReadyPackage {
    package: VerifiedPackage<File>,
    place: Place,
    proof: Option<Proof>,
}

impl ReadyPackage {
    pub(super) fn with_proof(self, proof: Proof) -> Self {
        Self {
            proof: Some(proof),
            ..self
        }
    }

    pub(super) fn proof(&self) -> Option<&Proof> {
        self.proof.as_ref()
    }

    /// 對同一個檔案再開一個鎖，供另一個程序接手；兩個鎖各自有效。
    pub(super) fn second_lock(&self) -> io::Result<File> {
        system::reopen_locked(&self.place.anchor)
    }

    /// 接手其他程序交來的檔案。
    ///
    /// 交來的控制代碼只用來找到檔案；這裡會另開自己的鎖，並重新核對位置、身分與整檔內容，
    /// 因此不依賴對方是否真的鎖住。
    pub(super) fn adopt(
        root: &Path,
        given: &File,
        identity: FileIdentity,
        manifest: &VerifiedManifest,
    ) -> Result<Self, FinishError> {
        let take = || {
            let folder = Folder::open(root)?;
            let actual = system::actual_path(given)?;
            let name = actual.rsplit(|&unit| unit == u16::from(b'\\')).next();
            let name = OsString::from_wide(name.unwrap_or_default());
            let anchor = system::reopen_for_attributes(given)?;
            let place = Place {
                path: folder.path.join(name),
                identity,
                created: system::Details::read(&anchor)?.created,
                anchor,
                folder,
            };
            let file = system::reopen_locked(&place.anchor)?;
            place.check(&file)?;
            Ok((file, place))
        };
        let (file, place) = take().map_err(FinishError::Staging)?;
        let package = VerifiedPackage::from_start(manifest, file).map_err(FinishError::Package)?;
        Ok(Self {
            package,
            place,
            proof: None,
        })
    }

    /// 檔案仍是原來那一個，而且還在原位。內容由鎖定保證不變。
    pub(super) fn check(&self) -> Result<(), StagingError> {
        self.place.check(&self.place.anchor)
    }

    pub fn version(&self) -> Version {
        self.package.manifest().version()
    }

    pub fn manifest(&self) -> &VerifiedManifest {
        self.package.manifest()
    }

    /// 已驗證檔案的路徑，只在持有本物件期間有效。
    pub fn path(&self) -> &Path {
        &self.place.path
    }

    pub fn identity(&self) -> FileIdentity {
        self.place.identity
    }

    /// 日後清理所需的證據。必須在放掉套件之前取得。
    pub fn evidence(&self) -> Evidence {
        let manifest = self.package.manifest();
        self.place
            .evidence(Source::Package, manifest.size(), *manifest.sha256())
    }

    /// 留下原始清單、簽章與當時的選擇，供日後清理時重新驗證。失敗不影響更新。
    pub(super) fn record(&self, selection: Selection) -> Result<(), StagingError> {
        let missing = || io::Error::from(io::ErrorKind::InvalidInput);
        let proof = self.proof.as_ref().ok_or_else(missing)?;
        let manifest = String::from_utf8(proof.manifest.clone()).map_err(io::Error::other)?;
        let origin = Origin::Package {
            current: selection.current.to_string(),
            chosen: selection.chosen.to_string(),
            manifest,
            signature: proof.signature.clone(),
        };
        self.place.record(self.evidence(), origin)
    }

    /// 不使用這個套件，解除鎖定並刪除。無法刪除時回傳留下的檔案。
    pub fn discard(self) -> Result<(), PathBuf> {
        drop(self.package);
        match self.place.remove() {
            Some(path) => Err(path),
            None => Ok(()),
        }
    }
}

/// 整條路徑都在本機，而且沒有任何重解析點。
fn check_path(path: &Path) -> Result<(), StagingError> {
    let checked =
        paths::check_local_with(path, |_| paths::is_local(path), system::is_reparse_point);
    match checked {
        Ok(()) => Ok(()),
        Err(ListError::NotLocal | ListError::Redirected) => Err(StagingError::UnsafePath),
        Err(error) => Err(StagingError::Io(io::Error::other(error.to_string()))),
    }
}
