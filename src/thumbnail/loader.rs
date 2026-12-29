//! 決定哪些縮圖要讀取、何時開始，以及結果是否仍可使用。只有狀態，不執行工作。
//!
//! 每個分頁在繪製後提出完整的需求，取代它先前的需求；不再需要的工作因此自動取消。
//! 時間點是遞增的編號，用來判斷結果是在重新整理之前或之後取得的。

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::{
    Failure, Place, Request, Usage, Version,
    cache::{Cache, Entry, MAX_ENTRIES, most},
};
use crate::enumerate::CancelToken;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// 同時讀取與解碼的工作。
    pub running: usize,
    /// 等候開始的工作。
    pub waiting: usize,
    pub cache_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            running: 2,
            waiting: 64,
            cache_bytes: 128 << 20,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Want {
    pub place: Place,
    /// 結果不得早於這個時間點與檔案核對。
    pub fresh: u64,
    /// 內容不得早於這個時間點讀取。
    pub forced: u64,
    /// 畫面上看得見；否則是預取。
    pub visible: bool,
}

struct Waiting {
    want: Want,
    owners: Vec<u64>,
}

struct Running {
    id: u64,
    place: Place,
    started: u64,
    /// 若檔案沒有變動就沿用的縮圖，記錄它的讀取時間點。每次讀取的時間點都不同，
    /// 因此也用來確認快取中的仍是核對的那一份。
    reuses: Option<u64>,
    owners: Vec<u64>,
    cancel: CancelToken,
}

impl Running {
    fn satisfies(&self, want: &Want) -> bool {
        self.place == want.place
            && !self.cancel.is_cancelled()
            && self.started >= want.fresh
            && self.reuses.is_none_or(|read| read >= want.forced)
    }
}

pub struct Job {
    pub id: u64,
    pub request: Request,
}

pub enum Finished<T> {
    Unchanged,
    /// 影像，以及它實際配置的位元組數。
    Image(Version, T, usize),
}

/// 累計次數與目前用量，供測試與量測使用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// 新出現的需求中，已有可用縮圖的次數。
    pub hits: u64,
    pub misses: u64,
    /// 完成解碼並採用的次數。
    pub decoded: u64,
    /// 檔案沒有變動，不必解碼的次數。
    pub reused: u64,
    pub failed: u64,
    /// 完成時已沒有分頁需要而丟棄的次數。
    pub discarded: u64,
    pub evicted: u64,
    pub running: usize,
    pub running_peak: usize,
    pub waiting: usize,
    pub waiting_peak: usize,
    pub cached: usize,
    pub cached_bytes: usize,
    pub cached_bytes_peak: usize,
}

pub struct Loader<T> {
    limits: Limits,
    clock: u64,
    cache: Cache<T>,
    waiting: Vec<Waiting>,
    running: Vec<Running>,
    /// 各分頁目前的需求，用來計算命中次數。
    wanted: HashMap<u64, HashSet<Place>>,
    stats: Stats,
    usage: Arc<Usage>,
}

impl<T> Loader<T> {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            clock: 0,
            cache: Cache::new(limits.cache_bytes),
            waiting: Vec::new(),
            running: Vec::new(),
            wanted: HashMap::new(),
            stats: Stats::default(),
            usage: Arc::default(),
        }
    }

    /// 新的時間點，晚於到目前為止開始的所有工作。
    pub fn stamp(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    pub fn usage(&self) -> &Arc<Usage> {
        &self.usage
    }

    pub fn stats(&self) -> Stats {
        Stats {
            evicted: self.cache.evicted(),
            running: self.running.len(),
            waiting: self.waiting.len(),
            cached: self.cache.len(),
            cached_bytes: self.cache.bytes(),
            ..self.stats
        }
    }

    pub fn image(&self, place: &Place, fresh: u64, forced: u64) -> Option<&T> {
        self.cache
            .get(place)
            .filter(|entry| entry.is_usable(fresh, forced))
            .and_then(|entry| entry.image.as_ref())
            .map(|(_, image)| image)
    }

    /// 以 `wants` 取代 `owner` 的需求，依重要性排列。放不下的不保留，等下次提出。
    pub fn demand(&mut self, owner: u64, wants: Vec<Want>) {
        for owners in (self.waiting.iter_mut().map(|item| &mut item.owners))
            .chain(self.running.iter_mut().map(|item| &mut item.owners))
        {
            owners.retain(|&other| other != owner);
        }
        self.waiting.retain(|item| !item.owners.is_empty());

        let before = self.wanted.remove(&owner).unwrap_or_default();
        let mut after = HashSet::with_capacity(wants.len());
        let mut added = Vec::new();
        let mut room = self.limits.cache_bytes;
        for want in wants {
            // 需求本身超過快取容量時，會互相淘汰而反覆讀取，因此只取前面的部分。
            match room.checked_sub(most(&want.place)) {
                Some(left) if after.len() < MAX_ENTRIES => room = left,
                _ => break,
            }
            let usable = self
                .cache
                .get(&want.place)
                .is_some_and(|entry| entry.is_usable(want.fresh, want.forced));
            if !before.contains(&want.place) {
                if usable {
                    self.stats.hits += 1;
                } else {
                    self.stats.misses += 1;
                }
            }
            after.insert(want.place.clone());
            if usable {
                self.cache.touch(&want.place);
            } else if let Some(job) = self.running.iter_mut().find(|job| job.satisfies(&want)) {
                job.owners.push(owner);
            } else if let Some(item) = self
                .waiting
                .iter_mut()
                .find(|item| item.want.place == want.place)
            {
                item.owners.push(owner);
                item.want.fresh = item.want.fresh.max(want.fresh);
                item.want.forced = item.want.forced.max(want.forced);
                item.want.visible |= want.visible;
            } else if added.len() < self.limits.waiting {
                added.push(Waiting {
                    want,
                    owners: vec![owner],
                });
            }
        }
        if !after.is_empty() {
            self.wanted.insert(owner, after);
        }
        added.append(&mut self.waiting);
        // 排序不改變同類的先後；滿載時先捨棄預取。
        added.sort_by_key(|item| !item.want.visible);
        added.truncate(self.limits.waiting);
        self.waiting = added;
        self.stats.waiting_peak = self.stats.waiting_peak.max(self.waiting.len());
        for job in &self.running {
            if job.owners.is_empty() {
                job.cancel.cancel();
            }
        }
    }

    /// 取出下一件可以開始的工作。
    pub fn next_job(&mut self) -> Option<Job> {
        if self.running.len() >= self.limits.running || self.waiting.is_empty() {
            return None;
        }
        let Waiting { want, owners } = self.waiting.remove(0);
        let started = self.stamp();
        let reused = self
            .cache
            .get(&want.place)
            .filter(|entry| entry.read >= want.forced)
            .and_then(|entry| Some((entry.read, entry.image.as_ref()?.0)));
        let cancel = CancelToken::default();
        self.running.push(Running {
            id: started,
            place: want.place.clone(),
            started,
            reuses: reused.map(|(read, _)| read),
            owners,
            cancel: cancel.clone(),
        });
        self.stats.running_peak = self.stats.running_peak.max(self.running.len());
        Some(Job {
            id: started,
            request: Request {
                place: want.place,
                known: reused.map(|(_, version)| version),
                cancel,
                usage: self.usage.clone(),
            },
        })
    }

    /// 收下工作的結果，回傳需要重新繪製的分頁。已取消的結果直接丟棄，不進快取。
    pub fn finish(&mut self, id: u64, outcome: Result<Finished<T>, Failure>) -> Vec<u64> {
        let Some(index) = self.running.iter().position(|job| job.id == id) else {
            return Vec::new();
        };
        let job = self.running.remove(index);
        if job.cancel.is_cancelled() {
            self.stats.discarded += 1;
            return Vec::new();
        }
        // 同一位置可能已有較晚開始的結果。
        let newest = self
            .cache
            .get(&job.place)
            .is_none_or(|entry| entry.checked < job.started);
        if newest {
            match outcome {
                Ok(Finished::Unchanged) => {
                    // 核對期間可能已換成另一次讀取的內容、失敗紀錄或被淘汰，不能替它擔保；
                    // 需要的分頁重新繪製後會再提出。
                    if let Some(entry) = self.cache.get_mut(&job.place)
                        && Some(entry.read) == job.reuses
                    {
                        self.stats.reused += 1;
                        entry.checked = job.started;
                    }
                }
                Ok(Finished::Image(version, image, size)) => {
                    self.stats.decoded += 1;
                    self.store(&job, Some((version, image)), size);
                }
                Err(_) => {
                    self.stats.failed += 1;
                    self.store(&job, None, 0);
                }
            }
        }
        job.owners
    }

    fn store(&mut self, job: &Running, image: Option<(Version, T)>, size: usize) {
        self.cache.insert(
            job.place.clone(),
            Entry {
                image,
                size,
                checked: job.started,
                read: job.started,
            },
        );
        debug_assert!(self.cache.bytes() <= self.cache.limit());
        self.stats.cached_bytes_peak = self.stats.cached_bytes_peak.max(self.cache.bytes());
    }
}
