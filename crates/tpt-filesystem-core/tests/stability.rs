// SPDX-License-Identifier: MIT OR Apache-2.0
//! Long-running stability check (TODO Phase 7). Churns files and snapshots through many
//! commit and remount cycles, and checks as it goes that the contents survive each restart.
//! At the end everything is deleted, and the image must return to its starting free space
//! and pass the consistency checker and the scrub. That is the leak check: a block that is
//! never released shows up as lost space.
//!
//! The test is ignored by default because it runs for a while. Run it with
//!
//! ```text
//! TPT_STABILITY_SECONDS=600 cargo test -p tpt-filesystem-core --test stability -- --ignored
//! ```
//!
//! Without the variable it runs for 20 seconds. The generator is seeded, so a failure
//! reproduces with the same duration.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

/// xorshift64, as in the model test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn fresh_device() -> MemDevice {
    let mut dev = MemDevice::new(16 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [0x5A; 16],
            dir_hash_key: [0x5A; 16],
            creation_time: 0,
            log_blocks: 32,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

/// Reads `name` from the root and checks its bytes against `want`.
fn check_file(vol: &mut Volume<MemDevice>, name: &str, want: &[u8], cycle: usize) {
    let ino = vol
        .lookup(ROOT_INODE, name)
        .unwrap()
        .unwrap_or_else(|| panic!("cycle {cycle}: {name} is missing"))
        .inode;
    let got = vol.read(ino, 0, want.len() + 1).unwrap();
    assert_eq!(got.len(), want.len(), "cycle {cycle}: size of {name}");
    assert!(got == want, "cycle {cycle}: contents of {name}");
}

fn remount(vol: Volume<MemDevice>) -> Volume<MemDevice> {
    Volume::open(vol.into_device()).unwrap()
}

#[test]
#[ignore = "long-running; set TPT_STABILITY_SECONDS and run with --ignored"]
fn churn_over_many_remounts_keeps_contents_and_returns_every_block() {
    let seconds: u64 = std::env::var("TPT_STABILITY_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut now = 1u64;

    let mut vol = Volume::open(fresh_device()).unwrap();
    let baseline_free = vol.free_blocks();

    // Live files by name, and the files each cycle created, oldest first. Files are deleted
    // two cycles after they are created, so the live set stays small.
    let mut live: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut by_cycle: VecDeque<Vec<String>> = VecDeque::new();
    // Snapshots by the cycle that took them, with their subvolume ids.
    let mut snapshots: VecDeque<(usize, u64)> = VecDeque::new();
    let mut cycles = 0usize;

    while Instant::now() < deadline {
        cycles += 1;
        now += 1;

        // Create files of random size, some of them spanning several blocks.
        let mut created = Vec::new();
        for i in 0..6 {
            let name = format!("c{cycles}-{i}");
            let len = 1 + rng.below(20 * 1024);
            let data = rng.bytes(len);
            let ino = vol
                .create(ROOT_INODE, &name, FileType::Regular, 0o644, now)
                .unwrap();
            vol.write(ino, 0, &data, now).unwrap();
            live.insert(name.clone(), data);
            created.push(name);
        }
        by_cycle.push_back(created);

        // Overwrite part of an older file, possibly past its end.
        if let Some(name) = live.keys().nth(rng.below(live.len())).cloned() {
            let ino = vol.lookup(ROOT_INODE, &name).unwrap().unwrap().inode;
            let offset = rng.below(8 * 1024);
            let patch_len = 1 + rng.below(4 * 1024);
            let patch = rng.bytes(patch_len);
            vol.write(ino, offset as u64, &patch, now).unwrap();
            let bytes = live.get_mut(&name).unwrap();
            if bytes.len() < offset + patch.len() {
                bytes.resize(offset + patch.len(), 0);
            }
            bytes[offset..offset + patch.len()].copy_from_slice(&patch);
        }

        // Delete the files from two cycles ago.
        while by_cycle.len() > 2 {
            for name in by_cycle.pop_front().unwrap() {
                vol.unlink(ROOT_INODE, &name, now).unwrap();
                live.remove(&name);
            }
        }

        // A snapshot every fifth cycle, and drop the ones older than three snapshots.
        if cycles.is_multiple_of(5) {
            let id = vol.snapshot(&format!("s{cycles}")).unwrap();
            snapshots.push_back((cycles, id));
            while snapshots.len() > 3 {
                let (_, old) = snapshots.pop_front().unwrap();
                vol.delete_subvolume(old).unwrap();
            }
        }

        // Checkpoint, restart, and check every live file survived.
        vol.commit().unwrap();
        vol = remount(vol);
        for (name, want) in &live {
            check_file(&mut vol, name, want, cycles);
        }

        if cycles.is_multiple_of(10) {
            let report = vol.fsck().unwrap();
            assert!(report.is_clean(), "cycle {cycles}: {:?}", report.problems);
            let scrub = vol.scrub();
            assert!(scrub.is_clean(), "cycle {cycles}: {:?}", scrub.errors);
        }
    }

    // Leak check: delete every file and snapshot, then the image must be back where it started.
    for name in by_cycle.drain(..).flatten() {
        vol.unlink(ROOT_INODE, &name, now).unwrap();
    }
    while let Some((_, id)) = snapshots.pop_front() {
        vol.delete_subvolume(id).unwrap();
    }
    vol.commit().unwrap();
    vol = remount(vol);

    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "after churn: {:?}", report.problems);
    assert_eq!(
        vol.free_blocks(),
        baseline_free,
        "blocks were lost over {cycles} cycles"
    );
    println!("stability: {cycles} cycles in {seconds} s");
}
