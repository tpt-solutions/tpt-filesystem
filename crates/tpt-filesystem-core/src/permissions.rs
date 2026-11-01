// SPDX-License-Identifier: MIT OR Apache-2.0
//! Credentials and access checks (SPEC.md Appendix B22).
//!
//! The owner, group, and other permission bits are checked against the caller's uid and
//! primary gid. Supplementary groups and ACLs are not checked yet. Uid 0 bypasses the
//! permission bits, as root does on POSIX.

use crate::inode::Inode;

/// Read permission.
pub const READ: u32 = 0o4;
/// Write permission.
pub const WRITE: u32 = 0o2;
/// Execute permission, or search permission for a directory.
pub const EXECUTE: u32 = 0o1;

/// The user and primary group making a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Credentials {
    /// User ID.
    pub uid: u32,
    /// Primary group ID.
    pub gid: u32,
}

impl Credentials {
    /// Returns credentials for `uid` and `gid`.
    pub const fn new(uid: u32, gid: u32) -> Self {
        Self { uid, gid }
    }

    /// Returns root's credentials. Root bypasses permission bits.
    pub const fn root() -> Self {
        Self::new(0, 0)
    }
}

/// Returns true if `cred` may perform every access in `want` (a mask of [`READ`],
/// [`WRITE`], and [`EXECUTE`]) on `node`.
pub fn allowed(node: &Inode, cred: Credentials, want: u32) -> bool {
    if cred.uid == 0 {
        return true;
    }
    let class = if cred.uid == node.uid {
        node.mode >> 6
    } else if cred.gid == node.gid {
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
    fn root_bypasses_permission_bits() {
        let node = file(1000, 100, 0o000);
        assert!(allowed(&node, Credentials::root(), READ | WRITE | EXECUTE));
    }
}
