// SPDX-License-Identifier: MIT OR Apache-2.0
//! Defragmentation: files split into runs are moved into one consecutive run, with their
//! contents, sizes and free space unchanged.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;
const BLOCKS: usize = 20;

fn fresh() -> Volume<MemDevice> {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [3; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(1).unwrap();
    vol
}

fn block_of(seed: u8) -> Vec<u8> {
    (0..BLOCK).map(|i| seed.wrapping_add(i as u8)).collect()
}

/// Writes one block at a time to two files, alternating, so their blocks interleave on the
/// device and each file ends up in many runs. Returns the two inode numbers.
fn interleaved(vol: &mut Volume<MemDevice>) -> (u64, u64) {
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 2)
        .unwrap();
    let b = vol
        .create(ROOT_INODE, "b", FileType::Regular, 0o644, 2)
        .unwrap();
    for i in 0..BLOCKS {
        vol.write(a, (i * BLOCK) as u64, &block_of(i as u8), 3)
            .unwrap();
        vol.write(b, (i * BLOCK) as u64, &block_of(100 + i as u8), 3)
            .unwrap();
    }
    vol.commit().unwrap();
    (a, b)
}

fn contents(vol: &mut Volume<MemDevice>, ino: u64) -> Vec<u8> {
    let size = vol.getattr(ino).unwrap().unwrap().size as usize;
    vol.read(ino, 0, size).unwrap()
}

#[test]
fn fragmented_files_become_one_run_each() {
    let mut vol = fresh();
    // A single-write file is already one run, and must not be counted as moved.
    let c = vol
        .create(ROOT_INODE, "c", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(c, 0, &vec![7u8; 4 * BLOCK], 2).unwrap();
    let (a, b) = interleaved(&mut vol);
    let c = d(&mut vol, "c");
    assert_eq!(vol.extent_runs(c).unwrap(), 1);
    assert!(vol.extent_runs(a).unwrap() >= BLOCKS as u64 / 2);
    assert!(vol.extent_runs(b).unwrap() >= BLOCKS as u64 / 2);

    let want_a: Vec<u8> = (0..BLOCKS).flat_map(|i| block_of(i as u8)).collect();
    let want_b: Vec<u8> = (0..BLOCKS).flat_map(|i| block_of(100 + i as u8)).collect();
    let free_before = vol.free_blocks();

    let report = vol.defragment().unwrap();
    assert_eq!(report.files, 3);
    assert_eq!(report.moved, 2, "only the two split files move");
    assert_eq!(vol.extent_runs(a).unwrap(), 1);
    assert_eq!(vol.extent_runs(b).unwrap(), 1);
    assert_eq!(vol.extent_runs(c).unwrap(), 1);
    assert_eq!(contents(&mut vol, a), want_a);
    assert_eq!(contents(&mut vol, b), want_b);
    // Free space may grow: the extent tree shrinks as runs merge, and its spare nodes are
    // released at the checkpoint. It must never shrink, and fsck's block accounting checks
    // that nothing leaked.
    assert!(
        vol.free_blocks() >= free_before,
        "defragmentation lost free space: {} before, {} after",
        free_before,
        vol.free_blocks()
    );
    assert!(vol.fsck().unwrap().is_clean());

    // The moved data survives a remount, and the old blocks stay released.
    vol.commit().unwrap();
    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(contents(&mut vol, a), want_a);
    assert_eq!(contents(&mut vol, b), want_b);
    assert!(vol.scrub().is_clean());
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn a_second_run_changes_nothing() {
    let mut vol = fresh();
    interleaved(&mut vol);
    vol.defragment().unwrap();
    let report = vol.defragment().unwrap();
    assert_eq!(report.moved, 0);
    assert_eq!(report.runs_before, report.runs_after);
}

/// Looks up a root entry by name.
fn d(vol: &mut Volume<MemDevice>, name: &str) -> u64 {
    vol.lookup(ROOT_INODE, name).unwrap().unwrap().inode
}
