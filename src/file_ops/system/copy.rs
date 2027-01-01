//! 盤點與決策先完成，然後才寫入。只在背景工作使用。
use super::*;
use std::{collections::HashSet, fs, os::windows::fs::MetadataExt};
use windows::{
    Win32::Storage::FileSystem::*,
    core::{GUID, HSTRING},
};

mod verify;

pub(super) const SPACE: Error = Error::Invalid("目的磁碟空間不足");
const LONG: Error = Error::Invalid("目的路徑超過 259 個 UTF-16 單位");
const CANCEL: Error = Error::Invalid("已取消");
const CLOUD: u32 = FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;

const UNKNOWN_DATA: Error = Error::Invalid("無法確認資料夾附加資料");

/// 資料夾的具名資料串流不會隨複本帶走，因此在這些時點確認來源沒有。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Check {
    Scan,
    /// 建立複本之前。
    Before,
    /// 子項目寫完之後。
    After,
    /// 移入資源回收筒之前。
    Recycle,
}
/// 有附加資料或查不清時回傳錯誤，並在 problem 留下該資料夾的路徑。
fn check_data(dir: &File, path: &Path, when: Check, problem: &mut Option<PathBuf>) -> Result<()> {
    let listed = || verify::query_streams(dir);
    #[cfg(test)]
    let found = match ask(when, path) {
        Answer::Real => has_data(listed(), || named_streams(dir)),
        Answer::Fails(supported) => has_data(verify::Listed::Failed(Error::Denied), || supported),
        Answer::Reply(bytes, supported) => has_data(verify::read_streams(&bytes), || supported),
        Answer::Empty => Ok(false),
    };
    #[cfg(not(test))]
    let found = has_data(listed(), || named_streams(dir));
    let error = match found {
        Ok(false) => return Ok(()),
        Ok(true) => Error::Invalid(match when {
            Check::Scan | Check::Before => "資料夾帶有附加資料，已略過並保留來源",
            Check::After => "複製期間資料夾出現附加資料，複本不含這些資料",
            Check::Recycle => "資料夾帶有附加資料，未移到資源回收筒",
        }),
        Err(e) => e,
    };
    *problem = Some(path.into());
    Err(error)
}
/// 系統有回報名單時只看名單，損壞就無法確認，不得以磁碟不支援為由當成沒有。
/// 查詢失敗而沒有名單時，只有磁碟明確表示不支援具名串流，才能視為沒有。
fn has_data(listed: verify::Listed, supported: impl FnOnce() -> Option<bool>) -> Result<bool> {
    use verify::{Listed, MAIN};
    let all = match listed {
        Listed::Streams(all) => all,
        Listed::Failed(_) if supported() == Some(false) => return Ok(false),
        Listed::Failed(_) | Listed::Broken(_) => return Err(UNKNOWN_DATA),
    };
    let valid = |name: &OsString| {
        name.to_str()
            .is_some_and(|n| n.starts_with(':') && n.ends_with(":$DATA"))
    };
    // 主內容只會有一個，重複出現則名單不可信。
    if !all.iter().all(|(name, _)| valid(name))
        || all.iter().filter(|(name, _)| name == MAIN).count() > 1
    {
        return Err(UNKNOWN_DATA);
    }
    // 部分非 NTFS 磁碟可能列出空的主內容，不算附加資料。
    Ok(all.iter().any(|(name, size)| name != MAIN || *size > 0))
}
/// 由控制代碼所屬的磁碟判斷，查不到時回傳 None。
fn named_streams(file: &File) -> Option<bool> {
    use windows::Win32::System::SystemServices::FILE_NAMED_STREAMS;
    let mut flags = 0;
    // SAFETY: 在借用檔案期間查詢控制代碼所屬的磁碟，輸出變數在呼叫期間有效。
    unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
    }
    .ok()?;
    Some(flags & FILE_NAMED_STREAMS != 0)
}
#[cfg(test)]
pub(crate) enum Answer {
    Real,
    /// 列舉失敗，並指定磁碟是否支援具名串流。
    Fails(Option<bool>),
    /// 列舉成功並傳回指定的原始內容，由正式的解析與判定處理。
    Reply(Vec<u8>, Option<bool>),
    Empty,
}
#[cfg(test)]
type Probe = Box<dyn FnMut(Check, &Path) -> Answer>;
#[cfg(test)]
thread_local! {
    static PROBE: std::cell::RefCell<Option<Probe>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn ask(when: Check, path: &Path) -> Answer {
    PROBE.with_borrow_mut(|p| p.as_mut().map_or(Answer::Real, |f| f(when, path)))
}
/// 每次檢查資料夾附加資料之前呼叫 on，可在此固定時點更動檔案或指定結果。
#[cfg(test)]
pub(crate) fn probe<T>(
    on: impl FnMut(Check, &Path) -> Answer + 'static,
    run: impl FnOnce() -> T,
) -> T {
    PROBE.set(Some(Box::new(on)));
    let result = run();
    PROBE.set(None);
    result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    Keep,
    Skip,
    Cancel,
}
#[derive(Default, Debug, Clone)]
pub struct Progress {
    pub name: String,
    pub bytes: u64,
    pub total: u64,
    pub done: usize,
    pub count: usize,
    pub scanning: bool,
}
pub trait Monitor {
    /// 回傳 false 要求取消。可在這裡等候繼續。
    fn proceed(&mut self, p: &Progress) -> bool;
    fn conflict(&mut self, path: &Path) -> Choice;
}
#[derive(Default, Debug)]
pub struct Report {
    pub created: Vec<Item>,
    pub moved: Vec<(Item, Item)>,
    pub(crate) upload: bool,
    pub(crate) across: Vec<Across>,
    pub uncertain: Vec<Item>,
    pub failures: Vec<(PathBuf, Error)>,
    pub cancelled: bool,
    pub incomplete: usize,
    pub possible_partial: bool,
}
impl Report {
    pub fn partial_warning(&self) -> Option<&'static str> {
        self.possible_partial
            .then_some("目的資料夾可能留有 .partial 暫存檔。")
    }
    fn reopen_partial(
        &mut self,
        temp: &Path,
        id: Option<Key>,
        portable_data: Option<(u64, u64)>,
        copied: &Result<()>,
    ) -> Result<File> {
        let checked = || -> Result<File> {
            let id = id.ok_or(Error::Invalid("無法確認暫存檔身分，未更名或移除"))?;
            let file = open(temp, DELETE.0)?;
            identity::compare(id, key(&file, false)?, portable_data, file_details(&file)?)
                .map_err(|e| {
                    if e == Error::Changed {
                        Error::Invalid("暫存檔身分不符，未更名或移除")
                    } else {
                        e
                    }
                })?;
            Ok(file)
        };
        match checked() {
            Ok(f) => Ok(f),
            Err(e) => {
                // CopyFile2 失敗或取消時可能已自行清理。只有確認不存在才省略提醒。
                let gone = copied.is_err()
                    && (e == Error::Missing
                        || (id.is_none()
                            && fs::symlink_metadata(temp)
                                .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)));
                self.possible_partial |= !gone;
                Err(copied.as_ref().err().cloned().unwrap_or(e))
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stamp {
    portable: bool,
    key: Key,
    size: u64,
    time: u64,
    attrs: u32,
}
fn stamp(f: &File, folder: bool) -> Result<Stamp> {
    let m = f.metadata()?;
    if m.file_attributes() & CLOUD != 0 {
        return Err(Error::Invalid("略過僅存於雲端的項目"));
    }
    let portable = identity::portable(f);
    let id = key(f, folder).map_err(|e| {
        if portable && matches!(e, Error::Changed | Error::Link) {
            Error::Unconfirmed
        } else {
            e
        }
    })?;
    if portable && id.2 == 0 {
        return Err(Error::Unconfirmed);
    }
    Ok(Stamp {
        portable,
        key: id,
        size: if folder { 0 } else { m.len() },
        time: m.last_write_time(),
        attrs: m.file_attributes(),
    })
}
fn verify_source(f: &File, folder: bool, old: &mut Stamp) -> Result<()> {
    let now = stamp(f, folder)?;
    let proof = |s: Stamp| {
        s.portable
            .then_some(if folder { None } else { Some((s.size, s.time)) })
    };
    identity::compare(old.key, now.key, proof(*old), proof(now))?;
    if !folder && (now.time != old.time || now.size != old.size) {
        return Err(Error::Changed);
    }
    *old = now;
    Ok(())
}
fn leaf(p: &Path) -> Result<&str> {
    let name = p
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid("需要可辨識的項目名稱"))?;
    validate(name)?;
    Ok(name)
}
fn local(p: &Path) -> Result<PathBuf> {
    let full = exact(p)?;
    if !paths::is_local(&full) {
        return Err(Error::Invalid("略過網路或非本機位置"));
    }
    let mut step = PathBuf::new();
    for c in full.components() {
        step.push(c);
        if step.parent().is_none() {
            continue;
        }
        if leaf(&step)?.eq_ignore_ascii_case("$RECYCLE.BIN")
            || entry_name(&step)?.eq_ignore_ascii_case(std::ffi::OsStr::new("$RECYCLE.BIN"))
        {
            return Err(Error::Protected);
        }
        let m = fs::symlink_metadata(&step)?;
        if m.file_attributes() & CLOUD != 0 {
            return Err(Error::Invalid("略過僅存於雲端的項目"));
        }
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            // 沿用既有標籤判定，允許已在本機的同步檔及重複資料刪除。
            key(&open(&step, 0)?, m.is_dir())?;
        }
    }
    Ok(full)
}
fn ordinary(full: &Path) -> PathBuf {
    PathBuf::from(OsString::from_wide(
        &full.as_os_str().encode_wide().skip(4).collect::<Vec<_>>(),
    ))
}
fn check_length(to: &Path) -> Result<()> {
    if to.as_os_str().encode_wide().count() > 259 + 4 {
        Err(LONG)
    } else {
        Ok(())
    }
}
fn free(to: &Path) -> Result<u64> {
    let mut bytes = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(to), Some(&mut bytes), None, None) }
        .map_err(win)?;
    Ok(bytes)
}
// 只重用同一階段、連續同父層的頂層來源。切換路徑時重新取得完整控制代碼鏈。
#[derive(Default)]
struct SourceParents {
    path: PathBuf,
    held: Vec<File>,
}
impl SourceParents {
    fn hold(&mut self, path: &Path) -> Result<Key> {
        let parent = path.parent().ok_or(Error::Protected)?;
        if self.path.as_os_str() != parent.as_os_str() || self.held.is_empty() {
            self.held = parents(parent)?;
            self.path = parent.to_owned();
        } else {
            if !paths::is_local(parent) {
                return Err(Error::Offline);
            }
            for dir in &self.held {
                key(dir, true)?;
            }
        }
        key(self.held.last().ok_or(Error::Protected)?, true)
    }
}
struct Node {
    proof: Option<identity::Proof>,
    direct: bool,
    skipped: bool,
    written: std::cell::Cell<Option<Stamp>>,
    path: PathBuf,
    stamp: Stamp,
    children: Option<Vec<Node>>,
}
struct Work<'a> {
    bin: Option<&'a dyn Recycler>,
    same_volume: fn(Key, Key) -> bool,
    moving: bool,
    monitor: &'a mut dyn Monitor,
    progress: Progress,
    report: Report,
    stop: bool,
    success: usize,
    /// 附加資料檢查未通過的資料夾，回報失敗時取代上層路徑。
    problem: Option<PathBuf>,
    #[cfg(test)]
    space: Option<u64>,
    #[cfg(test)]
    full: bool,
}
impl Work<'_> {
    fn tick(&mut self) -> Result<()> {
        if self.stop {
            return Err(CANCEL);
        }
        if !self.monitor.proceed(&self.progress) {
            self.stop = true;
            self.report.cancelled = true;
            Err(CANCEL)
        } else {
            Ok(())
        }
    }
    fn fail(&mut self, p: &Path, e: Error) {
        if e == CANCEL {
            return;
        }
        if self.progress.scanning {
            // 盤點時略過的項目未納入預計寫入數。
            self.report.incomplete += 1;
        } else if e == SPACE {
            self.stop = true
        }
        let p = self.problem.take().unwrap_or_else(|| p.into());
        self.report.failures.push((p, e));
    }
    fn scan(&mut self, path: &Path, to: &Path) -> Result<Node> {
        self.progress.name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.tick()?;
        check_length(to)?;
        let path = local(path)?;
        let folder = fs::symlink_metadata(&path)?.is_dir();
        let f = open(&path, if folder { FILE_LIST_DIRECTORY.0 } else { 0 })?;
        let stamp = stamp(&f, folder)?;
        let children = if folder {
            check_data(&f, &path, Check::Scan, &mut self.problem)?;
            let mut nodes = vec![];
            for entry in fs::read_dir(&path)? {
                self.tick()?;
                let child = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        self.fail(&path, e.into());
                        continue;
                    }
                };
                let p = child.path();
                match self.scan(&p, &to.join(child.file_name())) {
                    Ok(n) => nodes.push(n),
                    // 少了這個資料夾的複本並不完整，整個頂層項目都不複製。
                    Err(e) if self.problem.is_some() => return Err(e),
                    Err(e) => self.fail(&p, e),
                }
                if self.stop {
                    break;
                }
            }
            Some(nodes)
        } else {
            None
        };
        self.progress.count += 1;
        self.progress.total = self.progress.total.saturating_add(stamp.size);
        Ok(Node {
            direct: false,
            proof: None,
            skipped: false,
            written: Default::default(),
            path,
            stamp,
            children,
        })
    }
    fn direct_node(&mut self, path: &Path, to: &Path, folder: bool, file: &File) -> Result<Node> {
        check_length(to)?;
        if folder {
            lengths(path, to, &mut || self.tick())?;
        }
        let stamp = stamp(file, folder)?;
        self.progress.count += 1;
        Ok(Node {
            direct: true,
            proof: identity::snapshot(file, path, stamp.key, folder)?,
            skipped: false,
            written: Default::default(),
            path: path.into(),
            stamp,
            children: folder.then(Vec::new),
        })
    }
    fn plan(
        &mut self,
        paths: Vec<PathBuf>,
        dest: &Path,
        held: &[File],
    ) -> Result<Vec<(Node, PathBuf)>> {
        let mut source_parents = SourceParents::default();
        let dest_keys = held
            .iter()
            .map(|f| key(f, true))
            .collect::<Result<Vec<_>>>()?;
        let mut names = HashSet::new();
        let mut plans = vec![];
        for path in paths {
            self.tick()?;
            let mut prepare = || -> Result<_> {
                let path = local(&path)?;
                let name = leaf(&path)?;
                let same =
                    source_parents.hold(&path)? == *dest_keys.last().ok_or(Error::Protected)?;
                let folder = fs::symlink_metadata(&path)?.is_dir();
                let f = open(&path, if folder { FILE_LIST_DIRECTORY.0 } else { 0 })?;
                let source = key(&f, folder)?;
                if self.moving && folder {
                    check_protected(source, protected_locations(), folder_key)?;
                }
                if self.moving && same {
                    return Err(Error::Invalid("項目已在此資料夾"));
                }
                if folder && dest_keys.contains(&source) {
                    return Err(Error::Invalid("不能貼到自己或子資料夾"));
                }
                let target = dest.join(name);
                Ok((path, folder, same, target, f, source))
            };
            let (p, folder, same, mut target, source_file, volume) = match prepare() {
                Ok(x) => x,
                Err(e) => {
                    self.fail(&path, e);
                    if self.stop {
                        break;
                    }
                    continue;
                }
            };
            let occupied = |p: &Path| -> Result<bool> {
                if names.contains(&leaf(p)?.to_uppercase()) {
                    return Ok(true);
                }
                match entry_name(p) {
                    Ok(_) => Ok(true),
                    Err(Error::Missing) => Ok(false),
                    Err(e) => Err(e),
                }
            };
            let mut decide = || -> Result<Option<PathBuf>> {
                if !same && !occupied(&target)? {
                    return Ok(Some(target.clone()));
                }
                if !same {
                    match self.monitor.conflict(&target) {
                        Choice::Cancel => return Err(CANCEL),
                        Choice::Skip => return Ok(None),
                        _ => (),
                    }
                }
                let stem = if folder {
                    leaf(&p)?
                } else {
                    p.file_stem()
                        .and_then(|n| n.to_str())
                        .ok_or(Error::Changed)?
                };
                let ext = &leaf(&p)?[stem.len()..];
                for i in (if self.moving { 2 } else { 1 })..=999 {
                    let suffix = if i == 1 {
                        String::new()
                    } else {
                        format!(" ({i})")
                    };
                    let marker = if self.moving { "" } else { " - 複製" };
                    let candidate = dest.join(format!("{stem}{marker}{suffix}{ext}"));
                    check_length(&candidate)?;
                    if !occupied(&candidate)? {
                        return Ok(Some(candidate));
                    }
                }
                Err(Error::Invalid("無可用的複本名稱"))
            };
            match decide() {
                Ok(Some(t)) => target = t,
                Ok(None) => {
                    self.fail(&path, Error::Invalid("同名，已略過"));
                    continue;
                }
                Err(CANCEL) => return Err(CANCEL),
                Err(e) => {
                    self.fail(&path, e);
                    if self.stop {
                        break;
                    }
                    continue;
                }
            }
            let failures = self.report.failures.len();
            let before = (
                self.report.incomplete,
                self.progress.count,
                self.progress.total,
            );
            let direct = self.moving && (self.same_volume)(volume, *dest_keys.last().unwrap());
            let node = if direct {
                self.direct_node(&p, &target, folder, &source_file)
            } else if self.moving && self.bin.is_none() {
                Err(Error::Invalid("來源與目的磁碟不同"))
            } else {
                self.scan(&p, &target)
            };
            match node {
                Ok(mut node) => {
                    node.skipped = failures != self.report.failures.len();
                    names.insert(leaf(&target)?.to_uppercase());
                    plans.push((node, target))
                }
                Err(e) => {
                    if self.problem.is_some() {
                        // 撤回這個項目已計入的數量，只回報造成拒絕的資料夾。
                        self.report.failures.truncate(failures);
                        (
                            self.report.incomplete,
                            self.progress.count,
                            self.progress.total,
                        ) = before;
                    }
                    self.fail(&p, e)
                }
            }
            if self.stop {
                break;
            }
        }
        Ok(plans)
    }
    /// 建立頂層資料夾之前重查所有下層資料夾，盤點後才出現的附加資料也能整項拒絕。
    fn recheck(&mut self, nodes: &[Node]) -> Result<()> {
        for n in nodes {
            let Some(children) = &n.children else {
                continue;
            };
            self.tick()?;
            // 無法開啟或已被替換屬於一般變動，由後續寫入回報原本的原因。
            let mut stamp = n.stamp;
            if let Ok(dir) = open(&n.path, FILE_LIST_DIRECTORY.0)
                && verify_source(&dir, true, &mut stamp).is_ok()
            {
                check_data(&dir, &n.path, Check::Before, &mut self.problem)?;
                self.recheck(children)?;
            }
        }
        Ok(())
    }
}

struct Transfer<'a, 'b> {
    work: &'a mut Work<'b>,
    base: u64,
    size: u64,
    source: Stamp,
    held: Option<File>,
    dest: Option<Key>,
    error: Option<Error>,
}
fn file_details(f: &File) -> Result<Option<(u64, u64)>> {
    if !identity::portable(f) {
        return Ok(None);
    }
    let m = f.metadata()?;
    Ok(Some((m.len(), m.last_write_time())))
}
fn callback_file(h: HANDLE) -> Result<File> {
    use std::os::windows::io::BorrowedHandle;
    if h.is_invalid() {
        return Err(Error::Changed);
    }
    // SAFETY: CopyFile2 的串流控制代碼僅在回呼內借用，不接管其所有權。
    let borrowed = unsafe { BorrowedHandle::borrow_raw(h.0) };
    Ok(File::from(borrowed.try_clone_to_owned()?))
}
/// CopyFile2 從第二個串流起，目的端的控制代碼沒有讀取屬性的權限，無法核對完整身分。
/// ReOpenFile 由系統已開啟的檔案取得權限，不再解讀路徑，因此仍是正在寫入的那個檔案。
fn readable(stream: &File) -> Result<File> {
    use std::os::windows::io::FromRawHandle;
    // SAFETY: 控制代碼在借用期間有效，成功時接管新的控制代碼並只關閉一次。
    unsafe {
        let handle = ReOpenFile(
            HANDLE(stream.as_raw_handle()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )
        .map_err(win)?;
        Ok(File::from_raw_handle(handle.0))
    }
}
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Handle {
    Source,
    Destination,
    Readable,
}
#[cfg(test)]
thread_local! {
    /// 在指定串流以另一個檔案取代控制代碼。None 代表無法取得。
    static SUBSTITUTE: std::cell::RefCell<Option<(u32, Handle, Option<File>)>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn substitute(stream: u32, handle: Handle, real: Result<File>) -> Result<File> {
    SUBSTITUTE.with_borrow(|s| match s {
        Some((n, which, file)) if (*n, *which) == (stream, handle) => match file {
            Some(f) => Ok(f.try_clone()?),
            None => Err(Error::Denied),
        },
        _ => real,
    })
}
impl Transfer<'_, '_> {
    fn message(&mut self, msg: &COPYFILE2_MESSAGE) -> Result<()> {
        match msg.Type {
            COPYFILE2_CALLBACK_STREAM_STARTED => {
                // SAFETY: 僅讀取訊息類型對應的 union 成員。
                let s = unsafe { msg.Info.StreamStarted };
                let destination = callback_file(s.hDestinationFile);
                #[cfg(test)]
                let destination = substitute(s.dwStreamNumber, Handle::Destination, destination);
                let mut destination = destination?;
                // 主內容仍直接核對。非 NTFS 在主內容時已保留控制代碼，沿用原本的規則。
                if self.dest.is_some() && self.held.is_none() {
                    let reopened = readable(&destination);
                    #[cfg(test)]
                    let reopened = substitute(s.dwStreamNumber, Handle::Readable, reopened);
                    destination = reopened?;
                }
                let k = key(&destination, false)?;
                if let Some(prev) = self.dest {
                    let prior = self.held.as_ref().map(file_details).transpose()?.flatten();
                    identity::compare(prev, k, prior, file_details(&destination)?)?;
                }
                // 保留非 NTFS 的控制代碼，等 CopyFile2 結束才讀最終大小和修改時間。
                if identity::portable(&destination) {
                    self.held = Some(destination)
                }
                self.dest = Some(k);
                let source = callback_file(s.hSourceFile);
                #[cfg(test)]
                let source = substitute(s.dwStreamNumber, Handle::Source, source);
                let source = source?;
                let current = key(&source, false)?;
                identity::compare(
                    self.source.key,
                    current,
                    self.source
                        .portable
                        .then_some((self.source.size, self.source.time)),
                    file_details(&source)?,
                )?;
                self.source.key = current;
            }
            COPYFILE2_CALLBACK_CHUNK_FINISHED => {
                let total = unsafe { msg.Info.ChunkFinished.uliTotalBytesTransferred };
                self.work.progress.bytes = self.base + total.min(self.size);
            }
            _ => (),
        }
        #[cfg(test)]
        if self.work.full && self.work.progress.bytes > self.base {
            return Err(SPACE);
        }
        self.work.tick()
    }
}
unsafe extern "system" fn progress(
    msg: *const COPYFILE2_MESSAGE,
    ctx: *const std::ffi::c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    // SAFETY: 同步 CopyFile2 期間 ctx 唯一指向呼叫端的 Transfer，回呼不得向系統 unwind。
    let transfer = unsafe { &mut *ctx.cast_mut().cast::<Transfer>() };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        transfer.message(unsafe { &*msg })
    }))
    .unwrap_or(Err(Error::Invalid("進度回報中斷")));
    match result {
        Ok(()) => COPYFILE2_PROGRESS_CONTINUE,
        Err(e) => {
            transfer.error = Some(e);
            COPYFILE2_PROGRESS_CANCEL
        }
    }
}

fn remove_partial(file: &File) -> Result<()> {
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    // SAFETY: 只對剛核對過身分的同一控制代碼操作。
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfoEx,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as _,
        )
    }
    .map_err(win)
}
fn attributes(dir: &File, attrs: u32) -> Result<()> {
    let mask = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
    let bits = attrs & mask.0;
    let info = FILE_BASIC_INFO {
        FileAttributes: if bits == 0 {
            FILE_ATTRIBUTE_NORMAL.0
        } else {
            bits
        },
        ..Default::default()
    };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(dir.as_raw_handle()),
            FileBasicInfo,
            (&raw const info).cast(),
            size_of::<FILE_BASIC_INFO>() as _,
        )
    }
    .map_err(win)
}
impl Work<'_> {
    fn file(&mut self, n: &mut Node, to: &Path, source: &File) -> Result<Key> {
        let temp = to.with_file_name(format!(
            ".folderhelm-{:032x}.partial",
            GUID::new().map_err(win)?.to_u128()
        ));
        let base = self.progress.bytes;
        let mut transfer = Transfer {
            work: self,
            base,
            size: n.stamp.size,
            source: n.stamp,
            held: None,
            dest: None,
            error: None,
        };
        let params = COPYFILE2_EXTENDED_PARAMETERS {
            dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as _,
            dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS,
            pProgressRoutine: Some(progress),
            pvCallbackContext: (&raw mut transfer).cast(),
            ..Default::default()
        };
        let copied = unsafe {
            CopyFile2(
                &HSTRING::from(n.path.as_path()),
                &HSTRING::from(temp.as_path()),
                Some(&params),
            )
        }
        .map_err(win);
        let result = transfer.error.take().map_or(copied, Err);
        let id = transfer.dest;
        n.stamp = transfer.source;
        let details = transfer
            .held
            .take()
            .map(|f| file_details(&f))
            .transpose()
            .inspect_err(|_| self.report.possible_partial = true)?
            .flatten();
        let file = self.report.reopen_partial(&temp, id, details, &result)?;
        let commit = || -> Result<()> {
            result?;
            self.tick()?;
            verify_source(source, false, &mut n.stamp)?;
            if file.metadata()?.len() != n.stamp.size {
                return Err(identity::mismatch(&file));
            }
            guard_links(&file, &temp, to)?;
            rename_handle(&file, to, false)
        };
        if let Err(e) = commit() {
            if let Err(clean) = remove_partial(&file) {
                self.report.possible_partial = true;
                if matches!(e, SPACE | Error::Offline) {
                    self.stop = true
                }
                return Err(Error::Other(format!("{e}，暫存檔未清除：{clean}")));
            }
            return Err(e);
        }
        self.progress.bytes = base + n.stamp.size;
        if self.moving {
            n.written.set(Some(stamp(&file, false)?));
        }
        key(&file, false)
    }
    fn write(&mut self, n: &mut Node, to: &Path, roots: Option<&mut SourceParents>) -> Result<()> {
        self.progress.name = leaf(&n.path)?.to_owned();
        self.tick()?;
        let folder = n.children.is_some();
        let top = roots.is_some();
        if let Some(roots) = roots {
            roots.hold(&n.path)?;
        }
        let f = open(
            &n.path,
            if folder {
                FILE_LIST_DIRECTORY.0
            } else {
                FILE_GENERIC_READ.0
            },
        )?;
        verify_source(&f, folder, &mut n.stamp)?;
        let record = |key| Item {
            proof: None,
            path: ordinary(to),
            key,
            folder,
        };
        if let Some(children) = &mut n.children {
            check_data(&f, &n.path, Check::Before, &mut self.problem)?;
            if top {
                self.recheck(children)?;
            }
            let dir = create_directory(to, true)?;
            let id = created_key(&dir)?;
            if top {
                self.report.created.push(record(id))
            }
            self.progress.done += 1;
            self.success += 1;
            for child in children {
                if self.stop {
                    break;
                }
                let path = to.join(child.path.file_name().unwrap());
                // 父層 f 及其祖先由遞迴呼叫持有，不共用 DELETE。逐項核對來源與父層。
                if child.path.parent() != Some(n.path.as_path()) {
                    return Err(Error::Changed);
                }
                verify_source(&f, true, &mut n.stamp)?;
                if let Err(e) = self.write(child, &path, None) {
                    self.write_failure(&child.path, &path, e)
                }
            }
            attributes(&dir, n.stamp.attrs)?;
            if self.moving {
                n.written.set(Some(stamp(&dir, true)?));
            }
            check_data(&f, &n.path, Check::After, &mut self.problem)?;
        } else {
            let base = self.progress.bytes;
            let id = self
                .file(n, to, &f)
                .inspect_err(|_| self.progress.bytes = base)?;
            if top {
                self.report.created.push(record(id))
            }
            self.progress.done += 1;
            self.success += 1;
        }
        Ok(())
    }
    fn write_failure(&mut self, from: &Path, to: &Path, e: Error) {
        if e == Error::Offline && to.parent().is_none_or(|dir| free(dir).is_err()) {
            self.stop = true
        }
        self.fail(from, e)
    }
    fn run(&mut self, paths: Vec<PathBuf>, destination: &Path) -> Result<()> {
        let dest = local(destination)?;
        let held = parents(&dest)?;
        let plans = self.plan(paths, &dest, &held)?;
        if self.stop || plans.is_empty() {
            return Ok(());
        }
        self.progress.scanning = false;
        let available = free(&dest)?;
        #[cfg(test)]
        let available = self.space.unwrap_or(available);
        if self.progress.total > available {
            return Err(SPACE);
        }
        let mut roots = SourceParents::default();
        for (mut n, to) in plans {
            if self.stop {
                break;
            }
            if n.direct {
                self.progress.name = leaf(&n.path)?.to_string();
                let before = Item {
                    path: ordinary(&n.path),
                    key: n.stamp.key,
                    proof: n.proof.clone(),
                    folder: n.children.is_some(),
                };
                match relocate(&before, &to, &mut || self.tick()) {
                    Ok(after) => {
                        self.report.moved.push((before, after.clone()));
                        self.report.created.push(after);
                        self.progress.done += 1;
                        self.success += 1;
                    }
                    Err(e) => self.write_failure(&n.path, &to, e),
                }
            } else if let Some(bin) = self.bin {
                if let Err(e) = self.cross(&mut n, &to, bin, &mut roots) {
                    self.write_failure(&n.path, &to, e)
                }
            } else if let Err(e) = self.write(&mut n, &to, Some(&mut roots)) {
                self.write_failure(&n.path, &to, e)
            }
        }
        Ok(())
    }
}
pub fn copy(paths: Vec<PathBuf>, destination: &Path, monitor: &mut dyn Monitor) -> Report {
    execute(paths, destination, monitor, false, None, same_disk)
}
pub fn move_local(paths: Vec<PathBuf>, destination: &Path, monitor: &mut dyn Monitor) -> Report {
    execute(paths, destination, monitor, true, None, same_disk)
}
fn execute(
    paths: Vec<PathBuf>,
    destination: &Path,
    monitor: &mut dyn Monitor,
    moving: bool,
    bin: Option<&dyn Recycler>,
    same_volume: fn(Key, Key) -> bool,
) -> Report {
    let mut w = Work {
        bin,
        same_volume,
        moving,
        monitor,
        progress: Progress {
            scanning: true,
            ..Default::default()
        },
        report: Report::default(),
        stop: false,
        success: 0,
        problem: None,
        #[cfg(test)]
        space: None,
        #[cfg(test)]
        full: false,
    };
    if let Err(e) = w.run(paths, destination) {
        if e == CANCEL {
            w.report.cancelled = true
        } else {
            w.fail(destination, e)
        }
    }
    w.report.incomplete = w
        .progress
        .count
        .saturating_sub(w.success)
        .saturating_add(w.report.incomplete)
        .max(w.report.failures.len());
    w.report
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Go;
    impl Monitor for Go {
        fn proceed(&mut self, _: &Progress) -> bool {
            true
        }
        fn conflict(&mut self, _: &Path) -> Choice {
            Choice::Skip
        }
    }
    #[test]
    fn no_space() {
        let root = std::env::temp_dir().join(format!(
            "folderhelm-space-{:x}",
            GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&root).unwrap();
        let dest = root.join("to");
        fs::create_dir(&dest).unwrap();
        let paths = ["a", "b"].map(|n| root.join(n));
        for p in &paths {
            fs::write(p, b"safe").unwrap()
        }
        fs::write(dest.join("old"), b"keep").unwrap();
        for full in [false, true] {
            let mut go = Go;
            let mut work = Work {
                bin: None,
                same_volume: same_disk,
                moving: false,
                monitor: &mut go,
                progress: Progress {
                    scanning: true,
                    ..Default::default()
                },
                report: Report::default(),
                success: 0,
                problem: None,
                stop: false,
                space: if full { None } else { Some(2) },
                full,
            };
            let result = work.run(paths.to_vec(), &dest);
            if full {
                assert!(work.stop);
                assert_eq!(
                    work.report.failures,
                    vec![(exact(&paths[0]).unwrap(), SPACE)]
                )
            } else {
                assert_eq!(result, Err(SPACE))
            }
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
            assert_eq!(fs::read(dest.join("old")).unwrap(), b"keep");
            for p in &paths {
                assert_eq!(fs::read(p).unwrap(), b"safe")
            }
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn partial_warning() {
    let root = std::env::temp_dir().join(format!(
        "folderhelm-partial-{:x}",
        GUID::new().unwrap().to_u128()
    ));
    fs::create_dir(&root).unwrap();
    let temp = root.join("sample.partial");
    fs::write(&temp, b"unchanged").unwrap();
    let held = open(&temp, FILE_GENERIC_READ.0).unwrap();
    let id = key(&held, false).unwrap();
    let mut report = Report::default();
    report.failures.push((root.join("other"), Error::Missing));
    assert_eq!(
        report
            .reopen_partial(&temp, Some(id), None, &Ok(()))
            .unwrap_err(),
        Error::Busy
    );
    assert!(report.partial_warning().unwrap().contains(".partial"));
    drop(held);
    for expected in [None, Some(Key(0, 0, 0))] {
        let mut r = Report::default();
        assert!(r.reopen_partial(&temp, expected, None, &Ok(())).is_err());
        assert!(r.partial_warning().is_some());
    }
    assert_eq!(fs::read(&temp).unwrap(), b"unchanged");
    let mut clean = Report::default();
    drop(
        clean
            .reopen_partial(&temp, Some(id), None, &Ok(()))
            .unwrap(),
    );
    fs::remove_file(&temp).unwrap();
    assert_eq!(
        clean
            .reopen_partial(&temp, Some(id), None, &Err(CANCEL))
            .unwrap_err(),
        CANCEL
    );
    assert!(clean.partial_warning().is_none());
    assert!(
        clean
            .reopen_partial(&temp, Some(id), None, &Ok(()))
            .is_err()
    );
    assert!(clean.partial_warning().is_some());
    fs::remove_dir(&root).unwrap();
}

// 同碟整棵改名，不跟進內部連結，也不要求雲端檔下載。
fn lengths(from: &Path, to: &Path, tick: &mut dyn FnMut() -> Result<()>) -> Result<()> {
    for entry in fs::read_dir(from)? {
        tick()?;
        let entry = entry?;
        let dest = to.join(entry.file_name());
        check_length(&dest)?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
            let dir = open(&entry.path(), FILE_LIST_DIRECTORY.0)?;
            key(&dir, true)?;
            lengths(&entry.path(), &dest, tick)?;
        }
    }
    Ok(())
}

pub(crate) fn relocate(
    item: &Item,
    to: &Path,
    tick: &mut dyn FnMut() -> Result<()>,
) -> Result<Item> {
    let from = local(&item.path)?;
    let to = exact(to)?;
    check_length(&to)?;
    let parent = local(to.parent().ok_or(Error::Protected)?).map_err(|e| {
        if e == Error::Missing {
            Error::MissingParent
        } else {
            e
        }
    })?;
    let held = parents(&parent)?;
    let (source, latest) = identity::confirm(item, false)?;
    let dest = key(held.last().ok_or(Error::Protected)?, true)?;
    if dest.0 != source.id.0 {
        return Err(if item.proof.is_some() {
            Error::Unconfirmed
        } else {
            Error::Changed
        });
    }
    if item.folder {
        for dir in &held {
            if key(dir, true)? == source.id {
                return Err(Error::Invalid("不能移到自己或子資料夾"));
            }
        }
        lengths(&from, &to, tick)?;
    }
    tick()?;
    match entry_name(&to) {
        Ok(_) => return Err(Error::Exists),
        Err(Error::Missing) => (),
        Err(e) => return Err(e),
    }
    if !item.folder {
        guard_links(&source.file, &from, &to)?
    }
    rename_handle(&source.file, &to, item.folder)?;
    Ok(identity::renamed(&latest, ordinary(&to), &source.file))
}

fn same_disk(a: Key, b: Key) -> bool {
    a.0 == b.0
}
pub(crate) fn move_items(
    paths: Vec<PathBuf>,
    dest: &Path,
    monitor: &mut dyn Monitor,
    bin: &dyn Recycler,
) -> Report {
    execute(paths, dest, monitor, true, Some(bin), same_disk)
}
#[cfg(test)]
pub(crate) fn simulated_cross(
    paths: Vec<PathBuf>,
    dest: &Path,
    monitor: &mut dyn Monitor,
    bin: &dyn Recycler,
) -> Report {
    execute(paths, dest, monitor, true, Some(bin), |_, _| false)
}

#[derive(Debug)]
pub(crate) struct Across {
    pub stored: Receipt,
    pub live: Item,
    pub original: Tree,
    pub duplicate: Tree,
}
#[derive(Debug)]
pub(crate) struct Tree {
    stamp: Stamp,
    children: Option<Vec<(OsString, Tree)>>,
}
impl Node {
    fn snapshot(&self, destination: bool) -> Result<Tree> {
        let stamp = if destination {
            self.written.get().ok_or(Error::Changed)?
        } else {
            self.stamp
        };
        let children = self
            .children
            .as_ref()
            .map(|v| {
                v.iter()
                    .map(|n| {
                        Ok((
                            n.path.file_name().ok_or(Error::Changed)?.to_owned(),
                            n.snapshot(destination)?,
                        ))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        Ok(Tree { stamp, children })
    }
    fn bytes(&self) -> u64 {
        self.children
            .iter()
            .flatten()
            .fold(self.stamp.size, |v, n| v.saturating_add(n.bytes()))
    }
}
impl Tree {
    pub(crate) fn is_portable(&self) -> bool {
        self.stamp.portable
    }
    pub(crate) fn rekey(&mut self, old: Key, new: Key) {
        if self.stamp.key == old {
            self.stamp.key = new
        }
        for (_, child) in self.children.iter_mut().flatten() {
            child.rekey(old, new)
        }
    }
    pub(crate) fn verify(&mut self, item: &Item) -> Result<()> {
        self.locate(item, Some(&mut None))
    }
    fn locate(&mut self, item: &Item, data: Option<&mut Option<PathBuf>>) -> Result<()> {
        let path = local(&item.path)?;
        let _held = parents(path.parent().ok_or(Error::Protected)?)?;
        self.inspect(
            &path,
            &open(
                &path,
                if item.folder {
                    FILE_LIST_DIRECTORY.0
                } else {
                    0
                },
            )?,
            data,
        )
    }
    /// 供即將移入資源回收筒的一端使用，另外確認各層資料夾沒有附加資料。
    pub(crate) fn verify_at(&mut self, path: &Path, file: &File) -> Result<()> {
        self.inspect(path, file, Some(&mut None))
    }
    /// data 為 None 時不檢查附加資料，只用於會留在原處的一端。
    fn inspect(
        &mut self,
        path: &Path,
        file: &File,
        mut data: Option<&mut Option<PathBuf>>,
    ) -> Result<()> {
        let folder = self.children.is_some();
        verify_source(file, folder, &mut self.stamp)?;
        let mismatch = if self.stamp.portable {
            Error::Unconfirmed
        } else {
            Error::Changed
        };
        if let Some(children) = &mut self.children {
            let mut names = fs::read_dir(path)?
                .map(|e| e.map(|x| x.file_name()))
                .collect::<io::Result<HashSet<_>>>()?;
            if names.len() != children.len() {
                return Err(mismatch);
            }
            for (name, child) in children {
                if !names.remove(name) {
                    return Err(mismatch);
                }
                let p = path.join(name);
                let held = open(
                    &p,
                    if child.children.is_some() {
                        FILE_LIST_DIRECTORY.0
                    } else {
                        0
                    },
                )?;
                child.inspect(&p, &held, data.as_deref_mut())?;
            }
            if let Some(problem) = data {
                check_data(file, path, Check::Recycle, problem)?;
            }
        }
        verify_source(file, folder, &mut self.stamp)
    }
}
impl Work<'_> {
    fn cross(
        &mut self,
        n: &mut Node,
        to: &Path,
        bin: &dyn Recycler,
        roots: &mut SourceParents,
    ) -> Result<()> {
        let source = Item {
            path: ordinary(&n.path),
            proof: None,
            folder: n.children.is_some(),
            key: n.stamp.key,
        };
        let allowed = bin.check_size(&source, n.bytes());
        let prior = self.report.failures.len();
        self.write(n, to, Some(roots))?;
        if n.skipped || self.stop || self.report.failures.len() != prior {
            return Ok(());
        }
        self.tick()?;
        allowed?;
        let mut live = self.report.created.last().ok_or(Error::Changed)?.clone();
        let mut original = n.snapshot(false)?;
        let mut duplicate = n.snapshot(true)?;
        let receipt = bin.recycle_checked(&source, &mut |file| {
            self.tick()?;
            duplicate.locate(&live, None)?;
            original.inspect(&n.path, file, Some(&mut self.problem))
        });
        match receipt {
            Ok(stored) => {
                live.key = duplicate.stamp.key;
                self.report.created.last_mut().unwrap().key = live.key;
                self.report.moved.push((source, live.clone()));
                self.report.upload |= duplicate.is_portable();
                self.report.across.push(Across {
                    stored,
                    live,
                    original,
                    duplicate,
                });
                bin.notify();
                Ok(())
            }
            Err(Error::UnverifiedMove) => {
                self.report.uncertain.push(source);
                self.stop = true;
                bin.notify();
                Err(Error::UnverifiedMove)
            }
            Err(e) => {
                if e == Error::Changed {
                    // 來源在核對失敗後又被替換，原因已不屬於先前指出的資料夾。
                    self.problem = None
                }
                Err(e)
            }
        }
    }
}
