// SPDX-License-Identifier: MIT OR Apache-2.0
//! The on-disk bytes of a fixed workload. Internal refactors must leave them unchanged, so
//! this test pins a hash of the whole device. The constant changes only when the format
//! changes on purpose, and then the superblock version is bumped as well.

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

/// 64-bit FNV-1a. Fixed, unlike the standard library's hashers, which may change between
/// releases.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[test]
fn a_fixed_workload_writes_the_same_bytes() {
    let mut dev = MemDevice::new(16 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 4096,
            uuid: [7; 16],
            dir_hash_key: [8; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();

    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let dir = vol
        .create(ROOT_INODE, "dir", FileType::Directory, 0o755, 1)
        .unwrap();
    for i in 0..40u64 {
        let name = format!("f{i}");
        let file = vol.create(dir, &name, FileType::Regular, 0o644, 2).unwrap();
        let data: Vec<u8> = (0..(i * 997 % 9000)).map(|b| (b * 7 + i) as u8).collect();
        vol.write(file, 0, &data, 3).unwrap();
    }
    let kept = vol.lookup(dir, "f3").unwrap().unwrap().inode;
    vol.write(kept, 500, b"overwrite", 4).unwrap();
    vol.unlink(dir, "f5", 5).unwrap();
    vol.snapshot("s").unwrap();
    vol.commit().unwrap();
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);

    let mut dev = vol.into_device();
    let mut bytes = vec![0; dev.size_bytes() as usize];
    dev.read_at(0, &mut bytes).unwrap();
    assert_eq!(fnv1a(&bytes), EXPECTED_HASH);
}

// Changed when snapshots began to checkpoint first and to store a copy's blocks as runs. The
// format is the same; the copy is laid out differently, and it takes fewer blocks.
const EXPECTED_HASH: u64 = 7_974_462_428_644_844_332;
