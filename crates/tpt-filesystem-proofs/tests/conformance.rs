// SPDX-License-Identifier: MIT OR Apache-2.0
//! Checks the real code against the rules the verification conditions state.

use tpt_filesystem_core::allocator::Allocator;
use tpt_filesystem_core::extent::Extent;
use tpt_filesystem_core::refined::PhysBlock;

#[test]
fn zero_length_extents_are_rejected_at_decode() {
    let mut bytes = Extent::single(PhysBlock::from_raw(40)).encode();
    bytes[8..16].fill(0);
    assert!(Extent::decode(&bytes).is_err());
    assert_eq!(
        Extent::decode(&Extent::single(PhysBlock::from_raw(40)).encode())
            .unwrap()
            .length
            .get(),
        1
    );
}

#[test]
fn allocation_and_free_keep_the_block_set_consistent() {
    // Random allocations and frees, compared with a bitmap of the same blocks.
    let total = 200u64;
    let mut alloc = Allocator::from_used(0, total, &[]);
    let mut taken = vec![false; total as usize];
    let mut live: Vec<(u64, u64)> = Vec::new();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..2000 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        if !seed.is_multiple_of(3) || live.is_empty() {
            let count = 1 + (seed >> 8) % 6;
            if let Ok(start) = alloc.alloc(count) {
                for b in start..start + count {
                    assert!(!taken[b as usize], "block {b} handed out twice");
                    taken[b as usize] = true;
                }
                live.push((start, count));
            }
        } else {
            let index = (seed >> 16) as usize % live.len();
            let (start, count) = live.swap_remove(index);
            alloc.free(start, count).unwrap();
            for b in start..start + count {
                taken[b as usize] = false;
            }
        }
        let free_expected = taken.iter().filter(|t| !**t).count() as u64;
        assert_eq!(alloc.free_blocks(), free_expected);
    }
}

#[test]
fn three_maximum_entries_fit_a_leaf_at_every_block_size() {
    use tpt_filesystem_core::btree::{self, Node, NodeMeta};
    use tpt_filesystem_core::checksum::ChecksumAlgorithm;

    for bs in [512usize, 1024, 4096, 8192, 65536] {
        let v = btree::max_value_len(bs);
        let node = Node::Leaf(vec![
            (1, vec![0xA5; v]),
            (2, vec![0xA5; v]),
            (3, vec![0xA5; v]),
        ]);
        let meta = NodeMeta {
            tree_type: 1,
            transaction_seq: 1,
        };
        btree::encode(&node, meta, bs, ChecksumAlgorithm::Crc32c)
            .unwrap_or_else(|e| panic!("block size {bs}: {e:?}"));
    }
}

#[test]
fn a_commit_never_overwrites_the_last_committed_copy() {
    use tpt_filesystem_core::block::{BlockDevice, MemDevice};
    use tpt_filesystem_core::layout::SUPERBLOCK_SIZE;
    use tpt_filesystem_core::superblock::{Superblock, write_superblock};

    fn copy(dev: &mut MemDevice, slot: u64) -> Vec<u8> {
        let mut b = vec![0u8; SUPERBLOCK_SIZE];
        dev.read_at(slot * SUPERBLOCK_SIZE as u64, &mut b).unwrap();
        b
    }

    let mut dev = MemDevice::new(2 * SUPERBLOCK_SIZE);
    let mut sb = Superblock::new(4096, 64, [7; 16], [9; 16]).unwrap();
    write_superblock(&mut dev, &mut sb).unwrap();
    for _ in 0..6 {
        let committed = sb.transaction_seq;
        let before = copy(&mut dev, committed % 2);
        write_superblock(&mut dev, &mut sb).unwrap();
        assert_eq!(
            copy(&mut dev, committed % 2),
            before,
            "the commit after sequence {committed} overwrote the copy that holds it"
        );
    }
}

#[test]
fn crc32c_matches_a_bitwise_reference_for_every_length() {
    use tpt_filesystem_core::checksum::crc32c;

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

    // Lengths 0..=70 cover every remainder mod 8 with several full chunks.
    let data: Vec<u8> = (0..70u32).map(|i| (i * 37 + 11) as u8).collect();
    for len in 0..=data.len() {
        assert_eq!(
            crc32c(&data[..len]),
            reference(&data[..len]),
            "length {len}"
        );
    }
}
