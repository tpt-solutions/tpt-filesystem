// SPDX-License-Identifier: MIT OR Apache-2.0
//! Refined types for block numbers and sizes (SPEC.md section 14, layer 1).
//!
//! Each type wraps a `u64` or `u32` whose raw value is private. A value is built only by a
//! constructor that checks the invariant, so a function that takes one of these cannot receive
//! a value that breaks it. The types also keep kinds of number apart: a physical block cannot
//! be passed where a file's block index is expected, which a bare `u64` allowed.

use core::num::NonZeroU64;

/// A physical block number: an index into the device, in units of the block size.
///
/// The type does not check the range by itself. Every store operation that takes a
/// `PhysBlock` checks that it lies in the data area, and [`BlockStore::phys`] is the checked
/// way to turn a number from input into one. Extents read from disk are checked at mount.
///
/// [`BlockStore::phys`]: crate::store::BlockStore::phys
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysBlock(u64);

impl PhysBlock {
    /// Wraps a raw block number without checking it. Use [`BlockStore::phys`] for a number
    /// from input. Store operations check the number again when they use it.
    ///
    /// [`BlockStore::phys`]: crate::store::BlockStore::phys
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw block number, for writing to disk and for arithmetic on device offsets.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The block `n` blocks after this one, or `None` if the number would overflow.
    pub const fn checked_add(self, n: u64) -> Option<Self> {
        match self.0.checked_add(n) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }
}

/// A block index within one file's contents: the file offset divided by the block size.
///
/// This is a different kind of number from [`PhysBlock`]. An extent maps file blocks to
/// physical blocks, and the two must not be confused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileBlock(u64);

impl FileBlock {
    /// A file block index. Any value is valid: the file size bounds it.
    pub const fn new(index: u64) -> Self {
        Self(index)
    }

    /// The raw index.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The index `n` blocks after this one, or `None` if the number would overflow.
    pub const fn checked_add(self, n: u64) -> Option<Self> {
        match self.0.checked_add(n) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }
}

/// A block size in bytes: a power of two from 512 to 65536, the range the SPEC allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockSize(u32);

impl BlockSize {
    /// The smallest block size.
    pub const MIN: u32 = 512;
    /// The largest block size.
    pub const MAX: u32 = 65536;

    /// Checks `bytes` and wraps it. Returns `None` unless it is a power of two in range.
    pub const fn new(bytes: u32) -> Option<Self> {
        if bytes.is_power_of_two() && bytes >= Self::MIN && bytes <= Self::MAX {
            Some(Self(bytes))
        } else {
            None
        }
    }

    /// The size in bytes.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The size as a `usize`, for buffers and slices.
    pub const fn bytes(self) -> usize {
        self.0 as usize
    }
}

/// The number of blocks in one extent run. Never zero: an extent always maps a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunLength(NonZeroU64);

impl RunLength {
    /// The run of one block.
    pub const ONE: Self = Self(NonZeroU64::MIN);

    /// Wraps `blocks`. Returns `None` for zero.
    pub const fn new(blocks: u64) -> Option<Self> {
        match NonZeroU64::new(blocks) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    /// The number of blocks.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// The run `n` blocks longer, or `None` if the sum would overflow.
    pub const fn checked_add(self, n: u64) -> Option<Self> {
        match self.0.get().checked_add(n) {
            Some(sum) => Self::new(sum),
            None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_size_accepts_only_powers_of_two_in_range() {
        assert!(BlockSize::new(512).is_some());
        assert!(BlockSize::new(4096).is_some());
        assert!(BlockSize::new(65536).is_some());
        assert!(BlockSize::new(0).is_none());
        assert!(BlockSize::new(256).is_none(), "below the minimum");
        assert!(BlockSize::new(131072).is_none(), "above the maximum");
        assert!(BlockSize::new(3000).is_none(), "not a power of two");
        assert_eq!(BlockSize::new(1024).unwrap().bytes(), 1024);
    }

    #[test]
    fn run_length_is_never_zero() {
        assert_eq!(RunLength::new(0), None);
        assert_eq!(RunLength::new(3).unwrap().get(), 3);
        assert_eq!(RunLength::ONE.get(), 1);
    }

    #[test]
    fn checked_add_reports_overflow() {
        assert_eq!(
            PhysBlock::from_raw(5).checked_add(2),
            Some(PhysBlock::from_raw(7))
        );
        assert_eq!(PhysBlock::from_raw(u64::MAX).checked_add(1), None);
        assert_eq!(FileBlock::new(u64::MAX).checked_add(1), None);
    }
}
