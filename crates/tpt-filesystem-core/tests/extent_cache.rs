// SPDX-License-Identifier: MIT OR Apache-2.0
//! The extent lookup cache: repeated reads hit it, and no change is ever read back stale.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;
const BLOCKS: usize = 16;

fn fresh_with_file() -> (Volume<MemDevice>, u64) {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [4; 16],
            dir_hash_key: [5; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(1).unwrap();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 2)
        .unwrap();
    vol.write(f, 0, &vec![1u8; BLOCKS * BLOCK], 3).unwrap();
    vol.commit().unwrap();
    (vol, f)
}

#[test]
fn a_second_read_is_served_from_the_cache() {
    let (mut vol, f) = fresh_with_file();
    let want = vec![1u8; BLOCKS * BLOCK];
    assert_eq!(vol.read(f, 0, BLOCKS * BLOCK).unwrap(), want);
    let (hits_before, _) = vol.extent_cache_stats();

    assert_eq!(vol.read(f, 0, BLOCKS * BLOCK).unwrap(), want);
    let (hits_after, _) = vol.extent_cache_stats();
    assert!(
        hits_after - hits_before >= BLOCKS as u64,
        "a repeated read of {BLOCKS} blocks hit the cache {} times",
        hits_after - hits_before
    );
}

#[test]
fn a_rewrite_is_never_read_back_stale() {
    let (mut vol, f) = fresh_with_file();
    assert_eq!(
        vol.read(f, 0, BLOCKS * BLOCK).unwrap(),
        vec![1u8; BLOCKS * BLOCK]
    );

    // Rewrite one block, so its mapping changes, then read it back through the cache.
    vol.write(f, 3 * BLOCK as u64, &[9u8; BLOCK], 4).unwrap();
    let read = vol.read(f, 0, BLOCKS * BLOCK).unwrap();
    assert_eq!(&read[3 * BLOCK..4 * BLOCK], &[9u8; BLOCK][..]);
    assert_eq!(&read[..3 * BLOCK], &vec![1u8; 3 * BLOCK][..]);
}

#[test]
fn a_truncate_is_never_read_back_stale() {
    let (mut vol, f) = fresh_with_file();
    assert_eq!(
        vol.read(f, 0, BLOCKS * BLOCK).unwrap().len(),
        BLOCKS * BLOCK
    );

    vol.truncate(f, 2 * BLOCK as u64, 5).unwrap();
    // Blocks past the new end are no longer mapped, so reads stop at the new size.
    assert_eq!(
        vol.read(f, 0, BLOCKS * BLOCK).unwrap(),
        vec![1u8; 2 * BLOCK]
    );
}

#[test]
fn data_read_after_a_remount_matches_what_was_written() {
    let (mut vol, f) = fresh_with_file();
    vol.read(f, 0, BLOCKS * BLOCK).unwrap();
    vol.commit().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(
        vol.read(f, 0, BLOCKS * BLOCK).unwrap(),
        vec![1u8; BLOCKS * BLOCK]
    );
    assert!(vol.fsck().unwrap().is_clean());
}
