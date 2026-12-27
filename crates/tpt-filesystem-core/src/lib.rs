// SPDX-License-Identifier: MIT OR Apache-2.0
//! Core library for tpt-filesystem.
//!
//! This crate is `no_std` (with `alloc`) unless the `std` feature is enabled. It has
//! no knowledge of Linux kernel APIs and builds on any platform.
//!
//! Implemented so far (Phase 1, see TODO.md): error types, CRC-32C checksums, on-disk
//! layout constants, the byte-addressed block device trait, and the superblock with
//! redundant A/B copies. B-tree, CoW, allocator, intent log, and mkfs are not done yet.

#![forbid(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

pub mod acl;
pub mod allocator;
pub mod block;
pub mod btree;
pub mod cache;
pub mod checksum;
pub mod directory;
pub mod error;
pub mod extent;
pub mod fsck;
pub mod inode;
pub mod intent_log;
pub mod layout;
pub mod mkfs;
pub mod permissions;
pub mod quota;
pub mod refcount;
pub mod refined;
pub mod scrub;
#[cfg(all(feature = "std", feature = "sha256"))]
pub mod send;
#[cfg(feature = "std")]
pub mod shared;
pub mod store;
pub mod subvolume;
pub mod superblock;
pub mod volume;
pub mod xattr;

pub use error::{Error, Result};
pub use layout::{FORMAT_VERSION, SUPERBLOCK_MAGIC};
