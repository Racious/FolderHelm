//! 十萬筆示範資料，只存在於記憶體。

use std::{
    io,
    time::{Duration, SystemTime},
};

use crate::entry::{Entry, EntryKind};

pub const DEMO_COUNT: usize = 100_000;
/// 與總數互質，讓產生順序打散但每次相同，排序才有實際工作量。
const STRIDE: usize = 61_803;

pub fn entries() -> impl Iterator<Item = io::Result<Entry>> {
    (0..DEMO_COUNT).map(|position| Ok(entry(position * STRIDE % DEMO_COUNT)))
}

fn entry(number: usize) -> Entry {
    let modified = SystemTime::UNIX_EPOCH
        + Duration::from_secs(1_750_000_000 + (number as u64 * 7_919) % 31_536_000);
    if number.is_multiple_of(100) {
        let name = format!("示範資料夾 {number:05}");
        return Entry::new(name.into(), EntryKind::Folder, None, Some(modified));
    }
    let extension = ["txt", "md", "png", "pdf", "zip"][number % 5];
    let name = format!("示範檔案 {number:05}.{extension}");
    let size = (number as u64 * 104_729) % 50_000_000;
    Entry::new(name.into(), EntryKind::File, Some(size), Some(modified))
}
