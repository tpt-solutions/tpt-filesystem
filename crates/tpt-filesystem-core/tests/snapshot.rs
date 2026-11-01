// SPDX-License-Identifier: MIT OR Apache-2.0
//! Snapshots through the public API: read-only copies that do not follow the source.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const LEN: usize = 2500;

fn payload() -> Vec<u8> {
    (0..LEN).map(|i| (i * 7 % 251) as u8).collect()
}

/// A device with `docs/a` (2500 bytes, one xattr) and nothing else.
fn populated() -> MemDevice {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [5; 16],
            dir_hash_key: [5; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let docs = vol
        .create(ROOT_INODE, "docs", FileType::Directory, 0o755, 0)
        .unwrap();
    let a = vol.create(docs, "a", FileType::Regular, 0o644, 0).unwrap();
    vol.write(a, 0, &payload(), 0).unwrap();
    vol.setxattr(a, "user.tag", b"v1", 0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

fn file_a<D: tpt_filesystem_core::block::BlockDevice>(vol: &mut Volume<D>) -> u64 {
    let docs = vol.lookup(ROOT_INODE, "docs").unwrap().unwrap().inode;
    vol.lookup(docs, "a").unwrap().unwrap().inode
}

#[test]
fn a_snapshot_holds_the_data_and_refuses_writes() {
    let mut vol = Volume::open(populated()).unwrap();
    let id = vol.snapshot("before").unwrap();
    vol.commit().unwrap();

    let mut snap = Volume::open_subvolume(vol.into_device(), id).unwrap();
    let a = file_a(&mut snap);
    assert_eq!(snap.read(a, 0, LEN).unwrap(), payload());
    assert_eq!(snap.getxattr(a, "user.tag").unwrap(), b"v1");

    assert_eq!(snap.write(a, 0, b"x", 1), Err(Error::ReadOnly));
    assert_eq!(
        snap.create(ROOT_INODE, "new", FileType::Regular, 0o644, 1),
        Err(Error::ReadOnly)
    );
    assert_eq!(snap.setxattr(a, "user.x", b"y", 1), Err(Error::ReadOnly));
}

#[test]
fn a_snapshot_does_not_follow_later_changes_to_the_source() {
    let mut vol = Volume::open(populated()).unwrap();
    let id = vol.snapshot("frozen").unwrap();
    let a = file_a(&mut vol);
    vol.write(a, 0, &[0xFF; LEN], 1).unwrap();
    vol.commit().unwrap();
    let dev = vol.into_device();

    let mut snap = Volume::open_subvolume(dev, id).unwrap();
    let a_snap = file_a(&mut snap);
    assert_eq!(snap.read(a_snap, 0, LEN).unwrap(), payload());

    let mut live = Volume::open_subvolume(snap.into_device(), 1).unwrap();
    let a_live = file_a(&mut live);
    assert_eq!(live.read(a_live, 0, LEN).unwrap(), vec![0xFF; LEN]);
}

#[test]
fn snapshots_get_increasing_ids_and_are_listed() {
    let mut vol = Volume::open(populated()).unwrap();
    let first = vol.snapshot("one").unwrap();
    let second = vol.snapshot("two").unwrap();
    assert!(second > first);
    assert_eq!(vol.snapshot("one"), Err(Error::AlreadyExists));

    let listed = vol.subvolumes().unwrap();
    let names: Vec<&str> = listed.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["default", "one", "two"]);
    assert!(listed.iter().skip(1).all(|s| s.read_only));
}

#[test]
fn a_snapshot_costs_its_data_blocks() {
    let mut vol = Volume::open(populated()).unwrap();
    vol.commit().unwrap();
    let before = vol.free_blocks();
    vol.snapshot("copy").unwrap();
    vol.commit().unwrap();
    // The file occupies three 1 KiB blocks, and the copy gets its own.
    assert!(
        vol.free_blocks() + 3 <= before,
        "the copy needs its own blocks"
    );
}

#[test]
fn a_read_only_snapshot_cannot_be_snapshotted_again() {
    let mut vol = Volume::open(populated()).unwrap();
    let id = vol.snapshot("ro").unwrap();
    vol.commit().unwrap();
    let mut snap = Volume::open_subvolume(vol.into_device(), id).unwrap();
    assert_eq!(snap.snapshot("nested"), Err(Error::ReadOnly));
}

#[test]
fn snapshot_records_survive_remount() {
    let mut vol = Volume::open(populated()).unwrap();
    let id = vol.snapshot("kept").unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    let listed = vol.subvolumes().unwrap();
    assert!(
        listed
            .iter()
            .any(|s| s.id == id && s.name == "kept" && s.read_only)
    );
    let snap = Volume::open_subvolume(vol.into_device(), id).unwrap();
    assert_eq!(snap.subvolume_id(), id);
}
