// SPDX-License-Identifier: MIT OR Apache-2.0
//! The timestamp policy, checked through the public API. The caller supplies `now`; these
//! tests pin which timestamps each operation changes, following POSIX and Linux:
//!
//! - data change (write, truncate): the file's mtime and ctime
//! - metadata change (mode, owner, flags, link count, rename, xattr): the file's ctime
//! - a change to a name (create, unlink, rmdir, link, symlink, rename): the parent's mtime
//!   and ctime
//! - reads never change atime. atime changes only when set explicitly.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, Inode, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [8; 16],
            dir_hash_key: [8; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol
}

/// (atime, mtime, ctime) of an inode.
fn times(vol: &mut Volume<MemDevice>, ino: u64) -> (u64, u64, u64) {
    let node: Inode = vol.getattr(ino).unwrap().unwrap();
    (node.atime, node.mtime, node.ctime)
}

const T0: u64 = 100;
const T1: u64 = 200;

#[test]
fn creating_a_name_stamps_the_parent_and_the_new_inode() {
    let mut vol = fresh_volume();
    let before = times(&mut vol, ROOT_INODE);
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T1)
        .unwrap();
    assert_eq!(
        times(&mut vol, ino),
        (T1, T1, T1),
        "new inode: all three set"
    );
    let (_, mtime, ctime) = times(&mut vol, ROOT_INODE);
    assert_ne!((mtime, ctime), (before.1, before.2), "parent changed");
    assert_eq!((mtime, ctime), (T1, T1));
}

#[test]
fn writing_stamps_mtime_and_ctime_only() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.write(ino, 0, b"hello", T1).unwrap();
    assert_eq!(times(&mut vol, ino), (T0, T1, T1));
}

#[test]
fn truncating_stamps_mtime_and_ctime() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.write(ino, 0, &[1u8; 3000], T0).unwrap();
    vol.truncate(ino, 10, T1).unwrap();
    assert_eq!(times(&mut vol, ino), (T0, T1, T1));
}

#[test]
fn reading_leaves_every_timestamp_alone() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.write(ino, 0, b"hello", T0).unwrap();
    let before = times(&mut vol, ino);
    let _ = vol.read(ino, 0, 5).unwrap();
    assert_eq!(times(&mut vol, ino), before);
}

#[test]
fn chmod_stamps_ctime_only() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.set_mode(ino, 0o600, T1).unwrap();
    assert_eq!(times(&mut vol, ino), (T0, T0, T1));
}

#[test]
fn a_new_link_stamps_the_target_ctime_and_the_parent() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.link(ROOT_INODE, "g", ino, T1).unwrap();
    let (_, _, ctime) = times(&mut vol, ino);
    assert_eq!(ctime, T1, "link count changed");
    assert_eq!(times(&mut vol, ROOT_INODE).1, T1, "parent gained a name");
}

#[test]
fn unlinking_stamps_the_parent() {
    let mut vol = fresh_volume();
    vol.create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.unlink(ROOT_INODE, "f", T1).unwrap();
    assert_eq!(times(&mut vol, ROOT_INODE).1, T1);
}

#[test]
fn renaming_stamps_the_moved_inode_and_both_directories() {
    let mut vol = fresh_volume();
    let dir = vol
        .create(ROOT_INODE, "d", FileType::Directory, 0o755, T0)
        .unwrap();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.rename(ROOT_INODE, "f", dir, "g", T1).unwrap();
    assert_eq!(times(&mut vol, ino).2, T1, "moved inode: ctime");
    assert_eq!(times(&mut vol, dir).1, T1, "destination: mtime");
    assert_eq!(times(&mut vol, ROOT_INODE).1, T1, "source: mtime");
}

#[test]
fn setting_an_xattr_stamps_ctime() {
    let mut vol = fresh_volume();
    let ino = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, T0)
        .unwrap();
    vol.setxattr(ino, "user.a", b"v", T1).unwrap();
    assert_eq!(times(&mut vol, ino), (T0, T0, T1));
}
