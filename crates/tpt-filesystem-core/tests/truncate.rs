// SPDX-License-Identifier: MIT OR Apache-2.0
//! Truncation through the public API: shrinking frees blocks, growing makes holes.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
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
    vol
}

#[test]
fn shrinking_frees_the_blocks_past_the_new_end() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "big", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    vol.write(file, 0, &vec![7u8; 5 * 1024], 1).unwrap();
    vol.commit().unwrap();
    // The first write also creates the extent and checksum trees, so measure from here.
    let after_write = vol.free_blocks();

    vol.truncate(file, 2048, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().size, 2048);
    assert_eq!(vol.read(file, 0, 5000).unwrap(), vec![7u8; 2048]);
    vol.commit().unwrap();
    assert_eq!(
        vol.free_blocks(),
        after_write + 3,
        "blocks 2, 3 and 4 are freed"
    );
    assert!(
        vol.free_blocks() < baseline,
        "the two kept blocks and the trees stay in use"
    );
}

#[test]
fn the_tail_of_a_partial_block_is_zeroed_for_later_growth() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "tail", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, b"abcdef", 1).unwrap();

    vol.truncate(file, 3, 2).unwrap();
    assert_eq!(vol.read(file, 0, 10).unwrap(), b"abc");

    // Growing again must not bring back the old bytes.
    vol.truncate(file, 8, 3).unwrap();
    assert_eq!(vol.read(file, 0, 10).unwrap(), b"abc\0\0\0\0\0");
}

#[test]
fn growing_an_empty_file_reads_zeros() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "hole", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.truncate(file, 4096, 1).unwrap();
    assert_eq!(vol.read(file, 0, 4096).unwrap(), vec![0u8; 4096]);
}

#[test]
fn truncating_to_zero_then_unlinking_leaks_nothing() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let file = vol
        .create(ROOT_INODE, "gone", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, &vec![1u8; 4 * 1024], 1).unwrap();
    vol.truncate(file, 0, 2).unwrap();
    vol.unlink(ROOT_INODE, "gone", 3).unwrap();
    vol.commit().unwrap();
    assert_eq!(vol.free_blocks(), baseline);
}

#[test]
fn truncation_survives_remount() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "keep", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, &vec![9u8; 3000], 1).unwrap();
    vol.truncate(file, 1500, 2).unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().size, 1500);
    assert_eq!(vol.read(file, 0, 4000).unwrap(), vec![9u8; 1500]);
}

#[test]
fn truncation_needs_write_permission() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "ro", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, b"data", 1).unwrap();
    vol.set_credentials(Credentials::new(1000, 100));
    assert_eq!(vol.truncate(file, 0, 2), Err(Error::PermissionDenied));
}
