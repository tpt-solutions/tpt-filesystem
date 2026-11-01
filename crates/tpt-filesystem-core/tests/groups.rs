// SPDX-License-Identifier: MIT OR Apache-2.0
//! Supplementary groups through the public API.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

#[test]
fn a_supplementary_group_grants_that_groups_bits() {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [7; 16],
            dir_hash_key: [8; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();

    // Root creates a file owned by group 500, readable and writable by that group only.
    let file = vol
        .create(ROOT_INODE, "team", FileType::Regular, 0o660, 0)
        .unwrap();
    vol.chown(file, 0, 500, 0).unwrap();
    vol.write(file, 0, b"shared", 0).unwrap();

    // Primary group is unrelated, but supplementary group 500 grants access.
    let member = Credentials::new(2000, 100).with_groups(&[500]).unwrap();
    vol.set_credentials(member);
    assert_eq!(vol.read(file, 0, 6).unwrap(), b"shared");
    vol.write(file, 0, b"edited", 1).unwrap();

    // Without the group, the same user is refused.
    let stranger = Credentials::new(2000, 100).with_groups(&[600]).unwrap();
    vol.set_credentials(stranger);
    assert_eq!(vol.read(file, 0, 6), Err(Error::PermissionDenied));
}
