// SPDX-License-Identifier: MIT OR Apache-2.0
//! End-to-end checks of the `tpt-filesystem-mkfs` command.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::inode::ROOT_INODE;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

/// A temporary image, removed when dropped.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str) -> Self {
        let file = format!("tpt-mkfs-{name}-{}.img", std::process::id());
        let path = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&path);
        Self(path)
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

fn mkfs(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-mkfs"))
        .args(args)
        .output()
        .unwrap()
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("temp path is valid UTF-8")
}

#[test]
fn formats_an_image_that_mounts_with_a_root_directory() {
    let image = TempImage::new("basic");
    let out = mkfs(&[
        "--size",
        "8M",
        "--block-size",
        "1024",
        "--log-size",
        "256K",
        path_str(image.path()),
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let store = BlockStore::open(FileDevice::open(image.path()).unwrap()).unwrap();
    assert_eq!(store.superblock().block_size, 1024);
    drop(store);

    let mut volume = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
    assert!(volume.getattr(ROOT_INODE).unwrap().unwrap().is_dir());
}

#[test]
fn the_defaults_make_a_usable_image() {
    let image = TempImage::new("defaults");
    let out = mkfs(&[path_str(image.path())]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut volume = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
    assert!(volume.getattr(ROOT_INODE).unwrap().unwrap().is_dir());
    assert!(
        volume.free_blocks() > 0,
        "the default image has no data room"
    );
}

#[test]
fn refuses_to_overwrite_without_force() {
    let image = TempImage::new("overwrite");
    let args = [
        "--size",
        "4M",
        "--block-size",
        "1024",
        "--log-size",
        "256K",
        path_str(image.path()),
    ];
    assert!(mkfs(&args).status.success());

    let refused = mkfs(&args);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("already exists"));

    let mut forced = args.to_vec();
    forced.insert(0, "--force");
    assert!(mkfs(&forced).status.success());
}

#[test]
fn rejects_an_unsupported_block_size() {
    let image = TempImage::new("badblock");
    let out = mkfs(&[
        "--size",
        "4M",
        "--block-size",
        "1000",
        path_str(image.path()),
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid block size"));
}

#[test]
fn rejects_unknown_options_and_missing_paths() {
    assert!(!mkfs(&["--bogus", "x.img"]).status.success());
    assert!(!mkfs(&["--size"]).status.success());
    assert!(!mkfs(&[]).status.success());
}
