// SPDX-License-Identifier: MIT OR Apache-2.0
//! Fsck checks owner-quota counters, and repair fixes them.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::fsck::Problem;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::quota::{self, Owner};
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

const NOW: u64 = 9;

fn populated() -> MemDevice {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: 1024,
            uuid: [7; 16],
            dir_hash_key: [1; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(NOW).unwrap();
    vol.set_mode(ROOT_INODE, 0o777, NOW).unwrap();
    vol.set_credentials(Credentials::new(1000, 100));
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, NOW)
        .unwrap();
    vol.write(f, 0, &[1; 3 * 1024], NOW).unwrap();
    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::User(1000), Some(10), Some(5))
        .unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

/// Overwrites the stored usage of the owner quota of user 1000 on the default subvolume.
fn corrupt(dev: MemDevice, blocks: u64, inodes: u64) -> MemDevice {
    let mut store = BlockStore::open(dev).unwrap();
    let mut quota = quota::get_owner(&mut store, 1, Owner::User(1000))
        .unwrap()
        .unwrap();
    quota.used_blocks = blocks;
    quota.used_inodes = inodes;
    quota::put_owner(&mut store, 1, Owner::User(1000), &quota).unwrap();
    store.commit().unwrap();
    store.into_device()
}

#[test]
fn a_wrong_owner_counter_is_reported_and_repaired() {
    let dev = corrupt(populated(), 99, 7);
    let mut vol = Volume::open(dev).unwrap();

    let report = vol.fsck().unwrap();
    assert!(report.problems.contains(&Problem::OwnerQuotaBlocks {
        subvolume: 1,
        owner: Owner::User(1000),
        stored: 99,
        found: 3,
    }));
    assert!(report.problems.contains(&Problem::OwnerQuotaInodes {
        subvolume: 1,
        owner: Owner::User(1000),
        stored: 7,
        found: 1,
    }));
    let text = report
        .problems
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("quota of user 1000 counts 99 data blocks, expected 3"));

    let summary = vol.fsck_repair(NOW).unwrap();
    assert!(
        summary.remaining.is_empty(),
        "left: {:?}",
        summary.remaining
    );
    let quota = vol.owner_quota(Owner::User(1000)).unwrap().unwrap();
    assert_eq!((quota.used_blocks, quota.used_inodes), (3, 1));
}

#[test]
fn correct_owner_counters_pass() {
    let mut vol = Volume::open(populated()).unwrap();
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "problems: {:?}", report.problems);
}
