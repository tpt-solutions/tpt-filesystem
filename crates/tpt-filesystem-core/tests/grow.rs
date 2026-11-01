// SPDX-License-Identifier: MIT OR Apache-2.0
//! Online grow: a filesystem can take more blocks once its device is larger, and the new space
//! is usable and durable after a commit.

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;
const SMALL: usize = 1 << 20;
const LARGE: usize = 4 << 20;

/// A committed 1 MiB filesystem with one file, copied onto a 4 MiB device.
fn larger_device() -> MemDevice {
    let mut small = MemDevice::new(SMALL);
    format(
        &mut small,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [0x6; 16],
            dir_hash_key: [0x6; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(small).unwrap();
    vol.create_root(0).unwrap();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &[5u8; 3000], 0).unwrap();
    vol.commit().unwrap();

    let mut old = vol.into_device();
    let mut bytes = vec![0u8; SMALL];
    old.read_at(0, &mut bytes).unwrap();
    let mut large = MemDevice::new(LARGE);
    large.write_at(0, &bytes).unwrap();
    large
}

#[test]
fn grown_space_is_free_usable_and_durable() {
    let mut vol = Volume::open(larger_device()).unwrap();
    assert_eq!(vol.total_blocks(), (SMALL / BLOCK) as u64);
    let before = vol.free_blocks();

    vol.grow((LARGE / BLOCK) as u64).unwrap();
    assert_eq!(vol.total_blocks(), (LARGE / BLOCK) as u64);
    assert_eq!(vol.free_blocks(), before + ((LARGE - SMALL) / BLOCK) as u64);
    vol.commit().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.total_blocks(), (LARGE / BLOCK) as u64);
    assert!(vol.fsck().unwrap().is_clean());

    // The new space takes data: a file longer than the old device.
    let big = vol
        .create(ROOT_INODE, "big", FileType::Regular, 0o644, 1)
        .unwrap();
    let payload = vec![7u8; SMALL];
    vol.write(big, 0, &payload, 1).unwrap();
    vol.commit().unwrap();
    assert_eq!(vol.read(big, 0, SMALL).unwrap(), payload);
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);
}

#[test]
fn growing_beyond_the_device_or_shrinking_is_refused() {
    let mut vol = Volume::open(larger_device()).unwrap();
    assert_eq!(
        vol.grow((LARGE / BLOCK) as u64 + 1),
        Err(Error::DeviceTooSmall)
    );
    assert_eq!(vol.grow(100), Err(Error::Unsupported));
    // Growing to the current size changes nothing.
    let total = vol.total_blocks();
    vol.grow(total).unwrap();
    assert_eq!(vol.total_blocks(), total);
}
