//! 已完成的縮圖，以及讀取失敗的紀錄。超過上限時，先淘汰最久沒有使用的。

use std::collections::{BTreeMap, HashMap};

use super::{Place, Version};

/// 包含失敗紀錄在內的筆數上限。
pub(super) const MAX_ENTRIES: usize = 4096;
/// 一筆紀錄本身的大小，路徑與影像另計。
const OVERHEAD: usize = 256;

pub(super) struct Entry<T> {
    /// `None` 為讀取失敗，在下次重新確認之前不再嘗試。
    pub image: Option<(Version, T)>,
    /// 影像的位元組數。
    pub size: usize,
    /// 最近一次與檔案核對的時間點。
    pub checked: u64,
    /// 讀取內容的時間點。
    pub read: u64,
}

impl<T> Entry<T> {
    /// 核對與讀取都不早於要求的時間點，才能使用。
    pub fn is_usable(&self, fresh: u64, forced: u64) -> bool {
        self.checked >= fresh && self.read >= forced
    }
}

struct Slot<T> {
    entry: Entry<T>,
    used: u64,
}

pub(super) struct Cache<T> {
    slots: HashMap<Place, Slot<T>>,
    /// 由最久沒有使用的排到最近使用的。
    order: BTreeMap<u64, Place>,
    limit: usize,
    bytes: usize,
    tick: u64,
    evicted: u64,
}

fn cost(place: &Place, size: usize) -> usize {
    // 路徑同時是兩份索引的鍵，但內容共用。
    OVERHEAD + place.path.len() + size
}

/// 這個位置的縮圖最多佔用的位元組。
pub(super) fn most(place: &Place) -> usize {
    cost(place, (place.frame as usize).pow(2) * 4)
}

impl<T> Cache<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            slots: HashMap::new(),
            order: BTreeMap::new(),
            limit,
            bytes: 0,
            tick: 0,
            evicted: 0,
        }
    }

    pub fn get(&self, place: &Place) -> Option<&Entry<T>> {
        self.slots.get(place).map(|slot| &slot.entry)
    }

    pub fn get_mut(&mut self, place: &Place) -> Option<&mut Entry<T>> {
        self.slots.get_mut(place).map(|slot| &mut slot.entry)
    }

    /// 標記為剛使用過。
    pub fn touch(&mut self, place: &Place) {
        if let Some(slot) = self.slots.get_mut(place) {
            self.tick += 1;
            if let Some(place) = self.order.remove(&slot.used) {
                self.order.insert(self.tick, place);
            }
            slot.used = self.tick;
        }
    }

    pub fn insert(&mut self, place: Place, entry: Entry<T>) {
        self.remove(&place);
        self.tick += 1;
        self.bytes += cost(&place, entry.size);
        self.order.insert(self.tick, place.clone());
        let used = self.tick;
        self.slots.insert(place, Slot { entry, used });
        while self.bytes > self.limit || self.slots.len() > MAX_ENTRIES {
            let Some(oldest) = self.order.values().next().cloned() else {
                break;
            };
            self.remove(&oldest);
            self.evicted += 1;
        }
    }

    fn remove(&mut self, place: &Place) {
        if let Some(slot) = self.slots.remove(place) {
            self.order.remove(&slot.used);
            self.bytes -= cost(place, slot.entry.size);
        }
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn evicted(&self) -> u64 {
        self.evicted
    }
}
