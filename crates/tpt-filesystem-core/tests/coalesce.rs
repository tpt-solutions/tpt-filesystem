// SPDX-License-Identifier: MIT OR Apache-2.0
//! Extent coalescing: consecutive file blocks share one extent item, and the item count
//! reflects the file's layout. Content must be right whatever the layout.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::btree::{self, Key};
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::{BlockStore, tree_id};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;

fn fresh() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(4 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [0xC; 16],
            dir_hash_key: [0xC; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol
}

/// Counts the extent items of subvolume 1 in the committed state.
fn extent_items(vol: Volume<MemDevice>) -> usize {
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    let tree = store.get_tree(tree_id::EXTENT, 1).unwrap();
    btree::range(&mut store, &tree, 0, Key::MAX).unwrap().len()
}

fn pattern(blocks: usize, seed: u8) -> Vec<u8> {
    (0..blocks * BLOCK)
        .map(|i| (i as u8).wrapping_mul(7).wrapping_add(seed))
        .collect()
}

#[test]
fn a_sequential_write_is_one_extent() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &pattern(20, 1), 0).unwrap();
    vol.commit().unwrap();
    assert_eq!(extent_items(vol), 1, "20 consecutive blocks coalesce");
}

#[test]
fn rewriting_a_middle_block_splits_its_run_and_keeps_the_content() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    let mut want = pattern(20, 1);
    vol.write(f, 0, &want, 0).unwrap();
    vol.commit().unwrap();

    let patch = pattern(1, 9);
    vol.write(f, 5 * BLOCK as u64, &patch, 1).unwrap();
    want[5 * BLOCK..6 * BLOCK].copy_from_slice(&patch);
    assert_eq!(vol.read(f, 0, want.len()).unwrap(), want);
    vol.commit().unwrap();

    assert_eq!(
        vol.read(f, 0, want.len()).unwrap(),
        want,
        "after checkpoint"
    );
    assert_eq!(extent_items(vol), 3, "before, the new block, and after");
}

#[test]
fn truncating_inside_a_run_keeps_the_head() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    let want = pattern(10, 3);
    vol.write(f, 0, &want, 0).unwrap();
    vol.commit().unwrap();
    let free_before = vol.free_blocks();

    vol.truncate(f, 4 * BLOCK as u64 + 10, 1).unwrap();
    vol.commit().unwrap();
    assert_eq!(
        vol.read(f, 0, 10 * BLOCK).unwrap(),
        want[..4 * BLOCK + 10].to_vec()
    );
    assert!(
        vol.free_blocks() > free_before,
        "the tail blocks are released"
    );
    assert_eq!(vol.getattr(f).unwrap().unwrap().blocks, 5);
    // The head of the run, and the rewritten partial block, which is a new block.
    assert_eq!(extent_items(vol), 2);
}

#[test]
fn snapshots_and_repair_handle_multi_block_runs() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    let want = pattern(8, 5);
    vol.write(f, 0, &want, 0).unwrap();
    let snap = vol.snapshot("s").unwrap();
    vol.commit().unwrap();

    // Both the source and the copy keep the file as one run.
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    for subvol in [1, snap] {
        let tree = store.get_tree(tree_id::EXTENT, subvol).unwrap();
        assert_eq!(
            btree::range(&mut store, &tree, 0, Key::MAX).unwrap().len(),
            1
        );
    }

    // Damage block 3 of the source on the device, then repair it from the snapshot.
    let physical = tpt_filesystem_core::extent::lookup(&mut store, 1, f, FileBlock::new(3))
        .unwrap()
        .unwrap()
        .physical
        .get();
    store.commit().unwrap();
    let mut dev = store.into_device();
    tpt_filesystem_core::block::BlockDevice::write_at(
        &mut dev,
        physical * BLOCK as u64 + 1,
        &[0xEE],
    )
    .unwrap();

    let mut vol = Volume::open(dev).unwrap();
    let report = vol.repair_from_snapshots().unwrap();
    assert_eq!(report.repaired, vec![(f, 3)]);
    assert!(report.unrepairable.is_empty());
    assert_eq!(vol.read(f, 0, want.len()).unwrap(), want);
}
