// SPDX-License-Identifier: MIT OR Apache-2.0
//! Rename through the public API: POSIX rules for names, types, and directory loops.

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
            uuid: [3; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol
}

fn child(vol: &mut Volume<MemDevice>, dir: u64, name: &str) -> u64 {
    vol.lookup(dir, name).unwrap().unwrap().inode
}

fn names(vol: &mut Volume<MemDevice>, dir: u64) -> Vec<String> {
    let mut names: Vec<String> = vol
        .readdir(dir)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

#[test]
fn renames_within_a_directory_and_keeps_the_inode() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, b"content", 0).unwrap();

    vol.rename(ROOT_INODE, "a", ROOT_INODE, "b", 1).unwrap();
    assert_eq!(vol.lookup(ROOT_INODE, "a").unwrap(), None);
    assert_eq!(child(&mut vol, ROOT_INODE, "b"), file);
    assert_eq!(vol.read(file, 0, 7).unwrap(), b"content");
}

#[test]
fn renaming_a_name_to_itself_is_a_no_op() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "same", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.rename(ROOT_INODE, "same", ROOT_INODE, "same", 1)
        .unwrap();
    assert_eq!(child(&mut vol, ROOT_INODE, "same"), file);
}

#[test]
fn moves_a_file_across_directories() {
    let mut vol = fresh_volume();
    let from = vol
        .create(ROOT_INODE, "from", FileType::Directory, 0o755, 0)
        .unwrap();
    let to = vol
        .create(ROOT_INODE, "to", FileType::Directory, 0o755, 0)
        .unwrap();
    let file = vol.create(from, "f", FileType::Regular, 0o644, 0).unwrap();

    vol.rename(from, "f", to, "g", 1).unwrap();
    assert!(names(&mut vol, from).is_empty());
    assert_eq!(names(&mut vol, to), ["g"]);
    assert_eq!(child(&mut vol, to, "g"), file);
}

#[test]
fn replacing_a_file_frees_the_old_target() {
    let mut vol = fresh_volume();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let old = vol
        .create(ROOT_INODE, "target", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(old, 0, &[1; 4096], 0).unwrap();
    let new = vol
        .create(ROOT_INODE, "source", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(new, 0, b"winner", 0).unwrap();
    vol.commit().unwrap();

    vol.rename(ROOT_INODE, "source", ROOT_INODE, "target", 1)
        .unwrap();
    assert_eq!(child(&mut vol, ROOT_INODE, "target"), new);
    assert_eq!(vol.getattr(old).unwrap(), None);
    assert_eq!(vol.read(new, 0, 6).unwrap(), b"winner");
    vol.commit().unwrap();

    vol.unlink(ROOT_INODE, "target", 2).unwrap();
    vol.commit().unwrap();
    assert_eq!(
        vol.free_blocks(),
        baseline,
        "no blocks leak after replacement"
    );
}

#[test]
fn type_rules_are_enforced_for_replacement() {
    let mut vol = fresh_volume();
    let dir = vol
        .create(ROOT_INODE, "dir", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.create(ROOT_INODE, "file", FileType::Regular, 0o644, 0)
        .unwrap();

    assert_eq!(
        vol.rename(ROOT_INODE, "file", ROOT_INODE, "dir", 1),
        Err(Error::IsADirectory)
    );
    assert_eq!(
        vol.rename(ROOT_INODE, "dir", ROOT_INODE, "file", 1),
        Err(Error::NotADirectory)
    );

    vol.create(dir, "inner", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.create(ROOT_INODE, "other", FileType::Directory, 0o755, 0)
        .unwrap();
    assert_eq!(
        vol.rename(ROOT_INODE, "other", ROOT_INODE, "dir", 1),
        Err(Error::DirectoryNotEmpty)
    );
}

#[test]
fn a_directory_can_replace_an_empty_directory() {
    let mut vol = fresh_volume();
    let moved = vol
        .create(ROOT_INODE, "moved", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.create(ROOT_INODE, "empty", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.create(moved, "kept", FileType::Regular, 0o644, 0)
        .unwrap();

    vol.rename(ROOT_INODE, "moved", ROOT_INODE, "empty", 1)
        .unwrap();
    assert_eq!(child(&mut vol, ROOT_INODE, "empty"), moved);
    assert_eq!(names(&mut vol, moved), ["kept"]);
}

#[test]
fn moving_a_directory_between_parents_moves_its_link_counts() {
    let mut vol = fresh_volume();
    let left = vol
        .create(ROOT_INODE, "left", FileType::Directory, 0o755, 0)
        .unwrap();
    let right = vol
        .create(ROOT_INODE, "right", FileType::Directory, 0o755, 0)
        .unwrap();
    let mover = vol
        .create(left, "mover", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.create(mover, "inside", FileType::Regular, 0o644, 0)
        .unwrap();

    assert_eq!(vol.getattr(left).unwrap().unwrap().nlink, 3);
    assert_eq!(vol.getattr(right).unwrap().unwrap().nlink, 2);

    vol.rename(left, "mover", right, "mover", 1).unwrap();
    assert_eq!(vol.getattr(left).unwrap().unwrap().nlink, 2);
    assert_eq!(vol.getattr(right).unwrap().unwrap().nlink, 3);
    // The moved directory still works, with its contents.
    assert_eq!(names(&mut vol, mover), ["inside"]);
}

#[test]
fn a_directory_cannot_move_into_its_own_subtree() {
    let mut vol = fresh_volume();
    let outer = vol
        .create(ROOT_INODE, "outer", FileType::Directory, 0o755, 0)
        .unwrap();
    let inner = vol
        .create(outer, "inner", FileType::Directory, 0o755, 0)
        .unwrap();
    let deep = vol
        .create(inner, "deep", FileType::Directory, 0o755, 0)
        .unwrap();

    assert_eq!(
        vol.rename(ROOT_INODE, "outer", deep, "loop", 1),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        vol.rename(ROOT_INODE, "outer", outer, "loop", 1),
        Err(Error::InvalidArgument)
    );
    // Nothing moved.
    assert_eq!(child(&mut vol, ROOT_INODE, "outer"), outer);
}

#[test]
fn hard_links_to_the_same_file_make_rename_a_no_op() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.link(ROOT_INODE, "b", file, 0).unwrap();

    vol.rename(ROOT_INODE, "a", ROOT_INODE, "b", 1).unwrap();
    assert_eq!(names(&mut vol, ROOT_INODE), ["a", "b"]);
    assert_eq!(vol.getattr(file).unwrap().unwrap().nlink, 2);
}

#[test]
fn rename_needs_write_and_search_on_both_directories() {
    let mut vol = fresh_volume();
    let locked = vol
        .create(ROOT_INODE, "locked", FileType::Directory, 0o755, 0)
        .unwrap();
    vol.create(locked, "file", FileType::Regular, 0o644, 0)
        .unwrap();

    vol.set_credentials(Credentials::new(1000, 100));
    assert_eq!(
        vol.rename(locked, "file", ROOT_INODE, "moved", 1),
        Err(Error::PermissionDenied)
    );
}

#[test]
fn renames_survive_remount() {
    let mut vol = fresh_volume();
    let file = vol
        .create(ROOT_INODE, "before", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.rename(ROOT_INODE, "before", ROOT_INODE, "after", 1)
        .unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.lookup(ROOT_INODE, "before").unwrap(), None);
    assert_eq!(child(&mut vol, ROOT_INODE, "after"), file);
}
