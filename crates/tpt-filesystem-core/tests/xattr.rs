// SPDX-License-Identifier: MIT OR Apache-2.0
//! Extended attributes through the public API.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [5; 16],
            dir_hash_key: [6; 16],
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
fn set_get_list_overwrite_and_remove() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();

    vol.setxattr(file, "user.color", b"blue", 1).unwrap();
    vol.setxattr(file, "user.size", b"12", 1).unwrap();
    assert_eq!(vol.getxattr(file, "user.color").unwrap(), b"blue");
    assert_eq!(vol.listxattr(file).unwrap(), ["user.color", "user.size"]);

    vol.setxattr(file, "user.color", b"red", 2).unwrap();
    assert_eq!(vol.getxattr(file, "user.color").unwrap(), b"red");
    assert_eq!(vol.listxattr(file).unwrap().len(), 2);

    vol.removexattr(file, "user.color", 3).unwrap();
    assert_eq!(vol.getxattr(file, "user.color"), Err(Error::NotFound));
    assert_eq!(vol.removexattr(file, "user.color", 3), Err(Error::NotFound));
    assert_eq!(vol.listxattr(file).unwrap(), ["user.size"]);
}

#[test]
fn attributes_belong_to_one_inode() {
    let mut vol = fresh_volume();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    let b = vol
        .create(ROOT_INODE, "b", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.setxattr(a, "user.only", b"a", 0).unwrap();
    assert_eq!(vol.getxattr(b, "user.only"), Err(Error::NotFound));
    assert!(vol.listxattr(b).unwrap().is_empty());
}

#[test]
fn owner_and_root_may_write_others_may_not() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "owned", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.setxattr(file, "user.note", b"hi", 0).unwrap();

    vol.set_credentials(Credentials::new(1001, 100));
    assert_eq!(
        vol.setxattr(file, "user.note", b"no", 1),
        Err(Error::PermissionDenied)
    );
    assert_eq!(
        vol.removexattr(file, "user.note", 1),
        Err(Error::PermissionDenied)
    );
    // Reading follows the read bit, which 0o644 grants to others.
    assert_eq!(vol.getxattr(file, "user.note").unwrap(), b"hi");

    vol.set_credentials(Credentials::root());
    vol.setxattr(file, "user.note", b"root", 2).unwrap();
    assert_eq!(vol.getxattr(file, "user.note").unwrap(), b"root");
}

#[test]
fn private_files_hide_their_attributes_from_others() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "private", FileType::Regular, 0o600, 0)
        .unwrap();
    vol.setxattr(file, "user.secret", b"shh", 0).unwrap();

    vol.set_credentials(Credentials::new(1001, 100));
    assert_eq!(
        vol.getxattr(file, "user.secret"),
        Err(Error::PermissionDenied)
    );
    assert_eq!(vol.listxattr(file), Err(Error::PermissionDenied));
}

#[test]
fn limits_are_enforced() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    assert_eq!(
        vol.setxattr(file, "user.big", &[0u8; 400], 0),
        Err(Error::ValueTooLarge)
    );
    assert_eq!(vol.setxattr(file, "", b"x", 0), Err(Error::InvalidName));
    assert_eq!(vol.setxattr(file, "a\0b", b"x", 0), Err(Error::InvalidName));
}

#[test]
fn removing_a_file_or_directory_frees_its_attributes() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let file = vol
        .create(ROOT_INODE, "doc", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.setxattr(file, "user.a", &[1; 100], 0).unwrap();
    vol.setxattr(file, "user.b", &[2; 100], 0).unwrap();
    let dir = vol
        .create(ROOT_INODE, "dir", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.setxattr(dir, "user.tag", b"x", 0).unwrap();
    vol.commit().unwrap();

    vol.unlink(ROOT_INODE, "doc", 1).unwrap();
    vol.rmdir(ROOT_INODE, "dir", 1).unwrap();
    vol.commit().unwrap();
    assert_eq!(vol.free_blocks(), baseline, "no attribute blocks leak");
}

#[test]
fn attributes_survive_remount() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "keep", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.setxattr(file, "user.kept", b"yes", 1).unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.getxattr(file, "user.kept").unwrap(), b"yes");
    assert_eq!(vol.listxattr(file).unwrap(), ["user.kept"]);
}
