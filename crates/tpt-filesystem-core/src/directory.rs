// SPDX-License-Identifier: MIT OR Apache-2.0
//! Directory tree: keyed hash index with collision buckets (SPEC.md Appendix B2, B3).
//!
//! Each directory is a range of the subvolume's directory tree. The key is
//! `(dir_inode, name_hash)`, where `name_hash` is SipHash-2-4 of the name, keyed by the
//! superblock's `dir_hash_key`. Names with equal hashes share one item, which holds a
//! list of entries. An entry is `inode u64, name_len u16, file_type u8, flags u8, name`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key};
use crate::error::{Error, Result};
use crate::inode::FileType;
use crate::layout::get_u64;
use crate::store::{BlockStore, tree_id};

/// Longest permitted file name in bytes.
pub const MAX_NAME_LEN: usize = 255;

const ENTRY_HEADER: usize = 12;

/// A directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// Inode the name refers to.
    pub inode: u64,
    /// Type of the referenced file.
    pub file_type: FileType,
    /// File name.
    pub name: String,
}

/// Checks that `name` can be stored as a directory entry.
///
/// Rejects empty names, names longer than [`MAX_NAME_LEN`], `.` and `..`, and names
/// containing `/` or NUL.
pub fn validate_name(name: &str) -> Result<()> {
    if name.len() > MAX_NAME_LEN {
        return Err(Error::NameTooLong);
    }
    let invalid =
        name.is_empty() || name == "." || name == ".." || name.bytes().any(|b| b == b'/' || b == 0);
    if invalid {
        Err(Error::InvalidName)
    } else {
        Ok(())
    }
}

/// SipHash-2-4 of `data` with the 128-bit key `key` (k0 = bytes 0..8, k1 = 8..16).
pub fn siphash24(key: &[u8; 16], data: &[u8]) -> u64 {
    let k0 = get_u64(key, 0);
    let k1 = get_u64(key, 8);
    let mut v = [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
    ];

    let (blocks, tail) = data.as_chunks::<8>();
    for block in blocks {
        let m = u64::from_le_bytes(*block);
        v[3] ^= m;
        sip_rounds(&mut v, 2);
        v[0] ^= m;
    }

    let mut last = (data.len() as u64) << 56;
    for (i, &byte) in tail.iter().enumerate() {
        last |= u64::from(byte) << (8 * i);
    }
    v[3] ^= last;
    sip_rounds(&mut v, 2);
    v[0] ^= last;

    v[2] ^= 0xff;
    sip_rounds(&mut v, 4);
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

fn sip_rounds(v: &mut [u64; 4], rounds: usize) {
    for _ in 0..rounds {
        v[0] = v[0].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(13);
        v[1] ^= v[0];
        v[0] = v[0].rotate_left(32);
        v[2] = v[2].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(16);
        v[3] ^= v[2];
        v[0] = v[0].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(21);
        v[3] ^= v[0];
        v[2] = v[2].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(17);
        v[1] ^= v[2];
        v[2] = v[2].rotate_left(32);
    }
}

fn name_hash<D: BlockDevice>(store: &BlockStore<D>, name: &str) -> u64 {
    siphash24(&store.superblock().dir_hash_key, name.as_bytes())
}

fn dir_key(dir: u64, hash: u64) -> Key {
    (Key::from(dir) << 64) | Key::from(hash)
}

fn encode_bucket(entries: &[DirEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in entries {
        out.extend_from_slice(&entry.inode.to_le_bytes());
        out.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        out.push(entry.file_type as u8);
        out.push(0); // flags
        out.extend_from_slice(entry.name.as_bytes());
    }
    out
}

fn decode_bucket(mut bytes: &[u8]) -> Result<Vec<DirEntry>> {
    let mut entries = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < ENTRY_HEADER {
            return Err(Error::CorruptNode);
        }
        let inode = get_u64(bytes, 0);
        let name_len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        let file_type = FileType::from_u8(bytes[10])?;
        let end = ENTRY_HEADER + name_len;
        let raw = bytes.get(ENTRY_HEADER..end).ok_or(Error::CorruptNode)?;
        let name = core::str::from_utf8(raw).map_err(|_| Error::CorruptNode)?;
        entries.push(DirEntry {
            inode,
            file_type,
            name: name.into(),
        });
        bytes = &bytes[end..];
    }
    Ok(entries)
}

/// Finds `name` in directory `dir`.
pub fn lookup<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    dir: u64,
    name: &str,
) -> Result<Option<DirEntry>> {
    let key = dir_key(dir, name_hash(store, name));
    let tree = store.get_tree(tree_id::DIRECTORY, subvol)?;
    match btree::get(store, &tree, key)? {
        None => Ok(None),
        Some(bytes) => Ok(decode_bucket(&bytes)?
            .into_iter()
            .find(|entry| entry.name == name)),
    }
}

/// Adds `entry` to directory `dir`. Returns [`Error::AlreadyExists`] if the name is taken.
pub fn add<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    dir: u64,
    entry: DirEntry,
) -> Result<()> {
    validate_name(&entry.name)?;
    let key = dir_key(dir, name_hash(store, &entry.name));
    let mut tree = store.get_tree(tree_id::DIRECTORY, subvol)?;
    let mut bucket = match btree::get(store, &tree, key)? {
        None => Vec::new(),
        Some(bytes) => decode_bucket(&bytes)?,
    };
    if bucket.iter().any(|existing| existing.name == entry.name) {
        return Err(Error::AlreadyExists);
    }
    bucket.push(entry);
    btree::insert(store, &mut tree, key, &encode_bucket(&bucket))?;
    store.put_tree(tree_id::DIRECTORY, subvol, &tree)
}

/// Removes `name` from directory `dir` and returns the removed entry, if any.
pub fn remove<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    dir: u64,
    name: &str,
) -> Result<Option<DirEntry>> {
    let key = dir_key(dir, name_hash(store, name));
    let mut tree = store.get_tree(tree_id::DIRECTORY, subvol)?;
    let Some(bytes) = btree::get(store, &tree, key)? else {
        return Ok(None);
    };
    let mut bucket = decode_bucket(&bytes)?;
    let Some(position) = bucket.iter().position(|entry| entry.name == name) else {
        return Ok(None);
    };
    let removed = bucket.remove(position);
    if bucket.is_empty() {
        btree::delete(store, &mut tree, key)?;
    } else {
        btree::insert(store, &mut tree, key, &encode_bucket(&bucket))?;
    }
    store.put_tree(tree_id::DIRECTORY, subvol, &tree)?;
    Ok(Some(removed))
}

/// Lists every entry in directory `dir`, in hash order.
pub fn list<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    dir: u64,
) -> Result<Vec<DirEntry>> {
    let tree = store.get_tree(tree_id::DIRECTORY, subvol)?;
    let from = dir_key(dir, 0);
    let to = dir_key(dir, u64::MAX);
    let mut entries = Vec::new();
    for (_, bytes) in btree::range(store, &tree, from, to)? {
        entries.extend(decode_bucket(&bytes)?);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_entries_sit_at_their_on_disk_offsets() {
        let entries = [DirEntry {
            inode: 0x0102_0304_0506_0708,
            file_type: FileType::Regular,
            name: "ab".into(),
        }];
        let b = encode_bucket(&entries);
        assert_eq!(
            b.len(),
            ENTRY_HEADER + 2,
            "header is 12 bytes, then the name"
        );
        assert_eq!(
            &b[0..8],
            &0x0102_0304_0506_0708u64.to_le_bytes(),
            "inode at 0"
        );
        assert_eq!(&b[8..10], &2u16.to_le_bytes(), "name length at 8");
        assert_eq!(b[10], FileType::Regular as u8, "file type at 10");
        assert_eq!(b[11], 0, "flags at 11 are zero");
        assert_eq!(&b[12..], b"ab", "name follows the header");
        assert_eq!(decode_bucket(&b).unwrap(), entries.to_vec());
    }

    #[test]
    fn siphash_reference_vectors() {
        let key: [u8; 16] = core::array::from_fn(|i| i as u8);
        // Reference outputs for SipHash-2-4 with key 00..0f, from the SipHash paper.
        assert_eq!(siphash24(&key, &[]), 0x726f_db47_dd0e_0e31);
        // The reference table lists bytes; as a little-endian u64 this is fd 67 dc 93 c5 39 f8 74.
        assert_eq!(siphash24(&key, &[0]), 0x74f8_39c5_93dc_67fd);
    }

    #[test]
    fn bucket_round_trips_several_entries() {
        let entries = alloc::vec![
            DirEntry {
                inode: 3,
                file_type: FileType::Regular,
                name: "a".into(),
            },
            DirEntry {
                inode: 4,
                file_type: FileType::Directory,
                name: "a longer name".into(),
            },
        ];
        assert_eq!(decode_bucket(&encode_bucket(&entries)).unwrap(), entries);
    }

    #[test]
    fn truncated_bucket_is_corrupt() {
        let bytes = encode_bucket(&[DirEntry {
            inode: 3,
            file_type: FileType::Regular,
            name: "name".into(),
        }]);
        assert_eq!(
            decode_bucket(&bytes[..bytes.len() - 1]),
            Err(Error::CorruptNode)
        );
    }

    #[test]
    fn name_rules() {
        assert!(validate_name("file.txt").is_ok());
        assert_eq!(validate_name(""), Err(Error::InvalidName));
        assert_eq!(validate_name("."), Err(Error::InvalidName));
        assert_eq!(validate_name(".."), Err(Error::InvalidName));
        assert_eq!(validate_name("a/b"), Err(Error::InvalidName));
        assert_eq!(validate_name("a\0b"), Err(Error::InvalidName));
        let long = "x".repeat(MAX_NAME_LEN + 1);
        assert_eq!(validate_name(&long), Err(Error::NameTooLong));
    }
}
