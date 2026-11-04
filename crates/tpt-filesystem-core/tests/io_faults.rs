// SPDX-License-Identifier: MIT OR Apache-2.0
//! I/O error injection.
//!
//! A device fails one read or one write with `Error::Io`, chosen by index. Every
//! failure must reach the caller as `Io`: nothing may panic, and nothing may be
//! reported as success. After a failed write the process stops, as it would after a
//! real device error, and the image must still mount. After a failed read during
//! mount, the mount either returns an error or yields the same contents as a clean
//! mount.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::{Error, Result};
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const DEVICE_BYTES: usize = 1024 * 1024;

/// A device that fails one write, and optionally one read, by index.
///
/// The write index is shared so a test can arm it after mount, when the workload's
/// first write is known. Reads are counted from the device's creation.
struct FaultDevice {
    inner: MemDevice,
    fail_write: Rc<Cell<Option<u64>>>,
    /// When set, every write from `fail_write` on fails, as on a device that has died.
    sticky: Rc<Cell<bool>>,
    writes: Rc<Cell<u64>>,
    fail_read: Option<u64>,
    reads: u64,
}

impl FaultDevice {
    fn new(inner: MemDevice, fail_read: Option<u64>) -> Self {
        Self {
            inner,
            fail_write: Rc::new(Cell::new(None)),
            sticky: Rc::new(Cell::new(false)),
            writes: Rc::new(Cell::new(0)),
            fail_read,
            reads: 0,
        }
    }
}

impl BlockDevice for FaultDevice {
    fn size_bytes(&self) -> u64 {
        self.inner.size_bytes()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let index = self.reads;
        self.reads += 1;
        if self.fail_read == Some(index) {
            return Err(Error::Io);
        }
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<()> {
        let index = self.writes.get();
        self.writes.set(index + 1);
        let fails = match self.fail_write.get() {
            Some(first) => index == first || (self.sticky.get() && index > first),
            None => false,
        };
        if fails {
            return Err(Error::Io);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<()> {
        self.inner.flush()
    }
}

/// Regular files in the root directory, by name.
type Files = BTreeMap<String, Vec<u8>>;

/// Reads the root directory, propagating every error.
fn try_files<D: BlockDevice>(vol: &mut Volume<D>) -> Result<Option<Files>> {
    if vol.getattr(ROOT_INODE)?.is_none() {
        return Ok(None);
    }
    let mut out = Files::new();
    for entry in vol.readdir(ROOT_INODE)? {
        if entry.file_type != FileType::Regular {
            continue;
        }
        let size = vol.getattr(entry.inode)?.ok_or(Error::NotFound)?.size;
        let data = vol.read(entry.inode, 0, size as usize)?;
        out.insert(entry.name, data);
    }
    Ok(Some(out))
}

/// Writes all of `data`. A short write is reported as `Io`: `Volume::write` returns a
/// short count when a failure comes after some bytes were written, as POSIX does, and
/// the caller must see that.
fn write_all<D: BlockDevice>(vol: &mut Volume<D>, ino: u64, data: &[u8], now: u64) -> Result<()> {
    if vol.write(ino, 0, data, now)? == data.len() {
        Ok(())
    } else {
        Err(Error::Io)
    }
}

/// A short workload with two durability points. It stops at the first error.
fn workload<D: BlockDevice>(vol: &mut Volume<D>) -> Result<()> {
    vol.create_root(0)?;
    let a = vol.create(ROOT_INODE, "a", FileType::Regular, 0o644, 1)?;
    write_all(vol, a, &[7; 1500], 1)?;
    vol.sync()?;
    let b = vol.create(ROOT_INODE, "b", FileType::Regular, 0o644, 2)?;
    write_all(vol, b, &[9; 2600], 2)?;
    vol.commit()?;
    Ok(())
}

fn formatted_image() -> MemDevice {
    let mut image = MemDevice::new(DEVICE_BYTES);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [4; 16],
            dir_hash_key: [5; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    image
}

/// Runs the workload, failing the write `fail_at` writes after the workload starts.
/// Returns the workload result, the number of writes it issued, and the image.
fn run(fail_at: Option<u64>) -> (Result<()>, u64, MemDevice) {
    run_with(fail_at, false)
}

/// As [`run`], and when `sticky` is set, every write from the failing one on fails.
fn run_with(fail_at: Option<u64>, sticky: bool) -> (Result<()>, u64, MemDevice) {
    let device = FaultDevice::new(formatted_image(), None);
    let writes = device.writes.clone();
    let fail = device.fail_write.clone();
    let sticky_flag = device.sticky.clone();
    let mut vol = Volume::open(device).unwrap();
    let base = writes.get();
    if let Some(k) = fail_at {
        fail.set(Some(base + k));
        sticky_flag.set(sticky);
    }
    let outcome = workload(&mut vol);
    let issued = writes.get() - base;
    (outcome, issued, vol.into_device().inner)
}

#[test]
fn a_device_that_dies_at_any_write_surfaces_as_io_and_the_image_still_mounts() {
    let (clean, total, _) = run(None);
    clean.expect("clean workload");

    // Every write from the failing one on fails. A caller that swallowed the first error
    // and kept writing would reach the image through the later ones, and must not report
    // success.
    for index in 0..total {
        let (outcome, _, image) = run_with(Some(index), true);
        assert!(
            matches!(outcome, Err(Error::Io)),
            "device died at write {index} but the workload returned {outcome:?}"
        );
        let mut vol = Volume::open(FaultDevice::new(image, None))
            .unwrap_or_else(|e| panic!("device died at write {index}: no mount: {e}"));
        try_files(&mut vol)
            .unwrap_or_else(|e| panic!("device died at write {index}: root unreadable: {e}"));
    }
}

#[test]
fn a_failed_write_surfaces_as_io_and_the_image_still_mounts() {
    let (clean, total, _) = run(None);
    clean.expect("clean workload");
    assert!(total > 10, "workload too small: {total} writes");

    for index in 0..total {
        let (outcome, _, image) = run(Some(index));
        assert!(
            matches!(outcome, Err(Error::Io)),
            "write {index} failed but the workload returned {outcome:?}"
        );

        let mut vol = Volume::open(FaultDevice::new(image, None))
            .unwrap_or_else(|e| panic!("write {index} failed: image no longer mounts: {e}"));
        try_files(&mut vol)
            .unwrap_or_else(|e| panic!("write {index} failed: root unreadable: {e}"));
    }
}

#[test]
fn a_failed_read_during_mount_is_reported_or_harmless() {
    let (clean, _, image) = run(None);
    clean.expect("clean workload");

    // Count the reads a clean mount and listing perform, then fail each one.
    let mut counter = Volume::open(FaultDevice::new(image.clone(), None)).unwrap();
    let expected = try_files(&mut counter).unwrap();
    let total_reads = counter.into_device().reads;
    assert!(total_reads > 5, "too few reads: {total_reads}");

    for index in 0..total_reads {
        match Volume::open(FaultDevice::new(image.clone(), Some(index))) {
            Err(e) => assert!(
                matches!(e, Error::Io | Error::NoValidSuperblock | Error::CorruptNode),
                "read {index} failed with an unexpected error: {e}"
            ),
            Ok(mut vol) => {
                // The fault may land on a later read, after mount. Either the listing
                // reports it, or it matches the clean contents.
                if let Ok(files) = try_files(&mut vol) {
                    assert_eq!(files, expected, "read {index} failed: contents changed");
                }
            }
        }
    }

    // Once the device behaves again, the image mounts with its clean contents.
    let mut vol = Volume::open(FaultDevice::new(image, None)).unwrap();
    assert_eq!(try_files(&mut vol).unwrap(), expected);
}
