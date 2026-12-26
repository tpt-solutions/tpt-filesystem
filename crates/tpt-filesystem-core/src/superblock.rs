// SPDX-License-Identifier: MIT OR Apache-2.0
//! Superblock encoding, validation, and redundant A/B copies (SPEC.md section 4).
//!
//! Two 4096-byte copies live at byte offsets 0 and 4096. Transaction `seq` is written
//! to copy `seq % 2`, so the previously committed copy survives a torn write. Mount
//! picks the valid copy with the highest `transaction_seq`.

use crate::block::BlockDevice;
use crate::checksum::ChecksumAlgorithm;
use crate::error::{Error, Result};
use crate::layout::{self as l, FORMAT_VERSION, SUPERBLOCK_MAGIC, SUPERBLOCK_SIZE};

/// Number of redundant superblock copies.
pub const SUPERBLOCK_COPIES: usize = 2;

const MIN_BLOCK_SIZE: u32 = 512;
const MAX_BLOCK_SIZE: u32 = 65_536;

/// Checks that `block_size` is a power of two between 512 and 65536 bytes.
pub fn validate_block_size(block_size: u32) -> Result<()> {
    if (MIN_BLOCK_SIZE..=MAX_BLOCK_SIZE).contains(&block_size) && block_size.is_power_of_two() {
        Ok(())
    } else {
        Err(Error::InvalidBlockSize(block_size))
    }
}

/// Decoded superblock fields. Reserved pointer slots are not kept and encode as zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Superblock {
    /// Block size in bytes.
    pub block_size: u32,
    /// Total number of blocks in the filesystem.
    pub total_blocks: u64,
    /// Block pointer to the root (tree-of-trees) node.
    pub root_tree_ptr: u64,
    /// Block pointer to the start of the intent log.
    pub intent_log_ptr: u64,
    /// Intent log capacity in bytes (SPEC.md Appendix B13).
    pub intent_log_bytes: u64,
    /// Sequence number of the last committed transaction.
    pub transaction_seq: u64,
    /// Filesystem UUID (16 bytes).
    pub uuid: [u8; 16],
    /// UTF-8 label, null-padded.
    pub label: [u8; 64],
    /// Creation time in nanoseconds since the Unix epoch.
    pub creation_time: u64,
    /// Last mount time in nanoseconds since the Unix epoch.
    pub last_mount_time: u64,
    /// Number of mounts since creation.
    pub mount_count: u32,
    /// Mounts allowed before a check is suggested (0 = unlimited).
    pub max_mount_count: u32,
    /// Total bytes written, for wear tracking.
    pub bytes_written: u64,
    /// Default compression: 0 = none, 1 = lz4, 2 = zstd.
    pub compression_algorithm: u32,
    /// Checksum algorithm for metadata and data.
    pub checksum_algorithm: ChecksumAlgorithm,
    /// Compatible feature flags.
    pub features_compat: u32,
    /// Incompatible feature flags.
    pub features_incompat: u32,
    /// Read-only compatible feature flags.
    pub features_ro_compat: u32,
    /// Creator OS: 0 = Linux, 1 = other.
    pub creator_os: u32,
    /// Per-filesystem SipHash key for directory indexing (SPEC.md Appendix B2).
    pub dir_hash_key: [u8; 16],
}

impl Superblock {
    /// Creates a superblock for a new filesystem with default metadata.
    ///
    /// Returns [`Error::InvalidBlockSize`] if `block_size` is unsupported.
    pub fn new(
        block_size: u32,
        total_blocks: u64,
        uuid: [u8; 16],
        dir_hash_key: [u8; 16],
    ) -> Result<Self> {
        validate_block_size(block_size)?;
        Ok(Self {
            block_size,
            total_blocks,
            root_tree_ptr: 0,
            intent_log_ptr: 0,
            intent_log_bytes: 0,
            transaction_seq: 0,
            uuid,
            label: [0; 64],
            creation_time: 0,
            last_mount_time: 0,
            mount_count: 0,
            max_mount_count: 0,
            bytes_written: 0,
            compression_algorithm: 0,
            checksum_algorithm: ChecksumAlgorithm::Crc32c,
            features_compat: 0,
            features_incompat: 0,
            features_ro_compat: 0,
            creator_os: 0,
            dir_hash_key,
        })
    }

    /// Serializes the superblock into one 4096-byte copy, including its checksum.
    pub fn encode(&self) -> Result<[u8; SUPERBLOCK_SIZE]> {
        validate_block_size(self.block_size)?;
        let mut b = [0u8; SUPERBLOCK_SIZE];

        l::put_u64(&mut b, l::SB_MAGIC, SUPERBLOCK_MAGIC);
        l::put_u32(&mut b, l::SB_VERSION, FORMAT_VERSION);
        l::put_u32(&mut b, l::SB_BLOCK_SIZE, self.block_size);
        l::put_u64(&mut b, l::SB_TOTAL_BLOCKS, self.total_blocks);
        l::put_u64(&mut b, l::SB_ROOT_TREE_PTR, self.root_tree_ptr);
        l::put_u64(&mut b, l::SB_INTENT_LOG_PTR, self.intent_log_ptr);
        l::put_u64(&mut b, l::SB_RESERVED_PTR0, self.intent_log_bytes);
        l::put_u64(&mut b, l::SB_TRANSACTION_SEQ, self.transaction_seq);
        b[l::SB_UUID..l::SB_UUID + 16].copy_from_slice(&self.uuid);
        b[l::SB_LABEL..l::SB_LABEL + 64].copy_from_slice(&self.label);
        l::put_u64(&mut b, l::SB_CREATION_TIME, self.creation_time);
        l::put_u64(&mut b, l::SB_LAST_MOUNT_TIME, self.last_mount_time);
        l::put_u32(&mut b, l::SB_MOUNT_COUNT, self.mount_count);
        l::put_u32(&mut b, l::SB_MAX_MOUNT_COUNT, self.max_mount_count);
        l::put_u64(&mut b, l::SB_BYTES_WRITTEN, self.bytes_written);
        l::put_u32(
            &mut b,
            l::SB_COMPRESSION_ALGORITHM,
            self.compression_algorithm,
        );
        l::put_u32(
            &mut b,
            l::SB_CHECKSUM_ALGORITHM,
            self.checksum_algorithm as u32,
        );
        l::put_u32(&mut b, l::SB_FEATURES_COMPAT, self.features_compat);
        l::put_u32(&mut b, l::SB_FEATURES_INCOMPAT, self.features_incompat);
        l::put_u32(&mut b, l::SB_FEATURES_RO_COMPAT, self.features_ro_compat);
        l::put_u32(&mut b, l::SB_CREATOR_OS, self.creator_os);
        b[l::SB_DIR_HASH_KEY..l::SB_DIR_HASH_KEY + 16].copy_from_slice(&self.dir_hash_key);

        let checksum = self
            .checksum_algorithm
            .checksum_field(&b[..l::SB_CHECKSUM])?;
        b[l::SB_CHECKSUM..l::SB_CHECKSUM + 32].copy_from_slice(&checksum);
        Ok(b)
    }

    /// Parses and validates one 4096-byte superblock copy.
    ///
    /// Checks the magic, format version, checksum algorithm, checksum, and block size,
    /// in that order.
    pub fn decode(b: &[u8; SUPERBLOCK_SIZE]) -> Result<Self> {
        if l::get_u64(b, l::SB_MAGIC) != SUPERBLOCK_MAGIC {
            return Err(Error::BadMagic);
        }
        let version = l::get_u32(b, l::SB_VERSION);
        if version != FORMAT_VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let checksum_algorithm =
            ChecksumAlgorithm::from_u32(l::get_u32(b, l::SB_CHECKSUM_ALGORITHM))?;
        let mut stored = [0u8; 32];
        stored.copy_from_slice(&b[l::SB_CHECKSUM..l::SB_CHECKSUM + 32]);
        checksum_algorithm.verify(&b[..l::SB_CHECKSUM], &stored)?;

        let block_size = l::get_u32(b, l::SB_BLOCK_SIZE);
        validate_block_size(block_size)?;

        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(&b[l::SB_UUID..l::SB_UUID + 16]);
        let mut label = [0u8; 64];
        label.copy_from_slice(&b[l::SB_LABEL..l::SB_LABEL + 64]);
        let mut dir_hash_key = [0u8; 16];
        dir_hash_key.copy_from_slice(&b[l::SB_DIR_HASH_KEY..l::SB_DIR_HASH_KEY + 16]);

        Ok(Self {
            block_size,
            total_blocks: l::get_u64(b, l::SB_TOTAL_BLOCKS),
            root_tree_ptr: l::get_u64(b, l::SB_ROOT_TREE_PTR),
            intent_log_ptr: l::get_u64(b, l::SB_INTENT_LOG_PTR),
            intent_log_bytes: l::get_u64(b, l::SB_RESERVED_PTR0),
            transaction_seq: l::get_u64(b, l::SB_TRANSACTION_SEQ),
            uuid,
            label,
            creation_time: l::get_u64(b, l::SB_CREATION_TIME),
            last_mount_time: l::get_u64(b, l::SB_LAST_MOUNT_TIME),
            mount_count: l::get_u32(b, l::SB_MOUNT_COUNT),
            max_mount_count: l::get_u32(b, l::SB_MAX_MOUNT_COUNT),
            bytes_written: l::get_u64(b, l::SB_BYTES_WRITTEN),
            compression_algorithm: l::get_u32(b, l::SB_COMPRESSION_ALGORITHM),
            checksum_algorithm,
            features_compat: l::get_u32(b, l::SB_FEATURES_COMPAT),
            features_incompat: l::get_u32(b, l::SB_FEATURES_INCOMPAT),
            features_ro_compat: l::get_u32(b, l::SB_FEATURES_RO_COMPAT),
            creator_os: l::get_u32(b, l::SB_CREATOR_OS),
            dir_hash_key,
        })
    }
}

fn slot_offset(slot: usize) -> u64 {
    (slot * SUPERBLOCK_SIZE) as u64
}

fn read_copy<D: BlockDevice>(dev: &mut D, slot: usize) -> Result<Option<Superblock>> {
    let mut b = [0u8; SUPERBLOCK_SIZE];
    dev.read_at(slot_offset(slot), &mut b)?;
    // An invalid copy is skipped, not fatal: the other copy may still be good.
    Ok(Superblock::decode(&b).ok())
}

/// Reads both copies and returns the valid one with the highest `transaction_seq`.
///
/// Device I/O errors are returned. Invalid copies are ignored. Returns
/// [`Error::NoValidSuperblock`] if neither copy is valid.
pub fn read_newest<D: BlockDevice>(dev: &mut D) -> Result<Superblock> {
    let mut best: Option<Superblock> = None;
    for slot in 0..SUPERBLOCK_COPIES {
        if let Some(sb) = read_copy(dev, slot)? {
            let newer = best
                .as_ref()
                .is_none_or(|current| sb.transaction_seq > current.transaction_seq);
            if newer {
                best = Some(sb);
            }
        }
    }
    best.ok_or(Error::NoValidSuperblock)
}

/// Which superblock copies decode and pass their checksum, by slot. Reads only.
pub fn copy_status<D: BlockDevice>(dev: &mut D) -> Result<[bool; SUPERBLOCK_COPIES]> {
    let mut valid = [false; SUPERBLOCK_COPIES];
    for (slot, flag) in valid.iter_mut().enumerate() {
        *flag = read_copy(dev, slot)?.is_some();
    }
    Ok(valid)
}

/// Rewrites every damaged copy from the newest valid copy and flushes. Returns the slots
/// that were rewritten, which is empty when all copies are valid.
pub fn repair_copies<D: BlockDevice>(dev: &mut D) -> Result<Vec<usize>> {
    let valid = copy_status(dev)?;
    if valid.iter().all(|&v| v) {
        return Ok(Vec::new());
    }
    let newest = read_newest(dev)?;
    let bytes = newest.encode()?;
    let mut rewritten = Vec::new();
    for (slot, &ok) in valid.iter().enumerate() {
        if !ok {
            dev.write_at(slot_offset(slot), &bytes)?;
            rewritten.push(slot);
        }
    }
    dev.flush()?;
    Ok(rewritten)
}

/// Writes `sb` to every copy. Used by mkfs to create the initial superblocks.
pub fn write_initial<D: BlockDevice>(dev: &mut D, sb: &Superblock) -> Result<()> {
    let bytes = sb.encode()?;
    for slot in 0..SUPERBLOCK_COPIES {
        dev.write_at(slot_offset(slot), &bytes)?;
    }
    dev.flush()
}

/// Commits a new transaction: advances `transaction_seq` and writes the superblock
/// to copy `seq % 2`.
///
/// The caller must flush all tree and data writes before calling this. This function
/// flushes after the superblock write. On success `sb` holds the new sequence number.
pub fn write_superblock<D: BlockDevice>(dev: &mut D, sb: &mut Superblock) -> Result<()> {
    let next_seq = sb
        .transaction_seq
        .checked_add(1)
        .ok_or(Error::SequenceOverflow)?;
    let mut candidate = sb.clone();
    candidate.transaction_seq = next_seq;
    let bytes = candidate.encode()?;
    let slot = (next_seq % SUPERBLOCK_COPIES as u64) as usize;
    dev.write_at(slot_offset(slot), &bytes)?;
    dev.flush()?;
    *sb = candidate;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::MemDevice;

    fn sample() -> Superblock {
        let mut sb = Superblock::new(4096, 1024, [7; 16], [9; 16]).unwrap();
        sb.label[..4].copy_from_slice(b"tpt0");
        sb.root_tree_ptr = 5;
        sb.creation_time = 1_700_000_000_000_000_000;
        sb
    }

    #[test]
    fn round_trip_preserves_fields() {
        let sb = sample();
        let bytes = sb.encode().unwrap();
        assert_eq!(Superblock::decode(&bytes).unwrap(), sb);
    }

    #[test]
    fn block_size_validation() {
        assert!(validate_block_size(512).is_ok());
        assert!(validate_block_size(65_536).is_ok());
        assert_eq!(
            validate_block_size(1000),
            Err(Error::InvalidBlockSize(1000))
        );
        assert_eq!(validate_block_size(256), Err(Error::InvalidBlockSize(256)));
        assert_eq!(
            validate_block_size(131_072),
            Err(Error::InvalidBlockSize(131_072))
        );
    }

    #[test]
    fn bad_magic_is_rejected() {
        let mut bytes = sample().encode().unwrap();
        bytes[0] ^= 0xFF;
        assert_eq!(Superblock::decode(&bytes), Err(Error::BadMagic));
    }

    #[test]
    fn unsupported_version_is_rejected() {
        let mut bytes = sample().encode().unwrap();
        l::put_u32(&mut bytes, l::SB_VERSION, 2);
        assert_eq!(
            Superblock::decode(&bytes),
            Err(Error::UnsupportedVersion(2))
        );
    }

    #[test]
    fn corruption_is_detected_by_checksum() {
        let mut bytes = sample().encode().unwrap();
        bytes[l::SB_LABEL] ^= 1;
        assert_eq!(Superblock::decode(&bytes), Err(Error::ChecksumMismatch));
    }

    #[test]
    fn newest_copy_wins_and_torn_copy_falls_back() {
        let mut dev = MemDevice::new(2 * SUPERBLOCK_SIZE);
        let mut sb = sample();
        write_initial(&mut dev, &sb).unwrap();

        write_superblock(&mut dev, &mut sb).unwrap(); // seq 1 -> copy 1
        write_superblock(&mut dev, &mut sb).unwrap(); // seq 2 -> copy 0
        assert_eq!(read_newest(&mut dev).unwrap().transaction_seq, 2);

        // Simulate a torn write destroying copy 0 (seq 2).
        dev.write_at(0, &[0u8; 8]).unwrap();
        assert_eq!(read_newest(&mut dev).unwrap().transaction_seq, 1);
    }

    #[test]
    fn zeroed_device_has_no_valid_superblock() {
        let mut dev = MemDevice::new(2 * SUPERBLOCK_SIZE);
        assert_eq!(read_newest(&mut dev), Err(Error::NoValidSuperblock));
    }

    #[test]
    fn device_too_small_for_both_copies_is_an_error() {
        let mut dev = MemDevice::new(SUPERBLOCK_SIZE);
        assert_eq!(read_newest(&mut dev), Err(Error::OutOfBounds));
    }

    #[cfg(feature = "std")]
    #[test]
    fn superblock_survives_reopening_an_image_file() {
        use crate::block::FileDevice;

        let path = std::env::temp_dir().join(format!("tpt-fs-sb-{}.img", std::process::id()));
        {
            let mut dev = FileDevice::create(&path, 2 * SUPERBLOCK_SIZE as u64).unwrap();
            let mut sb = sample();
            write_initial(&mut dev, &sb).unwrap();
            write_superblock(&mut dev, &mut sb).unwrap();
        }
        {
            let mut dev = FileDevice::open(&path).unwrap();
            assert_eq!(read_newest(&mut dev).unwrap().transaction_seq, 1);
        }
        std::fs::remove_file(&path).unwrap();
    }
}
