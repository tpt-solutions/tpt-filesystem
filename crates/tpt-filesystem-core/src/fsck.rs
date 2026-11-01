// SPDX-License-Identifier: MIT OR Apache-2.0
//! Read-only consistency checker (SPEC.md Phase 3, `tpt-filesystem-fsck`).
//!
//! The checker reads the whole filesystem and reports every inconsistency it finds. It never
//! writes. It checks, for every subvolume:
//!
//! - the root directory exists, and every inode decodes and verifies its checksum;
//! - every directory entry names an existing inode, and every inode is reachable from the
//!   root (an unreachable inode is an orphan);
//! - a directory's link count is 2 plus its subdirectories, and a file's is its names;
//! - an inode's block count equals the blocks its extents map;
//! - every mapped block is in use, is mapped by only one extent, and has a checksum; and
//!   every checksum entry belongs to a mapped block.
//!
//! Across the device it checks that every block is referenced once (SPEC B33), and that the
//! blocks in use plus the fixed areas equal the device.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key, NodeStore};
use crate::directory;
use crate::error::Result;
use crate::extent::Extent;
use crate::inode::{Inode, ROOT_INODE};
use crate::refcount;
use crate::scrub::{self, ScrubReport};
use crate::store::{BlockStore, tree_id};
use crate::subvolume::{self, DEFAULT_ID};

/// One inconsistency found by the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A subvolume has no root directory.
    RootMissing {
        /// Subvolume id.
        subvolume: u64,
    },
    /// An inode record does not decode or fails its checksum.
    CorruptInode {
        /// Subvolume id.
        subvolume: u64,
        /// Inode number.
        inode: u64,
    },
    /// A directory entry names an inode that does not exist.
    DanglingEntry {
        /// Subvolume id.
        subvolume: u64,
        /// Directory holding the entry.
        dir: u64,
        /// Name of the entry.
        name: String,
        /// Inode the entry names.
        target: u64,
    },
    /// An inode that no reachable directory names.
    OrphanInode {
        /// Subvolume id.
        subvolume: u64,
        /// Inode number.
        inode: u64,
    },
    /// The stored link count disagrees with the names that refer to the inode.
    LinkCount {
        /// Subvolume id.
        subvolume: u64,
        /// Inode number.
        inode: u64,
        /// Count stored in the inode.
        stored: u32,
        /// Count found by the walk.
        found: u32,
    },
    /// The stored block count disagrees with the extents mapped to the inode.
    BlockCount {
        /// Subvolume id.
        subvolume: u64,
        /// Inode number.
        inode: u64,
        /// Count stored in the inode.
        stored: u64,
        /// Count found by the walk.
        found: u64,
    },
    /// An extent item does not decode.
    CorruptExtent {
        /// Subvolume id.
        subvolume: u64,
        /// Inode the item belongs to.
        inode: u64,
    },
    /// An extent belongs to an inode that does not exist.
    ExtentWithoutInode {
        /// Subvolume id.
        subvolume: u64,
        /// Inode the extent names.
        inode: u64,
    },
    /// A mapped block is on the free list.
    MappedButFree {
        /// Subvolume id.
        subvolume: u64,
        /// Physical block.
        block: u64,
    },
    /// Two extents map the same physical block.
    SharedBlock {
        /// Physical block.
        block: u64,
    },
    /// A mapped data block has no checksum.
    MissingChecksum {
        /// Physical block.
        block: u64,
    },
    /// A checksum entry belongs to a block that no extent maps.
    StaleChecksum {
        /// Physical block.
        block: u64,
    },
    /// A block is referenced more than once from reachable structure.
    ReferenceCount {
        /// Physical block.
        block: u64,
        /// Number of references found.
        count: u32,
    },
    /// The blocks in use do not add up to the device: the fixed areas, the reachable blocks,
    /// and the free list disagree.
    Accounting {
        /// Blocks that should be in use.
        expected: u64,
        /// Blocks the allocator reports in use.
        found: u64,
    },
}

impl core::fmt::Display for Problem {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Problem::RootMissing { subvolume } => {
                write!(f, "subvolume {subvolume}: root directory missing")
            }
            Problem::CorruptInode { subvolume, inode } => {
                write!(f, "subvolume {subvolume}: inode {inode} is corrupt")
            }
            Problem::DanglingEntry {
                subvolume,
                dir,
                name,
                target,
            } => write!(
                f,
                "subvolume {subvolume}: directory {dir} entry {name:?} names missing inode {target}"
            ),
            Problem::OrphanInode { subvolume, inode } => {
                write!(f, "subvolume {subvolume}: inode {inode} is not reachable")
            }
            Problem::LinkCount {
                subvolume,
                inode,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: inode {inode} has link count {stored}, expected {found}"
            ),
            Problem::BlockCount {
                subvolume,
                inode,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: inode {inode} has block count {stored}, expected {found}"
            ),
            Problem::CorruptExtent { subvolume, inode } => {
                write!(
                    f,
                    "subvolume {subvolume}: an extent of inode {inode} is corrupt"
                )
            }
            Problem::ExtentWithoutInode { subvolume, inode } => {
                write!(
                    f,
                    "subvolume {subvolume}: extents name missing inode {inode}"
                )
            }
            Problem::MappedButFree { subvolume, block } => {
                write!(f, "subvolume {subvolume}: block {block} is mapped but free")
            }
            Problem::SharedBlock { block } => write!(f, "block {block} is mapped twice"),
            Problem::MissingChecksum { block } => write!(f, "block {block} has no checksum"),
            Problem::StaleChecksum { block } => {
                write!(f, "block {block} has a checksum but is not mapped")
            }
            Problem::ReferenceCount { block, count } => {
                write!(f, "block {block} is referenced {count} times")
            }
            Problem::Accounting { expected, found } => {
                write!(f, "{found} blocks in use, expected {expected}")
            }
        }
    }
}

/// The outcome of a check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FsckReport {
    /// Subvolumes examined, the default included.
    pub subvolumes: u64,
    /// Inode records examined across all subvolumes.
    pub inodes: u64,
    /// Every inconsistency found.
    pub problems: Vec<Problem>,
    /// Checksum and node verification by the scrub walk.
    pub scrub: ScrubReport,
}

impl FsckReport {
    /// True when the checker found nothing and every checksum verified.
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty() && self.scrub.is_clean()
    }
}

/// Free runs of the device, used to decide whether a block is free.
struct FreeRuns {
    runs: Vec<(u64, u64)>,
}

impl FreeRuns {
    fn contains(&self, block: u64) -> bool {
        let at = self.runs.partition_point(|&(start, _)| start <= block);
        at > 0 && {
            let (start, len) = self.runs[at - 1];
            block < start + len
        }
    }
}

/// Checks the whole filesystem. Reads only.
pub fn check<D: BlockDevice>(store: &mut BlockStore<D>) -> Result<FsckReport> {
    let mut report = FsckReport {
        scrub: scrub::scrub(store),
        ..FsckReport::default()
    };

    let mut ids = Vec::new();
    ids.push(DEFAULT_ID);
    for record in subvolume::list(store)? {
        if record.id != DEFAULT_ID {
            ids.push(record.id);
        }
    }
    let free = FreeRuns {
        runs: store.allocator().extents().collect(),
    };

    // Blocks mapped by any subvolume, so a block shared between two is caught.
    let mut mapped = BTreeSet::new();
    for id in ids {
        report.subvolumes += 1;
        check_subvolume(store, id, &free, &mut mapped, &mut report)?;
    }

    check_checksums(store, &mapped, &mut report)?;
    check_accounting(store, &mut report)?;
    Ok(report)
}

fn check_subvolume<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    free: &FreeRuns,
    mapped: &mut BTreeSet<u64>,
    report: &mut FsckReport,
) -> Result<()> {
    let alg = store.checksum_algorithm();
    let itree = store.get_tree(tree_id::INODE, subvol)?;
    let mut inodes: BTreeMap<u64, Inode> = BTreeMap::new();
    for (key, value) in btree::range(store, &itree, 1, Key::MAX)? {
        let ino = key as u64;
        report.inodes += 1;
        match Inode::decode(&value, alg) {
            Ok(node) => {
                inodes.insert(ino, node);
            }
            Err(_) => report.problems.push(Problem::CorruptInode {
                subvolume: subvol,
                inode: ino,
            }),
        }
    }
    if !inodes.contains_key(&ROOT_INODE) {
        report
            .problems
            .push(Problem::RootMissing { subvolume: subvol });
    }

    // Walk the directories reachable from the root, counting the names of each inode.
    let mut names: BTreeMap<u64, u32> = BTreeMap::new();
    let mut subdirs: BTreeMap<u64, u32> = BTreeMap::new();
    let mut reachable = BTreeSet::new();
    let mut queue = alloc::vec![ROOT_INODE];
    while let Some(dir) = queue.pop() {
        if !reachable.insert(dir) {
            continue;
        }
        for entry in directory::list(store, subvol, dir)? {
            match inodes.get(&entry.inode) {
                None => report.problems.push(Problem::DanglingEntry {
                    subvolume: subvol,
                    dir,
                    name: entry.name,
                    target: entry.inode,
                }),
                Some(child) => {
                    *names.entry(entry.inode).or_insert(0) += 1;
                    if child.is_dir() {
                        *subdirs.entry(dir).or_insert(0) += 1;
                        queue.push(entry.inode);
                    }
                }
            }
        }
    }

    for (&ino, node) in &inodes {
        let linked = names.get(&ino).copied().unwrap_or(0);
        if ino != ROOT_INODE && linked == 0 {
            report.problems.push(Problem::OrphanInode {
                subvolume: subvol,
                inode: ino,
            });
            continue;
        }
        if node.is_dir() {
            if reachable.contains(&ino) {
                let found = 2 + subdirs.get(&ino).copied().unwrap_or(0);
                if node.nlink != found {
                    report.problems.push(Problem::LinkCount {
                        subvolume: subvol,
                        inode: ino,
                        stored: node.nlink,
                        found,
                    });
                }
            }
        } else if node.nlink != linked {
            report.problems.push(Problem::LinkCount {
                subvolume: subvol,
                inode: ino,
                stored: node.nlink,
                found: linked,
            });
        }
    }

    check_extents(store, subvol, &inodes, free, mapped, report)
}

fn check_extents<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    inodes: &BTreeMap<u64, Inode>,
    free: &FreeRuns,
    mapped: &mut BTreeSet<u64>,
    report: &mut FsckReport,
) -> Result<()> {
    let etree = store.get_tree(tree_id::EXTENT, subvol)?;
    let mut blocks_of: BTreeMap<u64, u64> = BTreeMap::new();
    for (key, value) in btree::range(store, &etree, 0, Key::MAX)? {
        let ino = (key >> 64) as u64;
        let Ok(extent) = Extent::decode(&value) else {
            report.problems.push(Problem::CorruptExtent {
                subvolume: subvol,
                inode: ino,
            });
            continue;
        };
        if !inodes.contains_key(&ino) {
            report.problems.push(Problem::ExtentWithoutInode {
                subvolume: subvol,
                inode: ino,
            });
        }
        for block in extent.physical..extent.physical + extent.length {
            *blocks_of.entry(ino).or_insert(0) += 1;
            if free.contains(block) {
                report.problems.push(Problem::MappedButFree {
                    subvolume: subvol,
                    block,
                });
            }
            if !mapped.insert(block) {
                report.problems.push(Problem::SharedBlock { block });
            }
        }
    }

    for (&ino, node) in inodes {
        if node.is_dir() {
            continue;
        }
        let found = blocks_of.get(&ino).copied().unwrap_or(0);
        if node.blocks != found {
            report.problems.push(Problem::BlockCount {
                subvolume: subvol,
                inode: ino,
                stored: node.blocks,
                found,
            });
        }
    }
    Ok(())
}

fn check_checksums<D: BlockDevice>(
    store: &mut BlockStore<D>,
    mapped: &BTreeSet<u64>,
    report: &mut FsckReport,
) -> Result<()> {
    let tree = store.get_tree(tree_id::CHECKSUM, 0)?;
    let mut checksummed = BTreeSet::new();
    for (key, _) in btree::range(store, &tree, 0, Key::MAX)? {
        let block = key as u64;
        checksummed.insert(block);
        if !mapped.contains(&block) {
            report.problems.push(Problem::StaleChecksum { block });
        }
    }
    for &block in mapped {
        if !checksummed.contains(&block) {
            report.problems.push(Problem::MissingChecksum { block });
        }
    }
    Ok(())
}

fn check_accounting<D: BlockDevice>(
    store: &mut BlockStore<D>,
    report: &mut FsckReport,
) -> Result<()> {
    let counts = refcount::count_references(store)?;
    for (&block, &count) in &counts {
        if count != 1 {
            report
                .problems
                .push(Problem::ReferenceCount { block, count });
        }
    }
    let sb = store.superblock();
    let fixed = sb.intent_log_ptr + sb.intent_log_bytes.div_ceil(u64::from(sb.block_size));
    let expected = fixed + counts.len() as u64;
    let found = sb.total_blocks - store.allocator().free_blocks();
    if expected != found {
        report
            .problems
            .push(Problem::Accounting { expected, found });
    }
    Ok(())
}
