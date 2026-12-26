// SPDX-License-Identifier: MIT OR Apache-2.0
//! Writes the seed corpus for the fuzz targets, so libFuzzer starts from valid inputs:
//!
//! ```text
//! cargo run --example make_seeds -- corpus
//! ```
//!
//! Seeds are generated from the same image the targets use, so regenerating them after a
//! format change keeps them valid.

#[path = "../fuzz_targets/common.rs"]
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use tpt_filesystem_core::block::BlockDevice;
use tpt_filesystem_core::send::send;
use tpt_filesystem_core::subvolume::DEFAULT_ID;

fn main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("usage: make_seeds DIR"));

    let mut base = common::base_image();
    let mut image = vec![0u8; common::IMAGE_BYTES];
    base.read_at(0, &mut image).expect("read the base image");

    // raw_image: the whole device.
    // Named .bin, not .img: the repository's .gitignore ignores *.img.
    write(&root, "raw_image", "base.bin", &image);

    // image_damage: offset 0, then the first 4 KiB, which is the superblock area. Writing it
    // back unchanged must mount, so the mutations start from a valid image.
    let mut damage = vec![0, 0, 0, 0];
    damage.extend_from_slice(&image[..4096]);
    write(&root, "image_damage", "superblock.bin", &damage);

    // stream_receive: a complete stream of the default subvolume.
    let mut stream = Vec::new();
    send(common::base_image(), DEFAULT_ID, None, &mut stream).expect("send the base image");
    write(&root, "stream_receive", "base.stream", &stream);
}

fn write(root: &Path, target: &str, name: &str, bytes: &[u8]) {
    let dir = root.join(target);
    fs::create_dir_all(&dir).expect("create the corpus directory");
    fs::write(dir.join(name), bytes).expect("write a seed");
    println!("{} ({} bytes)", dir.join(name).display(), bytes.len());
}
