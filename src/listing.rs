//! 目前資料夾的清單狀態：世代檢查、篩選與排序。

use std::{ffi::OsStr, sync::Arc};

use crate::{
    entry::{Entry, compare_entries},
    enumerate::{ListError, Summary},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

impl SortOrder {
    pub fn toggled(self) -> Self {
        match self {
            Self::Ascending => Self::Descending,
            Self::Descending => Self::Ascending,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortColumn {
    #[default]
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Debug)]
pub enum Update {
    Batch(Vec<Entry>),
    Finished(Summary),
    Failed(ListError),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Loading,
    Ready(Summary),
    Failed(ListError),
}

/// 一次背景排序所需的快照。
pub struct ViewRequest {
    sequence: u64,
    entries: Arc<Vec<Entry>>,
    filter: String,
    order: SortOrder,
    column: SortColumn,
}

pub struct ViewResult {
    sequence: u64,
    covered: usize,
    rows: Vec<u32>,
}

impl ViewRequest {
    pub fn compute(self) -> ViewResult {
        let mut rows: Vec<u32> = (0..self.entries.len() as u32)
            .filter(|&index| matches(&self.entries[index as usize], &self.filter))
            .collect();
        rows.sort_unstable_by(|&a, &b| {
            let (a, b) = (&self.entries[a as usize], &self.entries[b as usize]);
            match self.column {
                SortColumn::Name => std::cmp::Ordering::Equal,
                SortColumn::Type => a.type_key().cmp(&b.type_key()),
                SortColumn::Modified => a.modified.cmp(&b.modified),
                SortColumn::Size => a.size.cmp(&b.size),
            }
            .then_with(|| compare_entries(a, b))
        });
        if self.order == SortOrder::Descending {
            rows.reverse();
        }
        ViewResult {
            sequence: self.sequence,
            covered: self.entries.len(),
            rows,
        }
    }
}

fn matches(entry: &Entry, filter: &str) -> bool {
    filter.is_empty() || entry.key.contains(filter)
}

#[derive(Default)]
pub struct Listing {
    generation: u64,
    view_sequence: u64,
    entries: Arc<Vec<Entry>>,
    /// 畫面上的列，值為 `entries` 的索引。
    rows: Vec<u32>,
    filter: String,
    order: SortOrder,
    column: SortColumn,
    status: Status,
}

impl Listing {
    /// 開始載入新資料夾，回傳這次載入的世代。舊世代的更新從此一律拒收。
    pub fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.view_sequence += 1;
        self.entries = Arc::default();
        self.rows.clear();
        self.status = Status::Loading;
        self.generation
    }

    /// 套用載入更新。世代不符時不改變任何狀態並回傳 `false`。
    pub fn apply(&mut self, generation: u64, update: Update) -> bool {
        if generation != self.generation {
            return false;
        }
        match update {
            Update::Batch(batch) => {
                let start = self.entries.len();
                Arc::make_mut(&mut self.entries).extend(batch);
                self.append_rows(start);
            }
            Update::Finished(summary) => self.status = Status::Ready(summary),
            Update::Failed(error) => self.status = Status::Failed(error),
        }
        true
    }

    fn append_rows(&mut self, start: usize) {
        let filter = &self.filter;
        self.rows.extend(
            self.entries[start..]
                .iter()
                .enumerate()
                .filter(|(_, entry)| matches(entry, filter))
                .map(|(offset, _)| (start + offset) as u32),
        );
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.filter = filter.to_lowercase();
    }

    pub fn column(&self) -> SortColumn {
        self.column
    }

    pub fn sort_by(&mut self, column: SortColumn) {
        if self.column == column {
            self.toggle_order()
        } else {
            self.column = column;
            self.order = SortOrder::Ascending;
        }
    }

    pub fn toggle_order(&mut self) {
        self.order = self.order.toggled();
    }

    /// 取得排序工作的快照，交由背景執行緒計算。
    pub fn request_view(&mut self) -> ViewRequest {
        self.view_sequence += 1;
        ViewRequest {
            sequence: self.view_sequence,
            entries: self.entries.clone(),
            filter: self.filter.clone(),
            order: self.order,
            column: self.column,
        }
    }

    /// 只接受最新一次排序的結果；計算期間新到的項目接在後面。
    pub fn apply_view(&mut self, result: ViewResult) -> bool {
        if result.sequence != self.view_sequence {
            return false;
        }
        self.rows = result.rows;
        self.append_rows(result.covered);
        true
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn order(&self) -> SortOrder {
        self.order
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// 名稱是否符合目前的篩選。改變篩選後立即生效，不必等背景重算 `rows`。
    pub fn accepts(&self, name: &OsStr) -> bool {
        self.filter.is_empty() || name.to_string_lossy().to_lowercase().contains(&self.filter)
    }

    pub fn is_visible(&self, index: u32) -> bool {
        self.entry(index)
            .is_some_and(|entry| matches(entry, &self.filter))
    }

    pub fn total(&self) -> usize {
        self.entries.len()
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn entry(&self, index: u32) -> Option<&Entry> {
        self.entries.get(index as usize)
    }

    pub(crate) fn row_of(&self, index: u32) -> Option<usize> {
        self.rows.iter().position(|&id| id == index)
    }

    pub fn entry_index_at(&self, row: usize) -> Option<u32> {
        self.rows.get(row).copied()
    }

    pub fn entry_at(&self, row: usize) -> Option<&Entry> {
        self.entry_index_at(row).and_then(|index| self.entry(index))
    }

    pub fn names(&self) -> Vec<&str> {
        self.rows
            .iter()
            .filter_map(|&index| self.entry(index))
            .map(|entry| entry.name.as_str())
            .collect()
    }
}
