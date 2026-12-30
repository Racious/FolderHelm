use super::{Error, FileOps, Item, Key, create_folder};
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

#[derive(Debug)]
pub struct Failure {
    pub path: PathBuf,
    pub reason: Error,
    pub discarded: bool,
}

#[derive(Default)]
pub struct History {
    undo: Vec<Vec<Change>>,
    redo: Vec<Vec<Change>>,
}

impl History {
    pub fn counts(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    fn update_key(&mut self, old: Key, new: Key) {
        if old == new {
            return;
        }
        for change in self.undo.iter_mut().chain(&mut self.redo).flatten() {
            for item in change.before.iter_mut().chain(&mut change.after) {
                if item.key == old {
                    item.key = new;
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
                    && let Some([created]) = self.undo.last_mut().map(Vec::as_mut_slice)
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
        self.undo.push(vec![change.clone()]);
        Ok(change)
    }

    fn replay(&mut self, ops: &dyn FileOps, redo: bool) -> Result<Change, Failure> {
        let source = if redo { &mut self.redo } else { &mut self.undo };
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
        // A 單每筆只有一項，紀錄仍以整組為單位移動。
        let original = &mut record[0];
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
