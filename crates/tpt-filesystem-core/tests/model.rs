// SPDX-License-Identifier: MIT OR Apache-2.0
//! Randomized model check. A seeded generator applies random operations to a volume and to a
//! simple in-memory model of the same namespace. After every checkpoint the volume must
//! match the model, pass the consistency checker, and survive a remount. The generator is
//! deterministic, so a failing seed reproduces.

use std::collections::HashMap;

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

/// Names are drawn from a small set, so creates, links and renames collide often.
const NAMES: usize = 8;
const MAX_LEN: usize = 3000;

/// xorshift64: a small deterministic generator.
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
}

fn name(i: usize) -> String {
    format!("f{i}")
}

/// The model: each name maps to a file, and files hold their bytes. Hard links share a file.
#[derive(Default)]
struct Model {
    names: HashMap<String, usize>,
    files: Vec<Vec<u8>>,
}

impl Model {
    fn file_of(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }
}

fn fresh_device() -> MemDevice {
    let mut dev = MemDevice::new(4 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [0xD; 16],
            dir_hash_key: [0xD; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

fn inode_of(vol: &mut Volume<MemDevice>, name: &str) -> Option<u64> {
    vol.lookup(ROOT_INODE, name).unwrap().map(|e| e.inode)
}

/// Checks the volume against the model, and the volume's own consistency.
fn verify(vol: &mut Volume<MemDevice>, model: &Model, step: usize) {
    for i in 0..NAMES {
        let n = name(i);
        match (model.file_of(&n), inode_of(vol, &n)) {
            (None, None) => {}
            (Some(file), Some(ino)) => {
                let want = &model.files[file];
                let attr = vol.getattr(ino).unwrap().unwrap();
                assert_eq!(attr.size, want.len() as u64, "step {step}: size of {n}");
                let got = vol.read(ino, 0, want.len()).unwrap();
                assert_eq!(&got, want, "step {step}: contents of {n}");
            }
            (want, got) => panic!("step {step}: {n} model {want:?} volume {got:?}"),
        }
    }
    let report = vol.fsck().unwrap();
    assert!(report.is_clean(), "step {step}: {:?}", report.problems);
}

fn run(seed: u64, steps: usize) {
    let mut rng = Rng(seed | 1);
    let mut model = Model::default();
    let mut vol = Volume::open(fresh_device()).unwrap();
    let mut now = 1u64;

    for step in 0..steps {
        now += 1;
        match rng.below(10) {
            0 | 1 => {
                // Create a file. An existing name must fail with AlreadyExists.
                let n = name(rng.below(NAMES));
                let res = vol.create(ROOT_INODE, &n, FileType::Regular, 0o644, now);
                if model.file_of(&n).is_some() {
                    assert_eq!(res, Err(Error::AlreadyExists), "step {step}");
                } else {
                    res.unwrap();
                    model.files.push(Vec::new());
                    let file = model.files.len() - 1;
                    model.names.insert(n, file);
                }
            }
            2 | 3 => {
                // Write at a random offset, possibly past the end (a hole reads as zeros).
                let n = name(rng.below(NAMES));
                if let (Some(file), Some(ino)) = (model.file_of(&n), inode_of(&mut vol, &n)) {
                    let offset = rng.below(MAX_LEN);
                    let len = 1 + rng.below(1500);
                    let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                    vol.write(ino, offset as u64, &data, now).unwrap();
                    let bytes = &mut model.files[file];
                    if bytes.len() < offset + len {
                        bytes.resize(offset + len, 0);
                    }
                    bytes[offset..offset + len].copy_from_slice(&data);
                }
            }
            4 => {
                // Truncate, shrinking or growing.
                let n = name(rng.below(NAMES));
                if let (Some(file), Some(ino)) = (model.file_of(&n), inode_of(&mut vol, &n)) {
                    let size = rng.below(MAX_LEN);
                    vol.truncate(ino, size as u64, now).unwrap();
                    model.files[file].resize(size, 0);
                }
            }
            5 => {
                // Unlink. The bytes stay while another name links them.
                let n = name(rng.below(NAMES));
                let res = vol.unlink(ROOT_INODE, &n, now);
                match model.names.remove(&n) {
                    Some(_) => res.unwrap(),
                    None => assert_eq!(res, Err(Error::NotFound), "step {step}"),
                }
            }
            6 => {
                // Hard link to an existing file.
                let src = name(rng.below(NAMES));
                let dst = name(rng.below(NAMES));
                if let (Some(file), Some(ino), None) = (
                    model.file_of(&src),
                    inode_of(&mut vol, &src),
                    model.file_of(&dst),
                ) {
                    vol.link(ROOT_INODE, &dst, ino, now).unwrap();
                    model.names.insert(dst, file);
                }
            }
            7 => {
                // Rename within the root. A replaced target loses its name.
                let src = name(rng.below(NAMES));
                let dst = name(rng.below(NAMES));
                if let Some(file) = model.file_of(&src) {
                    // POSIX: renaming a name onto itself, or onto another link of the same
                    // file, does nothing.
                    if src != dst && model.file_of(&dst) != Some(file) {
                        vol.rename(ROOT_INODE, &src, ROOT_INODE, &dst, now).unwrap();
                        model.names.remove(&src);
                        model.names.insert(dst, file);
                    }
                }
            }
            _ => {
                // Checkpoint, then verify. Sometimes remount first, so the verified state is
                // the one that survived a restart.
                vol.commit().unwrap();
                if rng.below(3) == 0 {
                    vol = Volume::open(vol.into_device()).unwrap();
                }
                verify(&mut vol, &model, step);
            }
        }
    }
    vol.commit().unwrap();
    verify(&mut vol, &model, steps);
}

#[test]
fn random_operations_match_the_model_and_stay_consistent() {
    for seed in 1..=12u64 {
        run(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), 800);
    }
}
