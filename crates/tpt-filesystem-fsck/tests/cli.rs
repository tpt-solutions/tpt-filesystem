// SPDX-License-Identifier: MIT OR Apache-2.0
//! End-to-end checks of the `tpt-filesystem-fsck` command.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::directory;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

/// A temporary image, removed when dropped.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str) -> Self {
        let file = format!("tpt-fsck-{name}-{}.img", std::process::id());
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

/// Writes an image with one file, `a`, in the root directory.
fn make_image(path: &Path) {
    let mut dev = FileDevice::create(path, 1 << 20).unwrap();
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [9; 16],
            dir_hash_key: [9; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    let a = vol
        .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
        .unwrap();
    vol.write(a, 0, &[1u8; 3000], 0).unwrap();
    vol.commit().unwrap();
}

fn fsck(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-fsck"))
        .arg(path)
        .output()
        .unwrap()
}

#[test]
fn a_consistent_image_exits_zero() {
    let image = TempImage::new("clean");
    make_image(image.path());
    let out = fsck(image.path());
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("no problems found"));
}

#[test]
fn an_orphaned_file_exits_two_and_is_named() {
    let image = TempImage::new("orphan");
    make_image(image.path());
    {
        let dev = FileDevice::open(image.path()).unwrap();
        let mut store = BlockStore::open(dev).unwrap();
        directory::remove(&mut store, 1, ROOT_INODE, "a").unwrap();
        store.commit().unwrap();
    }
    let out = fsck(image.path());
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("is not reachable"), "{text}");
}

#[test]
fn repair_fixes_an_orphan_and_exits_zero() {
    let image = TempImage::new("repair");
    make_image(image.path());
    {
        let dev = FileDevice::open(image.path()).unwrap();
        let mut store = BlockStore::open(dev).unwrap();
        directory::remove(&mut store, 1, ROOT_INODE, "a").unwrap();
        store.commit().unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-fsck"))
        .arg("--repair")
        .arg(image.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("repaired: subvolume 1: inode"), "{text}");
    assert_eq!(
        fsck(image.path()).status.code(),
        Some(0),
        "the repair is durable"
    );
}

#[test]
fn repair_appends_each_change_to_the_log() {
    let image = TempImage::new("log");
    make_image(image.path());
    let log = std::env::temp_dir().join(format!("tpt-fsck-log-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&log);
    {
        let dev = FileDevice::open(image.path()).unwrap();
        let mut store = BlockStore::open(dev).unwrap();
        directory::remove(&mut store, 1, ROOT_INODE, "a").unwrap();
        store.commit().unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-fsck"))
        .arg("--repair")
        .arg("--log")
        .arg(&log)
        .arg(image.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );

    let text = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_file(&log);
    assert!(text.contains("repaired: subvolume 1: inode"), "{text}");
    // The orphan also leaves the root's link count wrong, so the pass repairs two problems.
    assert!(text.contains("pass: 2 repaired, 0 remaining"), "{text}");
}

#[test]
fn log_without_repair_is_refused() {
    let image = TempImage::new("nolog");
    make_image(image.path());
    let out = Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-fsck"))
        .arg("--log")
        .arg("unused.txt")
        .arg(image.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn a_missing_image_exits_one() {
    let out = fsck(Path::new("definitely-not-here.img"));
    assert_eq!(out.status.code(), Some(1));
}
