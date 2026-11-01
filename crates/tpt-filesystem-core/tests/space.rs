// SPDX-License-Identifier: MIT OR Apache-2.0
//! Writes that outrun free space: copy-on-write garbage is reclaimed by a checkpoint inside the
//! write, and a write that cannot finish reports the bytes it did write.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;

fn fresh(size: usize) -> Volume<MemDevice> {
    let mut dev = MemDevice::new(size);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [0x5; 16],
            dir_hash_key: [0x5; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.commit().unwrap();
    vol
}

#[test]
fn repeated_overwrites_larger_than_the_free_space_succeed() {
    let mut vol = fresh(1 << 20);
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    let mut last = Vec::new();
    for round in 0..6u8 {
        // 300 KiB per round, so each round supersedes the last. Several rounds would not fit
        // without a checkpoint inside the write.
        last = vec![round.wrapping_add(1); 300 * BLOCK];
        assert_eq!(vol.write(f, 0, &last, round as u64).unwrap(), last.len());
    }
    vol.commit().unwrap();
    assert_eq!(vol.read(f, 0, last.len()).unwrap(), last);
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn a_write_that_runs_out_of_space_reports_the_bytes_it_wrote() {
    let mut vol = fresh(1 << 20);
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    // More than the device holds: the write stops short, and what it wrote is readable.
    let big = vec![0xA5u8; 2 << 20];
    let written = vol.write(f, 0, &big, 1).unwrap();
    assert!(written > 0 && written < big.len(), "wrote {written}");
    vol.commit().unwrap();
    assert_eq!(vol.read(f, 0, written).unwrap(), big[..written].to_vec());
    assert_eq!(vol.getattr(f).unwrap().unwrap().size, written as u64);
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn a_write_with_no_room_at_all_fails() {
    let mut vol = fresh(1 << 20);
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    let fill = vol.write(f, 0, &vec![1u8; 2 << 20], 1).unwrap();
    assert!(fill < 2 << 20);
    // Only the reserve is left, so a new file cannot take a large write: it fails or stops short.
    let want = 64 * BLOCK;
    match vol.create(ROOT_INODE, "g", FileType::Regular, 0o644, 2) {
        Err(error) => assert_eq!(error, Error::NoSpace),
        Ok(g) => match vol.write(g, 0, &vec![2u8; want], 2) {
            Err(error) => assert_eq!(error, Error::NoSpace),
            Ok(written) => assert!(written < want, "wrote {written}"),
        },
    }
    vol.commit().unwrap();
    assert!(vol.fsck().unwrap().is_clean());
}
