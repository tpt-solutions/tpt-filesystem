// SPDX-License-Identifier: MIT OR Apache-2.0
//! `Volume::abort` discards changes made since the last sync, and `Volume::resolve_path`
//! finds inodes by path.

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
            uuid: [9; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(1).unwrap();
    vol.commit().unwrap();
    vol
}

#[test]
fn changes_after_the_last_sync_are_discarded() {
    let mut vol = fresh();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(a, 0, &[1u8; 2 * BLOCK], 2).unwrap();
    vol.sync().unwrap();

    // Unsynced: a new file, a rewrite of "a", and a removal.
    let b = vol
        .create(ROOT_INODE, "b", FileType::Regular, 0o644, 3)
        .unwrap();
    vol.write(b, 0, &[2u8; BLOCK], 3).unwrap();
    vol.write(a, 0, &[9u8; BLOCK], 3).unwrap();
    vol.create(ROOT_INODE, "c", FileType::Directory, 0o755, 3)
        .unwrap();

    let mut vol = vol.abort().unwrap();
    assert!(vol.lookup(ROOT_INODE, "b").unwrap().is_none());
    assert!(vol.lookup(ROOT_INODE, "c").unwrap().is_none());
    let a = vol.lookup(ROOT_INODE, "a").unwrap().unwrap().inode;
    assert_eq!(vol.read(a, 0, 2 * BLOCK).unwrap(), vec![1u8; 2 * BLOCK]);
    assert!(vol.fsck().unwrap().problems.is_empty());
}

#[test]
fn a_checkpoint_is_kept_by_abort() {
    let mut vol = fresh();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(a, 0, &[4u8; BLOCK], 2).unwrap();
    vol.commit().unwrap();
    vol.write(a, 0, &[5u8; BLOCK], 3).unwrap();

    let mut vol = vol.abort().unwrap();
    let a = vol.lookup(ROOT_INODE, "a").unwrap().unwrap().inode;
    assert_eq!(vol.read(a, 0, BLOCK).unwrap(), vec![4u8; BLOCK]);
}

#[test]
fn abort_returns_every_unsynced_block_to_free_space() {
    let mut vol = fresh();
    vol.sync().unwrap();
    let before = vol.free_blocks();
    let x = vol
        .create(ROOT_INODE, "x", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(x, 0, &[3u8; 4 * BLOCK], 2).unwrap();

    let mut vol = vol.abort().unwrap();
    assert_eq!(vol.free_blocks(), before);
    assert!(vol.fsck().unwrap().problems.is_empty());
}

#[test]
fn abort_is_refused_while_a_file_is_held() {
    let mut vol = fresh();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.hold(a).unwrap();
    assert_eq!(vol.abort().err(), Some(Error::InvalidArgument));
}

#[test]
fn resolve_path_finds_nested_entries() {
    let mut vol = fresh();
    let dir = vol
        .create(ROOT_INODE, "dir", FileType::Directory, 0o755, 2)
        .unwrap();
    let file = vol
        .create(dir, "file", FileType::Regular, 0o644, 2)
        .unwrap();
    assert_eq!(
        vol.resolve_path("").unwrap(),
        Some((ROOT_INODE, FileType::Directory))
    );
    assert_eq!(
        vol.resolve_path("/").unwrap(),
        Some((ROOT_INODE, FileType::Directory))
    );
    assert_eq!(
        vol.resolve_path("/dir/file").unwrap(),
        Some((file, FileType::Regular))
    );
    assert_eq!(
        vol.resolve_path("dir//file/").unwrap(),
        Some((file, FileType::Regular))
    );
    assert_eq!(vol.resolve_path("/dir/missing").unwrap(), None);
    // A regular file is not a directory, so nothing lies beneath it.
    assert_eq!(vol.resolve_path("/dir/file/deeper").unwrap(), None);
}
