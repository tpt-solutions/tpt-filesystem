// SPDX-License-Identifier: MIT OR Apache-2.0
//! The reference-count invariant: every reachable block has exactly one reference, and the
//! reachable blocks plus the superblock and log area account for every block in use.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: u32 = 1024;
const TOTAL_BLOCKS: u64 = 2048; // 2 MiB at 1 KiB blocks
const SUPERBLOCK_BLOCKS: u64 = 8; // two 4 KiB copies at 1 KiB blocks
const LOG_BLOCKS: u64 = 16;

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK,
            uuid: [6; 16],
            dir_hash_key: [6; 16],
            creation_time: 0,
            log_blocks: LOG_BLOCKS as u32,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol
}

/// Checks the invariant on a committed volume.
fn assert_invariant(vol: &mut Volume<MemDevice>) {
    let counts = vol.reference_counts().unwrap();
    assert!(
        counts.values().all(|&n| n == 1),
        "every block is referenced exactly once: {counts:?}"
    );
    let in_use = TOTAL_BLOCKS - vol.free_blocks();
    assert_eq!(
        counts.len() as u64 + SUPERBLOCK_BLOCKS + LOG_BLOCKS,
        in_use,
        "reachable blocks plus the fixed areas are exactly the blocks in use"
    );
}

#[test]
fn an_empty_volume_satisfies_the_invariant() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    assert_invariant(&mut vol);
}

#[test]
fn a_varied_workload_with_a_snapshot_satisfies_the_invariant() {
    let mut vol = fresh_volume();
    let docs = vol
        .create(ROOT_INODE, "docs", FileType::Directory, 0o755, 0)
        .unwrap();
    let a = vol.create(docs, "a", FileType::Regular, 0o644, 0).unwrap();
    let b = vol
        .create(ROOT_INODE, "b", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(a, 0, &vec![3u8; 5000], 1).unwrap();
    vol.write(b, 0, &vec![4u8; 2100], 1).unwrap();
    vol.setxattr(a, "user.tag", b"v", 1).unwrap();
    vol.commit().unwrap();
    assert_invariant(&mut vol);

    vol.snapshot("s1").unwrap();
    vol.truncate(a, 1500, 2).unwrap();
    vol.unlink(ROOT_INODE, "b", 2).unwrap();
    vol.rename(docs, "a", ROOT_INODE, "moved", 3).unwrap();
    vol.commit().unwrap();
    assert_invariant(&mut vol);
}

#[test]
fn rewrites_and_churn_within_one_transaction_satisfy_the_invariant() {
    let mut vol = fresh_volume();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    for round in 0..8u8 {
        vol.write(f, 0, &vec![round; 3000], round as u64).unwrap();
    }
    vol.commit().unwrap();
    assert_invariant(&mut vol);

    // Create and remove files without a checkpoint in between.
    for i in 0..5u8 {
        let name = format!("t{i}");
        let ino = vol
            .create(ROOT_INODE, &name, FileType::Regular, 0o644, 1)
            .unwrap();
        vol.write(ino, 0, &vec![i; 2000], 1).unwrap();
    }
    for i in 0..5u8 {
        vol.unlink(ROOT_INODE, &format!("t{i}"), 2).unwrap();
    }
    vol.commit().unwrap();
    assert_invariant(&mut vol);
}

#[test]
fn repeated_rewrites_and_deletes_leave_no_unaccounted_blocks() {
    let mut vol = fresh_volume();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    for round in 0..6u8 {
        vol.write(f, 0, &vec![round; 4000], round as u64).unwrap();
        vol.commit().unwrap();
    }
    assert_invariant(&mut vol);

    vol.unlink(ROOT_INODE, "f", 9).unwrap();
    vol.commit().unwrap();
    assert_invariant(&mut vol);
}
