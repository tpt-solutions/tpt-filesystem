#![no_main]
//! Treats the whole input as a device. Mounting arbitrary bytes must fail cleanly.

use libfuzzer_sys::fuzz_target;
use tpt_filesystem_core::block::{BlockDevice, MemDevice};
use tpt_filesystem_core::inode::ROOT_INODE;
use tpt_filesystem_core::volume::Volume;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 1 << 20 {
        return;
    }
    // Keep a minimum size so the superblock copies can exist.
    let size = data.len().max(64 * 1024);
    let mut dev = MemDevice::new(size);
    dev.write_at(0, data).expect("in range");
    if let Ok(mut vol) = Volume::open(dev) {
        let _ = vol.scrub();
        let _ = vol.fsck();
        let _ = vol.readdir(ROOT_INODE);
    }
});
