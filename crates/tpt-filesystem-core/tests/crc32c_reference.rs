// SPDX-License-Identifier: MIT OR Apache-2.0
//! The slicing-by-8 CRC-32C must agree with a plain bit-by-bit computation for every length,
//! so that the 8-byte path and the tail path are both covered.

use tpt_filesystem_core::checksum::crc32c;

/// The textbook CRC-32C, one bit at a time.
fn reference(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x82F6_3B78
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[test]
fn matches_the_bitwise_reference_for_every_small_length() {
    let data: Vec<u8> = (0..130u32).map(|i| (i * 131 + 7) as u8).collect();
    for len in 0..=data.len() {
        assert_eq!(
            crc32c(&data[..len]),
            reference(&data[..len]),
            "length {len}"
        );
    }
}

#[test]
fn matches_the_reference_on_a_block() {
    let block: Vec<u8> = (0..4096u32).map(|i| (i ^ (i >> 3)) as u8).collect();
    assert_eq!(crc32c(&block), reference(&block));
}

#[test]
fn the_standard_check_value() {
    assert_eq!(crc32c(b"123456789"), 0xE306_9283);
}
