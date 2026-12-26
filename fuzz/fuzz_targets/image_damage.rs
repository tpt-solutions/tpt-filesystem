#![no_main]
//! Damages a valid image at a fuzzer-chosen offset. Mounting, scrubbing and checking the
//! damaged image must return errors, never panic.
//!
//! Input: the first 4 bytes choose the offset (little-endian), the rest is written there.

use libfuzzer_sys::fuzz_target;
use tpt_filesystem_core::block::BlockDevice;
use tpt_filesystem_core::inode::ROOT_INODE;
use tpt_filesystem_core::volume::Volume;

mod common;

fuzz_target!(|data: &[u8]| {
    if data.len() < 5 {
        return;
    }
    let payload = &data[4..];
    if payload.len() >= common::IMAGE_BYTES {
        return;
    }
    let room = (common::IMAGE_BYTES - payload.len()) as u64;
    let offset = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as u64 % room;

    let mut dev = common::base_image();
    dev.write_at(offset, payload).expect("in range");
    if let Ok(mut vol) = Volume::open(dev) {
        let _ = vol.scrub();
        let _ = vol.fsck();
        let _ = vol.readdir(ROOT_INODE);
        let _ = vol.read(3, 0, 4096);
    }
});
