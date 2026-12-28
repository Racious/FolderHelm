//! 跨資料夾的檔名搜尋：由近而遠逐層讀取，分批送出，可隨時取消。

use std::{collections::VecDeque, io, path::Path, sync::Arc, time::Instant};

use crate::{
    entry::{Entry, EntryKind},
    enumerate::{
        CancelToken, FLUSH_INTERVAL, ListError, MAX_CONSECUTIVE_ERRORS, NEXT_BATCH, Summary,
        open_folder,
    },
};

/// 尋找 `root` 及其子資料夾中名稱包含 `query` 的項目，不分大小寫。
///
/// 不進入連結與掛接點。子資料夾無法讀取時計入 `skipped` 並繼續；只有 `root` 失敗才回傳錯誤。
/// 被取消或接收端離開時回傳 `Ok(None)`。會讀取磁碟，不可在 UI 執行緒呼叫。
pub fn search_folder(
    root: &Path,
    query: &str,
    cancel: &CancelToken,
    sink: impl FnMut(Vec<Entry>) -> bool,
) -> Result<Option<Summary>, ListError> {
    // 排入等候之後，資料夾可能已被換成連結，因此每次開啟前都重新檢查。
    search_with(query, cancel, sink, |folder| {
        // 起點不經過 `join`，保持原樣接受檢查。
        if folder.as_os_str().is_empty() {
            open_folder(root)
        } else {
            open_folder(&root.join(folder))
        }
    })
}

/// `search_folder` 的走訪流程。`open` 收到相對於起點的路徑，起點本身是空路徑。
pub fn search_with<I: Iterator<Item = io::Result<Entry>>>(
    query: &str,
    cancel: &CancelToken,
    mut sink: impl FnMut(Vec<Entry>) -> bool,
    mut open: impl FnMut(&Path) -> Result<I, ListError>,
) -> Result<Option<Summary>, ListError> {
    let query = query.to_lowercase();
    let mut summary = Summary::default();
    let mut found = Vec::new();
    let mut last_flush = Instant::now();
    // 起點以 `None` 表示，直屬項目因此沒有相對路徑。
    let mut waiting: VecDeque<Option<Arc<Path>>> = VecDeque::from([None]);

    while let Some(parent) = waiting.pop_front() {
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let folder = parent.as_deref().unwrap_or(Path::new(""));
        let items = match open(folder) {
            Ok(items) => items,
            Err(error) if parent.is_none() => return Err(error),
            Err(_) => {
                summary.skipped += 1;
                continue;
            }
        };
        let mut consecutive_errors = 0;
        for item in items {
            // 沒有符合的項目時也要能中止，因此逐筆檢查。
            if cancel.is_cancelled() {
                return Ok(None);
            }
            match item {
                Ok(mut entry) => {
                    consecutive_errors = 0;
                    if entry.kind == EntryKind::Folder {
                        waiting.push_back(Some(folder.join(&entry.file_name).into()));
                    }
                    if entry.key.contains(&query) {
                        entry.relative_parent = parent.clone();
                        found.push(entry);
                    }
                }
                Err(_) => {
                    summary.skipped += 1;
                    consecutive_errors += 1;
                    if consecutive_errors >= MAX_CONSECUTIVE_ERRORS {
                        summary.truncated = true;
                        break;
                    }
                }
            }
            let due = found.len() >= NEXT_BATCH || last_flush.elapsed() >= FLUSH_INTERVAL;
            if due && !found.is_empty() {
                if !sink(std::mem::take(&mut found)) {
                    return Ok(None);
                }
                last_flush = Instant::now();
            }
        }
    }
    if cancel.is_cancelled() || (!found.is_empty() && !sink(found)) {
        return Ok(None);
    }
    Ok(Some(summary))
}
