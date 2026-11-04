// SPDX-License-Identifier: MIT OR Apache-2.0
//! Per-subvolume quotas (SPEC.md Phase 5, Appendix B37).
//!
//! A quota limits the data blocks and the inodes of one subvolume. It is stored in the quota
//! tree (root key `(QUOTA, 0)`), keyed by subvolume id, with the limits and the usage counted so
//! far. A subvolume without a record has no quota, and nothing is counted for it. Turning a
//! quota on counts the subvolume's current usage by a walk.
//!
//! Only data blocks and inodes count. Tree nodes do not, so a quota is a limit on what the
//! user stores, not on the metadata overhead.
//!
//! Owner quotas ([`Owner`]) limit the files of one user or group within one subvolume. A
//! file counts against its owner in its inode. They are kept in the same tree, under keys
//! that subvolume quotas do not use. Fsck checks their counters.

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
    get_at(store, Key::from(subvol))
}

/// Records `quota` for subvolume `subvol`.
pub fn put<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, quota: &Quota) -> Result<()> {
    put_at(store, Key::from(subvol), quota)
}

/// Removes the quota of subvolume `subvol`, if any.
pub fn remove<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64) -> Result<()> {
    remove_at(store, Key::from(subvol))
}

/// Who an owner quota applies to. Files count against the owner recorded in their inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// Every file owned by this user ID.
    User(u32),
    /// Every file owned by this group ID.
    Group(u32),
}

impl core::fmt::Display for Owner {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Owner::User(id) => write!(f, "user {id}"),
            Owner::Group(id) => write!(f, "group {id}"),
        }
    }
}

/// Every owner quota of subvolume `subvol`, with its quota.
pub fn owner_quotas<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
) -> Result<Vec<(Owner, Quota)>> {
    let tree = store.get_tree(tree_id::QUOTA, 0)?;
    let mut out = Vec::new();
    for kind in [1u8, 2] {
        let from = (Key::from(kind) << 96) | (Key::from(subvol) << 32);
        let to = from | Key::from(u32::MAX);
        for (key, value) in btree::range(store, &tree, from, to)? {
            let id = key as u32;
            let owner = if kind == 1 {
                Owner::User(id)
            } else {
                Owner::Group(id)
            };
            out.push((owner, Quota::decode(&value)?));
        }
    }
    Ok(out)
}

/// Key of the owner quota of `owner` in subvolume `subvol`. Layout: the owner kind in bits
/// 96 and up, the subvolume in bits 32 to 95, and the owner ID in the low 32 bits. Subvolume
/// quotas use keys below 2^64, so the two never collide.
fn owner_key(subvol: u64, owner: Owner) -> Key {
    let (kind, id): (u8, u32) = match owner {
        Owner::User(id) => (1, id),
        Owner::Group(id) => (2, id),
    };
    (Key::from(kind) << 96) | (Key::from(subvol) << 32) | Key::from(id)
}

/// Returns the owner quota of `owner` in subvolume `subvol`, if it has one.
pub fn get_owner<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    owner: Owner,
) -> Result<Option<Quota>> {
    get_at(store, owner_key(subvol, owner))
}

/// Records `quota` as the owner quota of `owner` in subvolume `subvol`.
pub fn put_owner<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    owner: Owner,
    quota: &Quota,
) -> Result<()> {
    put_at(store, owner_key(subvol, owner), quota)
}

/// Removes the owner quota of `owner` in subvolume `subvol`, if any.
pub fn remove_owner<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    owner: Owner,
) -> Result<()> {
    remove_at(store, owner_key(subvol, owner))
}

/// Removes every owner quota of subvolume `subvol`. Called when the subvolume is deleted, so
/// that a later subvolume that reuses its id starts with no owner quotas.
pub fn remove_subvolume_owners<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
) -> Result<()> {
    let mut tree = store.get_tree(tree_id::QUOTA, 0)?;
    let mut changed = false;
    for kind in [1u8, 2] {
        let from = (Key::from(kind) << 96) | (Key::from(subvol) << 32);
        let to = from | Key::from(u32::MAX);
        let keys: Vec<Key> = btree::range(store, &tree, from, to)?
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        for key in keys {
            changed |= btree::delete(store, &mut tree, key)?;
        }
    }
    if changed {
        store.put_tree(tree_id::QUOTA, 0, &tree)?;
    }
    Ok(())
}

fn get_at<D: BlockDevice>(store: &mut BlockStore<D>, key: Key) -> Result<Option<Quota>> {
    let tree = store.get_tree(tree_id::QUOTA, 0)?;
    match btree::get(store, &tree, key)? {
        None => Ok(None),
        Some(bytes) => Quota::decode(&bytes).map(Some),
    }
}

fn put_at<D: BlockDevice>(store: &mut BlockStore<D>, key: Key, quota: &Quota) -> Result<()> {
    let mut tree = store.get_tree(tree_id::QUOTA, 0)?;
    btree::insert(store, &mut tree, key, &quota.encode())?;
    store.put_tree(tree_id::QUOTA, 0, &tree)
}

fn remove_at<D: BlockDevice>(store: &mut BlockStore<D>, key: Key) -> Result<()> {
    let mut tree = store.get_tree(tree_id::QUOTA, 0)?;
    if btree::delete(store, &mut tree, key)? {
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
