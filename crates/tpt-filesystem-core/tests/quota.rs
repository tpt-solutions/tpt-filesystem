// SPDX-License-Identifier: MIT OR Apache-2.0
//! Subvolume quotas: limits are enforced when blocks and inodes are added, released when they
//! are removed, and kept consistent with the walk.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::fsck::Problem;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::quota::{self, Quota, UNLIMITED};
use tpt_filesystem_core::store::{BlockStore, tree_id};
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;
const ALICE: Credentials = Credentials::new(1000, 100);

fn fresh() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(4 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [0x9; 16],
            dir_hash_key: [0x9; 16],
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
fn a_block_limit_stops_new_blocks_and_not_overwrites() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &vec![1u8; 3 * BLOCK], 0).unwrap();
    vol.set_quota(Some(4), None).unwrap();
    assert_eq!(vol.quota().unwrap().unwrap().used_blocks, 3);

    // One new block fits; the next does not.
    vol.write(f, 3 * BLOCK as u64, &vec![2u8; BLOCK], 1)
        .unwrap();
    assert_eq!(
        vol.write(f, 4 * BLOCK as u64, &vec![2u8; BLOCK], 1),
        Err(Error::QuotaExceeded)
    );
    // Overwriting a block already mapped takes no new quota.
    vol.write(f, 0, &vec![9u8; BLOCK], 2).unwrap();
    assert_eq!(vol.quota().unwrap().unwrap().used_blocks, 4);
    vol.commit().unwrap();
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn removing_data_gives_its_quota_back() {
    let mut vol = fresh();
    vol.set_quota(Some(4), None).unwrap();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &vec![1u8; 4 * BLOCK], 0).unwrap();
    assert_eq!(
        vol.write(f, 4 * BLOCK as u64, &[1u8; 1], 0),
        Err(Error::QuotaExceeded)
    );

    vol.truncate(f, BLOCK as u64, 1).unwrap();
    assert_eq!(vol.quota().unwrap().unwrap().used_blocks, 1);
    vol.write(f, 4 * BLOCK as u64, &[1u8; 1], 2).unwrap();

    vol.unlink(ROOT_INODE, "f", 3).unwrap();
    assert_eq!(vol.quota().unwrap().unwrap().used_blocks, 0);
    assert_eq!(
        vol.quota().unwrap().unwrap().used_inodes,
        1,
        "the root remains"
    );
    vol.commit().unwrap();
    assert!(vol.fsck().unwrap().is_clean());
}

#[test]
fn an_inode_limit_refuses_new_names() {
    let mut vol = fresh();
    vol.set_quota(None, Some(3)).unwrap();
    vol.create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.create(ROOT_INODE, "b", FileType::Directory, 0o755, 0)
        .unwrap();
    assert_eq!(
        vol.create(ROOT_INODE, "c", FileType::Regular, 0o644, 0),
        Err(Error::QuotaExceeded)
    );
    assert_eq!(
        vol.symlink(ROOT_INODE, "s", "a", 0),
        Err(Error::QuotaExceeded)
    );
    vol.unlink(ROOT_INODE, "a", 1).unwrap();
    vol.create(ROOT_INODE, "c", FileType::Regular, 0o644, 1)
        .unwrap();
}

#[test]
fn only_root_sets_and_clears_quotas() {
    let mut vol = fresh();
    vol.set_credentials(ALICE);
    assert_eq!(vol.set_quota(Some(1), None), Err(Error::PermissionDenied));
    assert_eq!(vol.clear_quota(), Err(Error::PermissionDenied));
}

#[test]
fn clearing_a_quota_removes_the_limit() {
    let mut vol = fresh();
    vol.set_quota(Some(0), Some(1)).unwrap();
    assert_eq!(
        vol.create(ROOT_INODE, "a", FileType::Regular, 0o644, 0),
        Err(Error::QuotaExceeded)
    );
    vol.clear_quota().unwrap();
    assert!(vol.quota().unwrap().is_none());
    vol.create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
}

#[test]
fn a_quota_counts_existing_usage_when_turned_on() {
    let mut vol = fresh();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &vec![3u8; 5 * BLOCK], 0).unwrap();
    vol.set_quota(Some(UNLIMITED), Some(UNLIMITED)).unwrap();
    assert_eq!(
        vol.quota().unwrap().unwrap(),
        Quota {
            limit_blocks: UNLIMITED,
            limit_inodes: UNLIMITED,
            used_blocks: 5,
            used_inodes: 2,
        }
    );
}

#[test]
fn a_wrong_quota_is_reported_and_repaired() {
    let mut vol = fresh();
    vol.set_quota(Some(100), Some(100)).unwrap();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &vec![3u8; 2 * BLOCK], 0).unwrap();
    vol.commit().unwrap();

    let mut store = BlockStore::open(vol.into_device()).unwrap();
    let mut stored = quota::get(&mut store, 1).unwrap().unwrap();
    stored.used_blocks = 50;
    stored.used_inodes = 9;
    quota::put(&mut store, 1, &stored).unwrap();
    store.commit().unwrap();

    let mut vol = Volume::open(store.into_device()).unwrap();
    let report = vol.fsck().unwrap();
    assert!(report.problems.contains(&Problem::QuotaBlocks {
        subvolume: 1,
        stored: 50,
        found: 2,
    }));
    assert!(report.problems.contains(&Problem::QuotaInodes {
        subvolume: 1,
        stored: 9,
        found: 2,
    }));

    let summary = vol.fsck_repair(0).unwrap();
    assert!(summary.remaining.is_empty(), "{:?}", summary.remaining);
    assert_eq!(vol.quota().unwrap().unwrap().used_blocks, 2);
    assert_eq!(vol.quota().unwrap().unwrap().used_inodes, 2);
}

#[test]
fn a_deleted_subvolume_loses_its_quota_record() {
    let mut vol = fresh();
    let id = vol.copy_subvolume("copy", false).unwrap();
    vol.commit().unwrap();
    let dev = vol.into_device();
    let mut vol = Volume::open_subvolume(dev, id).unwrap();
    vol.set_quota(Some(10), None).unwrap();
    vol.commit().unwrap();
    let mut root_vol = Volume::open(vol.into_device()).unwrap();
    root_vol.delete_subvolume(id).unwrap();
    root_vol.commit().unwrap();

    let mut store = BlockStore::open(root_vol.into_device()).unwrap();
    assert!(quota::get(&mut store, id).unwrap().is_none());
    let tree = store.get_tree(tree_id::QUOTA, 0).unwrap();
    assert!(
        tpt_filesystem_core::btree::range(&mut store, &tree, 0, u128::MAX)
            .unwrap()
            .is_empty()
    );
}
