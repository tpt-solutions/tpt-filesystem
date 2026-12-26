// SPDX-License-Identifier: MIT OR Apache-2.0
//! Torn writes: power is lost halfway through one write.
//!
//! The crash tests drop whole writes. This device keeps the first half of one chosen write
//! and drops everything after it. At every write point, the image must mount, its checksums
//! must verify, and the consistency check must pass. Torn data must not reach a committed
//! tree, because every change is copy-on-write and the superblock is switched last.

use std::cell::Cell;
use std::rc::Rc;

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Result;
use tpt_filesystem_core::fsck::Problem;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const DEVICE_BYTES: usize = 1024 * 1024;

/// A device that tears one write, keeping its first half, and then drops every later write.
struct TornDevice {
    inner: MemDevice,
    /// Index of the write to tear, counted from the device's creation. `None` never tears.
    tear_at: Option<u64>,
    writes: u64,
    /// Shared so the workload can see that power was lost.
    crashed: Rc<Cell<bool>>,
}

impl TornDevice {
    fn new(inner: MemDevice, tear_at: Option<u64>, crashed: Rc<Cell<bool>>) -> Self {
        Self {
            inner,
            tear_at,
            writes: 0,
            crashed,
        }
    }
}

impl BlockDevice for TornDevice {
    fn size_bytes(&self) -> u64 {
        self.inner.size_bytes()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<()> {
        if self.crashed.get() {
            return Ok(());
        }
        let index = self.writes;
        self.writes += 1;
        if self.tear_at == Some(index) {
            self.crashed.set(true);
            let half = buf.len() / 2;
            return self.inner.write_at(offset, &buf[..half]);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<()> {
        if self.crashed.get() {
            Ok(())
        } else {
            self.inner.flush()
        }
    }
}

/// One step of the workload.
type Step = fn(&mut Volume<TornDevice>) -> Result<()>;

fn formatted() -> MemDevice {
    let mut image = MemDevice::new(DEVICE_BYTES);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [5; 16],
            dir_hash_key: [6; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    image
}

/// Runs a workload on a device that tears write `tear_at`. The workload stops once the
/// device has crashed, as a power loss would stop it. Returns the image and the number of
/// writes the run issued.
fn run(tear_at: Option<u64>) -> (MemDevice, u64) {
    let crashed = Rc::new(Cell::new(false));
    let mut vol = Volume::open(TornDevice::new(formatted(), tear_at, crashed.clone())).unwrap();
    let _ = vol.create_root(1);
    let steps: [Step; 4] = [
        |v| {
            let a = v.create(ROOT_INODE, "a", FileType::Regular, 0o644, 2)?;
            v.write(a, 0, &[1; 1500], 2)?;
            v.sync()
        },
        |v| {
            let b = v.create(ROOT_INODE, "b", FileType::Regular, 0o644, 3)?;
            v.write(b, 0, &[2; 2600], 3)?;
            v.commit()
        },
        |v| {
            let a = v.lookup(ROOT_INODE, "a")?.unwrap().inode;
            v.write(a, 700, &[3; 1300], 4)?;
            v.sync()
        },
        |v| {
            v.unlink(ROOT_INODE, "b", 5)?;
            v.commit()
        },
    ];
    for step in steps {
        if crashed.get() {
            break;
        }
        let _ = step(&mut vol);
    }
    let dev = vol.into_device();
    let writes = dev.writes;
    (dev.inner, writes)
}

#[test]
fn every_torn_write_leaves_a_mountable_consistent_image() {
    let (_, total) = run(None);
    assert!(total > 20, "workload too small: {total} writes");

    for tear in 0..total {
        let (image, _) = run(Some(tear));
        let mut vol = Volume::open(TornDevice::new(image, None, Rc::new(Cell::new(false))))
            .unwrap_or_else(|e| panic!("tear at write {tear}: image does not mount: {e}"));
        let scrub = vol.scrub();
        assert!(
            scrub.is_clean(),
            "tear at write {tear}: scrub found {:?}",
            scrub.errors
        );
        let report = vol
            .fsck()
            .unwrap_or_else(|e| panic!("tear at write {tear}: fsck failed: {e}"));
        // Before the first durable point there is no root directory, and that is the only
        // tree problem a consistency check may report for such an image. A tear inside a
        // superblock copy leaves that copy damaged, which the check reports too; the other
        // copy still mounts the image.
        let root_exists = vol.getattr(ROOT_INODE).unwrap().is_some();
        let acceptable = |p: &Problem| match p {
            Problem::RootMissing { .. } => !root_exists,
            Problem::SuperblockCopyDamaged { .. } => true,
            _ => false,
        };
        assert!(
            report.problems.iter().all(acceptable),
            "tear at write {tear}: fsck found {:?}",
            report.problems
        );
    }
}
