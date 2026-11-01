// SPDX-License-Identifier: MIT OR Apache-2.0
//! File extents: the mapping from a file's logical blocks to device blocks
//! (SPEC.md section 4, Appendix B16).
//!
//! Each subvolume has one extent tree. Its items are keyed `(inode, logical block)` and
//! hold an [`Extent`]. In this version every extent covers one block, so each write
//! goes to a freshly allocated block (copy-on-write). Coalescing into longer extents
//! is a later step.

use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key};
use crate::error::{Error, Result};
use crate::layout::{get_u32, get_u64, put_u32, put_u64};
use crate::store::{BlockStore, tree_id};

const ITEM_LEN: usize = 24;

/// Maps consecutive logical blocks of a file to consecutive physical blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    /// First physical block.
    pub physical: u64,
    /// Number of blocks.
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

    /// Parses an extent item value.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != ITEM_LEN {
            return Err(Error::CorruptNode);
        }
        Ok(Self {
            physical: get_u64(bytes, 0),
            length: get_u64(bytes, 8),
            flags: get_u32(bytes, 16),
        })
    }
}

fn key(ino: u64, index: u64) -> Key {
    (Key::from(ino) << 64) | Key::from(index)
}

/// Returns the extent covering logical block `index` of inode `ino`, if mapped.
pub fn lookup<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    index: u64,
) -> Result<Option<Extent>> {
    let tree = store.get_tree(tree_id::EXTENT, subvol)?;
    match btree::get(store, &tree, key(ino, index))? {
        None => Ok(None),
        Some(bytes) => Extent::decode(&bytes).map(Some),
    }
}

/// Returns every mapping of inode `ino` at logical block `first` or later, in order.
pub fn from_index<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    first: u64,
) -> Result<Vec<(u64, Extent)>> {
    let tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let items = btree::range(store, &tree, key(ino, first), key(ino, u64::MAX))?;
    let mut out = Vec::with_capacity(items.len());
    for (item_key, bytes) in items {
        let index = item_key as u64;
        out.push((index, Extent::decode(&bytes)?));
    }
    Ok(out)
}

/// Removes the mapping of logical block `index` of inode `ino` and returns it, if any.
/// The caller frees the blocks.
pub fn remove<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    index: u64,
) -> Result<Option<Extent>> {
    let mut tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let Some(bytes) = btree::get(store, &tree, key(ino, index))? else {
        return Ok(None);
    };
    let extent = Extent::decode(&bytes)?;
    btree::delete(store, &mut tree, key(ino, index))?;
    store.put_tree(tree_id::EXTENT, subvol, &tree)?;
    Ok(Some(extent))
}

/// Maps logical block `index` of inode `ino` to `extent`, and returns the previous
/// mapping, if any. The caller frees the previous blocks.
pub fn set<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    index: u64,
    extent: Extent,
) -> Result<Option<Extent>> {
    let mut tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let previous = match btree::get(store, &tree, key(ino, index))? {
        None => None,
        Some(bytes) => Some(Extent::decode(&bytes)?),
    };
    btree::insert(store, &mut tree, key(ino, index), &extent.encode())?;
    store.put_tree(tree_id::EXTENT, subvol, &tree)?;
    Ok(previous)
}

/// Frees every data block mapped by inode `ino` and removes its extent items.
pub fn free_file<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, ino: u64) -> Result<()> {
    let mut tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let items = btree::range(store, &tree, key(ino, 0), key(ino, u64::MAX))?;
    if items.is_empty() {
        return Ok(());
    }
    for (item_key, bytes) in items {
        let extent = Extent::decode(&bytes)?;
        let end = extent
            .physical
            .checked_add(extent.length)
            .ok_or(Error::CorruptNode)?;
        for block in extent.physical..end {
            store.free_data_block(block)?;
        }
        btree::delete(store, &mut tree, item_key)?;
    }
    store.put_tree(tree_id::EXTENT, subvol, &tree)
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
}
