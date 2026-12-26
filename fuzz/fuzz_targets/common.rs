//! Shared setup: a formatted image with a directory and a file, committed.

use tpt_filesystem_core::block::MemDevice;
use tpt_filesystem_core::inode::{FileType, ROOT_INODE};
use tpt_filesystem_core::mkfs::{FormatOptions, format};
use tpt_filesystem_core::volume::Volume;

pub const IMAGE_BYTES: usize = 256 * 1024;

/// A 256 KiB image with `/d/f` holding 3000 bytes, checkpointed.
pub fn base_image() -> MemDevice {
    let mut dev = MemDevice::new(IMAGE_BYTES);
    format(
        &mut dev,
        &FormatOptions {
            block_size: 1024,
            uuid: [3; 16],
            dir_hash_key: [5; 16],
            creation_time: 0,
            log_blocks: 8,
        },
    )
    .expect("format");
    let mut vol = Volume::open(dev).expect("open");
    vol.create_root(1).expect("root");
    let d = vol
        .create(ROOT_INODE, "d", FileType::Directory, 0o755, 2)
        .expect("mkdir");
    let f = vol
        .create(d, "f", FileType::Regular, 0o644, 2)
        .expect("create");
    vol.write(f, 0, &[0xAB; 3000], 2).expect("write");
    vol.commit().expect("commit");
    vol.into_device()
}
