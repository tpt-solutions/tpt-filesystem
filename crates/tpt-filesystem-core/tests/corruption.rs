// SPDX-License-Identifier: MIT OR Apache-2.0
//! Damaged images must fail cleanly: an error is fine, a panic is not.

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::extent;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::superblock::{SUPERBLOCK_COPIES, read_newest};
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const IMAGE_BYTES: usize = 256 * 1024;

fn populated_image() -> MemDevice {
    let mut dev = MemDevice::new(IMAGE_BYTES);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [4; 16],
            dir_hash_key: [5; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let file = vol
        .create(ROOT_INODE, "file", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, &[0x5A; 3000], 0).unwrap();
    for i in 0..10 {
        vol.create(ROOT_INODE, &format!("n{i}"), FileType::Regular, 0o644, 0)
            .unwrap();
    }
    vol.commit().unwrap();
    vol.into_device()
}

/// Mounts `dev` and reads everything reachable from the root. Errors are returned, not
/// unwrapped: a corrupt image may fail at any step.
fn exercise(dev: MemDevice) -> Result<(), Error> {
    let mut vol = Volume::open(dev)?;
    for entry in vol.readdir(ROOT_INODE)? {
        let size = vol.getattr(entry.inode)?.ok_or(Error::NotFound)?.size;
        vol.read(entry.inode, 0, size as usize)?;
    }
    Ok(())
}

fn flip_byte(dev: &mut MemDevice, offset: u64) {
    let mut byte = [0u8; 1];
    dev.read_at(offset, &mut byte).unwrap();
    byte[0] ^= 0xA5;
    dev.write_at(offset, &byte).unwrap();
}

#[test]
fn intact_image_mounts_and_reads() {
    exercise(populated_image()).unwrap();
}

#[test]
fn one_damaged_superblock_copy_is_tolerated() {
    for slot in 0..SUPERBLOCK_COPIES as u64 {
        let mut dev = populated_image();
        flip_byte(&mut dev, slot * 4096 + 100);
        exercise(dev).unwrap_or_else(|e| panic!("copy {slot} damaged: {e}"));
    }
}

#[test]
fn both_superblock_copies_damaged_is_reported() {
    let mut dev = populated_image();
    for slot in 0..SUPERBLOCK_COPIES as u64 {
        flip_byte(&mut dev, slot * 4096 + 100);
    }
    assert_eq!(exercise(dev), Err(Error::NoValidSuperblock));
}

#[test]
fn damaged_root_tree_node_fails_mount() {
    let mut dev = populated_image();
    let root = read_newest(&mut dev).unwrap().root_tree_ptr;
    assert_ne!(root, 0);
    flip_byte(&mut dev, root * u64::from(BLOCK_SIZE) + 100);
    assert!(BlockStore::open(dev).is_err());
}

#[test]
fn truncated_device_fails_mount() {
    assert!(exercise(MemDevice::new(3000)).is_err());
}

#[test]
fn file_data_corruption_is_detected_on_read() {
    // Mounting succeeds, since data is verified on read rather than at mount. The read
    // fails instead of returning altered bytes.
    let mut vol = Volume::open(populated_image()).unwrap();
    let file_ino = vol.lookup(ROOT_INODE, "file").unwrap().unwrap().inode;
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    let physical = extent::lookup(&mut store, 1, file_ino, FileBlock::new(0))
        .unwrap()
        .expect("file has data")
        .physical
        .get();
    let mut dev = store.into_device();
    flip_byte(&mut dev, physical * u64::from(BLOCK_SIZE) + 10);

    let mut vol = Volume::open(dev).unwrap();
    assert_eq!(vol.read(file_ino, 0, 3000), Err(Error::ChecksumMismatch));
}

#[test]
fn single_byte_flips_never_panic() {
    let image = populated_image();
    let mut offsets: Vec<u64> = (0..IMAGE_BYTES as u64).step_by(1021).collect();
    offsets.extend((0..16 * 1024u64).step_by(7));
    for offset in offsets {
        let mut dev = image.clone();
        flip_byte(&mut dev, offset);
        let _ = exercise(dev);
    }
}
