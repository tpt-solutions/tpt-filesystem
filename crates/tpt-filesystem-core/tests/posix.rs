// SPDX-License-Identifier: MIT OR Apache-2.0
//! POSIX-facing behaviour through the public API: permissions, symlinks, hard links.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

const ALICE: Credentials = Credentials::new(1000, 100);
const BOB: Credentials = Credentials::new(1001, 100); // same group as Alice
const EVE: Credentials = Credentials::new(1002, 200); // neither owner nor group

/// A fresh volume with a root-owned, world-writable `shared` directory.
fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [1; 16],
            dir_hash_key: [2; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let shared = vol
        .create(ROOT_INODE, "shared", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.set_mode(shared, 0o777, 0).unwrap();
    vol.commit().unwrap();
    vol
}

fn shared(vol: &mut Volume<MemDevice>) -> u64 {
    vol.lookup(ROOT_INODE, "shared").unwrap().unwrap().inode
}

#[test]
fn non_owners_cannot_write_into_root_but_can_into_shared() {
    let mut vol = fresh_volume();
    vol.set_credentials(ALICE);
    assert_eq!(
        vol.create(ROOT_INODE, "nope", FileType::Regular, 0o644, 1),
        Err(Error::PermissionDenied)
    );
    let dir = shared(&mut vol);
    let file = vol
        .create(dir, "alice.txt", FileType::Regular, 0o600, 1)
        .unwrap();
    let node = vol.getattr(file).unwrap().unwrap();
    assert_eq!((node.uid, node.gid), (1000, 100));
}

#[test]
fn owner_group_and_other_bits_decide_read_and_write() {
    let mut vol = fresh_volume();
    let dir = shared(&mut vol);
    vol.set_credentials(ALICE);
    let file = vol
        .create(dir, "notes", FileType::Regular, 0o640, 1)
        .unwrap();
    vol.write(file, 0, b"private", 2).unwrap();

    // Group may read but not write.
    vol.set_credentials(BOB);
    assert_eq!(vol.read(file, 0, 7).unwrap(), b"private");
    assert_eq!(vol.write(file, 0, b"x", 3), Err(Error::PermissionDenied));

    // Others may do neither.
    vol.set_credentials(EVE);
    assert_eq!(vol.read(file, 0, 7), Err(Error::PermissionDenied));
    assert_eq!(vol.write(file, 0, b"x", 3), Err(Error::PermissionDenied));

    // Root bypasses the bits.
    vol.set_credentials(Credentials::root());
    assert_eq!(vol.read(file, 0, 7).unwrap(), b"private");
}

#[test]
fn search_permission_on_a_directory_gates_lookup() {
    let mut vol = fresh_volume();
    let dir = shared(&mut vol);
    vol.set_credentials(ALICE);
    let vault = vol
        .create(dir, "vault", FileType::Directory, 0o700, 1)
        .unwrap();
    vol.create(vault, "secret", FileType::Regular, 0o600, 1)
        .unwrap();

    vol.set_credentials(BOB);
    assert_eq!(vol.lookup(vault, "secret"), Err(Error::PermissionDenied));
    assert_eq!(vol.readdir(vault), Err(Error::PermissionDenied));
}

#[test]
fn only_the_owner_may_chmod_and_only_root_may_chown() {
    let mut vol = fresh_volume();
    let dir = shared(&mut vol);
    vol.set_credentials(ALICE);
    let file = vol.create(dir, "a", FileType::Regular, 0o600, 1).unwrap();

    vol.set_credentials(BOB);
    assert_eq!(vol.set_mode(file, 0o777, 2), Err(Error::NotPermitted));
    assert_eq!(vol.chown(file, 1001, 100, 2), Err(Error::NotPermitted));

    vol.set_credentials(ALICE);
    vol.set_mode(file, 0o644, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().mode & 0o777, 0o644);
    assert_eq!(vol.chown(file, 1001, 100, 2), Err(Error::NotPermitted));

    vol.set_credentials(Credentials::root());
    vol.chown(file, 1001, 100, 3).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().uid, 1001);
}

#[test]
fn symlinks_store_and_return_their_target() {
    let mut vol = fresh_volume();
    let link = vol
        .symlink(ROOT_INODE, "latest", "shared/alice.txt", 1)
        .unwrap();
    assert_eq!(vol.readlink(link).unwrap(), "shared/alice.txt");
    assert_eq!(
        vol.lookup(ROOT_INODE, "latest").unwrap().unwrap().file_type,
        FileType::Symlink
    );

    let file = vol
        .create(ROOT_INODE, "plain", FileType::Regular, 0o644, 1)
        .unwrap();
    assert_eq!(vol.readlink(file), Err(Error::NotASymlink));
    // A target longer than the inode can hold is stored as data, up to PATH_MAX - 1 bytes.
    let long = "x".repeat(4000);
    let link = vol.symlink(ROOT_INODE, "long", &long, 1).unwrap();
    assert_eq!(vol.readlink(link).unwrap(), long);
    assert_eq!(
        vol.symlink(ROOT_INODE, "huge", &"x".repeat(4096), 1),
        Err(Error::NameTooLong)
    );
}

#[test]
fn hard_links_share_data_and_free_it_only_with_the_last_name() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let file = vol
        .create(ROOT_INODE, "one", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.write(file, 0, &[0x42; 3000], 1).unwrap();
    vol.link(ROOT_INODE, "two", file, 2).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().nlink, 2);
    assert_eq!(vol.lookup(ROOT_INODE, "two").unwrap().unwrap().inode, file);

    vol.write(file, 0, &[0x43; 10], 3).unwrap();
    vol.unlink(ROOT_INODE, "one", 4).unwrap();
    assert_eq!(vol.getattr(file).unwrap().unwrap().nlink, 1);
    assert_eq!(vol.read(file, 0, 3000).unwrap()[..10], [0x43; 10]);
    vol.commit().unwrap();
    assert!(
        vol.free_blocks() < baseline,
        "data survives while a name remains"
    );

    vol.unlink(ROOT_INODE, "two", 5).unwrap();
    vol.commit().unwrap();
    assert_eq!(vol.free_blocks(), baseline);
}

#[test]
fn hard_links_to_directories_are_refused() {
    let mut vol = fresh_volume();
    let dir = shared(&mut vol);
    assert_eq!(
        vol.link(ROOT_INODE, "dirlink", dir, 1),
        Err(Error::IsADirectory)
    );
}

#[test]
fn symlinks_and_hard_links_survive_remount() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "data", FileType::Regular, 0o644, 1)
        .unwrap();
    vol.write(file, 0, b"payload", 1).unwrap();
    vol.symlink(ROOT_INODE, "ptr", "data", 1).unwrap();
    vol.link(ROOT_INODE, "alias", file, 1).unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    let ptr = vol.lookup(ROOT_INODE, "ptr").unwrap().unwrap().inode;
    assert_eq!(vol.readlink(ptr).unwrap(), "data");
    let alias = vol.lookup(ROOT_INODE, "alias").unwrap().unwrap().inode;
    assert_eq!(alias, file);
    assert_eq!(vol.getattr(file).unwrap().unwrap().nlink, 2);
    assert_eq!(vol.read(file, 0, 7).unwrap(), b"payload");
}
