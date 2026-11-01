// SPDX-License-Identifier: MIT OR Apache-2.0
//! Extended attributes (SPEC.md Appendix B24).
//!
//! Each subvolume has one xattr tree, under the root-tree key `(XATTR, subvolume)`. Items
//! are keyed `(inode, name_hash)`, where `name_hash` is SipHash-2-4 of the name, keyed by
//! the superblock's `dir_hash_key`. Names that share a hash share one item, which holds a
//! list of `(name, value)` pairs. A pair is `name_len u8, value_len u16, name, value`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::block::BlockDevice;
use crate::btree::{self, Key};
use crate::directory::siphash24;
use crate::error::{Error, Result};
use crate::store::{BlockStore, tree_id};

/// Longest attribute name in bytes.
pub const MAX_NAME_LEN: usize = 255;

const PAIR_HEADER: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Attr {
    name: String,
    value: Vec<u8>,
}

/// Checks that `name` can be used as an attribute name. Names are non-empty, at most
/// [`MAX_NAME_LEN`] bytes, and contain no NUL.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.bytes().any(|b| b == 0) {
        Err(Error::InvalidName)
    } else {
        Ok(())
    }
}

fn name_hash<D: BlockDevice>(store: &BlockStore<D>, name: &str) -> u64 {
    siphash24(&store.superblock().dir_hash_key, name.as_bytes())
}

fn item_key(ino: u64, hash: u64) -> Key {
    (Key::from(ino) << 64) | Key::from(hash)
}

fn encode(bucket: &[Attr]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for attr in bucket {
        let value_len = u16::try_from(attr.value.len()).map_err(|_| Error::ValueTooLarge)?;
        out.push(attr.name.len() as u8);
        out.extend_from_slice(&value_len.to_le_bytes());
        out.extend_from_slice(attr.name.as_bytes());
        out.extend_from_slice(&attr.value);
    }
    Ok(out)
}

fn decode(mut bytes: &[u8]) -> Result<Vec<Attr>> {
    let mut bucket = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < PAIR_HEADER {
            return Err(Error::CorruptNode);
        }
        let name_len = bytes[0] as usize;
        let value_len = u16::from_le_bytes([bytes[1], bytes[2]]) as usize;
        let end = PAIR_HEADER + name_len + value_len;
        let name = bytes
            .get(PAIR_HEADER..PAIR_HEADER + name_len)
            .ok_or(Error::CorruptNode)?;
        let name = core::str::from_utf8(name).map_err(|_| Error::CorruptNode)?;
        let value = bytes
            .get(PAIR_HEADER + name_len..end)
            .ok_or(Error::CorruptNode)?;
        bucket.push(Attr {
            name: name.into(),
            value: value.to_vec(),
        });
        bytes = &bytes[end..];
    }
    Ok(bucket)
}

/// Returns the value of attribute `name` on inode `ino`, if set.
pub fn get<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    name: &str,
) -> Result<Option<Vec<u8>>> {
    let key = item_key(ino, name_hash(store, name));
    let tree = store.get_tree(tree_id::XATTR, subvol)?;
    match btree::get(store, &tree, key)? {
        None => Ok(None),
        Some(bytes) => Ok(decode(&bytes)?
            .into_iter()
            .find(|attr| attr.name == name)
            .map(|attr| attr.value)),
    }
}

/// Sets attribute `name` on inode `ino` to `value`, replacing any previous value.
///
/// A value must fit in one tree leaf with its name. At 1 KiB blocks that is about 300
/// bytes in total. Larger values return [`Error::ValueTooLarge`].
pub fn set<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    name: &str,
    value: &[u8],
) -> Result<()> {
    validate_name(name)?;
    let key = item_key(ino, name_hash(store, name));
    let mut tree = store.get_tree(tree_id::XATTR, subvol)?;
    let mut bucket = match btree::get(store, &tree, key)? {
        None => Vec::new(),
        Some(bytes) => decode(&bytes)?,
    };
    match bucket.iter_mut().find(|attr| attr.name == name) {
        Some(attr) => attr.value = value.to_vec(),
        None => bucket.push(Attr {
            name: String::from(name),
            value: value.to_vec(),
        }),
    }
    btree::insert(store, &mut tree, key, &encode(&bucket)?)?;
    store.put_tree(tree_id::XATTR, subvol, &tree)
}

/// Removes attribute `name` from inode `ino`. Returns `false` if it was not set.
pub fn remove<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
    name: &str,
) -> Result<bool> {
    let key = item_key(ino, name_hash(store, name));
    let mut tree = store.get_tree(tree_id::XATTR, subvol)?;
    let Some(bytes) = btree::get(store, &tree, key)? else {
        return Ok(false);
    };
    let mut bucket = decode(&bytes)?;
    let Some(position) = bucket.iter().position(|attr| attr.name == name) else {
        return Ok(false);
    };
    bucket.remove(position);
    if bucket.is_empty() {
        btree::delete(store, &mut tree, key)?;
    } else {
        btree::insert(store, &mut tree, key, &encode(&bucket)?)?;
    }
    store.put_tree(tree_id::XATTR, subvol, &tree)?;
    Ok(true)
}

/// Lists the attribute names set on inode `ino`, sorted.
pub fn list<D: BlockDevice>(
    store: &mut BlockStore<D>,
    subvol: u64,
    ino: u64,
) -> Result<Vec<String>> {
    let tree = store.get_tree(tree_id::XATTR, subvol)?;
    let mut names = Vec::new();
    for (_, bytes) in btree::range(store, &tree, item_key(ino, 0), item_key(ino, u64::MAX))? {
        names.extend(decode(&bytes)?.into_iter().map(|attr| attr.name));
    }
    names.sort();
    Ok(names)
}

/// Removes every attribute of inode `ino`. Called when the inode is freed.
pub fn remove_all<D: BlockDevice>(store: &mut BlockStore<D>, subvol: u64, ino: u64) -> Result<()> {
    let mut tree = store.get_tree(tree_id::XATTR, subvol)?;
    let items = btree::range(store, &tree, item_key(ino, 0), item_key(ino, u64::MAX))?;
    if items.is_empty() {
        return Ok(());
    }
    for (key, _) in items {
        btree::delete(store, &mut tree, key)?;
    }
    store.put_tree(tree_id::XATTR, subvol, &tree)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_round_trips_pairs_with_empty_and_binary_values() {
        let bucket = alloc::vec![
            Attr {
                name: "user.comment".into(),
                value: b"hello".to_vec(),
            },
            Attr {
                name: "trusted.blob".into(),
                value: alloc::vec![0, 255, 0],
            },
            Attr {
                name: "user.empty".into(),
                value: Vec::new(),
            },
        ];
        assert_eq!(decode(&encode(&bucket).unwrap()).unwrap(), bucket);
    }

    #[test]
    fn truncated_bucket_is_corrupt() {
        let bytes = encode(&[Attr {
            name: "user.x".into(),
            value: b"value".to_vec(),
        }])
        .unwrap();
        assert_eq!(decode(&bytes[..bytes.len() - 1]), Err(Error::CorruptNode));
    }

    #[test]
    fn name_rules() {
        assert!(validate_name("user.a").is_ok());
        assert_eq!(validate_name(""), Err(Error::InvalidName));
        assert_eq!(validate_name("a\0b"), Err(Error::InvalidName));
        assert_eq!(
            validate_name(&"x".repeat(MAX_NAME_LEN + 1)),
            Err(Error::InvalidName)
        );
    }
}
