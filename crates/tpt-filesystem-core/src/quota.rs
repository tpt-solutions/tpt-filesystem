// SPDX-License-Identifier: MIT OR Apache-2.0
//! Per-subvolume quotas (SPEC.md Phase 5, Appendix B37).
//!
//! A quota limits the data blocks and the inodes of one subvolume. It is stored in the quota
//! tree (root key `(QUOTA, 0)`), keyed by subvolume id, with the limits and the usage counted so
//! far. A subvolume without a record has no quota, and nothing is counted for it. Turning a
//! quota on counts the subvolume's current usage by a walk.
//!
//! Only data blocks and inodes count. Tree nodes do not, so a quota is a limit on what the
//! user stores, not on the metadata overhead. User and group quotas are not built.

use crate::block::BlockDevice;
use crate::btree::{self, Key};
use crate::error::{Error, Result};
use crate::layout::{get_u64, put_u64};
use crate::store::{BlockStore, tree_id};

/// A limit that never applies.
pub const UNLIMITED: u64 = u64::MAX;

const ITEM_LEN: usize = 32;

/// The limits and the usage of one subvolume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Most data blocks the subvolume may hold, or [`UNLIMITED`].
    pub limit_blocks: u64,
    /// Most inodes the subvolume may hold, or [`UNLIMITED`].
    pub limit_inodes: u64,
    /// Data blocks held now.
    pub used_blocks: u64,
    /// Inodes held now, the root included.
    pub used_inodes: u64,
}

impl Quota {
    fn encode(&self) -> [u8; ITEM_LEN] {
        let mut b = [0u8; ITEM_LEN];
        put_u64(&mut b, 0, self.limit_blocks);
        put_u64(&mut b, 8, self.limit_inodes);
        put_u64(&mut b, 16, self.used_blocks);
        put_u64(&mut b, 24, self.used_inodes);
        b
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != ITEM_LEN {
            return Err(Error::CorruptNode);
        }
        Ok(Self {
            limit_blocks: get_u64(bytes, 0),
            limit_inodes: get_u64(bytes, 8),
            used_blocks: get_u64(bytes, 16),
            used_inodes: get_u64(bytes, 24),
        })
    }
}

/// Returns the quota of subvolume `subvol`, if it has one.
pub fn get<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64) -> Result<Option<Quota>> {
    let tree = store.get_tree(tree_id::QUOTA, 0)?;
    match btree::get(store, &tree, Key::from(subvol))? {
        None => Ok(None),
        Some(bytes) => Quota::decode(&bytes).map(Some),
    }
}

/// Records `quota` for subvolume `subvol`.
pub fn put<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, quota: &Quota) -> Result<()> {
    let mut tree = store.get_tree(tree_id::QUOTA, 0)?;
    btree::insert(store, &mut tree, Key::from(subvol), &quota.encode())?;
    store.put_tree(tree_id::QUOTA, 0, &tree)
}

/// Removes the quota of subvolume `subvol`, if any.
pub fn remove<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64) -> Result<()> {
    let mut tree = store.get_tree(tree_id::QUOTA, 0)?;
    if btree::delete(store, &mut tree, Key::from(subvol))? {
        store.put_tree(tree_id::QUOTA, 0, &tree)?;
    }
    Ok(())
}

/// Counts the inodes of subvolume `subvol`, the root included. Walks the inode tree.
pub fn count_inodes<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64) -> Result<u64> {
    let tree = store.get_tree(tree_id::INODE, subvol)?;
    // Key 0 is the inode counter, not an inode, so the walk starts at 1.
    Ok(btree::range(store, &tree, 1, Key::MAX)?.len() as u64)
}
