// SPDX-License-Identifier: MIT OR Apache-2.0
//! Subvolume records (SPEC.md section 9, Appendix B30).
//!
//! Each subvolume is an independent namespace: its own inode, directory, extent, and xattr
//! trees under the root tree. The subvolume tree (root key `(SUBVOLUME, 0)`) holds one
//! record per subvolume created after format, keyed by subvolume id. Subvolume 1 is the
//! default and has no record. A record's value is one flags byte (bit 0: read-only), then
//! the name in UTF-8.

use alloc::string::String;
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key};
use crate::error::{Error, Result};
use crate::store::{BlockStore, tree_id};

/// The subvolume every filesystem has, created by format.
pub const DEFAULT_ID: u64 = 1;

const FLAG_READ_ONLY: u8 = 1;

/// One subvolume record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubvolumeInfo {
    /// Subvolume id.
    pub id: u64,
    /// Name given at creation.
    pub name: String,
    /// True for snapshots: a read-only subvolume refuses every write.
    pub read_only: bool,
}

fn encode(info: &SubvolumeInfo) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + info.name.len());
    out.push(if info.read_only { FLAG_READ_ONLY } else { 0 });
    out.extend_from_slice(info.name.as_bytes());
    out
}

fn decode(id: u64, bytes: &[u8]) -> Result<SubvolumeInfo> {
    let (&flags, name) = bytes.split_first().ok_or(Error::CorruptNode)?;
    let name = core::str::from_utf8(name).map_err(|_| Error::CorruptNode)?;
    Ok(SubvolumeInfo {
        id,
        name: name.into(),
        read_only: flags & FLAG_READ_ONLY != 0,
    })
}

/// Returns the record of subvolume `id`, if it has one.
pub fn info<D: BlockDevice>(store: &mut BlockStore<D>, id: u64) -> Result<Option<SubvolumeInfo>> {
    let tree = store.get_tree(tree_id::SUBVOLUME, 0)?;
    match btree::get(store, &tree, Key::from(id))? {
        None => Ok(None),
        Some(bytes) => decode(id, &bytes).map(Some),
    }
}

/// Lists every record, in id order.
pub fn list<D: BlockDevice>(store: &mut BlockStore<D>) -> Result<Vec<SubvolumeInfo>> {
    let tree = store.get_tree(tree_id::SUBVOLUME, 0)?;
    let mut out = Vec::new();
    for (key, bytes) in btree::range(store, &tree, 0, Key::MAX)? {
        out.push(decode(key as u64, &bytes)?);
    }
    Ok(out)
}

/// Adds a record. The caller checks that the id is free.
pub fn create<D: BlockDevice>(store: &mut BlockStore<D>, info: &SubvolumeInfo) -> Result<()> {
    let mut tree = store.get_tree(tree_id::SUBVOLUME, 0)?;
    btree::insert(store, &mut tree, Key::from(info.id), &encode(info))?;
    store.put_tree(tree_id::SUBVOLUME, 0, &tree)
}

/// Removes the record of subvolume `id`. Its trees are the caller's to remove.
pub fn remove<D: BlockDevice>(store: &mut BlockStore<D>, id: u64) -> Result<()> {
    let mut tree = store.get_tree(tree_id::SUBVOLUME, 0)?;
    btree::delete(store, &mut tree, Key::from(id))?;
    store.put_tree(tree_id::SUBVOLUME, 0, &tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_round_trips_flags_and_name() {
        let info = SubvolumeInfo {
            id: 7,
            name: "nightly".into(),
            read_only: true,
        };
        assert_eq!(decode(7, &encode(&info)).unwrap(), info);
        assert_eq!(decode(7, &[]), Err(Error::CorruptNode));
    }
}
