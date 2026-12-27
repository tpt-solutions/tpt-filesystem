// SPDX-License-Identifier: MIT OR Apache-2.0
//! End-to-end checks of the `tpt-fs` command on scratch images.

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
        Self(std::env::temp_dir().join(format!("tpt-fs-{name}-{}.img", std::process::id())))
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

fn make_image(path: &Path) {
    let mut dev = FileDevice::create(path, 1 << 20).unwrap();
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [0xE; 16],
            dir_hash_key: [0xE; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol.commit().unwrap();
}

fn tpt_fs(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpt-fs"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn path_arg(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn snapshots_are_listed_and_deleted() {
    let image = TempImage::new("snap");
    make_image(image.path());
    let img = path_arg(image.path());

    let out = tpt_fs(&[img, "subvolume", "snapshot", "nightly"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed = stdout(&tpt_fs(&[img, "subvolume", "list", "--json"]));
    assert!(listed.contains("\"name\":\"nightly\""), "{listed}");
    assert!(listed.contains("\"read_only\":true"), "{listed}");

    let out = tpt_fs(&[img, "subvolume", "delete", "2"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed = stdout(&tpt_fs(&[img, "subvolume", "list"]));
    assert!(!listed.contains("nightly"), "{listed}");
}

#[test]
fn attr_sets_and_shows_the_flags_of_an_inode() {
    let image = TempImage::new("attr");
    make_image(image.path());
    let ino = {
        let mut vol = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let a = vol
            .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
            .unwrap();
        vol.commit().unwrap();
        a
    };
    let target = ino.to_string();

    let set = tpt_fs(&[
        path_arg(image.path()),
        "attr",
        "set",
        &target,
        "immutable",
        "nodump",
    ]);
    assert!(set.status.success(), "{}", stdout(&set));
    assert!(
        stdout(&set).contains("immutable nodump"),
        "{}",
        stdout(&set)
    );

    let show = tpt_fs(&[path_arg(image.path()), "attr", "show", &target]);
    assert!(show.status.success());
    assert_eq!(
        stdout(&show).trim(),
        format!("inode {ino}: immutable nodump")
    );

    let cleared = tpt_fs(&[path_arg(image.path()), "attr", "set", &target, "none"]);
    assert!(cleared.status.success());
    assert!(stdout(&cleared).contains("none"));

    let bad = tpt_fs(&[path_arg(image.path()), "attr", "set", &target, "sparkly"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown flag sparkly"));
}

#[test]
fn quota_report_and_owner_show_print_json() {
    let image = TempImage::new("json-quota");
    make_image(image.path());
    let set = tpt_fs(&[
        path_arg(image.path()),
        "quota",
        "owner",
        "set",
        "user",
        "1000",
        "--blocks",
        "5",
    ]);
    assert!(set.status.success(), "{}", stdout(&set));

    let report = stdout(&tpt_fs(&[
        path_arg(image.path()),
        "quota",
        "report",
        "--json",
    ]));
    assert!(report.starts_with('['), "{report}");
    assert!(report.contains("\"name\":\"default\""), "{report}");
    assert!(
        report.contains("\"kind\":\"user\",\"id\":1000,\"quota\":{\"limit_blocks\":5"),
        "{report}"
    );

    let owner = stdout(&tpt_fs(&[
        path_arg(image.path()),
        "quota",
        "owner",
        "show",
        "user",
        "1000",
        "--json",
    ]));
    assert!(owner.contains("\"limit_blocks\":5"), "{owner}");
}

#[test]
fn repair_data_passes_a_healthy_image_and_reports_damage_without_a_copy() {
    let image = TempImage::new("repair-data");
    make_image(image.path());
    let file = {
        let mut vol = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let a = vol
            .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
            .unwrap();
        vol.write(a, 0, &[7u8; 1024], 0).unwrap();
        vol.commit().unwrap();
        a
    };

    let healthy = tpt_fs(&[path_arg(image.path()), "repair-data"]);
    assert!(healthy.status.success(), "{}", stdout(&healthy));
    assert!(stdout(&healthy).contains("repaired 0 blocks, 0 unrepairable"));

    // Damage the file's block behind the volume's back. There is no snapshot to repair from.
    {
        let mut store = BlockStore::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let block = extent::lookup(&mut store, 1, file, FileBlock::new(0))
            .unwrap()
            .unwrap();
        let mut dev = store.into_device();
        dev.write_at(block.physical.get() * 1024 + 5, &[0xEE])
            .unwrap();
    }

    let damaged = tpt_fs(&[path_arg(image.path()), "repair-data"]);
    assert_eq!(damaged.status.code(), Some(1));
    let text = stdout(&damaged);
    assert!(text.contains("unrepairable: inode"), "{text}");
    assert!(text.contains("1 unrepairable"), "{text}");
}

#[test]
fn errors_name_the_command_and_the_subvolume() {
    let source = TempImage::new("errors-source");
    make_image(source.path());
    let target = TempImage::new("errors-target");
    make_image(target.path());

    let sent = Command::new(env!("CARGO_BIN_EXE_tpt-fs"))
        .args([path_arg(source.path()), "send", "default"])
        .output()
        .unwrap();
    assert!(sent.status.success());
    let stream = std::env::temp_dir().join(format!("tpt-fs-stream-{}.tpt", std::process::id()));
    std::fs::write(&stream, &sent.stdout).unwrap();

    let receive = || {
        Command::new(env!("CARGO_BIN_EXE_tpt-fs"))
            .args([path_arg(target.path()), "receive", "copy"])
            .stdin(std::fs::File::open(&stream).unwrap())
            .output()
            .unwrap()
    };
    assert!(receive().status.success());
    let second = receive();
    let _ = std::fs::remove_file(&stream);
    assert_eq!(second.status.code(), Some(1));
    let text = String::from_utf8_lossy(&second.stderr);
    assert!(
        text.contains("cannot receive copy: an entry with that name already exists"),
        "{text}"
    );
}

#[test]
fn the_default_subvolume_cannot_be_deleted() {
    let image = TempImage::new("default");
    make_image(image.path());
    let out = tpt_fs(&[path_arg(image.path()), "subvolume", "delete", "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("tpt-fs:"));
}

#[test]
fn quotas_are_set_shown_and_cleared() {
    let image = TempImage::new("quota");
    make_image(image.path());
    let img = path_arg(image.path());

    assert_eq!(stdout(&tpt_fs(&[img, "quota", "show"])).trim(), "no quota");
    assert!(
        tpt_fs(&[img, "quota", "set", "--blocks", "10"])
            .status
            .success()
    );
    let shown = stdout(&tpt_fs(&[img, "quota", "show", "--json"]));
    assert!(shown.contains("\"limit_blocks\":10"), "{shown}");
    assert!(shown.contains("\"limit_inodes\":null"), "{shown}");

    assert!(tpt_fs(&[img, "quota", "clear"]).status.success());
    assert_eq!(
        stdout(&tpt_fs(&[img, "quota", "show", "--json"])).trim(),
        "null"
    );
}

#[test]
fn grow_extends_the_image_and_the_filesystem() {
    let image = TempImage::new("grow");
    make_image(image.path());
    let img = path_arg(image.path());

    let out = tpt_fs(&[img, "grow", "4M"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::metadata(image.path()).unwrap().len(), 4 << 20);
    let vol = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
    assert_eq!(vol.total_blocks(), 4096);
}

#[test]
fn usage_reports_blocks_per_subvolume() {
    let image = TempImage::new("usage");
    make_image(image.path());
    let json = stdout(&tpt_fs(&[
        path_arg(image.path()),
        "subvolume",
        "usage",
        "1",
        "--json",
    ]));
    assert!(
        json.contains("\"id\":1") && json.contains("\"data_blocks\":0"),
        "{json}"
    );
}

#[test]
fn bad_commands_exit_one_with_usage() {
    let image = TempImage::new("bad");
    make_image(image.path());
    let out = tpt_fs(&[path_arg(image.path()), "nonsense"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage:"));
    assert_eq!(tpt_fs(&[]).status.code(), Some(1));
}

#[test]
fn snapshot_list_shows_only_read_only_subvolumes() {
    let image = TempImage::new("snap-list");
    make_image(image.path());
    let img = path_arg(image.path());

    let none = tpt_fs(&[img, "snapshot", "list"]);
    assert!(
        none.status.success(),
        "{}",
        String::from_utf8_lossy(&none.stderr)
    );
    assert_eq!(stdout(&none), "");

    assert!(
        tpt_fs(&[img, "subvolume", "snapshot", "nightly"])
            .status
            .success()
    );
    let listed = tpt_fs(&[img, "snapshot", "list"]);
    assert!(listed.status.success());
    assert!(
        stdout(&listed).contains("nightly\tread-only"),
        "{}",
        stdout(&listed)
    );
    assert!(!stdout(&listed).contains("writable"), "{}", stdout(&listed));

    let json = stdout(&tpt_fs(&[img, "snapshot", "list", "--json"]));
    assert!(
        json.starts_with("[{") && json.contains("\"name\":\"nightly\""),
        "{json}"
    );

    assert_eq!(
        tpt_fs(&[img, "snapshot", "list", "extra"]).status.code(),
        Some(1)
    );
}

#[test]
fn attr_accepts_a_path_as_well_as_an_inode_number() {
    let image = TempImage::new("attr-path");
    make_image(image.path());
    let img = path_arg(image.path());
    {
        let mut vol = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let dir = vol
            .create(ROOT_INODE, "dir", FileType::Directory, 0o755, 0)
            .unwrap();
        vol.create(dir, "file", FileType::Regular, 0o644, 0)
            .unwrap();
        vol.commit().unwrap();
    }

    let set = tpt_fs(&[img, "attr", "set", "/dir/file", "append-only"]);
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let show = tpt_fs(&[img, "attr", "show", "dir/file"]);
    assert!(show.status.success());
    assert!(
        stdout(&show).ends_with(": append-only\n"),
        "{}",
        stdout(&show)
    );

    let missing = tpt_fs(&[img, "attr", "show", "/dir/nothing"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no file at /dir/nothing"));
}

#[test]
fn fsck_and_scrub_report_a_clean_image_and_exit_two_on_damage() {
    let image = TempImage::new("check");
    make_image(image.path());
    let img = path_arg(image.path());
    let file = {
        let mut vol = Volume::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let a = vol
            .create(ROOT_INODE, "a", FileType::Regular, 0o644, 0)
            .unwrap();
        vol.write(a, 0, &[7u8; 1024], 0).unwrap();
        vol.commit().unwrap();
        a
    };

    let fsck = tpt_fs(&[img, "fsck"]);
    assert!(fsck.status.success(), "{}", stdout(&fsck));
    assert!(stdout(&fsck).contains("no problems found"));
    let scrub = tpt_fs(&[img, "scrub"]);
    assert!(scrub.status.success(), "{}", stdout(&scrub));
    assert!(stdout(&scrub).contains("no errors"));

    // The log flags only make sense with --repair.
    assert_eq!(
        tpt_fs(&[img, "scrub", "--log", "x.log"]).status.code(),
        Some(1)
    );

    {
        let mut store = BlockStore::open(FileDevice::open(image.path()).unwrap()).unwrap();
        let block = extent::lookup(&mut store, 1, file, FileBlock::new(0))
            .unwrap()
            .unwrap();
        let mut dev = store.into_device();
        dev.write_at(block.physical.get() * 1024 + 5, &[0xEE])
            .unwrap();
    }
    let damaged = tpt_fs(&[img, "scrub"]);
    assert_eq!(damaged.status.code(), Some(2), "{}", stdout(&damaged));
    assert!(
        stdout(&damaged).contains("errors found"),
        "{}",
        stdout(&damaged)
    );

    // Without a snapshot there is no copy to repair from, so the damage remains.
    let log = TempImage::new("check-log");
    let repaired = tpt_fs(&[img, "scrub", "--repair", "--log", path_arg(log.path())]);
    assert_eq!(repaired.status.code(), Some(2));
    let written = std::fs::read_to_string(log.path()).unwrap();
    assert!(written.contains("unrepairable: inode"), "{written}");
    assert!(
        written.contains("pass: 0 repaired, 1 unrepairable"),
        "{written}"
    );
    let _ = std::fs::remove_file(log.path());
}
