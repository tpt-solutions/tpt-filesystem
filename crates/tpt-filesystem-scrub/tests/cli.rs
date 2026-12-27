// SPDX-License-Identifier: MIT OR Apache-2.0
//! End-to-end checks of the `tpt-filesystem-scrub` command.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tpt_filesystem_core::block::{BlockDevice, FileDevice};
use tpt_filesystem_core::extent;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::refined::FileBlock;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

/// A temporary image, removed when dropped.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str) -> Self {
        let file = format!("tpt-scrub-{name}-{}.img", std::process::id());
        Self(std::env::temp_dir().join(file))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes an image with one 10 KiB file, and returns the physical block of its first block.
fn make_image(path: &Path) -> u64 {
    make_image_with(path, false)
}

/// As [`make_image`], and with `snapshot`, a snapshot of the file taken before the commit.
fn make_image_with(path: &Path, snapshot: bool) -> u64 {
    let mut dev = FileDevice::create(path, 1 << 20).unwrap();
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [1; 16],
            dir_hash_key: [2; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let file = vol
        .create(ROOT_INODE, "data", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(file, 0, &[0x77; 10 * 1024], 0).unwrap();
    if snapshot {
        vol.snapshot("before").unwrap();
    }
    vol.commit().unwrap();
    let mut store = BlockStore::open(vol.into_device()).unwrap();
    extent::lookup(&mut store, 1, file, FileBlock::new(0))
        .unwrap()
        .unwrap()
        .physical
        .get()
}

fn scrub(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-scrub"))
        .arg(path)
        .output()
        .unwrap()
}

fn scrub_repair(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-scrub"))
        .arg("--repair")
        .arg(path)
        .output()
        .unwrap()
}

/// Flips every bit of one byte inside a physical block, so its checksum fails.
fn damage_block(path: &Path, physical: u64) {
    let mut dev = FileDevice::open(path).unwrap();
    let offset = physical * 1024 + 9;
    let mut byte = [0u8; 1];
    dev.read_at(offset, &mut byte).unwrap();
    byte[0] ^= 0xFF;
    dev.write_at(offset, &byte).unwrap();
}

#[test]
fn clean_image_exits_zero() {
    let image = TempImage::new("clean");
    make_image(image.path());
    let out = scrub(image.path());
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("no errors"));
}

#[test]
fn damaged_image_exits_two_and_names_the_block() {
    let image = TempImage::new("damaged");
    let physical = make_image(image.path());
    damage_block(image.path(), physical);

    let out = scrub(image.path());
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!("block {physical}: checksum mismatch")),
        "{stdout}"
    );
    assert!(stdout.contains("1 errors found"));
}

#[test]
fn missing_image_exits_one() {
    let out = scrub(Path::new("definitely-not-a-real-image.img"));
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn wrong_argument_count_exits_one() {
    let out = Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-scrub"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn repair_rewrites_a_damaged_block_from_a_snapshot() {
    let image = TempImage::new("repair-ok");
    let physical = make_image_with(image.path(), true);
    damage_block(image.path(), physical);

    let out = scrub_repair(image.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("repaired 1 blocks, 0 unrepairable"),
        "{stdout}"
    );
    assert!(stdout.contains("no errors"), "{stdout}");

    // A plain scrub afterwards also passes, so the repair was committed.
    assert_eq!(scrub(image.path()).status.code(), Some(0));
}

#[test]
fn repair_without_a_good_copy_exits_two() {
    let image = TempImage::new("repair-none");
    let physical = make_image(image.path());
    damage_block(image.path(), physical);

    let out = scrub_repair(image.path());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{stdout}");
    assert!(stdout.contains("no good copy in any snapshot"), "{stdout}");
    assert!(stdout.contains("1 errors found"), "{stdout}");
}

/// Runs `tpt-filesystem-scrub` with the given arguments, and returns the output.
fn scrub_args(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-scrub"))
        .args(args)
        .output()
        .unwrap()
}

/// A log file path unique to this test process, removed before use.
fn log_path(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("tpt-scrub-{name}-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

#[test]
fn repair_appends_each_repaired_block_to_the_log() {
    let image = TempImage::new("log-repaired");
    let physical = make_image_with(image.path(), true);
    damage_block(image.path(), physical);
    let log = log_path("repaired");

    let out = scrub_args(&[
        "--repair",
        "--log",
        log.to_str().unwrap(),
        image.path().to_str().unwrap(),
    ]);
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(text.contains("repaired: inode"), "{text}");
    assert!(text.contains("from a snapshot"), "{text}");
    assert!(text.contains("pass: 1 repaired, 0 unrepairable"), "{text}");
}

#[test]
fn repair_logs_a_block_with_no_good_copy_as_unrepairable() {
    let image = TempImage::new("log-unrepairable");
    let physical = make_image(image.path());
    damage_block(image.path(), physical);
    let log = log_path("unrepairable");

    let out = scrub_args(&[
        "--repair",
        "--log",
        log.to_str().unwrap(),
        image.path().to_str().unwrap(),
    ]);
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    assert_eq!(out.status.code(), Some(2));
    assert!(text.contains("unrepairable: inode"), "{text}");
    assert!(text.contains("pass: 0 repaired, 1 unrepairable"), "{text}");
}

#[test]
fn log_without_repair_is_refused() {
    let image = TempImage::new("log-no-repair");
    make_image(image.path());
    let out = scrub_args(&["--log", "unused.log", image.path().to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
}
