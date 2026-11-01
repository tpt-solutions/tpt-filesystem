// SPDX-License-Identifier: MIT OR Apache-2.0
//! Default ACLs and inheritance through the public API.

use tpt_filesystem_core::acl::{Entry, GROUP_OBJ, MASK, OTHER, USER, USER_OBJ};
use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

const ALICE: Credentials = Credentials::new(1000, 100);
const BOB: Credentials = Credentials::new(1001, 200);

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [4; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.set_mode(ROOT_INODE, 0o777, 0).unwrap();
    vol
}

/// Alice's shared directory: mode 0700 for others, but its default ACL gives Bob rw.
fn shared_dir(vol: &mut Volume<MemDevice>) -> u64 {
    vol.set_credentials(ALICE);
    let dir = vol
        .create(ROOT_INODE, "shared", FileType::Directory, 0o700, 0)
        .unwrap();
    vol.set_default_acl(
        dir,
        &[
            Entry::new(USER_OBJ, 7, 0),
            Entry::new(USER, 6, BOB.uid),
            Entry::new(GROUP_OBJ, 0, 0),
            Entry::new(MASK, 6, 0),
            Entry::new(OTHER, 0, 0),
        ],
        1,
    )
    .unwrap();
    dir
}

#[test]
fn new_files_inherit_the_default_acl() {
    let mut vol = fresh_volume();
    let dir = shared_dir(&mut vol);

    let file = vol
        .create(dir, "note", FileType::Regular, 0o600, 2)
        .unwrap();
    // The child's own access ACL came from the default, so Bob now has access.
    assert!(vol.get_acl(file).unwrap().is_some());
    vol.set_credentials(BOB);
    vol.write(file, 0, b"bob was here", 3).unwrap();
    assert_eq!(vol.read(file, 0, 12).unwrap(), b"bob was here");
}

#[test]
fn new_subdirectories_inherit_both_acls() {
    let mut vol = fresh_volume();
    let dir = shared_dir(&mut vol);

    let sub = vol
        .create(dir, "sub", FileType::Directory, 0o700, 2)
        .unwrap();
    assert!(vol.get_acl(sub).unwrap().is_some());
    assert!(vol.get_default_acl(sub).unwrap().is_some());
}

#[test]
fn clearing_the_default_acl_stops_inheritance() {
    let mut vol = fresh_volume();
    let dir = shared_dir(&mut vol);
    vol.clear_default_acl(dir, 2).unwrap();
    assert_eq!(vol.get_default_acl(dir).unwrap(), None);

    let file = vol
        .create(dir, "plain", FileType::Regular, 0o600, 3)
        .unwrap();
    assert_eq!(vol.get_acl(file).unwrap(), None);
    vol.set_credentials(BOB);
    assert_eq!(vol.read(file, 0, 1), Err(Error::PermissionDenied));
}

#[test]
fn only_directories_have_default_acls() {
    let mut vol = fresh_volume();
    vol.set_credentials(ALICE);
    let file = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    assert_eq!(
        vol.set_default_acl(
            file,
            &[
                Entry::new(USER_OBJ, 6, 0),
                Entry::new(GROUP_OBJ, 4, 0),
                Entry::new(OTHER, 0, 0)
            ],
            1
        ),
        Err(Error::NotADirectory)
    );
}

#[test]
fn default_acls_are_reserved_attribute_names() {
    let mut vol = fresh_volume();
    let dir = shared_dir(&mut vol);
    assert_eq!(
        vol.setxattr(dir, "system.posix_acl_default", &[0; 8], 2),
        Err(Error::InvalidArgument)
    );
}
