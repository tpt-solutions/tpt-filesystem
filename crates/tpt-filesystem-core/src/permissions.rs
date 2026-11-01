// SPDX-License-Identifier: MIT OR Apache-2.0
//! Credentials and access checks (SPEC.md Appendix B22, B25).
//!
//! The owner, group, and other permission bits are checked against the caller's uid and
//! groups: the primary gid plus up to [`MAX_GROUPS`] supplementary groups. ACLs are not
//! checked yet. Uid 0 bypasses the permission bits, as root does on POSIX.

use crate::error::{Error, Result};
use crate::inode::Inode;

/// Read permission.
pub const READ: u32 = 0o4;
/// Write permission.
pub const WRITE: u32 = 0o2;
/// Execute permission, or search permission for a directory.
pub const EXECUTE: u32 = 0o1;

/// Most supplementary groups a caller may carry.
pub const MAX_GROUPS: usize = 16;

/// The user, primary group, and supplementary groups making a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Credentials {
    /// User ID.
    pub uid: u32,
    /// Primary group ID.
    pub gid: u32,
    groups: [u32; MAX_GROUPS],
    group_count: usize,
}

impl Credentials {
    /// Returns credentials for `uid` and `gid`, with no supplementary groups.
    pub const fn new(uid: u32, gid: u32) -> Self {
        Self {
            uid,
            gid,
            groups: [0; MAX_GROUPS],
            group_count: 0,
        }
    }

    /// Returns root's credentials. Root bypasses permission bits.
    pub const fn root() -> Self {
        Self::new(0, 0)
    }

    /// Returns these credentials with `groups` as the supplementary groups.
    ///
    /// Returns [`Error::InvalidArgument`] if more than [`MAX_GROUPS`] are given.
    pub fn with_groups(mut self, groups: &[u32]) -> Result<Self> {
        if groups.len() > MAX_GROUPS {
            return Err(Error::InvalidArgument);
        }
        self.groups = [0; MAX_GROUPS];
        self.groups[..groups.len()].copy_from_slice(groups);
        self.group_count = groups.len();
        Ok(self)
    }

    /// Returns true if `gid` is the primary group or a supplementary group.
    pub fn in_group(&self, gid: u32) -> bool {
        gid == self.gid || self.groups[..self.group_count].contains(&gid)
    }
}

/// Returns true if `cred` may perform every access in `want` (a mask of [`READ`],
/// [`WRITE`], and [`EXECUTE`]) on `node`.
///
/// The owner class applies if the uid matches. Otherwise the group class applies if the
/// caller is in the file's group, and the other class applies to everyone else.
pub fn allowed(node: &Inode, cred: Credentials, want: u32) -> bool {
    if cred.uid == 0 {
        return true;
    }
    let class = if cred.uid == node.uid {
        node.mode >> 6
    } else if cred.in_group(node.gid) {
        node.mode >> 3
    } else {
        node.mode
    };
    (class & 0o7) & want == want
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inode::{Inode, S_IFREG};

    fn file(uid: u32, gid: u32, perms: u32) -> Inode {
        let mut node = Inode::new(9, S_IFREG | perms, 0);
        node.uid = uid;
        node.gid = gid;
        node
    }

    #[test]
    fn owner_group_and_other_bits_are_checked_in_that_order() {
        let node = file(1000, 100, 0o640);
        let owner = Credentials::new(1000, 999);
        let group = Credentials::new(1001, 100);
        let other = Credentials::new(1002, 200);

        assert!(allowed(&node, owner, READ | WRITE));
        assert!(!allowed(&node, owner, EXECUTE));
        assert!(allowed(&node, group, READ));
        assert!(!allowed(&node, group, WRITE));
        assert!(!allowed(&node, other, READ));
    }

    #[test]
    fn supplementary_groups_grant_the_group_class() {
        let node = file(1000, 300, 0o060);
        let member = Credentials::new(1001, 100)
            .with_groups(&[200, 300])
            .unwrap();
        let outsider = Credentials::new(1001, 100).with_groups(&[200]).unwrap();

        assert!(allowed(&node, member, READ | WRITE));
        assert!(!allowed(&node, outsider, READ));
    }

    #[test]
    fn too_many_supplementary_groups_are_refused() {
        let groups = [1u32; MAX_GROUPS + 1];
        assert_eq!(
            Credentials::new(1, 1).with_groups(&groups),
            Err(Error::InvalidArgument)
        );
    }

    #[test]
    fn root_bypasses_permission_bits() {
        let node = file(1000, 100, 0o000);
        assert!(allowed(&node, Credentials::root(), READ | WRITE | EXECUTE));
    }
}
