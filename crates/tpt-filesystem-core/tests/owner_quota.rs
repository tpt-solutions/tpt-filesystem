// SPDX-License-Identifier: MIT OR Apache-2.0
//! User and group quotas: limits on the files one owner holds in one subvolume.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::quota::Owner;
use tpt_filesystem_core::volume::Volume;

const BLOCK: usize = 1024;
const NOW: u64 = 500;

fn fresh() -> Volume<MemDevice> {
    let mut image = MemDevice::new(2 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [8; 16],
            dir_hash_key: [9; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(NOW).unwrap();
    // Everyone may create entries in the root, so the tests can act as several users.
    vol.set_mode(ROOT_INODE, 0o777, NOW).unwrap();
    vol.commit().unwrap();
    vol
}

fn as_user(vol: &mut Volume<MemDevice>, uid: u32, gid: u32) {
    vol.set_credentials(Credentials::new(uid, gid));
}

fn create_as(vol: &mut Volume<MemDevice>, uid: u32, gid: u32, name: &str) -> Result<u64, Error> {
    as_user(vol, uid, gid);
    vol.create(ROOT_INODE, name, FileType::Regular, 0o644, NOW)
}

#[test]
fn a_user_block_limit_applies_only_to_that_user() {
    let mut vol = fresh();
    let a = create_as(&mut vol, 1000, 100, "a").unwrap();
    vol.write(a, 0, &[1; 2 * BLOCK], NOW).unwrap();
    let b = create_as(&mut vol, 2000, 200, "b").unwrap();
    vol.write(b, 0, &[2; 4 * BLOCK], NOW).unwrap();

    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::User(1000), Some(3), None)
        .unwrap();
    let quota = vol.owner_quota(Owner::User(1000)).unwrap().unwrap();
    assert_eq!((quota.used_blocks, quota.used_inodes), (2, 1));

    // One block fits; the next does not.
    as_user(&mut vol, 1000, 100);
    vol.write(a, 2 * BLOCK as u64, &[3; BLOCK], NOW).unwrap();
    assert_eq!(
        vol.write(a, 3 * BLOCK as u64, &[3; BLOCK], NOW),
        Err(Error::QuotaExceeded)
    );

    // Another user writes freely, and so does this user once it frees a block.
    as_user(&mut vol, 2000, 200);
    vol.write(b, 4 * BLOCK as u64, &[4; 8 * BLOCK], NOW)
        .unwrap();
    as_user(&mut vol, 1000, 100);
    vol.truncate(a, BLOCK as u64, NOW).unwrap();
    vol.write(a, BLOCK as u64, &[5; BLOCK], NOW).unwrap();
    assert_eq!(
        vol.owner_quota(Owner::User(1000))
            .unwrap()
            .unwrap()
            .used_blocks,
        // Truncating to one block frees two; the rewrite at offset one block maps one again.
        2
    );
    // Freed blocks are released at a checkpoint, so check after one.
    vol.commit().unwrap();
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "fsck: {:?}", report.problems);
}

#[test]
fn a_group_inode_limit_refuses_the_next_file() {
    let mut vol = fresh();
    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::Group(300), None, Some(2))
        .unwrap();

    create_as(&mut vol, 1000, 300, "f1").unwrap();
    create_as(&mut vol, 1001, 300, "f2").unwrap();
    assert_eq!(
        create_as(&mut vol, 1002, 300, "f3"),
        Err(Error::QuotaExceeded)
    );
    // Files of other groups are not counted.
    create_as(&mut vol, 1002, 301, "other").unwrap();
}

#[test]
fn chown_moves_usage_and_is_refused_when_the_new_owner_has_no_room() {
    let mut vol = fresh();
    let x = create_as(&mut vol, 2000, 200, "x").unwrap();
    vol.write(x, 0, &[6; 2 * BLOCK], NOW).unwrap();

    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::User(1000), Some(1), None)
        .unwrap();
    assert_eq!(
        vol.chown(x, 1000, 200, NOW),
        Err(Error::QuotaExceeded),
        "two blocks do not fit under a one-block limit"
    );
    assert_eq!(vol.getattr(x).unwrap().unwrap().uid, 2000);

    vol.set_owner_quota(Owner::User(1000), Some(5), None)
        .unwrap();
    vol.set_owner_quota(Owner::User(2000), Some(10), None)
        .unwrap();
    vol.chown(x, 1000, 200, NOW).unwrap();
    let to = vol.owner_quota(Owner::User(1000)).unwrap().unwrap();
    let from = vol.owner_quota(Owner::User(2000)).unwrap().unwrap();
    assert_eq!((to.used_blocks, to.used_inodes), (2, 1));
    assert_eq!((from.used_blocks, from.used_inodes), (0, 0));
}

#[test]
fn owner_quotas_survive_a_remount() {
    let mut vol = fresh();
    create_as(&mut vol, 1000, 100, "a").unwrap();
    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::User(1000), Some(7), Some(4))
        .unwrap();
    vol.commit().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    let quota = vol.owner_quota(Owner::User(1000)).unwrap().unwrap();
    assert_eq!(quota.limit_blocks, 7);
    assert_eq!(quota.limit_inodes, 4);
    assert_eq!(quota.used_inodes, 1);
}

#[test]
fn only_root_sets_and_clears_owner_quotas() {
    let mut vol = fresh();
    as_user(&mut vol, 1000, 100);
    assert_eq!(
        vol.set_owner_quota(Owner::User(1000), Some(1), None),
        Err(Error::PermissionDenied)
    );
    vol.set_credentials(Credentials::root());
    vol.set_owner_quota(Owner::User(1000), Some(1), None)
        .unwrap();
    as_user(&mut vol, 1000, 100);
    assert_eq!(
        vol.clear_owner_quota(Owner::User(1000)),
        Err(Error::PermissionDenied)
    );
}

#[test]
fn the_report_lists_only_subvolumes_with_quotas() {
    let mut vol = fresh();
    vol.set_credentials(Credentials::root());
    vol.set_quota(Some(100), None).unwrap();
    vol.set_owner_quota(Owner::User(1000), Some(5), None)
        .unwrap();
    vol.copy_subvolume("bare", false).unwrap();
    vol.commit().unwrap();

    let rows = vol.quota_report().unwrap();
    assert_eq!(rows.len(), 1, "only the default subvolume has quotas");
    assert_eq!(rows[0].subvolume, 1);
    assert_eq!(rows[0].name, "default");
    assert_eq!(rows[0].quota.unwrap().limit_blocks, 100);
    assert_eq!(rows[0].owners.len(), 1);
    assert_eq!(rows[0].owners[0].0, Owner::User(1000));
}

#[test]
fn deleting_a_subvolume_removes_its_owner_quotas() {
    let mut vol = fresh();
    vol.set_credentials(Credentials::root());
    let id = vol.copy_subvolume("copy", false).unwrap();
    vol.commit().unwrap();
    let dev = vol.into_device();

    let mut copy = Volume::open_subvolume(dev, id).unwrap();
    copy.set_owner_quota(Owner::User(1000), Some(1), None)
        .unwrap();
    copy.commit().unwrap();

    let mut vol = Volume::open(copy.into_device()).unwrap();
    vol.delete_subvolume(id).unwrap();
    vol.commit().unwrap();

    // The next subvolume takes the same id, and must not inherit the quota.
    let reused = vol.copy_subvolume("again", false).unwrap();
    assert_eq!(reused, id);
    vol.commit().unwrap();
    let dev = vol.into_device();
    let mut again = Volume::open_subvolume(dev, reused).unwrap();
    assert_eq!(again.owner_quota(Owner::User(1000)).unwrap(), None);
}
