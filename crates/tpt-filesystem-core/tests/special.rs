// SPDX-License-Identifier: MIT OR Apache-2.0
//! Special files (devices, FIFOs, sockets) through the public API.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::error::Error;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE, S_IFBLK, S_IFCHR, S_IFIFO, S_IFSOCK};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::permissions::Credentials;
use tpt_filesystem_core::volume::Volume;

const USER: Credentials = Credentials::new(1000, 100);

fn fresh_volume() -> Volume<MemDevice> {
    let mut dev = MemDevice::new(1 << 20);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [6; 16],
            dir_hash_key: [6; 16],
            creation_time: 0,
            log_blocks: 16,
        },
    )
    .unwrap();
    let mut vol = Volume::open(dev).unwrap();
    vol.create_root(0).unwrap();
    vol
}

#[test]
fn creates_each_kind_with_its_type_bits() {
    let mut vol = fresh_volume();
    let fifo = vol
        .mknod(ROOT_INODE, "pipe", FileType::Fifo, 0o644, 0, 1)
        .unwrap();
    let sock = vol
        .mknod(ROOT_INODE, "sock", FileType::Socket, 0o600, 0, 1)
        .unwrap();
    let tty = vol
        .mknod(ROOT_INODE, "tty0", FileType::CharDevice, 0o620, 0x0501, 1)
        .unwrap();
    let disk = vol
        .mknod(ROOT_INODE, "sda", FileType::BlockDevice, 0o660, 0x0800, 1)
        .unwrap();

    assert_eq!(
        vol.getattr(fifo).unwrap().unwrap().mode & 0o170_000,
        S_IFIFO
    );
    assert_eq!(
        vol.getattr(sock).unwrap().unwrap().mode & 0o170_000,
        S_IFSOCK
    );
    assert_eq!(vol.getattr(tty).unwrap().unwrap().mode & 0o170_000, S_IFCHR);
    assert_eq!(
        vol.getattr(disk).unwrap().unwrap().mode & 0o170_000,
        S_IFBLK
    );
    assert_eq!(vol.device_number(tty).unwrap(), 0x0501);
    assert_eq!(vol.device_number(disk).unwrap(), 0x0800);
    assert_eq!(vol.device_number(fifo), Err(Error::InvalidArgument));
}

#[test]
fn only_root_creates_device_nodes() {
    let mut vol = fresh_volume();
    vol.set_mode(ROOT_INODE, 0o777, 0).unwrap();
    vol.set_credentials(USER);
    assert_eq!(
        vol.mknod(ROOT_INODE, "tty", FileType::CharDevice, 0o600, 1, 1),
        Err(Error::PermissionDenied)
    );
    // FIFOs and sockets are open to ordinary users.
    vol.mknod(ROOT_INODE, "pipe", FileType::Fifo, 0o600, 0, 1)
        .unwrap();
}

#[test]
fn special_files_have_no_data_and_refuse_io() {
    let mut vol = fresh_volume();
    let fifo = vol
        .mknod(ROOT_INODE, "pipe", FileType::Fifo, 0o600, 0, 1)
        .unwrap();
    assert_eq!(vol.read(fifo, 0, 1), Err(Error::InvalidArgument));
    assert_eq!(vol.write(fifo, 0, b"x", 1), Err(Error::InvalidArgument));
}

#[test]
fn create_and_mknod_reject_each_others_kinds() {
    let mut vol = fresh_volume();
    assert_eq!(
        vol.create(ROOT_INODE, "fifo", FileType::Fifo, 0o600, 1),
        Err(Error::InvalidArgument)
    );
    assert_eq!(
        vol.mknod(ROOT_INODE, "plain", FileType::Regular, 0o600, 0, 1),
        Err(Error::InvalidArgument)
    );
}

#[test]
fn special_files_unlink_rename_and_persist() {
    let mut vol = fresh_volume();
    let tty = vol
        .mknod(ROOT_INODE, "tty0", FileType::CharDevice, 0o620, 0x0501, 1)
        .unwrap();
    vol.rename(ROOT_INODE, "tty0", ROOT_INODE, "console", 2)
        .unwrap();
    vol.sync().unwrap();

    let mut vol = Volume::open(vol.into_device()).unwrap();
    assert_eq!(
        vol.lookup(ROOT_INODE, "console")
            .unwrap()
            .unwrap()
            .file_type,
        FileType::CharDevice
    );
    assert_eq!(vol.device_number(tty).unwrap(), 0x0501);

    vol.unlink(ROOT_INODE, "console", 3).unwrap();
    assert_eq!(vol.getattr(tty).unwrap(), None);
}
