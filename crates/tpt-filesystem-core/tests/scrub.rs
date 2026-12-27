// SPDX-License-Identifier: MIT OR Apache-2.0
//! Scrub through the public API: clean images verify, damaged data blocks are reported.

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::extent;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const PAYLOAD: usize = 20_000; // 20 blocks at 1 KiB

fn populated_image() -> MemDevice {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [6; 16],
            dir_hash_key: [7; 16],
            creation_time: 0,
            log_blocks: 16,
        },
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

/// Physical block of logical block `index` of the file `name`.
fn physical_block(dev: MemDevice, name: &str, index: u64) -> u64 {
    let mut vol = Volume::open(dev).unwrap();
    let ino = vol.lookup(ROOT_INODE, name).unwrap().unwrap().inode;
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    extent::lookup(&mut store, 1, ino, FileBlock::new(index))
        .unwrap()
        .expect("block is mapped")
        .physical
        .get()
}

fn flip_byte(dev: &mut MemDevice, offset: u64) {
    let mut byte = [0u8; 1];
    dev.read_at(offset, &mut byte).unwrap();
    byte[0] ^= 0x80;
    dev.write_at(offset, &byte).unwrap();
}

#[test]
fn clean_image_scrubs_clean_and_counts_every_block() {
    let mut vol = Volume::open(populated_image()).unwrap();
    let report = vol.scrub();
    assert!(report.is_clean(), "{:?}", report.errors);
    assert_eq!(report.data_blocks, 20);
    assert!(report.metadata_nodes >= 3, "{report:?}");
}

#[test]
fn damaged_data_blocks_are_reported_and_the_scrub_continues() {
    let dev = populated_image();
    let first = physical_block(dev.clone(), "data", 0);
    let last = physical_block(dev.clone(), "data", 19);

    let mut dev = dev;
    flip_byte(&mut dev, first * u64::from(BLOCK_SIZE) + 3);
    flip_byte(&mut dev, last * u64::from(BLOCK_SIZE) + 3);

    let mut vol = Volume::open(dev).unwrap();
    let report = vol.scrub();
    let mut blocks: Vec<u64> = report.errors.iter().map(|e| e.block).collect();
    blocks.sort();
    let mut expected = vec![first, last];
    expected.sort();
    assert_eq!(blocks, expected);
    assert!(
        report
            .errors
            .iter()
            .all(|e| e.kind == Error::ChecksumMismatch)
    );
    // Every mapped block is still visited, damaged or not.
    assert_eq!(report.data_blocks, 20);
}
