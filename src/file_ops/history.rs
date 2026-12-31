use super::{Error, FileOps, Item, Key, Receipt, Recycler, create_folder};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum Action {
    Create(PathBuf),
    Rename {
        item: Item,
        name: String,
        initial: bool,
    },
    Undo,
    Redo,
}

/// 方向一律是這次真正發生的變化，供分頁更新使用。
#[derive(Clone, Debug)]
pub struct Change {
    pub before: Option<Item>,
    pub after: Option<Item>,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub path: PathBuf,
    pub reason: Error,
    pub discarded: bool,
}

pub(crate) type Prepared = Result<Item, Failure>;
#[derive(Default)]
pub(crate) struct Batch {
    pub moving: bool,
    pub completed: usize,
    pub retained: bool,
    pub arrived: Vec<Item>,
    pub restoring: bool,
    pub redo: bool,
    pub moved: Vec<Item>,
    pub failures: Vec<Failure>,
    pub uncertain: Option<Item>,
    pub skipped: usize,
}
enum Entry {
    Stored(Receipt),
    Ready(Item),
}
enum Record {
    Moves(u64, Vec<Movement>),
    Edit(Change),
    Trash(u64, Vec<Entry>),
}
#[derive(Default)]
pub struct History {
    undo: Vec<Record>,
    redo: Vec<Record>,
    next: u64,
}

impl History {
    pub fn counts(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    fn update_key(&mut self, old: Key, new: Key) {
        if old == new {
            return;
        }
        let replace = |item: &mut Item| {
            if item.key == old {
                item.key = new
            }
        };
        for record in self.undo.iter_mut().chain(&mut self.redo) {
            match record {
                Record::Moves(_, items) => {
                    for entry in items {
                        entry.rekey(old, new)
                    }
                }
                Record::Edit(change) => change
                    .before
                    .iter_mut()
                    .chain(&mut change.after)
                    .for_each(replace),
                Record::Trash(_, items) => {
                    for entry in items {
                        match entry {
                            Entry::Ready(item) => replace(item),
                            Entry::Stored(receipt) => {
                                replace(&mut receipt.original);
                                replace(&mut receipt.recycled)
                            }
                        }
                    }
                }
            }
        }
    }

    // 僅在嚴格鍵已對齊時推進第一層檔案的時間，不吸收額外或改寫的內容。
    fn refresh_proof(&mut self, latest: &Item) {
        if !latest.folder || latest.proof.is_none() {
            return;
        }
        let refresh = |saved: &mut Item| {
            if saved.key == latest.key
                && super::system::identity::compare(
                    saved.key,
                    latest.key,
                    saved.proof.as_ref(),
                    latest.proof.as_ref(),
                )
                .is_ok()
            {
                saved.proof = latest.proof.clone()
            }
        };
        for record in self.undo.iter_mut().chain(&mut self.redo) {
            match record {
                Record::Edit(c) => c.before.iter_mut().chain(&mut c.after).for_each(refresh),
                Record::Moves(_, items) => {
                    for m in items {
                        if let Movement::Direct(item, _) = m {
                            refresh(item)
                        }
                    }
                }
                _ => (),
            }
        }
    }

    pub fn perform(&mut self, ops: &dyn FileOps, action: Action) -> Result<Change, Failure> {
        let failure = |path: &Path, reason| Failure {
            path: path.to_owned(),
            reason,
            discarded: false,
        };
        let change = match action {
            Action::Create(parent) => {
                let item = create_folder(ops, &parent).map_err(|e| failure(&parent, e))?;
                Change {
                    before: None,
                    after: Some(item),
                }
            }
            Action::Rename {
                item,
                name,
                initial,
            } => {
                if item.path.file_name() == Some(name.as_ref()) {
                    return Ok(Change {
                        before: Some(item.clone()),
                        after: Some(item),
                    });
                }
                let renamed = ops
                    .rename(&item, &name, false)
                    .map_err(|e| failure(&item.path, e))?;
                if renamed.unverified() {
                    self.redo.clear();
                    if initial
                        && matches!(self.undo.last(),Some(Record::Edit(c)) if c.before.is_none() && c.after.as_ref()==Some(&item))
                    {
                        self.undo.pop();
                    }
                    return Ok(Change {
                        before: Some(item),
                        after: Some(renamed),
                    });
                }
                self.update_key(item.key, renamed.key);
                self.refresh_proof(&renamed);
                self.redo.clear();
                let mut old = item;
                old.key = renamed.key;
                old.proof = renamed.proof.clone();
                let change = Change {
                    before: Some(old),
                    after: Some(renamed),
                };
                if initial
                    && let Some(Record::Edit(created)) = self.undo.last_mut()
                    && created.before.is_none()
                    && created.after == change.before
                {
                    created.after = change.after.clone();
                    return Ok(change);
                }
                change
            }
            Action::Undo => return self.replay(ops, false),
            Action::Redo => return self.replay(ops, true),
        };
        self.redo.clear();
        if self.undo.len() == 50 {
            self.undo.remove(0);
        }
        self.undo.push(Record::Edit(change.clone()));
        Ok(change)
    }

    fn replay(&mut self, ops: &dyn FileOps, redo: bool) -> Result<Change, Failure> {
        let source = if redo { &mut self.redo } else { &mut self.undo };
        if matches!(source.last(), Some(Record::Trash(..) | Record::Moves(..))) {
            return Err(Failure {
                path: PathBuf::new(),
                reason: Error::Invalid("需要資源回收筒服務"),
                discarded: false,
            });
        }
        let Some(mut record) = source.pop() else {
            return Err(Failure {
                path: PathBuf::new(),
                reason: Error::Invalid(if redo {
                    "沒有可重做的操作"
                } else {
                    "沒有可復原的操作"
                }),
                discarded: false,
            });
        };
        let Record::Edit(original) = &mut record else {
            unreachable!()
        };
        let (from, to) = if redo {
            (&original.before, &original.after)
        } else {
            (&original.after, &original.before)
        };
        let current = from.as_ref().or(to.as_ref()).unwrap();
        let result = match (from, to) {
            (Some(item), Some(dest)) => ops
                .rename(
                    item,
                    dest.path.file_name().unwrap().to_str().unwrap(),
                    !redo,
                )
                .map(Some),
            (Some(item), None) => ops.undo_create(item).map(|_| None),
            (None, Some(dest)) => ops
                .create(
                    dest.path.parent().unwrap(),
                    dest.path.file_name().unwrap().to_str().unwrap(),
                )
                .map(Some),
            (None, None) => unreachable!(),
        };
        let after = match result {
            Ok(item) => item,
            Err(reason) => {
                let discarded = from.is_some()
                    && matches!(reason, Error::Missing | Error::Changed | Error::Unconfirmed);
                let path = current.path.clone();
                if !discarded {
                    source.push(record);
                }
                return Err(Failure {
                    path,
                    reason,
                    discarded,
                });
            }
        };
        let change = Change {
            before: from.clone(),
            after,
        };
        if change.after.as_ref().is_some_and(Item::unverified) {
            return Ok(change);
        }
        let old = current.key;
        if redo {
            self.undo.push(record);
        } else {
            self.redo.push(record);
        }
        if let Some(item) = &change.after {
            self.update_key(old, item.key);
            self.refresh_proof(item);
        }
        Ok(change)
    }
}

impl History {
    /// 複本已在原位，第一次復原要移入。刪除紀錄則從回收筒還原。
    pub(crate) fn copied(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        self.next += 1;
        self.redo.clear();
        Self::put(
            &mut self.undo,
            self.next,
            items.into_iter().map(Entry::Ready).collect(),
        );
    }

    pub(crate) fn discard_unavailable_copy(&mut self) {
        if self.trash_count(false).is_some() && !self.restores(false) {
            self.undo.pop();
        }
    }
    pub(crate) fn restores(&self, redo: bool) -> bool {
        let stack = if redo { &self.redo } else { &self.undo };
        matches!(stack.last(),Some(Record::Trash(_,v)) if matches!(v.first(),Some(Entry::Stored(_))))
    }

    pub(crate) fn trash_count(&self, redo: bool) -> Option<usize> {
        match if redo {
            self.redo.last()
        } else {
            self.undo.last()
        } {
            Some(Record::Trash(_, items)) => Some(items.len()),
            _ => None,
        }
    }

    pub(crate) fn trash(&mut self, bin: &dyn Recycler, items: Vec<Prepared>) -> Batch {
        self.next += 1;
        self.transfer(
            bin,
            self.next,
            items.into_iter().map(|p| p.map(Entry::Ready)).collect(),
            None,
        )
    }

    pub(crate) fn replay_trash(&mut self, bin: &dyn Recycler, redo: bool) -> Option<Batch> {
        self.trash_count(redo)?;
        let source = if redo { &mut self.redo } else { &mut self.undo };
        let Record::Trash(id, items) = source.pop()? else {
            unreachable!()
        };
        Some(self.transfer(bin, id, items.into_iter().map(Ok).collect(), Some(redo)))
    }

    // 同一批部分成功後可能分在兩端。重試成功時併回原批，不消耗額外的復原次數。
    fn put(stack: &mut Vec<Record>, id: u64, entries: Vec<Entry>) {
        if entries.is_empty() {
            return;
        }
        if let Some(Record::Trash(last, items)) = stack.last_mut()
            && *last == id
        {
            items.extend(entries);
        } else {
            if stack.len() == 50 {
                stack.remove(0);
            }
            stack.push(Record::Trash(id, entries));
        }
    }

    fn transfer(
        &mut self,
        bin: &dyn Recycler,
        id: u64,
        items: Vec<Result<Entry, Failure>>,
        replay: Option<bool>,
    ) -> Batch {
        let mut report = Batch {
            restoring: matches!(items.first(), Some(Ok(Entry::Stored(_)))),
            redo: replay == Some(true),
            ..Default::default()
        };
        let mut completed = Vec::new();
        let mut retry = Vec::new();
        let mut keys = Vec::new();
        for item in items {
            if report.uncertain.is_some() {
                report.skipped += 1;
                if replay.is_some()
                    && let Ok(entry) = item
                {
                    retry.push(entry)
                }
                continue;
            }
            let entry = match item {
                Ok(entry) => entry,
                Err(e) => {
                    report.failures.push(e);
                    continue;
                }
            };
            let (original, outcome) = match &entry {
                Entry::Stored(r) => (&r.original, bin.restore(r).map(Entry::Ready)),
                Entry::Ready(item) => (
                    item,
                    (if replay == Some(false) {
                        bin.check_volume(item)
                    } else {
                        Ok(())
                    })
                    .and_then(|_| bin.recycle(item))
                    .map(Entry::Stored),
                ),
            };
            match outcome {
                Ok(next) => {
                    let (shown, key) = match &next {
                        Entry::Stored(r) => (original.clone(), r.recycled.key),
                        Entry::Ready(restored) => (restored.clone(), restored.key),
                    };
                    keys.push((original.key, key));
                    if let Entry::Stored(r) = &entry {
                        keys.push((r.recycled.key, key))
                    }
                    report.moved.push(shown);
                    completed.push(next)
                }
                Err(Error::UnverifiedMove) => report.uncertain = Some(original.clone()),
                Err(reason) => {
                    // 只有復原複本會在 Undo 方向移入回收筒。
                    let undo_copy = replay == Some(false) && matches!(entry, Entry::Ready(_));
                    let discarded = (replay.is_some()
                        && matches!(reason, Error::Missing | Error::Changed))
                        || (undo_copy
                            && matches!(
                                reason,
                                Error::Invalid(_)
                                    | Error::Protected
                                    | Error::Link
                                    | Error::RecycleSettings
                            ));
                    let reason = if report.restoring && discarded {
                        Error::Invalid("找不到原本的回收項目，可能已被還原、替換或清除")
                    } else {
                        reason
                    };
                    report.failures.push(Failure {
                        path: original.path.clone(),
                        reason,
                        discarded,
                    });
                    if replay.is_some() && !discarded {
                        retry.push(entry)
                    }
                }
            }
        }
        if !completed.is_empty() || report.uncertain.is_some() {
            bin.notify()
        }
        if replay.is_none() && !completed.is_empty() {
            self.redo.clear()
        }
        // 堆疊方向依 Undo/Redo，與實際移入或還原的方向獨立。
        let (from, to) = if replay == Some(false) {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        Self::put(from, id, retry);
        Self::put(to, id, completed);
        for (old, new) in keys {
            self.update_key(old, new)
        }
        report
    }
}

use super::copy::{Across, Report, relocate};
enum Movement {
    Direct(Item, PathBuf),
    // 還原成功後若第二步暫時失敗，下一次只重試移入，不重複還原。
    Across(Box<Across>, Option<Item>),
    Copy(Item),
    Stored(Receipt),
}
fn permanent(e: &Error) -> bool {
    matches!(
        e,
        Error::Invalid(_)
            | Error::Protected
            | Error::Link
            | Error::RecycleSettings
            | Error::Missing
            | Error::Changed
            | Error::Unconfirmed
            | Error::UnverifiedMove
    )
}
impl Movement {
    fn rekey(&mut self, old: Key, new: Key) {
        let replace = |item: &mut Item| {
            if item.key == old {
                item.key = new
            }
        };
        match self {
            Self::Direct(i, _) | Self::Copy(i) => replace(i),
            Self::Stored(r) => {
                replace(&mut r.original);
                replace(&mut r.recycled)
            }
            Self::Across(a, restored) => {
                replace(&mut a.live);
                replace(&mut a.stored.original);
                replace(&mut a.stored.recycled);
                if let Some(i) = restored {
                    replace(i)
                }
                a.original.rekey(old, new);
                a.duplicate.rekey(old, new);
            }
        }
    }
    fn path(&self) -> &Path {
        match self {
            Self::Direct(_, p) => p,
            Self::Copy(i) => &i.path,
            Self::Stored(r) => &r.original.path,
            Self::Across(a, second) => {
                if second.is_some() {
                    &a.live.path
                } else {
                    &a.stored.original.path
                }
            }
        }
    }
    fn replay(
        &mut self,
        bin: Option<&dyn Recycler>,
        redo: bool,
        b: &mut Batch,
        keys: &mut Vec<(Key, Key)>,
    ) -> super::Result<()> {
        let service = || bin.ok_or(Error::Invalid("無法使用資源回收筒"));
        match self {
            Self::Direct(item, dest) => {
                let next = relocate(item, dest, &mut || Ok(()))?;
                if !next.unverified() {
                    keys.push((item.key, next.key));
                }
                b.moved.push(item.clone());
                b.arrived.push(next.clone());
                *dest = item.path.clone();
                *item = next;
            }
            Self::Copy(item) => {
                let bin = service()?;
                bin.check_volume(item)?;
                let receipt = bin.recycle(item)?;
                keys.push((item.key, receipt.recycled.key));
                b.moved.push(item.clone());
                *self = Self::Stored(receipt);
            }
            Self::Stored(receipt) => {
                let item = service()?.restore(receipt)?;
                keys.extend([
                    (receipt.original.key, item.key),
                    (receipt.recycled.key, item.key),
                ]);
                b.arrived.push(item.clone());
                *self = Self::Copy(item);
            }
            Self::Across(a, second) => {
                let bin = service()?;
                let (live_tree, stored_tree) = if redo {
                    (&mut a.original, &mut a.duplicate)
                } else {
                    (&mut a.duplicate, &mut a.original)
                };
                if second.is_none() {
                    if redo {
                        live_tree.verify(&a.live)?;
                    }
                    let restored = bin.restore(&a.stored)?;
                    let old = a.stored.original.key;
                    stored_tree.rekey(old, restored.key);
                    stored_tree.rekey(a.stored.recycled.key, restored.key);
                    keys.extend([(old, restored.key), (a.stored.recycled.key, restored.key)]);
                    b.arrived.push(restored.clone());
                    *second = Some(restored);
                }
                let restored = second.as_ref().unwrap();
                bin.check_volume(&a.live)?;
                let next = bin.recycle_checked(&a.live, &mut |file| {
                    stored_tree.verify(restored)?;
                    live_tree.verify_at(&a.live.path, file)
                })?;
                keys.push((a.live.key, next.recycled.key));
                b.moved.push(a.live.clone());
                a.live = second.take().unwrap();
                a.stored = next;
            }
        }
        Ok(())
    }
}

impl History {
    pub(crate) fn moved(&mut self, r: &mut Report) {
        let mut entries = Vec::new();
        let mut keys = Vec::new();
        for (i, after) in r.created.iter().enumerate() {
            if after.unverified() {
                continue;
            }
            if !r.uncertain.is_empty() && i + 1 == r.created.len() {
                continue;
            }
            if let Some(index) = r.across.iter().position(|a| a.live.path == after.path) {
                let a = r.across.swap_remove(index);
                keys.push((a.stored.original.key, a.stored.recycled.key));
                entries.push(Movement::Across(Box::new(a), None));
            } else if let Some((before, _)) = r.moved.iter().find(|(_, a)| a.path == after.path) {
                keys.push((before.key, after.key));
                entries.push(Movement::Direct(after.clone(), before.path.clone()));
            } else {
                entries.push(Movement::Copy(after.clone()))
            }
        }
        if entries.is_empty() && r.uncertain.is_empty() && r.moved.is_empty() {
            return;
        }
        self.next += 1;
        self.redo.clear();
        Self::put_moves(&mut self.undo, self.next, entries);
        for (old, new) in keys {
            self.update_key(old, new)
        }
        for (_, item) in &r.moved {
            self.refresh_proof(item)
        }
    }
    fn put_moves(stack: &mut Vec<Record>, id: u64, entries: Vec<Movement>) {
        if entries.is_empty() {
            return;
        }
        if let Some(Record::Moves(last, v)) = stack.last_mut()
            && *last == id
        {
            v.extend(entries)
        } else {
            if stack.len() == 50 {
                stack.remove(0);
            }
            stack.push(Record::Moves(id, entries))
        }
    }
    pub(crate) fn move_count(&self, redo: bool) -> Option<usize> {
        match (if redo { &self.redo } else { &self.undo }).last() {
            Some(Record::Moves(_, v)) => Some(v.len()),
            _ => None,
        }
    }
    pub(crate) fn replay_moves(&mut self, bin: Option<&dyn Recycler>, redo: bool) -> Batch {
        let mut b = Batch {
            moving: true,
            redo,
            ..Default::default()
        };
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(Record::Moves(..)) = from.last() else {
            return b;
        };
        let Some(Record::Moves(id, entries)) = from.pop() else {
            unreachable!()
        };
        let (mut retry, mut done, mut keys) = (vec![], vec![], vec![]);
        for mut entry in entries {
            if b.uncertain.is_some() {
                b.skipped += 1;
                retry.push(entry);
                continue;
            }
            match entry.replay(bin, redo, &mut b, &mut keys) {
                Ok(()) => {
                    b.completed += 1;
                    if !matches!(&entry,Movement::Direct(i,_) if i.unverified()) {
                        done.push(entry)
                    }
                }
                Err(reason) => {
                    let discarded = permanent(&reason);
                    if !redo
                        && let Movement::Across(a, Some(_)) = &entry
                        && reason != Error::UnverifiedMove
                        && a.live.path.try_exists().unwrap_or(false)
                    {
                        b.retained = true;
                    }
                    if reason == Error::UnverifiedMove {
                        b.uncertain = match &entry {
                            Movement::Across(a, _) => Some(a.live.clone()),
                            Movement::Copy(i) => Some(i.clone()),
                            _ => None,
                        }
                    }
                    b.failures.push(Failure {
                        path: entry.path().to_owned(),
                        reason,
                        discarded,
                    });
                    if !discarded {
                        retry.push(entry)
                    }
                }
            }
        }
        Self::put_moves(from, id, retry);
        Self::put_moves(to, id, done);
        for (old, new) in keys {
            self.update_key(old, new)
        }
        for item in &b.arrived {
            self.refresh_proof(item)
        }
        if let Some(bin) = bin
            && (!b.moved.is_empty() || !b.arrived.is_empty() || b.uncertain.is_some())
        {
            bin.notify()
        }
        b
    }
}
