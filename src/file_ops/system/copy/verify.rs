//! 複製後的完整內容核對。先把複本寫進磁碟，再重新讀取兩端，逐位元組比對。
//! 不更動來源與複本的內容，也不刪除任何項目。任何無法確認的情況都回傳錯誤。
//!
//! 保護與有效期：
//! - 比對單一檔案期間，主內容與每個資料串流都以不共用寫入及刪除的方式開啟，比對完即釋放。
//! - 最後確認時重新取得保護，核對身分、大小、時間與串流名單，並在保護之下再比對一次內容，
//!   一直持有到 [`Protection`] 被釋放。因此交付時，整個頂層項目的兩端檔案與既有串流
//!   都是比對過的內容，而且他人無法改寫、刪除、改名或替換。
//!   透過記憶體對應的改寫可能延後更新時間，只看時間會漏掉，所以不能省略這次比對。
//! - 他人仍留有可寫入的記憶體對應時，系統會拒絕開啟，因此不會核可。
//! - 呼叫端釋放 [`Protection`] 之後，[`Evidence`] 只是過去的紀錄，不能再當成內容仍一致。
//!   需要刪除來源時，複本那一端的保護必須持有到刪除結束，來源也不能出現未受保護的空檔。
//!   [`Mark::confirm`] 只能排除替換與一般寫入，不能單獨作為內容未變的依據。
//!
//! 保護不涵蓋的情況：
//! - 系統不會因為資料夾或檔案被開啟就阻擋新增項目、新增串流或更改屬性。交付前會全部重查一次，
//!   重查某項之後才新增的不會發現。既有內容不受影響，但刪除來源前必須再查。
use super::*;
use crate::file_ops::system::volume::Qualified;
use std::os::windows::fs::FileExt;

const UNFINISHED: Error = Error::Invalid("項目未完整複製，無法核對");
const CONTENT: Error = Error::Invalid("複本內容與原檔不同");
const STREAMS: Error = Error::Invalid("複本的附加資料與原檔不同");
const LISTING: Error = Error::Invalid("資料夾內的項目不一致");
const FOLDER_DATA: Error = Error::Invalid("資料夾帶有附加資料，複製時不會保留");
const SHORT: Error = Error::Invalid("讀取不完整，無法確認內容");
const SECTOR: Error = Error::Invalid("無法確認磁碟的讀取單位");
const REMOTE: Error = Error::Invalid("略過僅存於雲端的項目");
const READONLY: Error = Error::Invalid("無法還原複本的唯讀屬性");

/// 檔案主內容在串流名單中的名稱。
pub(super) const MAIN: &str = "::$DATA";
const ALIGN: usize = 4096;
const CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::file_ops) enum Stage {
    Flushing,
    Comparing,
    Confirming,
}
#[derive(Clone, Debug)]
pub(in crate::file_ops) struct Status {
    pub stage: Stage,
    pub name: String,
    /// 已比對的位元組，含具名資料串流。只在 Comparing 增加。
    pub bytes: u64,
    /// Flushing 時逐檔累加，進入 Comparing 後固定。
    pub total: u64,
    /// 最後確認時再次比對的位元組，同樣以 total 為總數。只在 Confirming 增加。
    pub confirmed: u64,
    /// 此階段已完成的檔案數。
    pub done: usize,
    pub count: usize,
}
/// 回傳 false 要求取消。可在這裡等候繼續。
pub(in crate::file_ops) type Tick<'a> = dyn FnMut(&Status) -> bool + 'a;
/// 失敗時附上無法確認的項目。
type Located<T> = std::result::Result<T, (PathBuf, Error)>;
/// 串流名稱與大小，主內容在前，其餘依名稱排序。
pub(super) type Streams = Vec<(OsString, u64)>;

/// 已完整複製的頂層項目，只能由 [`Copied::accept`] 取得。
pub(super) struct Copied {
    source: PathBuf,
    target: PathBuf,
    original: Tree,
    duplicate: Tree,
}
impl Copied {
    /// `prior` 是寫入這個項目之前的失敗數，與 `cross` 的判斷相同。
    #[allow(dead_code, reason = "C1 只提供核對，C3 於寫入完成後接線")]
    pub(super) fn accept(
        node: &Node,
        target: &Path,
        report: &Report,
        prior: usize,
        stopped: bool,
    ) -> Result<Self> {
        if node.direct
            || node.skipped
            || stopped
            || report.cancelled
            || report.failures.len() != prior
        {
            return Err(UNFINISHED);
        }
        Ok(Self {
            source: node.path.clone(),
            target: exact(target)?,
            original: node.snapshot(false)?,
            // 任何一個子項沒有寫入紀錄就會失敗。
            duplicate: node.snapshot(true).map_err(|_| UNFINISHED)?,
        })
    }
}

/// 項目在核對當時的證據。資料夾只以身分與名單核對，時間僅供參考。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::file_ops) struct Mark {
    pub key: Key,
    pub size: u64,
    pub modified: i64,
    /// NTFS 的 ChangeTime。修改時間被改回原值時，這一項仍會變動。
    pub changed: i64,
}
impl Mark {
    fn read(file: &File, folder: bool) -> Result<Self> {
        let basic: FILE_BASIC_INFO = query(file, FileBasicInfo)?;
        let standard: FILE_STANDARD_INFO = query(file, FileStandardInfo)?;
        if standard.DeletePending {
            return Err(Error::Missing);
        }
        let size = u64::try_from(standard.EndOfFile).map_err(|_| Error::Unconfirmed)?;
        Ok(Self {
            key: key(file, folder)?,
            size: if folder { 0 } else { size },
            modified: basic.LastWriteTime,
            changed: basic.ChangeTime,
        })
    }
    /// 只適用於檔案。相同不代表內容未變，見模組說明。
    pub(in crate::file_ops) fn confirm(&self, file: &File) -> Result<()> {
        if Self::read(file, false)? == *self {
            Ok(())
        } else {
            Err(Error::Changed)
        }
    }
}

/// 一個項目在兩端的證據。`children` 為 None 代表檔案。
#[derive(Debug)]
pub(in crate::file_ops) struct Pair {
    pub source: Mark,
    pub target: Mark,
    pub streams: Streams,
    pub children: Option<Vec<(OsString, Pair)>>,
}
#[derive(Debug)]
pub(in crate::file_ops) struct Evidence {
    pub source: PathBuf,
    pub target: PathBuf,
    pub root: Pair,
}
impl Evidence {
    /// 重新確認整棵兩端都與核對當時相同，並重新比對內容。成功時兩端持續受到保護。
    #[allow(dead_code, reason = "C2 開始刪除前使用")]
    pub(in crate::file_ops) fn recheck(&self, tick: &mut Tick) -> Located<Protection> {
        let mut check = Check::new(tick, Stage::Confirming, &self.source);
        check.status.count = self.root.files();
        check.status.total = self.root.bytes();
        check
            .confirm_roots(self)
            .map_err(|e| (ordinary(&check.at), e))
    }
}
impl Pair {
    fn bytes(&self) -> u64 {
        let own = self.streams.iter().map(|(_, size)| *size);
        let inner = self.children.iter().flatten().map(|(_, p)| p.bytes());
        own.chain(inner).fold(0, u64::saturating_add)
    }
    fn files(&self) -> usize {
        self.children
            .as_ref()
            .map_or(1, |v| v.iter().map(|(_, p)| p.files()).sum())
    }
}
impl Tree {
    fn files(&self) -> usize {
        self.children
            .as_ref()
            .map_or(1, |v| v.iter().map(|(_, t)| t.files()).sum())
    }
}

/// 一端受保護的項目，全部以不共用刪除的方式持有。
#[derive(Debug)]
struct Side {
    _parents: Vec<File>,
    folders: Vec<Folder>,
    files: Vec<Locked>,
}
#[derive(Debug)]
struct Folder {
    path: PathBuf,
    file: File,
    names: Vec<OsString>,
}
#[derive(Debug)]
struct Locked {
    path: PathBuf,
    mark: Mark,
    held: Held,
}
/// 已確認的兩端。釋放之前，檔案主內容與既有串流都不能被改寫、刪除或替換。
#[must_use = "釋放後證據不再保證內容仍一致"]
#[derive(Debug)]
pub(in crate::file_ops) struct Protection {
    source: Side,
    target: Side,
}
impl Side {
    fn new(path: &Path) -> Result<Self> {
        Ok(Self {
            _parents: parents(path.parent().ok_or(Error::Protected)?)?,
            folders: vec![],
            files: vec![],
        })
    }
    fn lock_file(
        &mut self,
        path: &Path,
        mark: &Mark,
        streams: &Streams,
        flags: FILE_FLAGS_AND_ATTRIBUTES,
    ) -> Result<()> {
        #[cfg(test)]
        if tests::fault(path, tests::Fault::Exhausted) {
            return Err(io::Error::from_raw_os_error(1450).into());
        }
        // 先取得保護再核對，之後不再釋放。
        let held = Held::open(path, flags)?;
        mark.confirm(held.main())?;
        if held.streams() != *streams {
            return Err(Error::Changed);
        }
        self.files.push(Locked {
            path: path.to_owned(),
            mark: *mark,
            held,
        });
        Ok(())
    }
    fn lock_folder(&mut self, path: &Path, mark: &Mark, names: Vec<OsString>) -> Result<()> {
        let file = open_folder(path)?;
        if key(&file, true)? != mark.key {
            return Err(Error::Changed);
        }
        // 名單留待全部持有之後才核對。
        self.folders.push(Folder {
            path: path.to_owned(),
            file,
            names,
        });
        Ok(())
    }
    /// 共用限制擋不住新增項目、新增串流與屬性變更，因此全部持有之後再查一次。
    fn settle(&self, at: &mut PathBuf) -> Result<()> {
        for Locked { path, mark, held } in &self.files {
            at.clone_from(path);
            mark.confirm(held.main())?;
            if list_streams(held.main())? != held.streams() {
                return Err(Error::Changed);
            }
        }
        for Folder { path, file, names } in &self.folders {
            at.clone_from(path);
            check_folder(file, path)?;
            listing(path, names)?;
        }
        Ok(())
    }
}

/// 取消時錯誤為 `CANCEL`，與其他失敗一樣不出具證據，也不留下任何控制代碼。
/// 成功時兩端持續受到保護，直到呼叫端釋放 [`Protection`]。
#[allow(dead_code, reason = "C1 只提供核對，C3 於寫入完成後接線")]
pub(super) fn verify(
    copied: &Copied,
    volumes: &Qualified,
    tick: &mut Tick,
) -> Located<(Evidence, Protection)> {
    let mut check = Check::new(tick, Stage::Flushing, &copied.source);
    check
        .run(copied, volumes)
        .map_err(|e| (ordinary(&check.at), e))
}

/// 寫入磁碟後的複本狀態，與 `Tree` 的子項順序相同。
struct Settled {
    mark: Mark,
    streams: Streams,
    children: Vec<Settled>,
}
/// 其中一端目前的位置、複製時的紀錄，以及判定過的磁碟區序號。
#[derive(Clone, Copy)]
struct End<'a> {
    path: &'a Path,
    tree: &'a Tree,
    volume: u64,
}

struct Check<'a, 'b> {
    tick: &'a mut Tick<'b>,
    status: Status,
    /// 目前處理的項目，失敗時用來說明是哪一個。
    at: PathBuf,
}
impl<'a, 'b> Check<'a, 'b> {
    fn new(tick: &'a mut Tick<'b>, stage: Stage, at: &Path) -> Self {
        Self {
            tick,
            status: Status {
                stage,
                name: String::new(),
                bytes: 0,
                total: 0,
                confirmed: 0,
                done: 0,
                count: 0,
            },
            at: at.to_owned(),
        }
    }
    fn step(&mut self) -> Result<()> {
        if (self.tick)(&self.status) {
            Ok(())
        } else {
            Err(CANCEL)
        }
    }
    fn enter(&mut self, path: &Path) -> Result<()> {
        self.at = path.to_owned();
        self.status.name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.step()
    }
    fn begin(&mut self, stage: Stage) {
        self.status.stage = stage;
        self.status.done = 0;
    }

    fn run(&mut self, copied: &Copied, volumes: &Qualified) -> Result<(Evidence, Protection)> {
        let source = local(&copied.source)?;
        let _source_parents = parents(source.parent().ok_or(Error::Protected)?)?;
        self.at = copied.target.clone();
        let target = local(&copied.target)?;
        let _target_parents = parents(target.parent().ok_or(Error::Protected)?)?;

        let from = End {
            path: &source,
            tree: &copied.original,
            volume: volumes.source,
        };
        let to = End {
            path: &target,
            tree: &copied.duplicate,
            volume: volumes.target,
        };
        // 全部寫入磁碟之後才開始讀取。
        self.status.count = to.tree.files();
        let settled = self.flush(to)?;
        self.begin(Stage::Comparing);
        let root = self.compare(from, to, &settled, &mut Buffers::new())?;
        let evidence = Evidence {
            source,
            target,
            root,
        };
        // 先比對完的檔案已釋放，重新取得保護並確認整棵沒有變動。
        self.begin(Stage::Confirming);
        let protection = self.confirm_roots(&evidence)?;
        Ok((evidence, protection))
    }

    fn flush(&mut self, to: End) -> Result<Settled> {
        self.enter(to.path)?;
        let Some(children) = &to.tree.children else {
            let (mark, streams) = flush_file(to)?;
            for (_, size) in &streams {
                self.status.total = self.status.total.saturating_add(*size);
            }
            self.status.done += 1;
            return Ok(Settled {
                mark,
                streams,
                children: vec![],
            });
        };
        let dir = open_folder(to.path)?;
        let mark = admit(&dir, to)?;
        listing(to.path, children.iter().map(|(n, _)| n))?;
        let mut settled = vec![];
        for (name, tree) in children {
            let path = to.path.join(name);
            settled.push(self.flush(End {
                path: &path,
                tree,
                ..to
            })?);
        }
        Ok(Settled {
            mark,
            streams: vec![],
            children: settled,
        })
    }

    fn compare(
        &mut self,
        from: End,
        to: End,
        settled: &Settled,
        buffers: &mut Buffers,
    ) -> Result<Pair> {
        self.enter(from.path)?;
        let (children, copies) = match (&from.tree.children, &to.tree.children) {
            (Some(a), Some(b)) if a.len() == b.len() && b.len() == settled.children.len() => (a, b),
            (None, None) => return self.compare_file(from, to, settled, buffers),
            _ => return Err(LISTING),
        };
        // 持有期間不共用 DELETE，整條路徑不會被換成另一個資料夾。
        let source_dir = open_folder(from.path)?;
        let target_dir = open_folder(to.path)?;
        let source = admit(&source_dir, from)?;
        let target = admit(&target_dir, to)?;
        if target.key != settled.mark.key {
            return Err(Error::Changed);
        }
        listing(from.path, children.iter().map(|(n, _)| n))?;
        listing(to.path, copies.iter().map(|(n, _)| n))?;
        let mut pairs = vec![];
        for (((name, child), (copy, twin)), settled) in
            children.iter().zip(copies).zip(&settled.children)
        {
            if name != copy {
                return Err(LISTING);
            }
            let (source, target) = (from.path.join(name), to.path.join(name));
            let pair = self.compare(
                End {
                    path: &source,
                    tree: child,
                    ..from
                },
                End {
                    path: &target,
                    tree: twin,
                    ..to
                },
                settled,
                buffers,
            )?;
            pairs.push((name.clone(), pair));
        }
        Ok(Pair {
            source,
            target,
            streams: vec![],
            children: Some(pairs),
        })
    }

    fn compare_file(
        &mut self,
        from: End,
        to: End,
        settled: &Settled,
        buffers: &mut Buffers,
    ) -> Result<Pair> {
        let source = Held::open(from.path, FILE_FLAG_SEQUENTIAL_SCAN)?;
        let target = Held::open(to.path, FILE_FLAG_NO_BUFFERING)?;
        let before = admit(source.main(), from)?;
        let written = admit(target.main(), to)?;
        // 寫入磁碟之後又變動過的複本，不能確定讀到的就是已寫入的內容。
        if written != settled.mark || target.streams() != settled.streams {
            return Err(Error::Changed);
        }
        let info: FILE_STORAGE_INFO = query(target.main(), FileStorageInfo)?;
        check_sector(info.LogicalBytesPerSector as usize)?;
        if before.size != written.size {
            return Err(CONTENT);
        }
        let streams = source.streams();
        if streams != target.streams() {
            return Err(STREAMS);
        }
        self.contents((from.path, &source), (to.path, &target), buffers)?;
        // 仍持有全部控制代碼時再查一次，排除比對期間新增串流或變動。
        before.confirm(source.main())?;
        written.confirm(target.main())?;
        if list_streams(source.main())? != streams || list_streams(target.main())? != streams {
            return Err(Error::Changed);
        }
        self.status.done += 1;
        Ok(Pair {
            source: before,
            target: written,
            streams,
            children: None,
        })
    }

    /// 逐位元組比對主內容與所有串流。呼叫端已確認兩端的串流名單相同。
    fn contents(
        &mut self,
        (from, source): (&Path, &Held),
        (to, target): (&Path, &Held),
        buffers: &mut Buffers,
    ) -> Result<()> {
        for (a, b) in source.0.iter().zip(&target.0) {
            same(
                a.size,
                |at, buf| read(a, from, at, buf),
                |at, buf| read(b, to, at, buf),
                |n| {
                    let done = match self.status.stage {
                        Stage::Confirming => &mut self.status.confirmed,
                        _ => &mut self.status.bytes,
                    };
                    *done = done.saturating_add(n);
                    self.step()
                },
                buffers,
            )
            .map_err(|e| {
                if e == CONTENT && a.name != MAIN {
                    STREAMS
                } else {
                    e
                }
            })?;
        }
        Ok(())
    }

    fn confirm_roots(&mut self, evidence: &Evidence) -> Result<Protection> {
        let source_path = local(&evidence.source)?;
        let source = Side::new(&source_path)?;
        self.at = evidence.target.clone();
        let target_path = local(&evidence.target)?;
        let target = Side::new(&target_path)?;
        let mut protection = Protection { source, target };
        self.confirm(
            &source_path,
            &target_path,
            &evidence.root,
            &mut protection,
            &mut Buffers::new(),
        )?;
        // 此後不再回呼，重查與交付之間不會因暫停而拉長。
        protection.source.settle(&mut self.at)?;
        protection.target.settle(&mut self.at)?;
        Ok(protection)
    }
    /// 逐項取得保護並核對。中途失敗或取消時，已取得的保護隨 `held` 一起釋放。
    fn confirm(
        &mut self,
        from: &Path,
        to: &Path,
        pair: &Pair,
        held: &mut Protection,
        buffers: &mut Buffers,
    ) -> Result<()> {
        self.enter(from)?;
        let Some(children) = &pair.children else {
            let (source, target) = (&mut held.source, &mut held.target);
            source.lock_file(from, &pair.source, &pair.streams, FILE_FLAG_SEQUENTIAL_SCAN)?;
            self.at = to.to_owned();
            target.lock_file(to, &pair.target, &pair.streams, FILE_FLAG_NO_BUFFERING)?;
            // 時間相同仍可能經由記憶體對應改寫過，在不再釋放的保護之下重新比對。
            if let (Some(a), Some(b)) = (source.files.last(), target.files.last()) {
                self.contents((from, &a.held), (to, &b.held), buffers)?;
            }
            self.status.done += 1;
            return Ok(());
        };
        let names: Vec<_> = children.iter().map(|(name, _)| name.clone()).collect();
        held.source.lock_folder(from, &pair.source, names.clone())?;
        self.at = to.to_owned();
        held.target.lock_folder(to, &pair.target, names)?;
        for (name, child) in children {
            self.confirm(&from.join(name), &to.join(name), child, held, buffers)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct Stream {
    name: OsString,
    size: u64,
    file: File,
}
/// 持有一個檔案的主內容與所有具名串流，期間不允許他人寫入、刪除或改名。
/// 第一項固定是主內容。
#[derive(Debug)]
struct Held(Vec<Stream>);
impl Held {
    fn open(path: &Path, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<Self> {
        refuse_redirect(path)?;
        let main = open_stream(path, FILE_GENERIC_READ.0, flags)?;
        if main.metadata()?.is_dir() {
            return Err(Error::Changed);
        }
        let mut listed = file_streams(&main)?.into_iter();
        let (name, size) = listed.next().ok_or(Error::Unconfirmed)?;
        let mut open = vec![Stream {
            name,
            size,
            file: main,
        }];
        for (name, size) in listed {
            let file = open_stream(&stream_path(path, &name), FILE_GENERIC_READ.0, flags)?;
            open.push(Stream { name, size, file });
        }
        let held = Self(open);
        // 列出之後、逐一開啟之前仍可能變動。
        if list_streams(held.main())? != held.streams() {
            return Err(Error::Changed);
        }
        Ok(held)
    }
    fn main(&self) -> &File {
        &self.0[0].file
    }
    fn streams(&self) -> Streams {
        self.0.iter().map(|s| (s.name.clone(), s.size)).collect()
    }
}

fn open_stream(path: &Path, access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Result<File> {
    Ok(OpenOptions::new()
        .access_mode(access)
        .custom_flags((FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS | flags).0)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)?)
}
/// 主內容沿用檔案本身的路徑。
fn stream_path(path: &Path, name: &OsString) -> PathBuf {
    let mut full = path.as_os_str().to_owned();
    if name != MAIN {
        full.push(name);
    }
    full.into()
}

/// 連結、掛接點與僅限雲端的項目都不讀取內容，避免跟隨或觸發下載。
/// 其他帶有重新剖析標籤的檔案，直接讀取未必得到實際內容，同樣視為無法確認。
fn refuse(m: &fs::Metadata, path: &Path) -> Result<()> {
    let attrs = m.file_attributes();
    #[cfg(test)]
    let attrs = if tests::fault(path, tests::Fault::Cloud) {
        attrs | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0
    } else {
        attrs
    };
    #[cfg(not(test))]
    let _ = path;
    if attrs & CLOUD != 0 {
        return Err(REMOTE);
    }
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(Error::Link);
    }
    Ok(())
}
fn refuse_redirect(path: &Path) -> Result<()> {
    refuse(&fs::symlink_metadata(path)?, path)
}
fn open_folder(path: &Path) -> Result<File> {
    refuse_redirect(path)?;
    let dir = open(path, FILE_LIST_DIRECTORY.0)?;
    check_folder(&dir, path)?;
    Ok(dir)
}
fn check_folder(dir: &File, path: &Path) -> Result<()> {
    refuse(&dir.metadata()?, path)?;
    if list_streams(dir)?.is_empty() {
        Ok(())
    } else {
        Err(FOLDER_DATA)
    }
}
/// 確認仍是複製時的那個項目，並且位於判定過的磁碟區。
fn admit(file: &File, end: End) -> Result<Mark> {
    let folder = end.tree.children.is_some();
    refuse(&file.metadata()?, end.path)?;
    let mut stamp = end.tree.stamp;
    verify_source(file, folder, &mut stamp)?;
    // 身分必須完全相同，不接受非 NTFS 的寬鬆規則。
    if stamp.portable || stamp.key.0 != end.volume {
        return Err(Error::Unconfirmed);
    }
    Mark::read(file, folder)
}

fn listing<'n>(path: &Path, expected: impl IntoIterator<Item = &'n OsString>) -> Result<()> {
    let mut names = fs::read_dir(path)?
        .map(|e| e.map(|x| x.file_name()))
        .collect::<io::Result<HashSet<_>>>()?;
    if expected.into_iter().all(|name| names.remove(name)) && names.is_empty() {
        Ok(())
    } else {
        Err(LISTING)
    }
}

fn query<T: Default>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T> {
    let mut info = T::default();
    // SAFETY: 呼叫端以對應的結構查詢，控制代碼與輸出在呼叫期間有效。
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
        )
    }
    .map_err(win)?;
    Ok(info)
}

/// 檔案一定有主內容。查不到就不能確認名單完整。
fn file_streams(file: &File) -> Result<Streams> {
    let streams = list_streams(file)?;
    if streams.first().is_some_and(|(name, _)| name == MAIN) {
        Ok(streams)
    } else {
        Err(Error::Unconfirmed)
    }
}
/// 系統對串流查詢的答覆。沒有名單與名單損壞必須分開，後者代表系統確實回報了內容。
#[derive(Debug, PartialEq)]
pub(super) enum Listed {
    /// 資料夾沒有主內容，因此沒有具名串流時為空。
    Streams(Streams),
    /// 有名單，但無法完整取得或解析。
    Broken(Error),
    /// 查詢失敗，沒有任何名單。
    Failed(Error),
}
fn list_streams(file: &File) -> Result<Streams> {
    match query_streams(file) {
        Listed::Streams(streams) => Ok(streams),
        Listed::Broken(e) | Listed::Failed(e) => Err(e),
    }
}
pub(super) fn query_streams(file: &File) -> Listed {
    use windows::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_MORE_DATA};
    let mut words = 512;
    let buffer = loop {
        let mut buffer = vec![0u64; words];
        // SAFETY: 緩衝區以 u64 對齊，長度與傳入值一致。
        let result = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                (words * size_of::<u64>()) as u32,
            )
        };
        match result {
            Ok(()) => break buffer,
            Err(e) if e.code() == ERROR_HANDLE_EOF.to_hresult() => {
                return Listed::Streams(vec![]);
            }
            Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() && words < 1 << 20 => words *= 4,
            Err(e) => return unanswered(e),
        }
    };
    // SAFETY: 唯讀檢視同一塊已初始化的記憶體。
    let bytes = unsafe {
        std::slice::from_raw_parts(
            buffer.as_ptr().cast::<u8>(),
            buffer.len() * size_of::<u64>(),
        )
    };
    read_streams(bytes)
}
/// 名單超過可接受的大小時，系統仍確定有內容，不能當成沒有名單。
fn unanswered(e: windows::core::Error) -> Listed {
    use windows::Win32::Foundation::ERROR_MORE_DATA;
    if e.code() == ERROR_MORE_DATA.to_hresult() {
        Listed::Broken(win(e))
    } else {
        Listed::Failed(win(e))
    }
}
/// 系統成功回傳之後的解析。
pub(super) fn read_streams(bytes: &[u8]) -> Listed {
    let Some(mut streams) = parse_streams(bytes) else {
        return Listed::Broken(Error::Unconfirmed);
    };
    streams.sort_by(|a, b| (a.0 != MAIN, &a.0).cmp(&(b.0 != MAIN, &b.0)));
    Listed::Streams(streams)
}
/// 依系統回報的位移逐筆讀取。超出緩衝區、名稱長度不合理、記錄重疊或未對齊時，
/// 整份名單都不可信，視為無法確認。
fn parse_streams(bytes: &[u8]) -> Option<Streams> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    let mut streams = vec![];
    let mut at = 0usize;
    loop {
        let next = u32_at(at + offset_of!(FILE_STREAM_INFO, NextEntryOffset))? as usize;
        let length = u32_at(at + offset_of!(FILE_STREAM_INFO, StreamNameLength))? as usize;
        let i = at + offset_of!(FILE_STREAM_INFO, StreamSize);
        let size = i64::from_le_bytes(bytes.get(i..i + 8)?.try_into().ok()?);
        let start = at + offset_of!(FILE_STREAM_INFO, StreamName);
        let end = start.checked_add(length)?;
        // 名稱是 UTF-16，長度必為非零偶數。
        if length == 0 || !length.is_multiple_of(size_of::<u16>()) {
            return None;
        }
        let name: Vec<u16> = bytes
            .get(start..end)?
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        streams.push((OsString::from_wide(&name), u64::try_from(size).ok()?));
        if next == 0 {
            return Some(streams);
        }
        // 每筆記錄以 8 位元組對齊，且不得早於這一筆的名稱結尾。
        at = at.checked_add(next)?;
        if at < end || !next.is_multiple_of(align_of::<FILE_STREAM_INFO>()) {
            return None;
        }
    }
}

/// 不經快取的讀取必須對齊磁區。查不到或超過緩衝區的對齊時不核對。
fn check_sector(sector: usize) -> Result<()> {
    if sector.is_power_of_two() && sector <= ALIGN {
        Ok(())
    } else {
        Err(SECTOR)
    }
}

#[repr(C, align(4096))]
#[derive(Clone)]
struct Block([u8; ALIGN]);
struct Buffers(Vec<Block>, Vec<Block>);
impl Buffers {
    fn new() -> Self {
        let blocks = || vec![Block([0; ALIGN]); CHUNK / ALIGN];
        Self(blocks(), blocks())
    }
}
fn bytes(blocks: &mut [Block]) -> &mut [u8] {
    // SAFETY: Block 只有連續的位元組且沒有填充，大小等於對齊。
    unsafe { std::slice::from_raw_parts_mut(blocks.as_mut_ptr().cast(), size_of_val(blocks)) }
}

/// 從位移 0 起逐段讀取兩端。每段都要求整段讀滿，尾段則剛好讀到結尾，
/// 因此檔案變短或變長都會被當成讀取不完整。
fn same(
    size: u64,
    mut left: impl FnMut(u64, &mut [u8]) -> Result<usize>,
    mut right: impl FnMut(u64, &mut [u8]) -> Result<usize>,
    mut advance: impl FnMut(u64) -> Result<()>,
    buffers: &mut Buffers,
) -> Result<()> {
    let (a, b) = (bytes(&mut buffers.0), bytes(&mut buffers.1));
    let mut at = 0u64;
    while at < size {
        let want = (size - at).min(CHUNK as u64) as usize;
        if left(at, a)? != want || right(at, b)? != want {
            return Err(SHORT);
        }
        if a[..want] != b[..want] {
            return Err(CONTENT);
        }
        at += want as u64;
        advance(want as u64)?;
    }
    Ok(())
}
fn read(stream: &Stream, path: &Path, at: u64, buffer: &mut [u8]) -> Result<usize> {
    #[cfg(test)]
    {
        let full = stream_path(path, &stream.name);
        if tests::fault(&full, tests::Fault::Read) {
            return Err(io::Error::from_raw_os_error(23).into());
        }
        if tests::fault(&full, tests::Fault::Short) {
            return Ok(stream.file.seek_read(buffer, at)?.saturating_sub(1));
        }
    }
    #[cfg(not(test))]
    let _ = path;
    Ok(stream.file.seek_read(buffer, at)?)
}

/// 清除唯讀屬性只為了取得寫入控制代碼，離開範圍時一定嘗試還原。
struct Writable<'a> {
    file: &'a File,
    attrs: Option<u32>,
}
impl<'a> Writable<'a> {
    fn new(file: &'a File) -> Result<Self> {
        let attrs = query::<FILE_BASIC_INFO>(file, FileBasicInfo)?.FileAttributes;
        let mut writable = Self { file, attrs: None };
        if attrs & FILE_ATTRIBUTE_READONLY.0 != 0 {
            set_attributes(file, attrs & !FILE_ATTRIBUTE_READONLY.0)?;
            writable.attrs = Some(attrs);
        }
        Ok(writable)
    }
    fn restore(mut self) -> Result<()> {
        let Some(attrs) = self.attrs else {
            return Ok(());
        };
        set_attributes(self.file, attrs).map_err(|_| READONLY)?;
        self.attrs = None;
        if query::<FILE_BASIC_INFO>(self.file, FileBasicInfo)?.FileAttributes == attrs {
            Ok(())
        } else {
            Err(READONLY)
        }
    }
}
impl Drop for Writable<'_> {
    fn drop(&mut self) {
        if let Some(attrs) = self.attrs {
            let _ = set_attributes(self.file, attrs);
        }
    }
}
/// 時間欄位為 0 代表不變更。
fn set_attributes(file: &File, attrs: u32) -> Result<()> {
    let settable = FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_ARCHIVE
        | FILE_ATTRIBUTE_TEMPORARY
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
    let bits = attrs & settable.0;
    let info = FILE_BASIC_INFO {
        FileAttributes: if bits == 0 {
            FILE_ATTRIBUTE_NORMAL.0
        } else {
            bits
        },
        ..Default::default()
    };
    // SAFETY: 只設定持有控制代碼的屬性，結構在同步呼叫期間有效。
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileBasicInfo,
            (&raw const info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(win)
}

/// 主內容與每個具名串流各自以可寫入的控制代碼執行 FlushFileBuffers。
fn flush_file(to: End) -> Result<(Mark, Streams)> {
    refuse_redirect(to.path)?;
    // 不共用 DELETE，處理期間不能被改名或替換。
    let file = open(to.path, FILE_WRITE_ATTRIBUTES.0)?;
    let before = admit(&file, to)?;
    let streams = file_streams(&file)?;
    let writable = Writable::new(&file)?;
    let targets = streams
        .iter()
        .map(|(name, _)| {
            let path = stream_path(to.path, name);
            let handle = open_stream(&path, FILE_GENERIC_WRITE.0, Default::default())?;
            Ok((path, handle))
        })
        .collect::<Result<Vec<_>>>()?;
    // 已開啟的控制代碼保有寫入權，因此先還原屬性，再一併寫入磁碟。
    writable.restore()?;
    for (_path, handle) in &targets {
        #[cfg(test)]
        if tests::fault(_path, tests::Fault::Flush) {
            return Err(io::Error::from_raw_os_error(1117).into());
        }
        // SAFETY: 借用剛開啟且具寫入權的控制代碼。
        unsafe { FlushFileBuffers(HANDLE(handle.as_raw_handle())) }.map_err(win)?;
    }
    drop(targets);
    let mark = Mark::read(&file, false)?;
    if (mark.key, mark.size, mark.modified) != (before.key, before.size, before.modified)
        || list_streams(&file)? != streams
    {
        return Err(Error::Changed);
    }
    Ok((mark, streams))
}

#[cfg(test)]
mod tests;
