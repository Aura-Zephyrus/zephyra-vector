//! 跨世代字形栅格结果缓存（第二层）。
//!
//! `AtlasCache` 的第一层把遮罩与图集矩形绑在一起：图集淘汰时矩形失效，条目被
//! 丢掉，于是同一字形在下一帧必须重新栅格化。本层只保存**栅格结果字节**，
//! 不保存 uv / 矩形 / 世代令牌 —— 只要 `CacheKey`（字体字节哈希 + 字形 + 相位 +
//! 遮罩格式 + 字号 + 提示 + 对比度 + gamma）不变，遮罩字节就逐字节相同。
//!
//! 因此它可以在图集淘汰、generational 重建之后继续命中，直接省掉
//! `O(像素 × 轮廓段)` 的栅格化。容量按字节硬性封顶，LRU 从尾部淘汰，
//! 不保留任何无界增长；世代（`epoch`）变化时整层清空，杜绝陈旧结果。

use super::{AtlasEntry, CacheCounters, CacheKey, LruCache};

/// 只存字节、不存 uv 的 bounded LRU。
#[derive(Debug)]
pub struct RasterResultCache {
    entries: LruCache<CacheKey, AtlasEntry>,
    capacity_bytes: usize,
    total_bytes: usize,
    epoch: u64,
    pub counters: CacheCounters,
}

impl RasterResultCache {
    /// 默认 32 MiB：约等于 2048² 图集一次完整填充的 RGBA8 预算。
    pub const DEFAULT_CAPACITY_BYTES: usize = 32 * 1024 * 1024;

    pub fn new(capacity_bytes: usize) -> Self {
        Self {
            entries: LruCache::new(),
            capacity_bytes,
            total_bytes: 0,
            epoch: 0,
            counters: CacheCounters::default(),
        }
    }

    /// 只读查表（不改变 recency / 计数），用于诊断与断言。
    pub fn peek(&self, key: &CacheKey) -> Option<&AtlasEntry> {
        self.entries.peek(key)
    }

    /// 查表 + 提到 MRU。返回的遮罩与第一层里存的是同一份字节。
    pub fn get(&mut self, key: &CacheKey) -> Option<&AtlasEntry> {
        self.counters.lookups += 1;
        if self.entries.touch(key) {
            self.counters.hits += 1;
            self.entries.peek(key)
        } else {
            self.counters.misses += 1;
            None
        }
    }

    /// 存一份栅格结果。同键覆盖（字节相同，覆盖只为刷新 recency）；
    /// 超预算时严格按 LRU 尾部淘汰，直到装得下为止。
    pub fn insert(&mut self, key: CacheKey, entry: AtlasEntry) {
        if let Some(old) = self.entries.peek(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        self.entries.insert(key, entry.clone());
        self.total_bytes += entry.bytes;
        while self.total_bytes > self.capacity_bytes && !self.entries.is_empty() {
            match self.entries.pop_lru() {
                Some((_, victim)) => {
                    self.total_bytes = self.total_bytes.saturating_sub(victim.bytes);
                    self.counters.evictions += 1;
                }
                None => break,
            }
        }
    }

    /// 换世代：整层清空。调用方负责在字体字节 / LUT / 栅格算法变化时调用。
    pub fn set_epoch(&mut self, epoch: u64) -> bool {
        if self.epoch == epoch {
            return false;
        }
        self.epoch = epoch;
        self.clear();
        true
    }

    pub fn clear(&mut self) {
        self.entries = LruCache::new();
        self.total_bytes = 0;
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    /// MRU → LRU 的键序列，用于诊断与 LRU 顺序断言。
    pub fn keys_mru(&self) -> Vec<CacheKey> {
        self.entries.iter_mru_keys()
    }

    /// 确定性摘要：同样插入序列在两个实例上必须给出同一个值（缓存可复现）。
    pub fn digest_fnv1a64(&self) -> u64 {
        let mut h = super::FNV_OFFSET;
        for key in self.keys_mru() {
            super::fnv_feed_word(&mut h, key.digest_fnv1a64());
        }
        h
    }
}
