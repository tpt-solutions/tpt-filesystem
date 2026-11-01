// SPDX-License-Identifier: MIT OR Apache-2.0
//! POSIX access ACLs (SPEC.md Appendix B26).
//!
//! An access ACL is stored as the extended attribute [`ACCESS_XATTR`], so it is freed with
//! its inode and covered by the same checksums. Each entry is 8 bytes: `tag u16, perm u16,
//! id u32`. Permission checks follow POSIX.1e: the owner entry applies to the owner, named
//! entries and the owning group are limited by the mask, and the other entry applies to
//! everyone else.

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::inode::Inode;
use crate::permissions::Credentials;

/// Extended attribute that holds the access ACL.
pub const ACCESS_XATTR: &str = "system.posix_acl_access";

/// Extended attribute that holds a directory's default ACL, which new children inherit.
pub const DEFAULT_XATTR: &str = "system.posix_acl_default";

/// Returns true for attribute names that only the ACL functions may change.
pub fn is_reserved(name: &str) -> bool {
    name == ACCESS_XATTR || name == DEFAULT_XATTR
}

/// Entry for the file's owner.
pub const USER_OBJ: u16 = 0x01;
/// Entry for a named user.
pub const USER: u16 = 0x02;
/// Entry for the owning group.
pub const GROUP_OBJ: u16 = 0x04;
/// Entry for a named group.
pub const GROUP: u16 = 0x08;
/// Upper bound on the permissions of named users and groups, and of the owning group.
pub const MASK: u16 = 0x10;
/// Entry for everyone else.
pub const OTHER: u16 = 0x20;

const ENTRY_LEN: usize = 8;

/// One ACL entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Entry kind: one of the tag constants in this module.
    pub tag: u16,
    /// Permission bits: a mask of read (4), write (2), and execute (1).
    pub perm: u16,
    /// User or group ID for named entries. Zero otherwise.
    pub id: u32,
}

impl Entry {
    /// Returns an entry with the given tag, permissions, and id.
    pub const fn new(tag: u16, perm: u16, id: u32) -> Self {
        Self { tag, perm, id }
    }
}

/// Checks that `entries` form a valid access ACL.
///
/// Requires exactly one owner, owning-group, and other entry. Named entries require exactly
/// one mask. Permissions are at most 7, tags are known, and named IDs are not repeated.
pub fn validate(entries: &[Entry]) -> Result<()> {
    let count = |tag: u16| entries.iter().filter(|e| e.tag == tag).count();
    if count(USER_OBJ) != 1 || count(GROUP_OBJ) != 1 || count(OTHER) != 1 {
        return Err(Error::InvalidArgument);
    }
    let named = count(USER) + count(GROUP) > 0;
    if count(MASK) > 1 || (named && count(MASK) != 1) {
        return Err(Error::InvalidArgument);
    }
    for (i, entry) in entries.iter().enumerate() {
        let known = matches!(
            entry.tag,
            USER_OBJ | USER | GROUP_OBJ | GROUP | MASK | OTHER
        );
        if !known || entry.perm > 7 {
            return Err(Error::InvalidArgument);
        }
        let repeated = entries[..i]
            .iter()
            .any(|other| other.tag == entry.tag && other.id == entry.id);
        if repeated && matches!(entry.tag, USER | GROUP) {
            return Err(Error::InvalidArgument);
        }
    }
    Ok(())
}

/// Serializes entries as stored in the attribute.
pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * ENTRY_LEN);
    for entry in entries {
        out.extend_from_slice(&entry.tag.to_le_bytes());
        out.extend_from_slice(&entry.perm.to_le_bytes());
        out.extend_from_slice(&entry.id.to_le_bytes());
    }
    out
}

/// Parses entries from the stored attribute.
pub fn decode(bytes: &[u8]) -> Result<Vec<Entry>> {
    if !bytes.len().is_multiple_of(ENTRY_LEN) {
        return Err(Error::CorruptNode);
    }
    let (chunks, _) = bytes.as_chunks::<ENTRY_LEN>();
    Ok(chunks
        .iter()
        .map(|c| Entry {
            tag: u16::from_le_bytes([c[0], c[1]]),
            perm: u16::from_le_bytes([c[2], c[3]]),
            id: u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
        })
        .collect())
}

/// The mode bits (`rwxrwxrwx`, nine bits) that `entries` imply.
///
/// The group class is the mask when one exists, as on Linux, and the owning group
/// otherwise.
pub fn mode_bits(entries: &[Entry]) -> u32 {
    let perm_of = |tag: u16| {
        entries
            .iter()
            .find(|e| e.tag == tag)
            .map_or(0, |e| u32::from(e.perm))
    };
    let group = if entries.iter().any(|e| e.tag == MASK) {
        perm_of(MASK)
    } else {
        perm_of(GROUP_OBJ)
    };
    (perm_of(USER_OBJ) << 6) | (group << 3) | perm_of(OTHER)
}

/// Updates the owner, mask, and other entries of `entries` to match `mode`.
///
/// Used when a file's mode changes while it has an ACL. The owning group entry is left
/// alone, since the group class of the mode now means the mask.
pub fn sync_from_mode(entries: &mut [Entry], mode: u32) {
    for entry in entries.iter_mut() {
        match entry.tag {
            USER_OBJ => entry.perm = ((mode >> 6) & 7) as u16,
            MASK => entry.perm = ((mode >> 3) & 7) as u16,
            OTHER => entry.perm = (mode & 7) as u16,
            _ => {}
        }
    }
}

/// Returns true if `cred` may perform every access in `want` on `node` under `entries`.
///
/// Uid 0 bypasses ACLs, as it bypasses mode bits.
pub fn allowed(entries: &[Entry], node: &Inode, cred: Credentials, want: u32) -> bool {
    if cred.uid == 0 {
        return true;
    }
    let find = |tag: u16| entries.iter().find(|e| e.tag == tag);
    let mask = find(MASK).map_or(7, |e| u32::from(e.perm));
    let grants = |perm: u16, limit: u32| (u32::from(perm) & limit) & want == want;

    if cred.uid == node.uid {
        return find(USER_OBJ).is_some_and(|e| grants(e.perm, 7));
    }
    if let Some(named) = entries.iter().find(|e| e.tag == USER && e.id == cred.uid) {
        return grants(named.perm, mask);
    }

    // Group class: every matching group entry contributes. If any group matches, the
    // outcome is decided here, and the other entry does not apply.
    let mut matched = false;
    let mut granted = 0u32;
    if cred.in_group(node.gid) {
        matched = true;
        granted |= find(GROUP_OBJ).map_or(0, |e| u32::from(e.perm)) & mask;
    }
    for entry in entries.iter().filter(|e| e.tag == GROUP) {
        if cred.in_group(entry.id) {
            matched = true;
            granted |= u32::from(entry.perm) & mask;
        }
    }
    if matched {
        return granted & want == want;
    }
    find(OTHER).is_some_and(|e| grants(e.perm, 7))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inode::S_IFREG;

    fn file(uid: u32, gid: u32) -> Inode {
        let mut node = Inode::new(9, S_IFREG | 0o600, 0);
        node.uid = uid;
        node.gid = gid;
        node
    }

    fn basic(mode: u32) -> Vec<Entry> {
        alloc::vec![
            Entry::new(USER_OBJ, ((mode >> 6) & 7) as u16, 0),
            Entry::new(GROUP_OBJ, ((mode >> 3) & 7) as u16, 0),
            Entry::new(OTHER, (mode & 7) as u16, 0),
        ]
    }

    #[test]
    fn encode_round_trips() {
        let entries = alloc::vec![
            Entry::new(USER_OBJ, 6, 0),
            Entry::new(USER, 5, 1234),
            Entry::new(MASK, 7, 0),
            Entry::new(OTHER, 0, 0),
        ];
        assert_eq!(decode(&encode(&entries)).unwrap(), entries);
        assert_eq!(decode(&[0u8; 7]), Err(Error::CorruptNode));
    }

    #[test]
    fn validation_requires_the_basic_entries_and_a_mask_for_named_ones() {
        assert!(validate(&basic(0o640)).is_ok());

        let mut missing_other = basic(0o640);
        missing_other.retain(|e| e.tag != OTHER);
        assert_eq!(validate(&missing_other), Err(Error::InvalidArgument));

        let mut named_without_mask = basic(0o640);
        named_without_mask.push(Entry::new(USER, 7, 1000));
        assert_eq!(validate(&named_without_mask), Err(Error::InvalidArgument));

        let mut duplicate = basic(0o640);
        duplicate.push(Entry::new(USER, 7, 1000));
        duplicate.push(Entry::new(USER, 6, 1000));
        duplicate.push(Entry::new(MASK, 7, 0));
        assert_eq!(validate(&duplicate), Err(Error::InvalidArgument));
    }

    #[test]
    fn named_users_are_limited_by_the_mask() {
        let mut entries = basic(0o600);
        entries.push(Entry::new(USER, 7, 1001));
        entries.push(Entry::new(MASK, 4, 0));
        let bob = Credentials::new(1001, 100);
        let node = file(1000, 100);

        assert!(allowed(&entries, &node, bob, 4));
        assert!(!allowed(&entries, &node, bob, 2), "mask removes write");
    }

    #[test]
    fn group_entries_grant_only_when_the_caller_is_in_that_group() {
        let mut entries = basic(0o600);
        entries.push(Entry::new(GROUP, 4, 300));
        entries.push(Entry::new(MASK, 4, 0));
        let node = file(1000, 100);

        assert!(allowed(&entries, &node, Credentials::new(2, 300), 4));
        assert!(!allowed(&entries, &node, Credentials::new(2, 999), 4));
    }

    #[test]
    fn mode_bits_follow_the_mask_and_sync_back() {
        let mut entries = basic(0o640);
        entries.push(Entry::new(USER, 7, 1001));
        entries.push(Entry::new(MASK, 5, 0));
        assert_eq!(mode_bits(&entries), 0o650);

        sync_from_mode(&mut entries, 0o700);
        assert_eq!(entries.iter().find(|e| e.tag == MASK).unwrap().perm, 0);
        assert_eq!(entries.iter().find(|e| e.tag == OTHER).unwrap().perm, 0);
    }
}
