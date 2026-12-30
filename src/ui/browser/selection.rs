//! 索引保存身分，列號只用於當下的範圍計算。
use crate::listing::Listing;
use std::collections::HashSet;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub items: HashSet<u32>,
    pub focus: Option<u32>,
    pub origin: Option<u32>,
}

impl Selection {
    pub fn single(&self) -> Option<u32> {
        (self.items.len() == 1).then(|| *self.items.iter().next().unwrap())
    }
    pub fn retain_visible(&mut self, l: &Listing) {
        self.items.retain(|&i| l.is_visible(i));
        self.focus = self.focus.filter(|&i| l.is_visible(i));
        self.origin = self.origin.filter(|&i| l.is_visible(i));
    }
    pub fn choose(&mut self, l: &Listing, id: Option<u32>, ctrl: bool, shift: bool) {
        let Some(id) = id.filter(|&i| l.is_visible(i)) else {
            if !ctrl && !shift {
                *self = Self::default();
            }
            return;
        };
        let origin = self.origin.or(self.focus);
        if shift
            && let Some(origin) = origin
            && let (Some(a), Some(b)) = (l.row_of(origin), l.row_of(id))
        {
            if !ctrl {
                self.items.clear();
            }
            self.items.extend(
                (a.min(b)..=a.max(b))
                    .filter_map(|row| l.entry_index_at(row))
                    .filter(|&i| l.is_visible(i)),
            );
            self.origin = Some(origin);
        } else if ctrl && (!shift || origin.is_none()) {
            if !self.items.remove(&id) {
                self.items.insert(id);
            }
            self.origin = Some(id);
        } else {
            self.items.clear();
            self.items.insert(id);
            self.origin = Some(id);
        }
        self.focus = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entry::{Entry, EntryKind},
        listing::Update,
    };
    #[test]
    fn regression_missing_range_origin() {
        let mut list = Listing::default();
        let generation = list.begin();
        let entries = (0..6)
            .map(|i| Entry::new(i.to_string().into(), EntryKind::File, None, None))
            .collect();
        list.apply(generation, Update::Batch(entries));
        let all = Selection {
            items: (0..6).collect(),
            ..Default::default()
        };
        let mut plain = all.clone();
        plain.choose(&list, Some(3), false, true);
        assert_eq!(plain.single(), Some(3));
        let mut toggled = all;
        toggled.choose(&list, Some(3), true, true);
        assert_eq!(toggled.items, HashSet::from([0, 1, 2, 4, 5]));
        assert_eq!((toggled.focus, toggled.origin), (Some(3), Some(3)));
        toggled.focus = None;
        toggled.origin = None;
        toggled.choose(&list, Some(3), true, true);
        assert_eq!(toggled.items, (0..6).collect());
    }

    #[test]
    fn range_tracks_identity_and_current_order() {
        let mut l = Listing::default();
        let mut s = Selection::default();
        s.choose(&l, None, false, true);
        assert_eq!(s, Selection::default());
        let g = l.begin();
        l.apply(
            g,
            Update::Batch(
                ["b", "d", "a", "c"]
                    .map(|n| Entry::new(n.into(), EntryKind::File, None, None))
                    .into(),
            ),
        );
        s.choose(&l, Some(0), false, true);
        assert_eq!(s.single(), Some(0));
        s.choose(&l, Some(1), true, false);
        s.choose(&l, Some(1), true, false);
        assert_eq!((s.single(), s.focus, s.origin), (Some(0), Some(1), Some(1)));
        let v = l.request_view().compute();
        assert!(l.apply_view(v));
        s.choose(&l, Some(3), true, true);
        assert_eq!(s.items, HashSet::from([0, 1, 3]));
        s.choose(&l, Some(3), false, true);
        assert_eq!(s.items, HashSet::from([1, 3]));
        assert_eq!((s.origin, s.focus), (Some(1), Some(3)));
        l.set_filter("c");
        s.retain_visible(&l);
        assert_eq!((s.single(), s.origin, s.focus), (Some(3), None, Some(3)));
        s.choose(&l, Some(0), false, false);
        assert_eq!(s, Selection::default());
    }
}

use std::path::PathBuf;

/// 跨世代只保留相對路徑，搜尋結果中的同名檔案仍可區分。
#[derive(Default)]
pub(super) struct Saved {
    items: HashSet<PathBuf>,
    pub focus: Option<PathBuf>,
    origin: Option<PathBuf>,
}

impl Saved {
    pub fn one(path: Option<PathBuf>) -> Self {
        Self {
            items: path.iter().cloned().collect(),
            focus: path.clone(),
            origin: path,
        }
    }

    pub fn focus_only(focus: Option<PathBuf>) -> Self {
        Self {
            focus,
            ..Self::default()
        }
    }
    pub fn many(paths: Vec<PathBuf>) -> Self {
        let mut saved = Self::one(paths.first().cloned());
        saved.items = paths.into_iter().collect();
        saved
    }
    pub fn capture(s: &Selection, l: &Listing) -> Self {
        let path = |i| l.entry(i).map(|e| e.relative_path());
        Self {
            items: s.items.iter().copied().filter_map(path).collect(),
            focus: s.focus.and_then(path),
            origin: s.origin.and_then(path),
        }
    }

    pub fn retain_visible(&mut self, l: &Listing) {
        let visible = |path: &PathBuf| path.file_name().is_some_and(|name| l.accepts(name));
        self.items.retain(visible);
        self.focus = self.focus.take().filter(visible);
        self.origin = self.origin.take().filter(visible);
    }

    pub fn restore(self, l: &Listing) -> Selection {
        let mut s = Selection::default();
        if self.items.is_empty() && self.focus.is_none() && self.origin.is_none() {
            return s;
        }
        for i in (0..l.row_count()).filter_map(|r| l.entry_index_at(r)) {
            let path = l.entry(i).unwrap().relative_path();
            if self.items.contains(&path) {
                s.items.insert(i);
            }
            if self.focus.as_ref() == Some(&path) {
                s.focus = Some(i);
            }
            if self.origin.as_ref() == Some(&path) {
                s.origin = Some(i);
            }
        }
        s
    }
}
