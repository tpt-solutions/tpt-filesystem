// SPDX-License-Identifier: MIT OR Apache-2.0
//! POSIX access ACLs through the public API.

use tpt_filesystem_core::acl::{Entry, GROUP, GROUP_OBJ, MASK, OTHER, USER, USER_OBJ};
use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

const ALICE: Credentials = Credentials::new(1000, 100);
const BOB: Credentials = Credentials::new(1001, 200);
const EVE: Credentials = Credentials::new(1002, 300);

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [9; 16],
            dir_hash_key: [9; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    // Let the test users create files in the root; the root is otherwise root-only.
    vol.set_mode(ROOT_INODE, 0o777, 0).unwrap();
    vol
}

/// A file owned by Alice, mode 0600, with an ACL that gives Bob read and write.
fn shared_with_bob(vol: &mut Volume<MemDevice>) -> u64 {
    vol.set_credentials(ALICE);
    let file = vol
        .create(ROOT_INODE, "doc", FileType::Regular, 0o600, 0)
        .unwrap();
    vol.set_acl(
        file,
        &[
            Entry::new(USER_OBJ, 6, 0),
            Entry::new(USER, 6, BOB.uid),
            Entry::new(GROUP_OBJ, 0, 0),
            Entry::new(MASK, 6, 0),
            Entry::new(OTHER, 0, 0),
        ],
        1,
    )
    .unwrap();
    file
}

#[test]
fn a_named_user_gets_the_access_the_acl_grants() {
    let mut vol = fresh_volume();
    let file = shared_with_bob(&mut vol);

    vol.set_credentials(BOB);
    vol.write(file, 0, b"from bob", 2).unwrap();
    assert_eq!(vol.read(file, 0, 8).unwrap(), b"from bob");

    vol.set_credentials(EVE);
    assert_eq!(vol.read(file, 0, 8), Err(Error::PermissionDenied));
}

#[test]
fn the_mask_limits_named_users() {
    let mut vol = fresh_volume();
    vol.set_credentials(ALICE);
    let file = vol
        .create(ROOT_INODE, "limited", FileType::Regular, 0o600, 0)
        .unwrap();
    vol.set_acl(
        file,
        &[
            Entry::new(USER_OBJ, 6, 0),
            Entry::new(USER, 7, BOB.uid),
            Entry::new(GROUP_OBJ, 0, 0),
            Entry::new(MASK, 4, 0),
            Entry::new(OTHER, 0, 0),
        ],
        1,
    )
    .unwrap();

    vol.set_credentials(BOB);
    assert!(vol.read(file, 0, 1).is_ok(), "mask allows read");
    assert_eq!(
        vol.write(file, 0, b"x", 2),
        Err(Error::PermissionDenied),
        "mask removes write"
    );
}

#[test]
fn a_named_group_grants_its_members() {
    let mut vol = fresh_volume();
    vol.set_credentials(ALICE);
    let file = vol
        .create(ROOT_INODE, "team", FileType::Regular, 0o600, 0)
        .unwrap();
    vol.write(file, 0, b"team data", 0).unwrap();
    vol.set_acl(
        file,
        &[
            Entry::new(USER_OBJ, 6, 0),
            Entry::new(GROUP, 4, EVE.gid),
            Entry::new(GROUP_OBJ, 0, 0),
            Entry::new(MASK, 4, 0),
            Entry::new(OTHER, 0, 0),
        ],
        1,
    )
    .unwrap();

    vol.set_credentials(EVE);
    assert_eq!(vol.read(file, 0, 9).unwrap(), b"team data");
    vol.set_credentials(BOB);
    assert_eq!(vol.read(file, 0, 9), Err(Error::PermissionDenied));
}

#[test]
fn only_the_owner_sets_acls_and_invalid_acls_are_refused() {
    let mut vol = fresh_volume();
    let file = shared_with_bob(&mut vol);

    vol.set_credentials(BOB);
    assert_eq!(
        vol.set_acl(file, &[Entry::new(USER_OBJ, 7, 0)], 2),
        Err(Error::PermissionDenied)
    );

    vol.set_credentials(ALICE);
    // Missing the other entry.
    assert_eq!(
        vol.set_acl(
            file,
            &[Entry::new(USER_OBJ, 6, 0), Entry::new(GROUP_OBJ, 0, 0)],
            2
        ),
        Err(Error::InvalidArgument)
    );
    // Named user without a mask.
    assert_eq!(
        vol.set_acl(
            file,
            &[
                Entry::new(USER_OBJ, 6, 0),
                Entry::new(USER, 6, BOB.uid),
                Entry::new(GROUP_OBJ, 0, 0),
                Entry::new(OTHER, 0, 0),
            ],
            2
        ),
        Err(Error::InvalidArgument)
    );
}

#[test]
fn set_acl_syncs_the_mode_and_chmod_syncs_the_mask() {
    let mut vol = fresh_volume();
    let file = shared_with_bob(&mut vol);

    vol.set_acl(
        file,
        &[
            Entry::new(USER_OBJ, 7, 0),
            Entry::new(USER, 5, BOB.uid),
            Entry::new(GROUP_OBJ, 0, 0),
            Entry::new(MASK, 5, 0),
            Entry::new(OTHER, 0, 0),
        ],
        2,
    )
    .unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o777, 0o750);

    vol.set_mode(file, 0o640, 3).unwrap();
    let entries = vol.get_acl(file).unwrap().unwrap();
    assert_eq!(entries.iter().find(|e| e.tag == MASK).unwrap().perm, 4);
    vol.set_credentials(BOB);
    assert!(vol.read(file, 0, 1).is_ok());
    assert_eq!(vol.write(file, 0, b"x", 4), Err(Error::PermissionDenied));
}

#[test]
fn acl_attribute_cannot_be_set_directly() {
    let mut vol = fresh_volume();
    let file = shared_with_bob(&mut vol);
    assert_eq!(
        vol.setxattr(file, "system.posix_acl_access", &[0; 8], 2),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        vol.removexattr(file, "system.posix_acl_access", 2),
        Err(Error::InvalidArgument)
    );
}

#[test]
fn get_and_clear_acl_leave_mode_bits_in_place() {
    let mut vol = fresh_volume();
    vol.set_credentials(ALICE);
    let file = vol
        .create(ROOT_INODE, "plain", FileType::Regular, 0o640, 0)
        .unwrap();
    assert_eq!(vol.get_acl(file).unwrap(), None);

    vol.set_acl(
        file,
        &[
            Entry::new(USER_OBJ, 6, 0),
            Entry::new(GROUP_OBJ, 4, 0),
            Entry::new(OTHER, 0, 0),
        ],
        1,
    )
    .unwrap();
    assert_eq!(vol.get_acl(file).unwrap().unwrap().len(), 3);

    vol.clear_acl(file, 2).unwrap();
    assert_eq!(vol.get_acl(file).unwrap(), None);
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o777, 0o640);
}

#[test]
fn acls_survive_remount_and_are_freed_with_the_file() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let file = shared_with_bob(&mut vol);
    vol.sync().unwrap();
    let mut vol = Volume::open(vol.into_device()).unwrap();
    vol.set_credentials(BOB);
    assert!(vol.write(file, 0, b"ok", 3).is_ok(), "ACL survives remount");

    vol.set_credentials(Credentials::root());
    vol.unlink(ROOT_INODE, "doc", 4).unwrap();
    vol.commit().unwrap();
    assert_eq!(
        vol.free_blocks(),
        baseline,
        "ACL storage is released with the file"
    );
}
