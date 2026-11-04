// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unlinked but held files: their data stays until the last hold is dropped.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;

fn fresh() -> Volume<MemDevice> {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [6; 16],
            dir_hash_key: [7; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(1).unwrap();
    vol
}

#[test]
fn a_held_file_stays_readable_after_its_last_name_is_removed() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &[5u8; 3 * BLOCK], 2).unwrap();
    vol.commit().unwrap();

    vol.hold(f).unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    assert!(vol.lookup(ROOT_INODE, "f").unwrap().is_none());
    assert_eq!(vol.read(f, 0, 3 * BLOCK).unwrap(), vec![5u8; 3 * BLOCK]);
    vol.write(f, 0, &[6u8; BLOCK], 4).unwrap();
    assert_eq!(vol.read(f, 0, 1).unwrap(), vec![6u8]);

    // Still held: a checkpoint keeps the data. Only the block the rewrite replaced is freed.
    vol.commit().unwrap();
    assert_eq!(vol.read(f, 0, BLOCK).unwrap(), vec![6u8; BLOCK]);
    assert_eq!(
        vol.read(f, BLOCK as u64, 2 * BLOCK).unwrap(),
        vec![5u8; 2 * BLOCK]
    );
}

#[test]
fn the_last_unhold_releases_the_file_and_its_blocks() {
    let mut vol = fresh();
    let baseline = vol.free_blocks();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &[5u8; 4 * BLOCK], 2).unwrap();
    vol.commit().unwrap();

    vol.hold(f).unwrap();
    vol.hold(f).unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    vol.unhold(f).unwrap();
    // One hold is still open, so the file is still there.
    assert!(vol.getattr(f).unwrap().is_some());
    vol.unhold(f).unwrap();
    assert!(
        vol.getattr(f).unwrap().is_none(),
        "released with the last hold"
    );
    vol.commit().unwrap();
    assert_eq!(vol.free_blocks(), baseline, "its blocks are back");
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn an_unheld_file_is_released_at_unlink_as_before() {
    let mut vol = fresh();
    let baseline = vol.free_blocks();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &[5u8; 2 * BLOCK], 2).unwrap();
    vol.commit().unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    assert!(vol.getattr(f).unwrap().is_none());
    vol.commit().unwrap();
    assert_eq!(vol.free_blocks(), baseline);
}

#[test]
fn an_orphan_cannot_be_linked_back_into_the_tree() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.hold(f).unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    assert_eq!(vol.link(ROOT_INODE, "again", f, 4), Err(Error::NotFound));
    vol.unhold(f).unwrap();
}

#[test]
fn holding_a_missing_inode_fails() {
    let mut vol = fresh();
    assert_eq!(vol.hold(999), Err(Error::NotFound));
}

#[test]
fn a_renamed_over_held_file_stays_readable_until_released() {
    let mut vol = fresh();
    let victim = vol
        .create(ROOT_INODE, "victim", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(victim, 0, b"old data", 2).unwrap();
    let src = vol
        .create(ROOT_INODE, "src", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(src, 0, b"new", 2).unwrap();
    vol.commit().unwrap();

    vol.hold(victim).unwrap();
    vol.rename(ROOT_INODE, "src", ROOT_INODE, "victim", 3)
        .unwrap();
    assert_eq!(vol.read(victim, 0, 8).unwrap(), b"old data");
    vol.unhold(victim).unwrap();
    assert!(vol.getattr(victim).unwrap().is_none());
    vol.commit().unwrap();
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn an_orphan_survives_a_crash_and_is_released_at_mount() {
    let mut vol = fresh();
    let baseline = vol.free_blocks();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &[5u8; 4 * BLOCK], 2).unwrap();
    vol.commit().unwrap();

    // Unlinked while held, then the image is checkpointed and the process dies with the hold.
    vol.hold(f).unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    vol.commit().unwrap();
    let dev = vol.into_device();

    let mut vol = Volume::open(dev).unwrap();
    assert!(
        vol.fsck().unwrap().is_clean(),
        "a recorded orphan is pending, not damage"
    );
    assert!(
        vol.getattr(f).unwrap().is_some(),
        "inspection releases nothing"
    );

    assert_eq!(vol.recover_orphans().unwrap(), 1);
    assert!(vol.getattr(f).unwrap().is_none());
    assert_eq!(vol.free_blocks(), baseline, "its blocks are back");
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn a_released_orphan_leaves_no_record_behind() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &[5u8; BLOCK], 2).unwrap();
    vol.commit().unwrap();

    vol.hold(f).unwrap();
    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    vol.commit().unwrap();
    vol.unhold(f).unwrap();
    vol.commit().unwrap();
    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(
        vol.recover_orphans().unwrap(),
        0,
        "nothing was left to release"
    );
    assert!(vol.fsck().unwrap().is_clean());
}
