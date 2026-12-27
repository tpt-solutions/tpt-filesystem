// SPDX-License-Identifier: MIT OR Apache-2.0
//! A volume formatted with SHA-256 checksums, end to end.
#![cfg(feature = "sha256")]

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::checksum::ChecksumAlgorithm;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::extent;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format_with_checksum};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::superblock::read_newest;
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const PAYLOAD: usize = 5000;

fn sha_image() -> MemDevice {
    let mut dev = MemDevice::new(1 << 20);
    format_with_checksum(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [9; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 16,
        },
        ChecksumAlgorithm::Sha256,
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let file = vol
        .create(ROOT_INODE, "data", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, &[0x3C; PAYLOAD], 0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

fn flip_byte(dev: &mut MemDevice, offset: u64) {
    let mut byte = [0u8; 1];
    dev.read_at(offset, &mut byte).unwrap();
    byte[0] ^= 0x01;
    dev.write_at(offset, &byte).unwrap();
}

/// Physical block of logical block 0 of the file "data".
fn first_data_block(dev: MemDevice) -> u64 {
    let mut vol = Volume::open(dev).unwrap();
    let ino = vol.lookup(ROOT_INODE, "data").unwrap().unwrap().inode;
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    extent::lookup(&mut store, 1, ino, FileBlock::new(0))
        .unwrap()
        .expect("block is mapped")
        .physical
        .get()
}

#[test]
fn sha_volume_survives_remount_and_replay() {
    let mut vol = Volume::open(sha_image()).unwrap();
    let file = vol.lookup(ROOT_INODE, "data").unwrap().unwrap().inode;
    let second = vol
        .create(ROOT_INODE, "more", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.write(second, 0, &[0x99; 2000], 1).unwrap();
    // sync, not commit: the second file must come back by log replay.
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.read(file, 0, PAYLOAD).unwrap(), vec![0x3C; PAYLOAD]);
    let more = vol.lookup(ROOT_INODE, "more").unwrap().unwrap().inode;
    assert_eq!(vol.read(more, 0, 2000).unwrap(), vec![0x99; 2000]);
    assert!(vol.scrub().is_clean());
}

#[test]
fn superblock_records_the_sha_algorithm() {
    let mut dev = sha_image();
    assert_eq!(
        read_newest(&mut dev).unwrap().checksum_algorithm,
        ChecksumAlgorithm::Sha256
    );
    let store = BlockStore::open(dev).unwrap();
    assert_eq!(
        store.superblock().checksum_algorithm,
        ChecksumAlgorithm::Sha256
    );
}

#[test]
fn damaged_data_block_is_detected_on_read_and_scrub() {
    let dev = sha_image();
    let physical = first_data_block(dev.clone());
    let mut dev = dev;
    flip_byte(&mut dev, physical * u64::from(BLOCK_SIZE) + 40);

    let mut vol = Volume::open(dev).unwrap();
    let file = vol.lookup(ROOT_INODE, "data").unwrap().unwrap().inode;
    assert_eq!(vol.read(file, 0, PAYLOAD), Err(Error::ChecksumMismatch));

    let report = vol.scrub();
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].block, physical);
    assert_eq!(report.errors[0].kind, Error::ChecksumMismatch);
}

#[test]
fn damaged_tree_node_fails_mount() {
    let mut dev = sha_image();
    let root = read_newest(&mut dev).unwrap().root_tree_ptr;
    flip_byte(&mut dev, root * u64::from(BLOCK_SIZE) + 100);
    assert!(BlockStore::open(dev).is_err());
}
