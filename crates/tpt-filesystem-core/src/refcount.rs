// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reference counts, computed from what is reachable (SPEC.md Appendix B33).
//!
//! A block's count is the number of references to it from reachable structure: the
//! superblock's reference to the root tree, pointers in internal nodes, tree roots in the
//! root tree, and data blocks in extent leaves. Nodes are counted once per reference, and
//! each node is read once. Blocks reached by no reference have count zero and are free.
//!
//! The counts are rebuilt by a walk, not kept on disk, and they are never maintained live.
//! A checkpoint instead releases blocks by comparing reachable sets (SPEC.md B34). This module
//! provides the invariant that the release must keep.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Node, NodeStore};
use crate::error::Result;
use crate::extent::Extent;
use crate::store::{BlockStore, tree_id};

/// The tree type of the root tree (SPEC.md section 4).
const ROOT_TREE_TYPE: u64 = 0;

/// Counts the references to every block reachable from the superblock's root tree.
pub fn count_references<D: BlockDevice>(store: &mut BlockStore<D>) -> Result<BTreeMap<u64, u32>> {
    let root = store.superblock().root_tree_ptr;
    count_from(store, root)
}

/// Returns every block reachable from the root tree at `root`, including the root itself.
///
/// The root is a root-tree node, or 0 for no tree. Used by the commit to decide which blocks
/// a new root no longer refers to (SPEC.md Appendix B34).
pub(crate) fn reachable_blocks<D: BlockDevice>(
    store: &mut BlockStore<D>,
    root: u64,
) -> Result<BTreeSet<u64>> {
    Ok(count_from(store, root)?.into_keys().collect())
}

fn count_from<D: BlockDevice>(store: &mut BlockStore<D>, root: u64) -> Result<BTreeMap<u64, u32>> {
    let mut counts = BTreeMap::new();
    let mut visited = BTreeSet::new();
    if root == 0 {
        return Ok(counts);
    }
    *counts.entry(root).or_insert(0) += 1;
    walk(store, root, &mut counts, &mut visited)?;
    Ok(counts)
}

fn walk<D: BlockDevice>(
    store: &mut BlockStore<D>,
    ptr: u64,
    counts: &mut BTreeMap<u64, u32>,
    visited: &mut BTreeSet<u64>,
) -> Result<()> {
    if !visited.insert(ptr) {
        return Ok(());
    }
    let alg = store.checksum_algorithm();
    let bytes = store.read_block(ptr)?;
    let (node, meta) = btree::decode(&bytes, alg)?;
    match node {
        Node::Internal(children) => {
            for (_, child) in children {
                *counts.entry(child).or_insert(0) += 1;
                walk(store, child, counts, visited)?;
            }
        }
        Node::Leaf(items) => match meta.tree_type {
            ROOT_TREE_TYPE => {
                // Values are the root blocks of the other trees.
                let roots: Vec<u64> = items
                    .iter()
                    .map(|(_, value)| {
                        let mut b = [0u8; 8];
                        b.copy_from_slice(value.get(..8).unwrap_or(&[0; 8]));
                        u64::from_le_bytes(b)
                    })
                    .collect();
                for root in roots {
                    *counts.entry(root).or_insert(0) += 1;
                    walk(store, root, counts, visited)?;
                }
            }
            t if t == u64::from(tree_id::EXTENT) => {
                // Values are extents: each covers blocks that are data, not nodes.
                for (_, value) in items {
                    let extent = Extent::decode(&value)?;
                    for block in extent.physical..extent.physical + extent.length {
                        *counts.entry(block).or_insert(0) += 1;
                    }
                }
            }
            _ => {}
        },
    }
    Ok(())
}
