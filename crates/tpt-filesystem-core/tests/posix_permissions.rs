// SPDX-License-Identifier: MIT OR Apache-2.0
//! Permission rules that follow Linux where POSIX leaves room: which errno a refused operation
//! reports, the sticky bit, group ownership by a non-root owner, set-user-ID and set-group-ID
//! handling, `access(2)`, and `utimensat` with the current time.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE, S_ISGID, S_ISUID, S_ISVTX};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::{Credentials, EXECUTE, READ, WRITE};
use tpt_filesystem_core::volume::Volume;

const OWNER: Credentials = Credentials::new(1000, 100);
const OTHER: Credentials = Credentials::new(1001, 101);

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

/// A root-owned, world-writable directory, so both users can create names in it.
fn shared_dir(vol: &mut Volume<MemDevice>) -> u64 {
    vol.create(ROOT_INODE, "shared", FileType::Directory, 0o777, 0)
        .unwrap()
}

#[test]
fn a_non_owner_may_not_chmod_but_a_writer_may_clear_the_privilege_bits() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let dir = shared_dir(&mut vol);
    vol.set_credentials(OWNER);
    let file = vol.create(dir, "f", FileType::Regular, 0o666, 1).unwrap();
    vol.set_mode(file, 0o4777, 1).unwrap();

    vol.set_credentials(OTHER);
    assert_eq!(
        vol.set_mode(file, 0o755, 2),
        Err(Error::NotPermitted),
        "a real change"
    );
    // Clearing set-user-ID (and nothing else) is what Linux asks for after a non-owner writes.
    vol.set_mode(file, 0o777 & !S_ISUID, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o7777, 0o777);
}

#[test]
fn chmod_by_a_non_member_clears_set_group_id() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let file = vol
        .create(ROOT_INODE, "g", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.chown(file, 1000, 200, 1).unwrap();
    vol.set_credentials(OWNER);
    vol.set_mode(file, 0o2755, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o7777, 0o755);
}

#[test]
fn an_owner_may_give_a_file_to_its_own_group_only() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let file = vol
        .create(ROOT_INODE, "h", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.chown(file, 1000, 100, 1).unwrap();

    let member = OWNER.with_groups(&[300]).unwrap();
    vol.set_credentials(member);
    vol.chown(file, 1000, 300, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().gid, 300);
    assert_eq!(
        vol.chown(file, 1000, 999, 2),
        Err(Error::NotPermitted),
        "not a member"
    );
    assert_eq!(
        vol.chown(file, 1001, 300, 2),
        Err(Error::NotPermitted),
        "not the owner"
    );
}

#[test]
fn chown_clears_set_user_id_and_group_id_when_group_executable() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let file = vol
        .create(ROOT_INODE, "s", FileType::Regular, 0o6775, 1)
        .unwrap();
    vol.chown(file, 1000, 100, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o7777, 0o775);

    let keep = vol
        .create(ROOT_INODE, "t", FileType::Regular, 0o2644, 1)
        .unwrap();
    vol.chown(keep, 1000, 100, 2).unwrap();
    assert_eq!(
        vol.getattr(keep).unwrap().unwrap().mode & S_ISGID,
        S_ISGID,
        "set-group-ID stays when the file is not group-executable"
    );
}

#[test]
fn the_sticky_bit_protects_entries_from_other_users() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let dir = vol
        .create(ROOT_INODE, "tmp", FileType::Directory, 0o1777, 1)
        .unwrap();
    vol.set_mode(dir, 0o1777, 1).unwrap();
    vol.set_credentials(OWNER);
    vol.create(dir, "mine", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.set_credentials(OTHER);
    assert_eq!(vol.unlink(dir, "mine", 2), Err(Error::NotPermitted));
    assert_eq!(
        vol.rename(dir, "mine", dir, "moved", 2),
        Err(Error::NotPermitted)
    );
    vol.set_credentials(OWNER);
    vol.unlink(dir, "mine", 3).unwrap();
    assert!(vol.getattr(dir).unwrap().unwrap().mode & S_ISVTX != 0);
}

#[test]
fn access_follows_the_mode_bits_for_the_caller() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let file = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o640, 1)
        .unwrap();
    vol.chown(file, 1000, 100, 1).unwrap();
    vol.set_credentials(OTHER);
    assert_eq!(vol.access(file, READ), Err(Error::PermissionDenied));
    assert_eq!(vol.access(file, 0), Ok(()), "existence only");
    vol.set_credentials(OWNER);
    assert_eq!(vol.access(file, READ | WRITE), Ok(()));
    assert_eq!(vol.access(file, EXECUTE), Err(Error::PermissionDenied));
}

#[test]
fn utimensat_now_needs_ownership_or_write_permission_but_explicit_times_need_ownership() {
    let mut vol = fresh_volume();
    vol.set_credentials(Credentials::root());
    let file = vol
        .create(ROOT_INODE, "u", FileType::Regular, 0o444, 1)
        .unwrap();
    vol.chown(file, 1000, 100, 1).unwrap();

    vol.set_credentials(OWNER);
    vol.set_times_to_now(file, true, true, 5).unwrap();
    let node = vol.getattr(file).unwrap().unwrap();
    assert_eq!(
        (node.atime, node.mtime),
        (5, 5),
        "the owner may, read-only or not"
    );

    vol.set_credentials(OTHER);
    assert_eq!(
        vol.set_times_to_now(file, true, true, 6),
        Err(Error::PermissionDenied),
        "EACCES without write permission"
    );
    assert_eq!(
        vol.set_times(file, Some(7), None, 7),
        Err(Error::NotPermitted),
        "explicit times need the owner: EPERM"
    );

    vol.set_credentials(Credentials::root());
    vol.set_mode(file, 0o666, 8).unwrap();
    vol.set_credentials(OTHER);
    vol.set_times_to_now(file, true, true, 9).unwrap();
}

#[test]
fn over_long_names_are_refused_with_name_too_long_before_the_search() {
    let mut vol = fresh_volume();
    let long = "x".repeat(256);
    assert_eq!(vol.lookup(ROOT_INODE, &long), Err(Error::NameTooLong));
    assert_eq!(
        vol.create(ROOT_INODE, &long, FileType::Regular, 0o644, 1),
        Err(Error::NameTooLong)
    );
}

#[test]
fn a_symlink_target_up_to_path_max_is_kept_and_read_back() {
    let mut vol = fresh_volume();
    let long = format!("{}/leaf", "d/".repeat(2000)); // 4004 bytes, past the inline limit
    let link = vol.symlink(ROOT_INODE, "long", &long, 1).unwrap();
    assert_eq!(vol.readlink(link).unwrap(), long);
    let short = vol.symlink(ROOT_INODE, "short", "a/b", 1).unwrap();
    assert_eq!(vol.readlink(short).unwrap(), "a/b");

    let too_long = "x/".repeat(2048); // 4096 bytes: one past the limit
    assert_eq!(
        vol.symlink(ROOT_INODE, "huge", &too_long, 1),
        Err(Error::NameTooLong)
    );
    vol.unlink(ROOT_INODE, "long", 2).unwrap();
    assert!(vol.lookup(ROOT_INODE, "long").unwrap().is_none());
}
