// SPDX-License-Identifier: MIT OR Apache-2.0
//! Extent-based free-space manager (SPEC.md Appendix B4).
//!
//! Free runs are kept as `(start, length)` pairs in a `BTreeMap`. Allocation is
//! first-fit; frees merge with adjacent runs. This is the in-memory form of the
//! free-space tree. It is rebuilt at mount from the blocks reachable from the root.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::error::{Error, Result};

/// Tracks free block runs within a fixed block range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Allocator {
    free: BTreeMap<u64, u64>,
}

impl Allocator {
    /// Creates an allocator with no free space.
    pub fn new_empty() -> Self {
        Self::default()
    }

    /// Creates an allocator whose free space is `[first, total)` minus the `used` blocks.
    ///
    /// Blocks in `used` outside the range are ignored. Duplicates are allowed.
    pub fn from_used(first: u64, total: u64, used: &[u64]) -> Self {
        let mut sorted: Vec<u64> = used
            .iter()
            .copied()
            .filter(|&b| b >= first && b < total)
            .collect();
        sorted.sort_unstable();
        sorted.dedup();

        let mut free = BTreeMap::new();
        let mut cursor = first;
        for block in sorted {
            if block > cursor {
                free.insert(cursor, block - cursor);
            }
            cursor = block + 1;
        }
        if cursor < total {
            free.insert(cursor, total - cursor);
        }
        Self { free }
    }

    /// Allocates `count` contiguous blocks using first fit and returns the first block.
    ///
    /// `count` must be at least 1. Returns [`Error::NoSpace`] if no run is large enough.
    pub fn alloc(&mut self, count: u64) -> Result<u64> {
        debug_assert!(count > 0, "allocation of zero blocks");
        let (start, len) = self
            .free
            .iter()
            .find(|&(_, &len)| len >= count)
            .map(|(&start, &len)| (start, len))
            .ok_or(Error::NoSpace)?;
        self.free.remove(&start);
        if len > count {
            self.free.insert(start + count, len - count);
        }
        Ok(start)
    }

    /// Allocates `count` contiguous blocks from the top of the highest run that fits, and
    /// returns the first block. Metadata uses this, so that file data (first fit, with hints)
    /// keeps the low free space, where its runs can stay consecutive.
    pub fn alloc_high(&mut self, count: u64) -> Result<u64> {
        debug_assert!(count > 0, "allocation of zero blocks");
        let (start, len) = self
            .free
            .iter()
            .rev()
            .find(|&(_, &len)| len >= count)
            .map(|(&start, &len)| (start, len))
            .ok_or(Error::NoSpace)?;
        self.free.remove(&start);
        if len > count {
            self.free.insert(start, len - count);
        }
        Ok(start + len - count)
    }

    /// Takes block `block` if it is free, and returns true. Used to extend a run in place,
    /// so that consecutive writes land on consecutive blocks.
    pub fn take(&mut self, block: u64) -> bool {
        let Some((&start, &len)) = self.free.range(..=block).next_back() else {
            return false;
        };
        if block >= start + len {
            return false;
        }
        self.free.remove(&start);
        if block > start {
            self.free.insert(start, block - start);
        }
        if block + 1 < start + len {
            self.free.insert(block + 1, start + len - block - 1);
        }
        true
    }

    /// Returns `count` blocks starting at `start` to the free pool, merging neighbours.
    ///
    /// Returns [`Error::InvalidFree`] if any of the blocks is already free.
    pub fn free(&mut self, start: u64, count: u64) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let end = start.checked_add(count).ok_or(Error::InvalidFree)?;

        let prev = self.free.range(..start).next_back().map(|(&s, &l)| (s, l));
        if let Some((prev_start, prev_len)) = prev
            && prev_start + prev_len > start
        {
            return Err(Error::InvalidFree);
        }
        if let Some((&next_start, _)) = self.free.range(start..).next()
            && next_start < end
        {
            return Err(Error::InvalidFree);
        }

        let mut new_start = start;
        let mut new_len = count;
        if let Some((prev_start, prev_len)) = prev
            && prev_start + prev_len == start
        {
            self.free.remove(&prev_start);
            new_start = prev_start;
            new_len += prev_len;
        }
        if let Some(next_len) = self.free.remove(&end) {
            new_len += next_len;
        }
        self.free.insert(new_start, new_len);
        Ok(())
    }

    /// Total number of free blocks.
    pub fn free_blocks(&self) -> u64 {
        self.free.values().sum()
    }

    /// Iterates over free runs as `(start, length)` in ascending order.
    pub fn extents(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.free.iter().map(|(&start, &len)| (start, len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_used_builds_gaps() {
        let alloc = Allocator::from_used(2, 10, &[3, 4, 8]);
        let runs: Vec<_> = alloc.extents().collect();
        assert_eq!(runs, [(2, 1), (5, 3), (9, 1)]);
        assert_eq!(alloc.free_blocks(), 5);
    }

    #[test]
    fn first_fit_allocation_splits_runs() {
        let mut alloc = Allocator::from_used(0, 10, &[2]);
        assert_eq!(alloc.alloc(2), Ok(0));
        assert_eq!(alloc.alloc(3), Ok(3));
        assert_eq!(alloc.alloc(9), Err(Error::NoSpace));
    }

    #[test]
    fn frees_merge_with_neighbours() {
        let mut alloc = Allocator::from_used(0, 6, &[]);
        let a = alloc.alloc(2).unwrap();
        let b = alloc.alloc(2).unwrap();
        let c = alloc.alloc(2).unwrap();
        alloc.free(b, 2).unwrap();
        alloc.free(a, 2).unwrap();
        alloc.free(c, 2).unwrap();
        assert_eq!(alloc.extents().collect::<Vec<_>>(), [(0, 6)]);
    }

    #[test]
    fn double_free_is_detected() {
        let mut alloc = Allocator::from_used(0, 8, &[]);
        let start = alloc.alloc(2).unwrap();
        alloc.free(start, 2).unwrap();
        assert_eq!(alloc.free(start, 2), Err(Error::InvalidFree));
        assert_eq!(alloc.free(start + 1, 2), Err(Error::InvalidFree));
    }
}
