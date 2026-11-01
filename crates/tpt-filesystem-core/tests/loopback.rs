// SPDX-License-Identifier: MIT OR Apache-2.0
//! Round trips through file-backed images, using only the public API.

use std::path::{Path, PathBuf};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

/// A temporary image file, removed when dropped.
struct TempImage(PathBuf);

impl TempImage {
    fn new(name: &str) -> Self {
        let file = format!("tpt-loopback-{name}-{}.img", std::process::id());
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

fn make_image(path: &Path, size: u64, block_size: u32) {
    let mut dev = FileDevice::create(path, size).unwrap();
    format(
        &mut dev,
        &FormatOptions {
            block_size,
            uuid: [1; 16],
            dir_hash_key: [2; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
}

fn open(path: &Path) -> Volume<FileDevice> {
    Volume::open(FileDevice::open(path).unwrap()).unwrap()
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 13 % 251) as u8).collect()
}

#[test]
fn files_and_directories_survive_remount_at_each_block_size() {
    for block_size in [1024, 4096, 65_536] {
        let image = TempImage::new(&format!("bs{block_size}"));
        make_image(image.path(), 16 << 20, block_size);

        let data = payload(10_000);
        {
            let mut vol = open(image.path());
            vol.create_root(0).unwrap();
            let docs = vol
                .create(ROOT_INODE, "docs", FileType::Directory, 0o755, 1)
                .unwrap();
            let notes = vol
                .create(docs, "notes.txt", FileType::Regular, 0o644, 2)
                .unwrap();
            vol.write(notes, 0, &data, 3).unwrap();
            vol.sync().unwrap();
        }

        let store = BlockStore::open(FileDevice::open(image.path()).unwrap()).unwrap();
        assert_eq!(store.superblock().block_size, block_size);
        drop(store);

        let mut vol = open(image.path());
        let docs = vol.lookup(ROOT_INODE, "docs").unwrap().unwrap();
        assert_eq!(docs.file_type, FileType::Directory);
        let notes = vol.lookup(docs.inode, "notes.txt").unwrap().unwrap();
        assert_eq!(vol.read(notes.inode, 0, data.len()).unwrap(), data);
    }
}

#[test]
fn many_files_survive_a_mix_of_sync_and_commit() {
    let image = TempImage::new("many");
    make_image(image.path(), 8 << 20, 1024);

    {
        let mut vol = open(image.path());
        vol.create_root(0).unwrap();
        for i in 0..150 {
            vol.create(
                ROOT_INODE,
                &format!("entry-{i:03}"),
                FileType::Regular,
                0o644,
                0,
            )
            .unwrap();
            match i % 3 {
                0 => vol.sync().unwrap(),
                1 => vol.commit().unwrap(),
                _ => {}
            }
        }
        vol.sync().unwrap();
    }

    let mut vol = open(image.path());
    assert_eq!(vol.readdir(ROOT_INODE).unwrap().len(), 150);
}

#[test]
fn reopening_without_changes_is_stable() {
    let image = TempImage::new("stable");
    make_image(image.path(), 4 << 20, 1024);
    {
        let mut vol = open(image.path());
        vol.create_root(0).unwrap();
        vol.create(ROOT_INODE, "only", FileType::Regular, 0o600, 0)
            .unwrap();
        vol.commit().unwrap();
    }
    for _ in 0..3 {
        let mut vol = open(image.path());
        let names: Vec<String> = vol
            .readdir(ROOT_INODE)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["only"]);
    }
}

#[test]
fn full_device_reports_no_space_instead_of_panicking() {
    let image = TempImage::new("full");
    make_image(image.path(), 1 << 20, 1024);

    let mut vol = open(image.path());
    vol.create_root(0).unwrap();
    let file = vol
        .create(ROOT_INODE, "huge", FileType::Regular, 0o644, 0)
        .unwrap();

    let chunk = vec![0xEE; 64 << 10];
    let mut offset = 0u64;
    let error = loop {
        match vol.write(file, offset, &chunk, 1) {
            Ok(written) => offset += written as u64,
            Err(e) => break e,
        }
        assert!(offset < 2 << 20, "a 1 MiB device accepted more than 2 MiB");
    };
    assert_eq!(error, Error::NoSpace);
}
