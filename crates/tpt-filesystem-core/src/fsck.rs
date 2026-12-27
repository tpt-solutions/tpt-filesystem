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
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key, NodeStore};
use crate::directory::{self, DirEntry};
use crate::error::{Error, Result};
use crate::extent::Extent;
use crate::inode::{self, FileType, Inode, ROOT_INODE, S_IFDIR};
use crate::quota;
use crate::refcount;
use crate::refined::PhysBlock;
use crate::scrub::{self, ScrubReport};
use crate::store::{BlockStore, tree_id};
use crate::subvolume::{self, DEFAULT_ID};
use crate::superblock;

/// One inconsistency found by the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A superblock copy does not decode or fails its checksum. The image still mounts from
    /// the other copy.
    SuperblockCopyDamaged {
        /// Copy slot: 0 or 1.
        slot: usize,
    },
    /// The intent log header was damaged, so mount discarded the log. Any change that was
    /// only in the log is lost. Nothing can recover it from the image.
    IntentLogDiscarded,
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
    /// A quota's count of data blocks disagrees with the blocks the subvolume maps.
    QuotaBlocks {
        /// Subvolume id.
        subvolume: u64,
        /// Count stored in the quota.
        stored: u64,
        /// Count found by the walk.
        found: u64,
    },
    /// A quota's count of inodes disagrees with the inodes the subvolume holds.
    QuotaInodes {
        /// Subvolume id.
        subvolume: u64,
        /// Count stored in the quota.
        stored: u64,
        /// Count found by the walk.
        found: u64,
    },
    /// An owner quota's count of data blocks disagrees with the blocks the owner's files map.
    OwnerQuotaBlocks {
        /// Subvolume id.
        subvolume: u64,
        /// The user or group the quota is for.
        owner: quota::Owner,
        /// Count stored in the quota.
        stored: u64,
        /// Count found by the walk.
        found: u64,
    },
    /// An owner quota's count of inodes disagrees with the inodes the owner holds.
    OwnerQuotaInodes {
        /// Subvolume id.
        subvolume: u64,
        /// The user or group the quota is for.
        owner: quota::Owner,
        /// Count stored in the quota.
        stored: u64,
        /// Count found by the walk.
        found: u64,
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
            Problem::SuperblockCopyDamaged { slot } => {
                write!(f, "superblock copy {slot} is damaged")
            }
            Problem::IntentLogDiscarded => write!(
                f,
                "intent log header is damaged: the log was discarded at mount, so changes that were only in it are lost"
            ),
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
            Problem::QuotaBlocks {
                subvolume,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: quota counts {stored} data blocks, expected {found}"
            ),
            Problem::QuotaInodes {
                subvolume,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: quota counts {stored} inodes, expected {found}"
            ),
            Problem::OwnerQuotaBlocks {
                subvolume,
                owner,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: quota of {owner} counts {stored} data blocks, expected {found}"
            ),
            Problem::OwnerQuotaInodes {
                subvolume,
                owner,
                stored,
                found,
            } => write!(
                f,
                "subvolume {subvolume}: quota of {owner} counts {stored} inodes, expected {found}"
            ),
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
    // The checks read the checksum tree whole, so pending changes must be in it first.
    store.flush_checksums()?;
    let mut report = FsckReport {
        scrub: scrub::scrub(store),
        ..FsckReport::default()
    };

    check_superblock_copies(store, &mut report)?;
    check_intent_log(store, &mut report);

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
        check_quota(store, id, &mut report)?;
        check_owner_quotas(store, id, &mut report)?;
    }

    check_checksums(store, &mapped, &mut report)?;
    check_accounting(store, &mut report)?;
    Ok(report)
}

/// Reports each superblock copy that does not decode. Reads the device directly, because
/// the store keeps only the newest copy in memory.
fn check_superblock_copies<D: BlockDevice>(
    store: &mut BlockStore<D>,
    report: &mut FsckReport,
) -> Result<()> {
    let valid = superblock::copy_status(store.device_mut())?;
    for (slot, ok) in valid.into_iter().enumerate() {
        if !ok {
            report
                .problems
                .push(Problem::SuperblockCopyDamaged { slot });
        }
    }
    Ok(())
}

/// Reports a discarded intent log. Mount has already replayed or reset the log, so the only
/// state left to see is what recovery recorded. A torn last record is normal after a crash
/// and is not reported: it is an uncommitted sync, so nothing acknowledged is lost.
fn check_intent_log<D: BlockDevice>(store: &BlockStore<D>, report: &mut FsckReport) {
    if store.recovery().log_discarded {
        report.problems.push(Problem::IntentLogDiscarded);
    }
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

    // Inodes on the orphan list are unlinked by design: they wait for mount to release them.
    let orphan_tree = store.get_tree(tree_id::ORPHAN, subvol)?;
    let pending: BTreeSet<u64> = btree::range(store, &orphan_tree, 0, Key::MAX)?
        .into_iter()
        .map(|(key, _)| key as u64)
        .collect();
    for (&ino, node) in &inodes {
        let linked = names.get(&ino).copied().unwrap_or(0);
        if ino != ROOT_INODE && linked == 0 {
            if pending.contains(&ino) {
                continue;
            }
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
        for block in extent.blocks().map(PhysBlock::get) {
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

/// Compares the usage of each owner quota of a subvolume with what its files hold. A file's
/// blocks are the blocks its extents map, and it counts against the owner in its inode.
fn check_owner_quotas<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    report: &mut FsckReport,
) -> Result<()> {
    let quotas = quota::owner_quotas(store, subvol)?;
    if quotas.is_empty() {
        return Ok(());
    }

    let mut mapped: BTreeMap<u64, u64> = BTreeMap::new();
    let extents = store.get_tree(tree_id::EXTENT, subvol)?;
    for (key, value) in btree::range(store, &extents, 0, Key::MAX)? {
        *mapped.entry((key >> 64) as u64).or_insert(0) += Extent::decode(&value)?.length.get();
    }

    // Usage per owner, keyed by (kind, id) with kind 1 for users and 2 for groups.
    let mut usage: BTreeMap<(u8, u32), (u64, u64)> = BTreeMap::new();
    let inodes = store.get_tree(tree_id::INODE, subvol)?;
    // Key 0 is the inode counter, not an inode, so the walk starts at 1.
    for (key, _) in btree::range(store, &inodes, 1, Key::MAX)? {
        let ino = key as u64;
        let node = inode::get(store, subvol, ino)?.ok_or(Error::CorruptNode)?;
        let blocks = mapped.get(&ino).copied().unwrap_or(0);
        for owner in [(1u8, node.uid), (2u8, node.gid)] {
            let held = usage.entry(owner).or_insert((0, 0));
            held.0 += blocks;
            held.1 += 1;
        }
    }

    for (owner, quota) in quotas {
        let key = match owner {
            quota::Owner::User(id) => (1u8, id),
            quota::Owner::Group(id) => (2u8, id),
        };
        let (blocks, inodes) = usage.get(&key).copied().unwrap_or((0, 0));
        if quota.used_blocks != blocks {
            report.problems.push(Problem::OwnerQuotaBlocks {
                subvolume: subvol,
                owner,
                stored: quota.used_blocks,
                found: blocks,
            });
        }
        if quota.used_inodes != inodes {
            report.problems.push(Problem::OwnerQuotaInodes {
                subvolume: subvol,
                owner,
                stored: quota.used_inodes,
                found: inodes,
            });
        }
    }
    Ok(())
}

/// Compares the usage counts of a subvolume's quota, if it has one, with what the walk finds.
fn check_quota<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    report: &mut FsckReport,
) -> Result<()> {
    let Some(quota) = quota::get(store, subvol)? else {
        return Ok(());
    };
    let tree = store.get_tree(tree_id::EXTENT, subvol)?;
    let mut blocks = 0u64;
    for (_, value) in btree::range(store, &tree, 0, Key::MAX)? {
        blocks += Extent::decode(&value)?.length.get();
    }
    let inodes = quota::count_inodes(store, subvol)?;
    if quota.used_blocks != blocks {
        report.problems.push(Problem::QuotaBlocks {
            subvolume: subvol,
            stored: quota.used_blocks,
            found: blocks,
        });
    }
    if quota.used_inodes != inodes {
        report.problems.push(Problem::QuotaInodes {
            subvolume: subvol,
            stored: quota.used_inodes,
            found: inodes,
        });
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

/// What a repair pass changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairSummary {
    /// Problems the pass fixed, as the checker found them before the pass.
    pub fixed: Vec<Problem>,
    /// Problems the pass could not fix. These are as the checker finds them afterwards.
    pub remaining: Vec<Problem>,
}

/// Repairs what can be repaired without guessing, checkpoints the result, and checks it again.
/// The block accounting is only meaningful on a checkpointed state, so the checkpoint comes
/// before the final check.
///
/// Repaired: dangling entries are removed; orphaned inodes are linked into `lost+found`
/// under their inode number (the directory is created if absent); link and block counts are
/// set to what the walk finds; stale checksums are removed. Not repaired: corrupt inodes,
/// corrupt extents, missing checksums, a missing root, and damaged data (see
/// `Volume::repair_from_snapshots`).
pub fn repair<D: BlockDevice>(store: &mut BlockStore<D>, now: u64) -> Result<RepairSummary> {
    let before = check(store)?;
    let mut fixed = Vec::new();
    let rewritten = if before
        .problems
        .iter()
        .any(|p| matches!(p, Problem::SuperblockCopyDamaged { .. }))
    {
        superblock::repair_copies(store.device_mut())?
    } else {
        Vec::new()
    };
    for problem in &before.problems {
        let applied = match problem {
            Problem::SuperblockCopyDamaged { slot } => rewritten.contains(slot),
            Problem::DanglingEntry {
                subvolume,
                dir,
                name,
                ..
            } => directory::remove(store, *subvolume, *dir, name)?.is_some(),
            Problem::StaleChecksum { block } => {
                let mut tree = store.get_tree(tree_id::CHECKSUM, 0)?;
                let removed = btree::delete(store, &mut tree, Key::from(*block))?;
                store.put_tree(tree_id::CHECKSUM, 0, &tree)?;
                removed
            }
            Problem::OrphanInode { subvolume, inode } => {
                reattach_orphan(store, *subvolume, *inode, now)?
            }
            _ => false,
        };
        if applied {
            fixed.push(problem.clone());
        }
    }

    // Counts depend on the names the steps above added or removed, so they are read again.
    let after = check(store)?;
    for problem in &after.problems {
        match problem {
            Problem::LinkCount {
                subvolume,
                inode,
                found,
                ..
            } => {
                if let Some(mut node) = inode::get(store, *subvolume, *inode)? {
                    node.nlink = *found;
                    inode::put(store, *subvolume, &node)?;
                    fixed.push(problem.clone());
                }
            }
            Problem::BlockCount {
                subvolume,
                inode,
                found,
                ..
            } => {
                if let Some(mut node) = inode::get(store, *subvolume, *inode)? {
                    node.blocks = *found;
                    inode::put(store, *subvolume, &node)?;
                    fixed.push(problem.clone());
                }
            }
            Problem::QuotaBlocks {
                subvolume, found, ..
            } => {
                if let Some(mut quota) = quota::get(store, *subvolume)? {
                    quota.used_blocks = *found;
                    quota::put(store, *subvolume, &quota)?;
                    fixed.push(problem.clone());
                }
            }
            Problem::QuotaInodes {
                subvolume, found, ..
            } => {
                if let Some(mut quota) = quota::get(store, *subvolume)? {
                    quota.used_inodes = *found;
                    quota::put(store, *subvolume, &quota)?;
                    fixed.push(problem.clone());
                }
            }
            Problem::OwnerQuotaBlocks {
                subvolume,
                owner,
                found,
                ..
            } => {
                if let Some(mut quota) = quota::get_owner(store, *subvolume, *owner)? {
                    quota.used_blocks = *found;
                    quota::put_owner(store, *subvolume, *owner, &quota)?;
                    fixed.push(problem.clone());
                }
            }
            Problem::OwnerQuotaInodes {
                subvolume,
                owner,
                found,
                ..
            } => {
                if let Some(mut quota) = quota::get_owner(store, *subvolume, *owner)? {
                    quota.used_inodes = *found;
                    quota::put_owner(store, *subvolume, *owner, &quota)?;
                    fixed.push(problem.clone());
                }
            }
            _ => {}
        }
    }
    store.commit()?;
    let remaining = check(store)?.problems;
    Ok(RepairSummary { fixed, remaining })
}

/// Links orphan `ino` into `lost+found` under the name `inode-<ino>`. Returns false when the
/// inode cannot be linked: it does not decode, its type is unknown, or `lost+found` is taken
/// by something other than a directory.
fn reattach_orphan<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    now: u64,
) -> Result<bool> {
    let Some(node) = inode::get(store, subvol, ino)? else {
        return Ok(false);
    };
    let Some(file_type) = FileType::from_mode(node.mode) else {
        return Ok(false);
    };
    let Some(lost) = lost_and_found(store, subvol, now)? else {
        return Ok(false);
    };
    let entry = DirEntry {
        inode: ino,
        file_type,
        name: format!("inode-{ino}"),
    };
    match directory::add(store, subvol, lost, entry) {
        Ok(()) => Ok(true),
        Err(Error::AlreadyExists) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Returns the inode of the `lost+found` directory in the root, creating it if absent. Returns
/// `None` if the name is taken by something that is not a directory.
fn lost_and_found<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    now: u64,
) -> Result<Option<u64>> {
    if let Some(entry) = directory::lookup(store, subvol, ROOT_INODE, "lost+found")? {
        return Ok((entry.file_type == FileType::Directory).then_some(entry.inode));
    }
    let ino = inode::allocate(store, subvol)?;
    inode::put(store, subvol, &Inode::new(ino, S_IFDIR | 0o700, now))?;
    directory::add(
        store,
        subvol,
        ROOT_INODE,
        DirEntry {
            inode: ino,
            file_type: FileType::Directory,
            name: "lost+found".into(),
        },
    )?;
    Ok(Some(ino))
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
