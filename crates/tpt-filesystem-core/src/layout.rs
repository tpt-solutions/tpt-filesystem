// SPDX-License-Identifier: MIT OR Apache-2.0
//! On-disk layout constants and little-endian field accessors.
//!
//! Offsets follow SPEC.md section 4. Structures are never transmuted: fields are
//! read and written through the accessors below (SPEC.md Appendix B7).

/// Superblock magic: "TPTFS\0\0\0".
pub const SUPERBLOCK_MAGIC: u64 = 0x5450_5446_5300_0000;

/// Filesystem format version written to the superblock.
pub const FORMAT_VERSION: u32 = 1;

/// Size of one superblock copy in bytes.
pub const SUPERBLOCK_SIZE: usize = 4096;

// Superblock field offsets (SPEC.md section 4).
/// Offset of the superblock magic (8 bytes).
pub const SB_MAGIC: usize = 0;
/// Offset of the format version (4 bytes).
pub const SB_VERSION: usize = 8;
/// Offset of the block size (4 bytes).
pub const SB_BLOCK_SIZE: usize = 12;
/// Offset of the total block count (8 bytes).
pub const SB_TOTAL_BLOCKS: usize = 16;
/// Offset of the root tree pointer (8 bytes).
pub const SB_ROOT_TREE_PTR: usize = 24;
/// Offset of the intent log capacity in bytes (8 bytes, SPEC Appendix B13).
pub const SB_RESERVED_PTR0: usize = 32;
/// Offset of a reserved pointer slot (8 bytes).
pub const SB_RESERVED_PTR1: usize = 40;
/// Offset of the intent log pointer (8 bytes).
pub const SB_INTENT_LOG_PTR: usize = 48;
/// Offset of the transaction sequence number (8 bytes).
pub const SB_TRANSACTION_SEQ: usize = 56;
/// Offset of the UUID; 16 significant bytes in a 32-byte field.
pub const SB_UUID: usize = 64;
/// Offset of the 64-byte label.
pub const SB_LABEL: usize = 96;
/// Offset of the creation time (8 bytes).
pub const SB_CREATION_TIME: usize = 160;
/// Offset of the last mount time (8 bytes).
pub const SB_LAST_MOUNT_TIME: usize = 168;
/// Offset of the mount count (4 bytes).
pub const SB_MOUNT_COUNT: usize = 176;
/// Offset of the maximum mount count (4 bytes).
pub const SB_MAX_MOUNT_COUNT: usize = 180;
/// Offset of the bytes-written counter (8 bytes).
pub const SB_BYTES_WRITTEN: usize = 184;
/// Offset of the default compression algorithm (4 bytes).
pub const SB_COMPRESSION_ALGORITHM: usize = 192;
/// Offset of the checksum algorithm id (4 bytes).
pub const SB_CHECKSUM_ALGORITHM: usize = 196;
/// Offset of the compatible feature flags (4 bytes).
pub const SB_FEATURES_COMPAT: usize = 200;
/// Offset of the incompatible feature flags (4 bytes).
pub const SB_FEATURES_INCOMPAT: usize = 204;
/// Offset of the read-only compatible feature flags (4 bytes).
pub const SB_FEATURES_RO_COMPAT: usize = 208;
/// Offset of the creator OS id (4 bytes).
pub const SB_CREATOR_OS: usize = 212;
/// Offset of a reserved pointer slot (8 bytes).
pub const SB_RESERVED_PTR2: usize = 216;
/// Offset of a reserved pointer slot (8 bytes).
pub const SB_RESERVED_PTR3: usize = 224;
/// Offset of the directory hash key (16 bytes, SPEC.md Appendix B2).
pub const SB_DIR_HASH_KEY: usize = 232;
/// Offset of the reserved area (3816 bytes).
pub const SB_RESERVED: usize = 248;
/// Offset of the superblock checksum field (32 bytes).
pub const SB_CHECKSUM: usize = 4064;

const _: () = assert!(SB_RESERVED + 3816 == SB_CHECKSUM);
const _: () = assert!(SB_CHECKSUM + 32 == SUPERBLOCK_SIZE);

// B-tree node header (SPEC.md section 4).
/// B-tree node magic: "BTREE\0\0\0".
pub const BTREE_MAGIC: u64 = 0x4254_5245_4500_0000;
/// B-tree node footer magic: "FOOTER\0\0".
pub const BTREE_FOOTER_MAGIC: u64 = 0x464F_4F54_4552_0000;
/// Offset of the node level (4 bytes).
pub const BT_LEVEL: usize = 8;
/// Offset of the key count (4 bytes).
pub const BT_NUM_KEYS: usize = 12;
/// Offset of the transaction sequence of last modification (8 bytes).
pub const BT_TRANSACTION_SEQ: usize = 16;
/// Offset of the tree type identifier (8 bytes).
pub const BT_TREE_TYPE: usize = 24;
/// Offset of the node checksum field (32 bytes).
pub const BT_CHECKSUM: usize = 32;
/// Offset where the sorted key array starts.
pub const BT_KEYS_START: usize = 64;

/// Intent log magic: "INTLOG\0\0".
pub const INTLOG_MAGIC: u64 = 0x494E_544C_4F47_0000;

/// Reads a little-endian `u32` at `off`.
///
/// Panics if `off + 4` exceeds `buf.len()`; callers validate lengths first.
pub fn get_u32(buf: &[u8], off: usize) -> u32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&buf[off..off + 4]);
    u32::from_le_bytes(bytes)
}

/// Reads a little-endian `u64` at `off`.
///
/// Panics if `off + 8` exceeds `buf.len()`; callers validate lengths first.
pub fn get_u64(buf: &[u8], off: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&buf[off..off + 8]);
    u64::from_le_bytes(bytes)
}

/// Writes `value` as a little-endian `u32` at `off`.
///
/// Panics if `off + 4` exceeds `buf.len()`; callers validate lengths first.
pub fn put_u32(buf: &mut [u8], off: usize, value: u32) {
    buf[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

/// Writes `value` as a little-endian `u64` at `off`.
///
/// Panics if `off + 8` exceeds `buf.len()`; callers validate lengths first.
pub fn put_u64(buf: &mut [u8], off: usize, value: u64) {
    buf[off..off + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magics_spell_their_names() {
        assert_eq!(&SUPERBLOCK_MAGIC.to_be_bytes()[..5], b"TPTFS");
        assert_eq!(&BTREE_MAGIC.to_be_bytes()[..5], b"BTREE");
        assert_eq!(&BTREE_FOOTER_MAGIC.to_be_bytes()[..6], b"FOOTER");
        assert_eq!(&INTLOG_MAGIC.to_be_bytes()[..6], b"INTLOG");
    }

    #[test]
    fn format_version_is_one() {
        assert_eq!(FORMAT_VERSION, 1);
    }

    #[test]
    fn integer_accessors_round_trip_little_endian() {
        let mut buf = [0u8; 16];
        put_u32(&mut buf, 0, 0x0102_0304);
        assert_eq!(&buf[..4], &[4, 3, 2, 1]);
        assert_eq!(get_u32(&buf, 0), 0x0102_0304);

        put_u64(&mut buf, 8, 0x0A0B_0C0D_0E0F_1011);
        assert_eq!(get_u64(&buf, 8), 0x0A0B_0C0D_0E0F_1011);
        assert_eq!(buf[8], 0x11);
    }
}
