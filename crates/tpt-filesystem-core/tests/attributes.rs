// SPDX-License-Identifier: MIT OR Apache-2.0
//! File attribute flags: immutable, append-only and no-dump.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{
    FLAG_APPEND_ONLY, FLAG_IMMUTABLE, FLAG_NODUMP, FileType, ROOT_INODE,
};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

const NOW: u64 = 1_000;

fn fresh() -> Volume<MemDevice> {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: 1024,
            uuid: [9; 16],
            dir_hash_key: [2; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let mut vol = Volume::open(image).unwrap();
    vol.create_root(NOW).unwrap();
    let file = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, NOW)
        .unwrap();
    vol.write(file, 0, b"hello", NOW).unwrap();
    vol.commit().unwrap();
    vol
}

/// The error every refused change returns, built fresh for each comparison.
fn denied<T>() -> Result<T, Error> {
    Err(Error::PermissionDenied)
}

fn lookup(vol: &mut Volume<MemDevice>, name: &str) -> u64 {
    vol.lookup(ROOT_INODE, name).unwrap().unwrap().inode
}

#[test]
fn immutable_refuses_every_change_until_root_clears_it() {
    let mut vol = fresh();
    let f = lookup(&mut vol, "f");
    vol.set_flags(f, FLAG_IMMUTABLE, NOW + 1).unwrap();

    assert_eq!(vol.write(f, 0, b"x", NOW + 2), denied());
    assert_eq!(vol.truncate(f, 0, NOW + 2), denied());
    assert_eq!(vol.set_mode(f, 0o600, NOW + 2), denied());
    assert_eq!(vol.chown(f, 5, 5, NOW + 2), denied());
    assert_eq!(vol.set_times(f, None, Some(1), NOW + 2), denied());
    assert_eq!(vol.setxattr(f, "user.a", b"1", NOW + 2), denied());
    assert_eq!(vol.link(ROOT_INODE, "g", f, NOW + 2), denied());
    assert_eq!(vol.unlink(ROOT_INODE, "f", NOW + 2), denied());
    assert_eq!(
        vol.rename(ROOT_INODE, "f", ROOT_INODE, "h", NOW + 2),
        denied()
    );
    assert_eq!(vol.read(f, 0, 5).unwrap(), b"hello");

    vol.commit().unwrap();
    let mut vol = Volume::open(vol.into_device()).unwrap();
    let f = lookup(&mut vol, "f");
    assert_eq!(vol.getattr(f).unwrap().unwrap().flags, FLAG_IMMUTABLE);

    vol.set_flags(f, 0, NOW + 3).unwrap();
    assert_eq!(vol.write(f, 0, b"HELLO", NOW + 4).unwrap(), 5);
    assert_eq!(vol.read(f, 0, 5).unwrap(), b"HELLO");
}

#[test]
fn immutable_directory_refuses_new_entries() {
    let mut vol = fresh();
    let dir = vol
        .create(ROOT_INODE, "d", FileType::Directory, 0o755, NOW)
        .unwrap();
    vol.set_flags(dir, FLAG_IMMUTABLE, NOW + 1).unwrap();

    assert_eq!(
        vol.create(dir, "x", FileType::Regular, 0o644, NOW + 2),
        Err(Error::PermissionDenied)
    );
    assert_eq!(
        vol.symlink(dir, "s", "f", NOW + 2),
        Err(Error::PermissionDenied)
    );

    vol.set_flags(dir, 0, NOW + 3).unwrap();
    vol.create(dir, "x", FileType::Regular, 0o644, NOW + 4)
        .unwrap();
}

#[test]
fn append_only_takes_data_at_the_end_and_nothing_else() {
    let mut vol = fresh();
    let f = lookup(&mut vol, "f");
    vol.set_flags(f, FLAG_APPEND_ONLY, NOW + 1).unwrap();

    assert_eq!(vol.write(f, 5, b" world", NOW + 2).unwrap(), 6);
    assert_eq!(vol.write(f, 0, b"X", NOW + 2), Err(Error::PermissionDenied));
    assert_eq!(vol.truncate(f, 0, NOW + 2), Err(Error::PermissionDenied));
    assert_eq!(
        vol.unlink(ROOT_INODE, "f", NOW + 2),
        Err(Error::PermissionDenied)
    );
    assert_eq!(
        vol.rename(ROOT_INODE, "f", ROOT_INODE, "h", NOW + 2),
        Err(Error::PermissionDenied)
    );
    assert_eq!(vol.read(f, 0, 11).unwrap(), b"hello world");
}

#[test]
fn owner_cannot_set_or_clear_protected_flags_but_can_set_no_dump() {
    let mut vol = fresh();
    let f = lookup(&mut vol, "f");
    vol.chown(f, 1000, 1000, NOW + 1).unwrap();

    vol.set_credentials(Credentials::new(1000, 1000));
    assert_eq!(
        vol.set_flags(f, FLAG_IMMUTABLE, NOW + 2),
        Err(Error::PermissionDenied)
    );
    vol.set_flags(f, FLAG_NODUMP, NOW + 2).unwrap();
    assert_eq!(vol.getattr(f).unwrap().unwrap().flags, FLAG_NODUMP);

    vol.set_credentials(Credentials::root());
    vol.set_flags(f, FLAG_APPEND_ONLY, NOW + 3).unwrap();

    vol.set_credentials(Credentials::new(1000, 1000));
    assert_eq!(vol.set_flags(f, 0, NOW + 4), Err(Error::PermissionDenied));

    vol.set_credentials(Credentials::new(2000, 2000));
    assert_eq!(
        vol.set_flags(f, FLAG_NODUMP, NOW + 4),
        Err(Error::PermissionDenied)
    );
}

#[test]
fn unknown_flag_bits_are_refused() {
    let mut vol = fresh();
    let f = lookup(&mut vol, "f");
    assert_eq!(
        vol.set_flags(f, 0x8000_0000, NOW + 1),
        Err(Error::InvalidArgument)
    );
    assert_eq!(vol.getattr(f).unwrap().unwrap().flags, 0);
}
