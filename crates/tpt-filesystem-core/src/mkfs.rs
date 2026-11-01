// SPDX-License-Identifier: MIT OR Apache-2.0
//! Filesystem creation (SPEC.md section 16, `tpt-filesystem-mkfs`).
//!
//! Formats a device with an empty root tree and an empty intent log. Inode, directory,
//! and extent trees are created on demand. The `tpt-filesystem-mkfs` binary is not
//! written yet.

use crate::block::BlockDevice;
use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::intent_log::{self, IntentLog};
use crate::store::first_data_block;
use crate::superblock::{Superblock, validate_block_size, write_initial};

/// First sequence number used by a new intent log.
const INITIAL_LOG_SEQ: u64 = 1;

/// Parameters for a new filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    /// Block size in bytes: a power of two from 512 to 65536.
    pub block_size: u32,
    /// Filesystem UUID.
    pub uuid: [u8; 16],
    /// Per-filesystem directory hash key (SPEC.md Appendix B2).
    pub dir_hash_key: [u8; 16],
    /// Creation time in nanoseconds since the Unix epoch.
    pub creation_time: u64,
    /// Intent log size in blocks. The log must be at least [`intent_log::MIN_CAPACITY`]
    /// bytes. SPEC.md suggests 128 MiB.
    pub log_blocks: u32,
}

/// Writes a fresh superblock and an empty intent log to `dev`, and returns the superblock.
///
/// The log follows the superblock copies. Returns [`Error::DeviceTooSmall`] if the device
/// cannot hold the superblocks, the log, and at least one data block, or
/// [`Error::LogTooSmall`] if the log is below the minimum size.
pub fn format<D: BlockDevice>(dev: &mut D, opts: &FormatOptions) -> Result<Superblock> {
    format_with_checksum(dev, opts, ChecksumAlgorithm::Crc32c)
}

/// Like [`format`], but records `checksum` as the filesystem's checksum algorithm.
///
/// SHA-256 needs the `sha256` feature. Without it, the volume is refused on mount.
pub fn format_with_checksum<D: BlockDevice>(
    dev: &mut D,
    opts: &FormatOptions,
    checksum: ChecksumAlgorithm,
) -> Result<Superblock> {
    validate_block_size(opts.block_size)?;
    let bs = u64::from(opts.block_size);
    let total_blocks = dev.size_bytes() / bs;
    let log_block = first_data_block(opts.block_size);
    let log_bytes = u64::from(opts.log_blocks) * bs;
    if log_bytes < intent_log::MIN_CAPACITY {
        return Err(Error::LogTooSmall);
    }
    if total_blocks <= log_block + u64::from(opts.log_blocks) {
        return Err(Error::DeviceTooSmall);
    }

    let mut sb = Superblock::new(opts.block_size, total_blocks, opts.uuid, opts.dir_hash_key)?;
    sb.checksum_algorithm = checksum;
    sb.creation_time = opts.creation_time;
    sb.intent_log_ptr = log_block;
    sb.intent_log_bytes = log_bytes;
    write_initial(dev, &sb)?;
    IntentLog::format(
        dev,
        log_block * bs,
        log_bytes,
        sb.checksum_algorithm,
        INITIAL_LOG_SEQ,
    )?;
    Ok(sb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;
    use crate::store::BlockStore;

    fn opts(block_size: u32, log_blocks: u32) -> FormatOptions {
        FormatOptions {
            block_size,
            uuid: [5; 16],
            dir_hash_key: [6; 16],
            creation_time: 42,
            log_blocks,
        }
    }

    #[test]
    fn formatted_device_mounts_with_an_empty_root_tree() {
        let mut dev = MemDevice::new(64 * 1024);
        let sb = format(&mut dev, &opts(1024, 8)).unwrap();
        assert_eq!(sb.total_blocks, 64);
        assert_eq!(sb.intent_log_ptr, 8);

        let store = BlockStore::open(dev).unwrap();
        assert_eq!(store.superblock().root_tree_ptr, 0);
        assert_eq!(store.superblock().creation_time, 42);
        // Superblock copies (8 blocks) and the log (8 blocks) are not free.
        assert_eq!(store.allocator().free_blocks(), 64 - 16);
    }

    #[test]
    fn too_small_device_is_rejected() {
        let mut dev = MemDevice::new(4096);
        assert_eq!(format(&mut dev, &opts(512, 8)), Err(Error::DeviceTooSmall));
    }

    #[test]
    fn invalid_block_size_is_rejected() {
        let mut dev = MemDevice::new(64 * 1024);
        assert_eq!(
            format(&mut dev, &opts(1000, 8)),
            Err(Error::InvalidBlockSize(1000))
        );
    }

    #[test]
    fn log_below_minimum_size_is_rejected() {
        let mut dev = MemDevice::new(64 * 1024);
        assert_eq!(format(&mut dev, &opts(512, 0)), Err(Error::LogTooSmall));
    }
}
