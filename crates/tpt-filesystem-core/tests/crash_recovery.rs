// SPDX-License-Identifier: MIT OR Apache-2.0
//! Power-failure simulation at every write point.
//!
//! A workload runs against a device that silently drops every write after a chosen
//! count, which models power loss between two writes. The image is then mounted again.
//! Each crash point must mount, and its contents must equal a durable point of the
//! workload: the last completed sync or commit, or the one that was in progress.
//!
//! Torn writes within a single block are not modelled. Checksums cover that case, and
//! the intent log's checksum rejects a partially written record.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::error::Result;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

const BLOCK_SIZE: u32 = 1024;
const DEVICE_BYTES: usize = 1024 * 1024;
const STEPS: usize = 6;

/// A device that keeps only the first `writes_left` writes.
struct CrashDevice {
    inner: MemDevice,
    writes_left: u64,
    writes_applied: u64,
    crashed: Rc<Cell<bool>>,
}

impl CrashDevice {
    fn new(inner: MemDevice, crash_after: u64, crashed: Rc<Cell<bool>>) -> Self {
        Self {
            inner,
            writes_left: crash_after,
            writes_applied: 0,
            crashed,
        }
    }

    fn into_parts(self) -> (MemDevice, u64) {
        (self.inner, self.writes_applied)
    }
}

impl BlockDevice for CrashDevice {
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
        if self.writes_left == 0 {
            self.crashed.set(true);
            return Ok(());
        }
        self.writes_left -= 1;
        self.writes_applied += 1;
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

/// Regular files in the root directory, by name.
type Files = BTreeMap<String, Vec<u8>>;

/// Reads the root directory. Returns `None` if the root directory does not exist yet.
fn files<D: BlockDevice>(vol: &mut Volume<D>) -> Option<Files> {
    vol.getattr(ROOT_INODE).unwrap()?;
    let mut out = Files::new();
    for entry in vol.readdir(ROOT_INODE).unwrap() {
        if entry.file_type != FileType::Regular {
            continue;
        }
        let size = vol.getattr(entry.inode).unwrap().unwrap().size;
        let data = vol.read(entry.inode, 0, size as usize).unwrap();
        out.insert(entry.name, data);
    }
    Some(out)
}

fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len).map(|i| (seed * 31 + i * 7) as u8).collect()
}

/// Looks up a root entry. A miss is an error, not a panic: after a simulated crash the
/// workload keeps running on in-memory state, and reads can miss there.
fn child<D: BlockDevice>(vol: &mut Volume<D>, name: &str) -> Result<u64> {
    let entry = vol.lookup(ROOT_INODE, name)?;
    entry
        .map(|e| e.inode)
        .ok_or(tpt_filesystem_core::error::Error::NotFound)
}

/// One workload step. Steps are numbered from 0.
fn apply<D: BlockDevice>(vol: &mut Volume<D>, step: usize) -> Result<()> {
    match step {
        0 => {
            let a = vol.create(ROOT_INODE, "a", FileType::Regular, 0o644, 1)?;
            vol.write(a, 0, &pattern(1, 1500), 1)?;
        }
        1 => {
            let b = vol.create(ROOT_INODE, "b", FileType::Regular, 0o644, 2)?;
            vol.write(b, 0, &pattern(2, 2600), 2)?;
            let a = child(vol, "a")?;
            vol.write(a, 700, &pattern(3, 1300), 2)?;
        }
        2 => {
            let c = vol.create(ROOT_INODE, "c", FileType::Regular, 0o644, 3)?;
            vol.write(c, 0, &pattern(4, 900), 3)?;
        }
        3 => {
            vol.unlink(ROOT_INODE, "b", 4)?;
            let c = child(vol, "c")?;
            vol.write(c, 2000, &pattern(5, 500), 4)?;
        }
        4 => {
            vol.create(ROOT_INODE, "e", FileType::Regular, 0o644, 5)?;
        }
        _ => {
            let e = child(vol, "e")?;
            vol.write(e, 0, &pattern(6, 5000), 5)?;
        }
    }
    Ok(())
}

struct Run {
    device: MemDevice,
    writes: u64,
    /// `states[k]` is the durable state after the k-th durability point.
    /// `states[0]` is before the root directory exists.
    states: Vec<Option<Files>>,
    /// Durability points that returned success before any crash.
    completed: usize,
}

/// Runs the workload with a crash after `crash_after` writes.
fn run(crash_after: u64) -> Run {
    let crashed = Rc::new(Cell::new(false));
    let mut image = MemDevice::new(DEVICE_BYTES);
    format(
        &mut image,
        &FormatOptions {
            block_size: BLOCK_SIZE,
            uuid: [8; 16],
            dir_hash_key: [3; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    let dev = CrashDevice::new(image, crash_after, crashed.clone());
    let mut vol = Volume::open(dev).unwrap();

    let mut states: Vec<Option<Files>> = vec![None];
    let mut completed = 0;

    // Durability point 0: the root directory.
    states.push(Some(Files::new()));
    let created = vol.create_root(0);
    if !crashed.get() {
        created.expect("create_root");
        completed += 1;
    }

    for step in 0..STEPS {
        if crashed.get() {
            break;
        }
        let applied = apply(&mut vol, step);
        if crashed.get() {
            break;
        }
        applied.expect("workload step");

        // The state this durability point would persist, recorded before it runs.
        states.push(files(&mut vol));
        let durable = if step == 2 { vol.commit() } else { vol.sync() };
        if crashed.get() {
            break;
        }
        durable.expect("durability point");
        completed += 1;
    }

    let (device, writes) = vol.into_device().into_parts();
    Run {
        device,
        writes,
        states,
        completed,
    }
}

#[test]
fn every_crash_point_recovers_to_a_durable_state() {
    let full = run(u64::MAX);
    assert_eq!(full.completed, STEPS + 1);
    assert!(
        full.writes > 100,
        "workload too small: {} writes",
        full.writes
    );

    for crash_after in 0..=full.writes {
        let run = run(crash_after);
        let c = run.completed;
        let mut vol = Volume::open(run.device)
            .unwrap_or_else(|e| panic!("crash after {crash_after} writes: mount failed: {e}"));
        let recovered = files(&mut vol);

        let allowed =
            run.states.get(c) == Some(&recovered) || run.states.get(c + 1) == Some(&recovered);
        assert!(
            allowed,
            "crash after {crash_after} writes: recovered state is not a durable point (completed {c})"
        );
    }
}

#[test]
fn an_uncrashed_run_recovers_its_final_state() {
    let full = run(u64::MAX);
    let mut vol = Volume::open(full.device).unwrap();
    assert_eq!(files(&mut vol), *full.states.last().unwrap());
}
