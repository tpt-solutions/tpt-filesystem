// SPDX-License-Identifier: MIT OR Apache-2.0
//! Self-healing from snapshots through the public API.

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::extent;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

const BLOCK: u64 = 1024;
const LEN: usize = 3 * 1024;

fn payload() -> Vec<u8> {
    (0..LEN).map(|i| (i * 11 % 251) as u8).collect()
}

/// A device with `f` (three blocks) written, and optionally a snapshot of it.
fn populated(with_snapshot: bool) -> MemDevice {
    let mut dev = MemDevice::new(2 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: BLOCK as u32,
            uuid: [4; 16],
            dir_hash_key: [4; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let f = vol
        .create(ROOT_INODE, "f", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(f, 0, &payload(), 0).unwrap();
    if with_snapshot {
        vol.snapshot("good").unwrap();
    }
    vol.commit().unwrap();
    vol.into_device()
}

/// Physical block of logical block `index` of the file "f" in the default subvolume.
fn physical_of(dev: MemDevice, index: u64) -> (MemDevice, u64, u64) {
    let mut vol = Volume::open(dev).unwrap();
    let ino = vol.lookup(ROOT_INODE, "f").unwrap().unwrap().inode;
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    let physical = extent::lookup(&mut store, 1, ino, FileBlock::new(index))
        .unwrap()
        .expect("mapped")
        .physical
        .get();
    (store.into_device(), ino, physical)
}

/// Flips one byte of logical block `index` of "f" on the device.
fn damage(dev: MemDevice, index: u64) -> (MemDevice, u64) {
    let (mut dev, ino, physical) = physical_of(dev, index);
    let offset = physical * BLOCK + 17;
    let mut byte = [0u8; 1];
    dev.read_at(offset, &mut byte).unwrap();
    byte[0] ^= 0x40;
    dev.write_at(offset, &byte).unwrap();
    (dev, ino)
}

#[test]
fn a_damaged_block_is_rewritten_from_the_snapshot() {
    let (dev, ino) = damage(populated(true), 1);
    let mut vol = Volume::open(dev).unwrap();
    assert_eq!(vol.scrub().errors.len(), 1, "one block is damaged");

    let report = vol.repair_from_snapshots().unwrap();
    assert_eq!(report.repaired, [(ino, 1)]);
    assert!(report.unrepairable.is_empty());
    assert_eq!(vol.read(ino, 0, LEN).unwrap(), payload());

    vol.commit().unwrap();
    assert!(
        vol.scrub().is_clean(),
        "nothing is damaged after the repair"
    );
}

#[test]
fn a_read_of_a_damaged_block_repairs_it_from_the_snapshot() {
    let (dev, ino) = damage(populated(true), 1);
    let mut vol = Volume::open(dev).unwrap();

    // No explicit repair: the read itself returns the good data and heals the block.
    assert_eq!(vol.read(ino, 0, LEN).unwrap(), payload());
    vol.sync().unwrap();
    assert!(vol.scrub().is_clean(), "the block was rewritten");

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(
        vol.read(ino, 0, LEN).unwrap(),
        payload(),
        "survives remount"
    );
}

#[test]
fn a_read_on_a_read_only_volume_fails_and_writes_nothing() {
    let (dev, ino) = damage(populated(true), 1);
    let mut vol = Volume::open(dev).unwrap();
    vol.set_read_only(true);

    assert_eq!(vol.read(ino, 0, LEN), Err(Error::ChecksumMismatch));
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.scrub().errors.len(), 1, "the image was not repaired");
}

#[test]
fn a_read_of_a_damaged_block_without_a_good_copy_still_fails() {
    let (dev, ino) = damage(populated(false), 1);
    let mut vol = Volume::open(dev).unwrap();
    assert_eq!(vol.read(ino, 0, LEN), Err(Error::ChecksumMismatch));
    assert_eq!(vol.scrub().errors.len(), 1, "the damage is left in place");
}

#[test]
fn a_read_of_a_read_only_snapshot_does_not_repair() {
    let dev = populated(true);
    let mut vol = Volume::open(dev).unwrap();
    let ino = vol.lookup(ROOT_INODE, "f").unwrap().unwrap().inode;
    let snapshot = vol
        .subvolumes()
        .unwrap()
        .into_iter()
        .find(|s| s.read_only)
        .expect("a snapshot exists")
        .id;

    // Damage the snapshot's copy of block 1. The live copy stays intact.
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    let copy = extent::lookup(&mut store, snapshot, ino, FileBlock::new(1))
        .unwrap()
        .expect("the snapshot maps the block")
        .physical
        .get();
    let mut dev = store.into_device();
    let mut byte = [0u8; 1];
    dev.read_at(copy * BLOCK + 5, &mut byte).unwrap();
    byte[0] ^= 0x01;
    dev.write_at(copy * BLOCK + 5, &byte).unwrap();

    // The read-only view has no good copy to use and may not write, so the read fails.
    let mut view = Volume::open_subvolume(dev, snapshot).unwrap();
    assert_eq!(view.read(ino, 0, LEN), Err(Error::ChecksumMismatch));
    assert_eq!(
        view.scrub().errors.len(),
        1,
        "the snapshot's damage is still there"
    );
}

#[test]
fn a_damaged_block_with_no_snapshot_is_reported_unrepairable() {
    let (dev, ino) = damage(populated(false), 1);
    let mut vol = Volume::open(dev).unwrap();
    let report = vol.repair_from_snapshots().unwrap();
    assert!(report.repaired.is_empty());
    assert_eq!(report.unrepairable, [(ino, 1)]);
    assert_eq!(vol.read(ino, 0, LEN), Err(Error::ChecksumMismatch));
}

#[test]
fn a_block_damaged_in_both_copies_is_unrepairable() {
    let (dev, ino) = damage(populated(true), 2);

    // Damage the snapshot's copy of the same file block as well.
    let mut store = BlockStore::open(dev).unwrap();
    let snapshot = tpt_filesystem_core::subvolume::list(&mut store)
        .unwrap()
        .into_iter()
        .find(|s| s.read_only)
        .expect("a snapshot exists")
        .id;
    let copy = extent::lookup(&mut store, snapshot, ino, FileBlock::new(2))
        .unwrap()
        .expect("the snapshot maps the block")
        .physical
        .get();
    let mut dev = store.into_device();
    let mut byte = [0u8; 1];
    dev.read_at(copy * BLOCK + 5, &mut byte).unwrap();
    byte[0] ^= 0x01;
    dev.write_at(copy * BLOCK + 5, &byte).unwrap();

    let mut vol = Volume::open(dev).unwrap();
    let report = vol.repair_from_snapshots().unwrap();
    assert!(report.repaired.is_empty());
    assert_eq!(report.unrepairable, [(ino, 2)]);
    assert_eq!(vol.read(ino, 0, LEN), Err(Error::ChecksumMismatch));
}

#[test]
fn a_repair_survives_remount() {
    let (dev, ino) = damage(populated(true), 0);
    let mut vol = Volume::open(dev).unwrap();
    vol.repair_from_snapshots().unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(vol.read(ino, 0, LEN).unwrap(), payload());
}
