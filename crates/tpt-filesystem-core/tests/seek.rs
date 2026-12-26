// SPDX-License-Identifier: MIT OR Apache-2.0
//! `SEEK_DATA` and `SEEK_HOLE` through the public API, on files with holes.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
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

/// A 4096-byte file: data in block 0, a hole in blocks 1 and 2, data in block 3.
fn holey_file(vol: &mut Volume<MemDevice>) -> u64 {
    let ino = vol
        .create(ROOT_INODE, "holey", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(ino, 0, &[1u8; 1024], 0).unwrap();
    vol.write(ino, 3072, &[2u8; 1024], 0).unwrap();
    ino
}

#[test]
fn seek_data_skips_holes() {
    let mut vol = fresh_volume();
    let ino = holey_file(&mut vol);
    assert_eq!(vol.seek_data(ino, 0).unwrap(), Some(0));
    assert_eq!(vol.seek_data(ino, 1).unwrap(), Some(1));
    assert_eq!(
        vol.seek_data(ino, 1024).unwrap(),
        Some(3072),
        "skips the hole"
    );
    assert_eq!(
        vol.seek_data(ino, 3500).unwrap(),
        Some(3500),
        "inside data stays put"
    );
    assert_eq!(
        vol.seek_data(ino, 4096).unwrap(),
        None,
        "at the end: no data"
    );
}

#[test]
fn seek_hole_finds_the_hole_or_the_end() {
    let mut vol = fresh_volume();
    let ino = holey_file(&mut vol);
    assert_eq!(vol.seek_hole(ino, 0).unwrap(), Some(1024));
    assert_eq!(vol.seek_hole(ino, 1024).unwrap(), Some(1024));
    assert_eq!(
        vol.seek_hole(ino, 2000).unwrap(),
        Some(2000),
        "inside a hole stays put"
    );
    assert_eq!(
        vol.seek_hole(ino, 3072).unwrap(),
        Some(4096),
        "no hole before the end"
    );
    assert_eq!(
        vol.seek_hole(ino, 4096).unwrap(),
        None,
        "at the end: nothing to seek to"
    );
}

#[test]
fn a_file_with_no_data_is_all_hole() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "empty", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.truncate(ino, 8192, 0).unwrap();
    assert_eq!(vol.seek_data(ino, 0).unwrap(), None);
    assert_eq!(vol.seek_hole(ino, 0).unwrap(), Some(0));
    assert_eq!(vol.seek_hole(ino, 5000).unwrap(), Some(5000));
}

#[test]
fn seeks_on_directories_are_refused() {
    let mut vol = fresh_volume();
    assert!(vol.seek_data(ROOT_INODE, 0).is_err());
    assert!(vol.seek_hole(ROOT_INODE, 0).is_err());
}
