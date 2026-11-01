// SPDX-License-Identifier: MIT OR Apache-2.0
//! Checksum computation and verification (SPEC.md sections 4 and 8).
//!
//! A checksum is stored in a 32-byte field. For CRC32C the 4-byte value sits in
//! bytes 0..4 (little-endian) and bytes 4..32 are zero. SHA-256 is not implemented yet.

use crate::error::{Error, Result};

/// Reflected CRC-32C (Castagnoli) polynomial.
const CRC32C_POLY: u32 = 0x82F6_3B78;

const CRC32C_TABLE: [u32; 256] = make_crc32c_table();

const fn make_crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ CRC32C_POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

/// Computes the CRC-32C of `data`.
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc = CRC32C_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// SHA-256 checksum field: the full 32-byte digest.
#[cfg(feature = "sha256")]
fn sha256_field(data: &[u8]) -> Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(data).into())
}

/// Without the `sha256` feature, SHA-256 volumes cannot be read or written.
#[cfg(not(feature = "sha256"))]
fn sha256_field(_data: &[u8]) -> Result<[u8; 32]> {
    Err(Error::UnsupportedChecksum(ChecksumAlgorithm::Sha256 as u32))
}

/// Checksum algorithm identifiers (superblock `checksum_algorithm` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ChecksumAlgorithm {
    /// CRC-32C, the default.
    Crc32c = 0,
    /// SHA-256, optional. Needs the `sha256` feature (on by default).
    Sha256 = 1,
}

impl ChecksumAlgorithm {
    /// Maps an on-disk algorithm id to a [`ChecksumAlgorithm`].
    pub fn from_u32(id: u32) -> Result<Self> {
        match id {
            0 => Ok(Self::Crc32c),
            1 => Ok(Self::Sha256),
            other => Err(Error::UnsupportedChecksum(other)),
        }
    }

    /// Computes the 32-byte checksum field for `data`.
    pub fn checksum_field(self, data: &[u8]) -> Result<[u8; 32]> {
        match self {
            Self::Crc32c => {
                let mut field = [0u8; 32];
                field[..4].copy_from_slice(&crc32c(data).to_le_bytes());
                Ok(field)
            }
            Self::Sha256 => sha256_field(data),
        }
    }

    /// Verifies that `stored` is the checksum field for `data`.
    pub fn verify(self, data: &[u8], stored: &[u8; 32]) -> Result<()> {
        if self.checksum_field(data)? == *stored {
            Ok(())
        } else {
            Err(Error::ChecksumMismatch)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_check_value() {
        // Standard CRC-32C check value for "123456789".
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn crc32c_empty_input_is_zero() {
        assert_eq!(crc32c(&[]), 0);
    }

    #[test]
    fn crc32c_field_layout() {
        let field = ChecksumAlgorithm::Crc32c
            .checksum_field(b"123456789")
            .unwrap();
        assert_eq!(&field[..4], &0xE306_9283u32.to_le_bytes());
        assert!(field[4..].iter().all(|&b| b == 0));
    }

    #[test]
    fn verify_detects_change() {
        let field = ChecksumAlgorithm::Crc32c.checksum_field(b"abc").unwrap();
        assert!(ChecksumAlgorithm::Crc32c.verify(b"abc", &field).is_ok());
        assert_eq!(
            ChecksumAlgorithm::Crc32c.verify(b"abd", &field),
            Err(Error::ChecksumMismatch)
        );
    }

    #[test]
    fn algorithm_ids_map_to_variants() {
        assert_eq!(
            ChecksumAlgorithm::from_u32(1).unwrap(),
            ChecksumAlgorithm::Sha256
        );
    }

    #[cfg(feature = "sha256")]
    #[test]
    fn sha256_matches_the_standard_test_vectors() {
        let field = ChecksumAlgorithm::Sha256.checksum_field(b"abc").unwrap();
        assert_eq!(field[..8], [0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea]);
        let empty = ChecksumAlgorithm::Sha256.checksum_field(&[]).unwrap();
        assert_eq!(empty[..8], [0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14]);
    }

    #[cfg(feature = "sha256")]
    #[test]
    fn sha256_verify_detects_change() {
        let field = ChecksumAlgorithm::Sha256.checksum_field(b"abc").unwrap();
        assert!(ChecksumAlgorithm::Sha256.verify(b"abc", &field).is_ok());
        assert_eq!(
            ChecksumAlgorithm::Sha256.verify(b"abd", &field),
            Err(Error::ChecksumMismatch)
        );
    }

    #[cfg(not(feature = "sha256"))]
    #[test]
    fn sha256_is_rejected_without_the_feature() {
        assert_eq!(
            ChecksumAlgorithm::Sha256.checksum_field(b"abc"),
            Err(Error::UnsupportedChecksum(1))
        );
    }

    #[test]
    fn unknown_algorithm_id_is_rejected() {
        assert_eq!(
            ChecksumAlgorithm::from_u32(7),
            Err(Error::UnsupportedChecksum(7))
        );
    }
}
