// SPDX-License-Identifier: MIT OR Apache-2.0
//! Robustness against hostile input: random streams and randomly damaged images must give
//! errors, never panics.
//!
//! The generator is a fixed-seed xorshift, so a failure can be reproduced by its seed.

#![cfg(all(feature = "std", feature = "sha256"))]

use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::send::{receive, send};
use tpt_filesystem_core::volume::Volume;

const NOW: u64 = 42;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn formatted() -> MemDevice {
    let mut image = MemDevice::new(1 << 20);
    format(
        &mut image,
        &FormatOptions {
            block_size: 1024,
            uuid: [1; 16],
            dir_hash_key: [2; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .unwrap();
    image
}

/// An image with a small tree in it, to damage.
fn populated() -> MemDevice {
    let mut vol = Volume::open(formatted()).unwrap();
    vol.create_root(NOW).unwrap();
    let dir = vol
        .create(ROOT_INODE, "d", FileType::Directory, 0o755, NOW)
        .unwrap();
    for i in 0..8 {
        let name = format!("f{i}");
        let f = vol
            .create(dir, &name, FileType::Regular, 0o644, NOW)
            .unwrap();
        vol.write(f, 0, &vec![i as u8; 1500], NOW).unwrap();
    }
    vol.setxattr(dir, "user.k", b"v", NOW).unwrap();
    vol.commit().unwrap();
    vol.into_device()
}

#[test]
fn random_streams_are_refused_without_panicking() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..300 {
        // Half the rounds start with the real magic, so the parser goes deeper.
        let mut stream = if round % 2 == 0 {
            b"TPTSEND1".to_vec()
        } else {
            Vec::new()
        };
        let len = rng.below(600) as usize;
        stream.extend(rng.bytes(len));
        let outcome = receive(formatted(), "copy", &mut stream.as_slice(), NOW);
        assert!(
            outcome.is_err(),
            "round {round}: random stream was accepted"
        );
    }
}

#[test]
fn damaged_images_mount_or_fail_without_panicking() {
    let clean = populated();
    let size = clean.size_bytes();
    for seed in 1..=150u64 {
        let mut rng = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1);
        let mut image = clean.clone();
        // Overwrite a few random runs of bytes anywhere on the device.
        for _ in 0..(1 + rng.below(4)) {
            let at = rng.below(size - 64);
            let run_len = 1 + rng.below(48) as usize;
            let run = rng.bytes(run_len);
            image.write_at(at, &run).unwrap();
        }
        if let Ok(mut vol) = Volume::open(image) {
            let _ = vol.scrub();
            let _ = vol.fsck();
            let _ = vol.read(ROOT_INODE, 0, 16);
            let _ = vol.readdir(ROOT_INODE);
        }
    }
}

#[test]
fn damaged_send_sources_fail_without_panicking() {
    let clean = populated();
    let mut rng = Rng(77);
    for _ in 0..40 {
        let mut image = clean.clone();
        let at = rng.below(image.size_bytes() - 32);
        image.write_at(at, &rng.bytes(32)).unwrap();
        let mut stream = Vec::new();
        // Any outcome is acceptable as long as nothing panics.
        let _ = send(image, 1, None, &mut stream);
    }
}
