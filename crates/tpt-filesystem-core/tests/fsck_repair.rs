// SPDX-License-Identifier: MIT OR Apache-2.0
//! The repair pass: each damage it can fix is fixed, the result checks clean, and a clean
//! volume is left alone.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::btree::{self, Key};
use tpt_filesystem_core::directory::{self, DirEntry};
use tpt_filesystem_core::fsck::Problem;
use tpt_filesystem_core::inode::{self, FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::{BlockStore, tree_id};
use tpt_filesystem_core::volume::Volume;

fn populated() -> MemDevice {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [0xF; 16],
            dir_hash_key: [0xF; 16],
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
    vol.write(a, 0, &vec![4u8; 2500], 0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

/// Repairs `store`'s volume, commits, and returns the summary and the device.
fn repair(
    mut store: BlockStore<MemDevice>,
) -> (tpt_filesystem_core::fsck::RepairSummary, MemDevice) {
    let summary = tpt_filesystem_core::fsck::repair(&mut store, 9).unwrap();
    store.commit().unwrap();
    (summary, store.into_device())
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
fn a_clean_volume_is_left_alone() {
    let (summary, dev) = repair(BlockStore::open(populated()).unwrap());
    assert!(summary.fixed.is_empty());
    assert!(summary.remaining.is_empty());
    assert!(Volume::open(dev).unwrap().fsck().unwrap().is_clean());
}

#[test]
fn a_dangling_entry_is_removed() {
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
    let (summary, dev) = repair(store);
    assert!(
        summary
            .fixed
            .iter()
            .any(|p| matches!(p, Problem::DanglingEntry { .. }))
    );
    assert!(summary.remaining.is_empty());
    let mut vol = Volume::open(dev).unwrap();
    assert!(vol.lookup(ROOT_INODE, "ghost").unwrap().is_none());
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn an_orphan_is_linked_into_lost_and_found_with_its_data() {
    let mut store = BlockStore::open(populated()).unwrap();
    let docs = directory::lookup(&mut store, 1, ROOT_INODE, "docs")
        .unwrap()
        .unwrap()
        .inode;
    let a = file_a(&mut store);
    directory::remove(&mut store, 1, docs, "a").unwrap();
    store.commit().unwrap();

    let (summary, dev) = repair(store);
    assert!(summary.remaining.is_empty(), "{:?}", summary.remaining);
    assert!(summary.fixed.contains(&Problem::OrphanInode {
        subvolume: 1,
        inode: a
    }));

    let mut vol = Volume::open(dev).unwrap();
    let lost = vol.lookup(ROOT_INODE, "lost+found").unwrap().unwrap().inode;
    let name = format!("inode-{a}");
    let found = vol.lookup(lost, &name).unwrap().unwrap().inode;
    assert_eq!(found, a);
    assert_eq!(vol.read(a, 0, 2500).unwrap(), vec![4u8; 2500]);
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn wrong_link_and_block_counts_are_corrected() {
    let mut store = BlockStore::open(populated()).unwrap();
    let a = file_a(&mut store);
    let mut node = inode::get(&mut store, 1, a).unwrap().unwrap();
    node.nlink = 7;
    node.blocks = 99;
    inode::put(&mut store, 1, &node).unwrap();
    store.commit().unwrap();

    let (summary, dev) = repair(store);
    assert!(summary.remaining.is_empty(), "{:?}", summary.remaining);
    assert!(
        summary
            .fixed
            .iter()
            .any(|p| matches!(p, Problem::LinkCount { .. }))
    );
    assert!(
        summary
            .fixed
            .iter()
            .any(|p| matches!(p, Problem::BlockCount { .. }))
    );
    assert!(Volume::open(dev).unwrap().fsck().unwrap().is_clean());
}

#[test]
fn a_stale_checksum_is_removed() {
    let mut store = BlockStore::open(populated()).unwrap();
    let free = store.allocator().extents().next().unwrap().0;
    let mut tree = store.get_tree(tree_id::CHECKSUM, 0).unwrap();
    btree::insert(&mut store, &mut tree, Key::from(free), &[0u8; 4]).unwrap();
    store.put_tree(tree_id::CHECKSUM, 0, &tree).unwrap();
    store.commit().unwrap();

    let (summary, dev) = repair(store);
    assert!(
        summary
            .fixed
            .contains(&Problem::StaleChecksum { block: free })
    );
    assert!(summary.remaining.is_empty());
    assert!(Volume::open(dev).unwrap().fsck().unwrap().is_clean());
}

#[test]
fn a_missing_checksum_is_reported_not_invented() {
    let mut store = BlockStore::open(populated()).unwrap();
    let a = file_a(&mut store);
    let block = tpt_filesystem_core::extent::lookup(&mut store, 1, a, FileBlock::new(0))
        .unwrap()
        .unwrap()
        .physical
        .get();
    let mut tree = store.get_tree(tree_id::CHECKSUM, 0).unwrap();
    btree::delete(&mut store, &mut tree, Key::from(block)).unwrap();
    store.put_tree(tree_id::CHECKSUM, 0, &tree).unwrap();
    store.commit().unwrap();

    let (summary, _) = repair(store);
    assert!(
        summary
            .remaining
            .contains(&Problem::MissingChecksum { block })
    );
}
