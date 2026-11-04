// SPDX-License-Identifier: MIT OR Apache-2.0
//! File extents: the mapping from a file's logical blocks to device blocks
//! (SPEC.md section 4, Appendix B16 and B36).
//!
//! Each subvolume has one extent tree. An item is keyed `(inode, first logical block)` and
//! covers a run of consecutive logical blocks mapped to consecutive physical blocks. Writes
//! ask the allocator for the block after the previous one, so a sequential write produces a
//! single item. Replacing one block splits its run, and the pieces merge back with their
//! neighbours when the blocks stay consecutive.
//!
//! [`lookup`] and [`set`] work on single blocks, so callers still see one block at a time.

use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key, Tree};
use crate::error::{Error, Result};
use crate::layout::{get_u32, get_u64, put_u32, put_u64};
use crate::store::{BlockStore, tree_id};

const ITEM_LEN: usize = 24;

/// Maps consecutive logical blocks of a file to consecutive physical blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    /// First physical block.
    pub physical: u64,
    /// Number of blocks. Never zero in a stored item.
    pub length: u64,
    /// Flags (compressed, unwritten, shared, and so on). Zero for now.
    pub flags: u32,
}

impl Extent {
    /// Returns an extent covering one physical block.
    pub fn single(physical: u64) -> Self {
        Self {
            physical,
            length: 1,
            flags: 0,
        }
    }

    /// Serializes the extent item value (24 bytes).
    pub fn encode(&self) -> [u8; ITEM_LEN] {
        let mut b = [0u8; ITEM_LEN];
        put_u64(&mut b, 0, self.physical);
        put_u64(&mut b, 8, self.length);
        put_u32(&mut b, 16, self.flags);
        b
    }

    /// Parses an extent item value. A zero length is corruption: an item always maps a block.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != ITEM_LEN {
            return Err(Error::CorruptNode);
        }
        let length = get_u64(bytes, 8);
        if length == 0 {
            return Err(Error::CorruptNode);
        }
        Ok(Self {
            physical: get_u64(bytes, 0),
            length,
            flags: get_u32(bytes, 16),
        })
    }
}

fn key(ino: u64, index: u64) -> Key {
    (Key::from(ino) << 64) | Key::from(index)
}

/// Returns the run of inode `ino` that contains logical block `index`: the run's first
/// logical block and its mapping.
fn run_at<D: BlockDevice>(
    store: &mut BlockStore<D>,
    tree: &Tree,
    ino: u64,
    index: u64,
) -> Result<Option<(u64, Extent)>> {
    let Some((item_key, bytes)) = btree::floor(store, tree, key(ino, index))? else {
        return Ok(None);
    };
    if (item_key >> 64) as u64 != ino {
        return Ok(None);
    }
    let start = item_key as u64;
    let run = Extent::decode(&bytes)?;
    let end = start.checked_add(run.length).ok_or(Error::CorruptNode)?;
    Ok((index < end).then_some((start, run)))
}

/// Stores `run` as the item for the logical blocks starting at `start`. It merges with the run
/// before it and the run after it, when the logical and physical blocks are both consecutive.
fn put_run<D: BlockDevice>(
    store: &mut BlockStore<D>,
    tree: &mut Tree,
    ino: u64,
    start: u64,
    mut run: Extent,
) -> Result<()> {
    let mut first = start;
    if start > 0
        && let Some((prev_start, prev)) = run_at(store, tree, ino, start - 1)?
        && prev.flags == run.flags
        && prev.physical + prev.length == run.physical
    {
        btree::delete(store, tree, key(ino, prev_start))?;
        first = prev_start;
        run.physical = prev.physical;
        run.length += prev.length;
    }
    let next_index = first + run.length;
    if let Some(bytes) = btree::get(store, tree, key(ino, next_index))? {
        let next = Extent::decode(&bytes)?;
        if next.flags == run.flags && run.physical + run.length == next.physical {
            btree::delete(store, tree, key(ino, next_index))?;
            run.length += next.length;
        }
    }
    btree::insert(store, tree, key(ino, first), &run.encode())
}

/// Returns the mapping of logical block `index` of inode `ino`, if mapped. The result covers
/// one block: its physical block is the block the file block lives in.
pub fn lookup<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    index: u64,
) -> Result<Option<Extent>> {
    if let Some(found) = store.extent_cache().get(subvol, ino, index) {
        return Ok(found);
    }
    let tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let found = run_at(store, &tree, ino, index)?.map(|(start, run)| Extent {
        physical: run.physical + (index - start),
        length: 1,
        flags: run.flags,
    });
    store.extent_cache().put((subvol, ino, index), found);
    Ok(found)
}

/// Results of recent [`lookup`] calls, by subvolume, inode and logical block. A miss is
/// cached too, as `None`.
///
/// The store forgets a subvolume's entries whenever that subvolume's extent tree changes, so
/// a cached answer never outlives the tree it came from. The cache is also cleared in full
/// when it reaches [`CACHE_CAPACITY`] entries.
#[derive(Debug, Default)]
pub struct LookupCache {
    entries: alloc::collections::BTreeMap<(u64, u64, u64), Option<Extent>>,
    hits: u64,
    misses: u64,
}

/// Most entries the lookup cache holds before it is cleared.
pub const CACHE_CAPACITY: usize = 4096;

impl LookupCache {
    /// The cached answer for `(subvol, ino, index)`, if there is one.
    fn get(&mut self, subvol: u64, ino: u64, index: u64) -> Option<Option<Extent>> {
        match self.entries.get(&(subvol, ino, index)) {
            Some(found) => {
                self.hits += 1;
                Some(*found)
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    fn put(&mut self, key: (u64, u64, u64), found: Option<Extent>) {
        if self.entries.len() >= CACHE_CAPACITY {
            self.entries.clear();
        }
        self.entries.insert(key, found);
    }

    /// Drops every entry of subvolume `subvol`.
    pub(crate) fn forget_subvolume(&mut self, subvol: u64) {
        let doomed: Vec<(u64, u64, u64)> = self
            .entries
            .range((subvol, 0, 0)..=(subvol, u64::MAX, u64::MAX))
            .map(|(key, _)| *key)
            .collect();
        for key in doomed {
            self.entries.remove(&key);
        }
    }

    /// Hits and misses since the store was opened.
    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

/// Maps logical block `index` of inode `ino` to the single block `extent`, and returns the
/// previous mapping of that block, if any. The caller frees the previous block.
///
/// `extent` must cover one block. The run that held `index` is split around it, and the
/// pieces merge with their neighbours where the blocks stay consecutive.
pub fn set<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    index: u64,
    extent: Extent,
) -> Result<Option<Extent>> {
    if extent.length != 1 {
        return Err(Error::InvalidArgument);
    }
    let mut tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let previous = match run_at(store, &tree, ino, index)? {
        None => None,
        Some((start, run)) => {
            btree::delete(store, &mut tree, key(ino, start))?;
            let offset = index - start;
            if offset > 0 {
                let head = Extent {
                    physical: run.physical,
                    length: offset,
                    flags: run.flags,
                };
                btree::insert(store, &mut tree, key(ino, start), &head.encode())?;
            }
            let after = offset + 1;
            if after < run.length {
                let tail = Extent {
                    physical: run.physical + after,
                    length: run.length - after,
                    flags: run.flags,
                };
                btree::insert(store, &mut tree, key(ino, index + 1), &tail.encode())?;
            }
            Some(Extent {
                physical: run.physical + offset,
                length: 1,
                flags: run.flags,
            })
        }
    };
    put_run(store, &mut tree, ino, index, extent)?;
    store.put_tree(tree_id::EXTENT, subvol, &tree)?;
    Ok(previous)
}

/// Removes every mapping of inode `ino` at logical block `first` or later. A run that
/// straddles `first` keeps the blocks before it. Returns the physical blocks that were
/// unmapped. The caller frees them.
pub fn truncate_from<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    first: u64,
) -> Result<Vec<u64>> {
    let mut tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let mut freed = Vec::new();
    if let Some((start, run)) = run_at(store, &tree, ino, first)?
        && start < first
    {
        let keep = first - start;
        let head = Extent {
            physical: run.physical,
            length: keep,
            flags: run.flags,
        };
        btree::insert(store, &mut tree, key(ino, start), &head.encode())?;
        freed.extend(run.physical + keep..run.physical + run.length);
    }
    let items = btree::range(store, &tree, key(ino, first), key(ino, u64::MAX))?;
    for (item_key, bytes) in items {
        let run = Extent::decode(&bytes)?;
        freed.extend(run.physical..run.physical + run.length);
        btree::delete(store, &mut tree, item_key)?;
    }
    store.put_tree(tree_id::EXTENT, subvol, &tree)?;
    Ok(freed)
}

/// Frees every data block mapped by inode `ino` and removes its extent items.
pub fn free_file<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, ino: u64) -> Result<()> {
    for block in truncate_from(store, subvol, ino, 0)? {
        store.free_data_block(block)?;
    }
    Ok(())
}

/// Lists the runs of inode `ino` in logical order. Each entry holds the logical index of the
/// run's first block and the run itself.
pub fn runs<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
) -> Result<Vec<(u64, Extent)>> {
    let tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let mut out = Vec::new();
    for (k, value) in btree::range(store, &tree, key(ino, 0), key(ino, u64::MAX))? {
        out.push((k as u64, Extent::decode(&value)?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extent_round_trips() {
        let extent = Extent {
            physical: 1234,
            length: 3,
            flags: 0x10,
        };
        assert_eq!(Extent::decode(&extent.encode()).unwrap(), extent);
    }

    #[test]
    fn wrong_length_is_corrupt() {
        assert_eq!(Extent::decode(&[0u8; 23]), Err(Error::CorruptNode));
    }

    #[test]
    fn zero_length_is_corrupt() {
        let mut bytes = Extent::single(9).encode();
        bytes[8..16].fill(0);
        assert_eq!(Extent::decode(&bytes), Err(Error::CorruptNode));
    }
}
