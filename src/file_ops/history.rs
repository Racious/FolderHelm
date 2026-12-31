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
                self.update_key(item.key, renamed.key);
                self.redo.clear();
                let mut old = item;
                old.key = renamed.key;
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
        if matches!(source.last(), Some(Record::Trash(..))) {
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
                let discarded = from.is_some() && matches!(reason, Error::Missing | Error::Changed);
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
        let old = current.key;
        if redo {
            self.undo.push(record);
        } else {
            self.redo.push(record);
        }
        if let Some(item) = &change.after {
            self.update_key(old, item.key);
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
                Entry::Ready(item) => (item, bin.recycle(item).map(Entry::Stored)),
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
