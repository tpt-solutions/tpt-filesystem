// SPDX-License-Identifier: MIT OR Apache-2.0
//! Checks the real code against the rules the verification conditions state.

use tpt_filesystem_core::allocator::Allocator;
use tpt_filesystem_core::extent::Extent;

#[test]
fn zero_length_extents_are_rejected_at_decode() {
    let mut bytes = Extent::single(40).encode();
    bytes[8..16].fill(0);
    assert!(Extent::decode(&bytes).is_err());
    assert_eq!(
        Extent::decode(&Extent::single(40).encode()).unwrap().length,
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
