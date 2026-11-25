// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bounded block cache with least-recently-used eviction (SPEC.md Phase 4).
//!
//! The store caches blocks it has read. A block is cached under its number, and any write
//! to that block through the store drops the cached copy first, so the cache never returns
//! bytes older than the last write. Eviction removes the entry used longest ago.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Default cache size in bytes (SPEC.md Phase 4: 256 MiB).
pub const DEFAULT_CAPACITY_BYTES: usize = 256 * 1024 * 1024;

/// Number of blocks of `block_size` bytes that fit in [`DEFAULT_CAPACITY_BYTES`]. Always at
/// least one block.
pub fn default_capacity(block_size: usize) -> usize {
    (DEFAULT_CAPACITY_BYTES / block_size.max(1)).max(1)
}

/// Counts of cache lookups since the cache was created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that had to read the device.
    pub misses: u64,
}

/// Block cache: `ptr` to bytes, with recency order for eviction.
#[derive(Debug)]
pub struct BlockCache {
    capacity: usize,
    /// Block number to (last use, bytes).
    blocks: BTreeMap<u64, (u64, Vec<u8>)>,
    /// Last use to block number. Its first entry is the least recently used block.
    order: BTreeMap<u64, u64>,
    clock: u64,
    stats: CacheStats,
}

impl BlockCache {
    /// Creates an empty cache holding up to `capacity` blocks. Zero disables caching.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            blocks: BTreeMap::new(),
            order: BTreeMap::new(),
            clock: 0,
            stats: CacheStats::default(),
        }
    }

    /// Returns a copy of block `ptr` if it is cached, and marks it as most recently used.
    pub fn get(&mut self, ptr: u64) -> Option<Vec<u8>> {
        let Some((used, bytes)) = self.blocks.get_mut(&ptr) else {
            self.stats.misses += 1;
            return None;
        };
        self.stats.hits += 1;
        self.order.remove(used);
        self.clock += 1;
        *used = self.clock;
        self.order.insert(self.clock, ptr);
        Some(bytes.clone())
    }

    /// Caches `bytes` as block `ptr`, evicting the least recently used block if full.
    pub fn insert(&mut self, ptr: u64, bytes: &[u8]) {
        if self.capacity == 0 {
            return;
        }
        self.remove(ptr);
        while self.blocks.len() >= self.capacity {
            let Some((_, victim)) = self.order.pop_first() else {
                break;
            };
            self.blocks.remove(&victim);
        }
        self.clock += 1;
        self.order.insert(self.clock, ptr);
        self.blocks.insert(ptr, (self.clock, bytes.to_vec()));
    }

    /// Drops block `ptr` from the cache, if present. Call before writing the block.
    pub fn remove(&mut self, ptr: u64) {
        if let Some((used, _)) = self.blocks.remove(&ptr) {
            self.order.remove(&used);
        }
    }

    /// Number of blocks currently cached.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// True when no block is cached.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Lookup counts since creation.
    pub fn stats(&self) -> CacheStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_return_the_inserted_bytes() {
        let mut cache = BlockCache::new(4);
        assert_eq!(cache.get(7), None);
        cache.insert(7, &[1, 2, 3]);
        assert_eq!(cache.get(7), Some(alloc::vec![1, 2, 3]));
        assert_eq!(cache.stats(), CacheStats { hits: 1, misses: 1 });
    }

    #[test]
    fn the_least_recently_used_block_is_evicted() {
        let mut cache = BlockCache::new(2);
        cache.insert(1, &[1]);
        cache.insert(2, &[2]);
        assert!(cache.get(1).is_some(), "1 becomes most recent");
        cache.insert(3, &[3]);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(2).is_none(), "2 was least recent and is gone");
        assert!(cache.get(1).is_some());
        assert!(cache.get(3).is_some());
    }

    #[test]
    fn removing_and_reinserting_replaces_the_bytes() {
        let mut cache = BlockCache::new(2);
        cache.insert(5, &[1]);
        cache.remove(5);
        assert!(cache.get(5).is_none());
        cache.insert(5, &[9]);
        cache.insert(5, &[8]);
        assert_eq!(cache.get(5), Some(alloc::vec![8]));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn default_capacity_is_256_mib_of_blocks() {
        assert_eq!(default_capacity(4096), 65536);
        assert_eq!(default_capacity(65536), 4096);
        assert_eq!(default_capacity(512), 524288);
        assert_eq!(default_capacity(0), DEFAULT_CAPACITY_BYTES);
    }

    #[test]
    fn zero_capacity_caches_nothing() {
        let mut cache = BlockCache::new(0);
        cache.insert(1, &[1]);
        assert!(cache.is_empty());
    }
}
