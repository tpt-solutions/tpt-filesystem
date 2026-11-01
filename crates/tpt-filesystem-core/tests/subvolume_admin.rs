// SPDX-License-Identifier: MIT OR Apache-2.0
//! Subvolume administration: writable copies, deletion, usage counts, and verified mount.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::{SubvolumeUsage, Volume};

const LEN: usize = 2500;

/// A device with one 2500-byte file in the default subvolume, committed.
fn populated() -> MemDevice {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [7; 16],
            dir_hash_key: [7; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    let payload: Vec<u8> = (0..LEN).map(|i| (i % 251) as u8).collect();
    vol.write(a, 0, &payload, 0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

#[test]
fn a_writable_copy_accepts_writes_while_a_snapshot_refuses_them() {
    let mut vol = Volume::open(populated()).unwrap();
    let rw = vol.copy_subvolume("rw", false).unwrap();
    let ro = vol.snapshot("ro").unwrap();
    vol.commit().unwrap();
    let dev = vol.into_device();

    let mut writable = Volume::open_subvolume(dev, rw).unwrap();
    let a = writable.lookup(ROOT_INODE, "a").unwrap().unwrap().inode;
    writable.write(a, 0, b"changed", 1).unwrap();
    writable.commit().unwrap();

    let mut snap = Volume::open_subvolume(writable.into_device(), ro).unwrap();
    let a = snap.lookup(ROOT_INODE, "a").unwrap().unwrap().inode;
    assert_eq!(snap.write(a, 0, b"x", 1), Err(Error::ReadOnly));
    assert_eq!(snap.read(a, 0, 7).unwrap(), (0..7u8).collect::<Vec<u8>>());
}

#[test]
fn deleting_a_snapshot_returns_its_blocks_and_removes_its_record() {
    let mut vol = Volume::open(populated()).unwrap();
    vol.commit().unwrap();
    let baseline = vol.free_blocks();

    let id = vol.snapshot("doomed").unwrap();
    vol.commit().unwrap();
    assert!(vol.free_blocks() < baseline, "the copy takes space");

    vol.delete_subvolume(id).unwrap();
    vol.commit().unwrap();
    assert_eq!(
        vol.free_blocks(),
        baseline,
        "every block of the copy is released"
    );
    assert!(vol.subvolumes().unwrap().iter().all(|s| s.id != id));
    assert!(vol.reference_counts().unwrap().values().all(|&n| n == 1));

    let dev = vol.into_device();
    assert_eq!(Volume::open_subvolume(dev, id).err(), Some(Error::NotFound));
}

#[test]
fn the_default_and_the_mounted_subvolume_cannot_be_deleted() {
    let mut vol = Volume::open(populated()).unwrap();
    let id = vol.snapshot("keep").unwrap();
    assert_eq!(vol.delete_subvolume(1), Err(Error::InvalidArgument));
    assert_eq!(vol.delete_subvolume(9999), Err(Error::NotFound));
    vol.commit().unwrap();

    let mut snap = Volume::open_subvolume(vol.into_device(), id).unwrap();
    assert_eq!(snap.delete_subvolume(id), Err(Error::InvalidArgument));
}

#[test]
fn usage_counts_the_blocks_each_subvolume_holds() {
    let mut vol = Volume::open(populated()).unwrap();
    let default = vol.subvolume_usage(1).unwrap();
    assert_eq!(default.data_blocks, 3, "2500 bytes in 1 KiB blocks");
    assert!(
        default.metadata_blocks >= 3,
        "inode, directory and extent trees"
    );

    let id = vol.snapshot("count").unwrap();
    vol.commit().unwrap();
    let copy: SubvolumeUsage = vol.subvolume_usage(id).unwrap();
    assert_eq!(copy.data_blocks, default.data_blocks);
}

#[test]
fn a_verified_mount_of_a_clean_image_reports_no_damage() {
    let (mut vol, report) = Volume::open_verified(populated()).unwrap();
    assert!(report.is_clean());
    assert_eq!(report.data_blocks, 3);
    assert!(vol.lookup(ROOT_INODE, "a").unwrap().is_some());
}
