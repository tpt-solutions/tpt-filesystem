// SPDX-License-Identifier: MIT OR Apache-2.0
//! Scrub: verifies every checksum reachable from the root tree (SPEC.md section 8).
//!
//! The scrub reads every tree node and every mapped data block through its checksum.
//! It does not stop at the first error, so one report lists every damaged block. There is
//! no redundancy yet, so every error is reported as unrepairable.
//!
//! Scrub only reads. It is a whole-device pass, so run it on an unmounted image or accept
//! that it sees a snapshot of the committed state.

use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key, Node, NodeStore, Tree};
use crate::error::Error;
use crate::extent::Extent;
use crate::store::{BlockStore, tree_id};

/// A block that failed verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrubError {
    /// The damaged block.
    pub block: u64,
    /// Why it failed.
    pub kind: Error,
}

/// Outcome of a scrub.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScrubReport {
    /// Tree nodes read and verified.
    pub metadata_nodes: u64,
    /// Mapped data blocks read and verified.
    pub data_blocks: u64,
    /// Every block that failed, in discovery order.
    pub errors: Vec<ScrubError>,
}

impl ScrubReport {
    /// Returns true if no block failed verification.
    pub fn is_clean(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Verifies every tree node and every mapped data block in the store.
pub fn scrub<D: BlockDevice>(store: &mut BlockStore<D>) -> ScrubReport {
    let mut report = ScrubReport::default();
    let root = store.root_tree();
    scrub_metadata(store, root.root, &mut report);

    for (key, value) in items(store, &root, &mut report) {
        let Ok(bytes) = <[u8; 8]>::try_from(value.as_slice()) else {
            report.errors.push(ScrubError {
                block: root.root,
                kind: Error::CorruptNode,
            });
            continue;
        };
        let ptr = u64::from_le_bytes(bytes);
        scrub_metadata(store, ptr, &mut report);
        if (key >> 64) as u32 == tree_id::EXTENT {
            scrub_data(store, ptr, &mut report);
        }
    }
    report
}

/// Reads a tree's items. An error is recorded and yields no items, so the walk goes on.
fn items<D: BlockDevice>(
    store: &mut BlockStore<D>,
    tree: &Tree,
    report: &mut ScrubReport,
) -> Vec<(Key, Vec<u8>)> {
    match btree::range(store, tree, 0, Key::MAX) {
        Ok(items) => items,
        Err(kind) => {
            report.errors.push(ScrubError {
                block: tree.root,
                kind,
            });
            Vec::new()
        }
    }
}

fn scrub_metadata<D: BlockDevice>(store: &mut BlockStore<D>, root: u64, report: &mut ScrubReport) {
    if root == 0 {
        return;
    }
    let alg = store.checksum_algorithm();
    // A valid tree visits each block at most once, so more visits than blocks means a cycle.
    let limit = store.superblock().total_blocks;
    let mut stack = alloc::vec![root];
    while let Some(ptr) = stack.pop() {
        if report.metadata_nodes >= limit {
            break;
        }
        report.metadata_nodes += 1;
        let decoded = store
            .read_block(ptr)
            .and_then(|bytes| btree::decode(&bytes, alg));
        match decoded {
            Ok((Node::Internal(children), _)) => {
                stack.extend(children.into_iter().map(|(_, child)| child));
            }
            Ok((Node::Leaf(_), _)) => {}
            Err(kind) => report.errors.push(ScrubError { block: ptr, kind }),
        }
    }
}

fn scrub_data<D: BlockDevice>(store: &mut BlockStore<D>, root: u64, report: &mut ScrubReport) {
    let tree = Tree::from_root(root, u64::from(tree_id::EXTENT));
    for (_, item) in items(store, &tree, report) {
        let extent = match Extent::decode(&item) {
            Ok(extent) => extent,
            Err(kind) => {
                report.errors.push(ScrubError { block: root, kind });
                continue;
            }
        };
        for block in extent.blocks() {
            report.data_blocks += 1;
            if let Err(kind) = store.read_data_block(block) {
                report.errors.push(ScrubError {
                    block: block.get(),
                    kind,
                });
            }
        }
    }
}
