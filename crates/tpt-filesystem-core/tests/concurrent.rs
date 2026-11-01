// SPDX-License-Identifier: MIT OR Apache-2.0
//! Several threads share one volume through [`SharedVolume`]. Their operations interleave, but
//! each one is atomic with respect to the others, so the result must be consistent: every file
//! a thread kept reads back as written, the consistency checker finds nothing, and the state
//! survives a remount.

use std::thread;

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::shared::SharedVolume;
use tpt_filesystem_core::volume::Volume;

const THREADS: usize = 4;
const FILES_PER_THREAD: usize = 12;

fn fresh() -> SharedVolume<MemDevice> {
    let mut dev = MemDevice::new(16 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [0x7; 16],
            dir_hash_key: [0x7; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.commit().unwrap();
    SharedVolume::new(vol)
}

fn payload(thread: usize, file: usize) -> Vec<u8> {
    let len = 300 + 97 * file;
    (0..len)
        .map(|i| (thread * 31 + file * 7 + i) as u8)
        .collect()
}

#[test]
fn threads_writing_and_removing_files_leave_a_consistent_volume() {
    let shared = fresh();
    thread::scope(|scope| {
        for t in 0..THREADS {
            let shared = &shared;
            scope.spawn(move || {
                for f in 0..FILES_PER_THREAD {
                    let name = format!("t{t}-f{f}");
                    shared.with(|vol| {
                        let ino = vol
                            .create(ROOT_INODE, &name, FileType::Regular, 0o644, 1)
                            .unwrap();
                        vol.write(ino, 0, &payload(t, f), 1).unwrap();
                    });
                    // Every other file is removed again, while the other threads keep going.
                    if f % 2 == 1 {
                        shared.with(|vol| vol.unlink(ROOT_INODE, &name, 2).unwrap());
                    }
                    // A reader on a file another thread may be creating: it must see either no
                    // such name or the complete contents.
                    let other = format!("t{}-f{f}", (t + 1) % THREADS);
                    shared.with(|vol| {
                        if let Some(entry) = vol.lookup(ROOT_INODE, &other).unwrap() {
                            let size = vol.getattr(entry.inode).unwrap().unwrap().size as usize;
                            let data = vol.read(entry.inode, 0, size).unwrap();
                            assert_eq!(data.len(), size);
                        }
                    });
                }
            });
        }
    });

    let mut vol = shared.into_inner();
    vol.commit().unwrap();
    for t in 0..THREADS {
        for f in 0..FILES_PER_THREAD {
            let name = format!("t{t}-f{f}");
            let found = vol.lookup(ROOT_INODE, &name).unwrap();
            if f % 2 == 1 {
                assert!(found.is_none(), "{name} was removed");
            } else {
                let ino = found.unwrap().inode;
                let want = payload(t, f);
                assert_eq!(vol.read(ino, 0, want.len()).unwrap(), want, "{name}");
            }
        }
    }
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "{:?}", report.problems);

    // The same state, reopened from the device.
    let mut reopened = Volume::open(vol.into_device()).unwrap();
    assert!(reopened.fsck().unwrap().is_clean());
}
