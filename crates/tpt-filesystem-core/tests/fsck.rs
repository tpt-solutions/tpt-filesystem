// SPDX-License-Identifier: MIT OR Apache-2.0
//! The consistency checker against a clean volume and against deliberately damaged ones.
//! The damage is made through the store, the way a bug or a bad write would make it.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::btree::{self, Key};
use tpt_filesystem_core::directory::{self, DirEntry};
use tpt_filesystem_core::extent;
use tpt_filesystem_core::fsck::Problem;
use tpt_filesystem_core::inode::{self, FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::{BlockStore, tree_id};
use tpt_filesystem_core::volume::Volume;

/// A committed volume with `docs/a` (2500 bytes) and `b` (a hard link to `a`), and a
/// snapshot of it.
fn populated() -> MemDevice {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [8; 16],
            dir_hash_key: [8; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let docs = vol
        .create(ROOT_INODE, "docs", FileType::Directory, 0o755, 0)
        .unwrap();
    let a = vol.create(docs, "a", FileType::Regular, 0o644, 0).unwrap();
    vol.write(a, 0, &vec![9u8; 2500], 0).unwrap();
    vol.link(ROOT_INODE, "b", a, 0).unwrap();
    vol.snapshot("s").unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

fn check(dev: MemDevice) -> Vec<Problem> {
    let mut vol = Volume::open(dev).unwrap();
    let report = vol.fsck().unwrap();
    report.problems
}

fn file_a(store: &mut BlockStore<MemDevice>) -> u64 {
    let docs = directory::lookup(store, 1, ROOT_INODE, "docs")
        .unwrap()
        .unwrap()
        .inode;
    directory::lookup(store, 1, docs, "a")
        .unwrap()
        .unwrap()
        .inode
}

#[test]
fn a_clean_volume_has_no_problems() {
    let mut vol = Volume::open(populated()).unwrap();
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
    assert_eq!(report.subvolumes, 2, "the default and the snapshot");
    assert_eq!(report.inodes, 6, "root, docs and a, in each subvolume");
}

#[test]
fn an_unnamed_inode_is_an_orphan() {
    let mut store = BlockStore::open(populated()).unwrap();
    let docs = directory::lookup(&mut store, 1, ROOT_INODE, "docs")
        .unwrap()
        .unwrap()
        .inode;
    let a = file_a(&mut store);
    // Remove both names of `a`, so no directory refers to it.
    directory::remove(&mut store, 1, docs, "a").unwrap();
    directory::remove(&mut store, 1, ROOT_INODE, "b").unwrap();
    store.commit().unwrap();
    let problems = check(store.into_device());
    assert!(
        problems.contains(&Problem::OrphanInode {
            subvolume: 1,
            inode: a
        }),
        "{problems:?}"
    );
}

#[test]
fn a_wrong_link_count_is_reported() {
    let mut store = BlockStore::open(populated()).unwrap();
    let a = file_a(&mut store);
    let mut node = inode::get(&mut store, 1, a).unwrap().unwrap();
    node.nlink = 5;
    inode::put(&mut store, 1, &node).unwrap();
    store.commit().unwrap();
    assert!(check(store.into_device()).contains(&Problem::LinkCount {
        subvolume: 1,
        inode: a,
        stored: 5,
        found: 2,
    }));
}

#[test]
fn a_wrong_block_count_is_reported() {
    let mut store = BlockStore::open(populated()).unwrap();
    let a = file_a(&mut store);
    let mut node = inode::get(&mut store, 1, a).unwrap().unwrap();
    node.blocks += 1;
    inode::put(&mut store, 1, &node).unwrap();
    store.commit().unwrap();
    assert!(check(store.into_device()).contains(&Problem::BlockCount {
        subvolume: 1,
        inode: a,
        stored: 4,
        found: 3,
    }));
}

#[test]
fn an_entry_naming_a_missing_inode_is_dangling() {
    let mut store = BlockStore::open(populated()).unwrap();
    directory::add(
        &mut store,
        1,
        ROOT_INODE,
        DirEntry {
            inode: 999,
            file_type: FileType::Regular,
            name: "ghost".into(),
        },
    )
    .unwrap();
    store.commit().unwrap();
    assert!(
        check(store.into_device())
            .iter()
            .any(|p| matches!(p, Problem::DanglingEntry { target: 999, .. }))
    );
}

#[test]
fn a_mapped_block_without_a_checksum_is_reported() {
    let mut store = BlockStore::open(populated()).unwrap();
    let a = file_a(&mut store);
    let block = extent::lookup(&mut store, 1, a, FileBlock::new(0))
        .unwrap()
        .unwrap()
        .physical
        .get();
    let mut tree = store.get_tree(tree_id::CHECKSUM, 0).unwrap();
    assert!(btree::delete(&mut store, &mut tree, Key::from(block)).unwrap());
    store.put_tree(tree_id::CHECKSUM, 0, &tree).unwrap();
    store.commit().unwrap();
    assert!(check(store.into_device()).contains(&Problem::MissingChecksum { block }));
}

#[test]
fn a_checksum_for_an_unmapped_block_is_stale() {
    let mut store = BlockStore::open(populated()).unwrap();
    let free = store.allocator().extents().next().unwrap().0;
    let mut tree = store.get_tree(tree_id::CHECKSUM, 0).unwrap();
    btree::insert(&mut store, &mut tree, Key::from(free), &[0u8; 4]).unwrap();
    store.put_tree(tree_id::CHECKSUM, 0, &tree).unwrap();
    store.commit().unwrap();
    assert!(check(store.into_device()).contains(&Problem::StaleChecksum { block: free }));
}

/// Overwrites one superblock copy with garbage, as a failed write or a bad sector would.
fn damage_superblock_copy(mut dev: MemDevice, slot: u64) -> MemDevice {
    use tpt_filesystem_core::block::BlockDevice;
    dev.write_at(slot * 4096, &[0xA5; 4096]).unwrap();
    dev
}

#[test]
fn a_damaged_superblock_copy_is_reported() {
    let dev = damage_superblock_copy(populated(), 1);
    assert_eq!(check(dev), vec![Problem::SuperblockCopyDamaged { slot: 1 }]);
}

#[test]
fn a_damaged_superblock_copy_is_rewritten_by_repair() {
    let dev = damage_superblock_copy(populated(), 0);
    let mut vol = Volume::open(dev).unwrap();
    let summary = vol.fsck_repair(0).unwrap();
    assert_eq!(
        summary.fixed,
        vec![Problem::SuperblockCopyDamaged { slot: 0 }]
    );
    assert!(summary.remaining.is_empty());
    // Both copies decode again, so the image is clean on a fresh check.
    let mut dev = vol.into_device();
    let copies = tpt_filesystem_core::superblock::copy_status(&mut dev).unwrap();
    assert_eq!(copies, [true, true]);
    assert!(check(dev).is_empty());
}

/// Zeroes the intent log header of a committed image. The log is empty after a commit, so
/// nothing is lost by this, but mount still has to report that the header was damaged.
fn damage_log_header(mut dev: MemDevice) -> MemDevice {
    use tpt_filesystem_core::block::BlockDevice;
    use tpt_filesystem_core::superblock;

    let sb = superblock::read_newest(&mut dev).unwrap();
    dev.write_at(sb.intent_log_ptr * u64::from(sb.block_size), &[0u8; 8])
        .unwrap();
    dev
}

#[test]
fn a_clean_image_reports_no_intent_log_problem() {
    assert!(!check(populated()).contains(&Problem::IntentLogDiscarded));
}

#[test]
fn a_damaged_intent_log_header_is_reported() {
    let problems = check(damage_log_header(populated()));
    assert!(
        problems.contains(&Problem::IntentLogDiscarded),
        "{problems:?}"
    );
}
