// SPDX-License-Identifier: MIT OR Apache-2.0
//! Converts core inodes into the attributes FUSE reports, and maps inode numbers.
//!
//! FUSE's root is inode 1, while the core's root is `ROOT_INODE` (2, SPEC Appendix B1).
//! Every other number is the same on both sides.

use tpt_filesystem_core::inode::{FileType, Inode, ROOT_INODE};

/// The FUSE inode number of the filesystem root.
pub const FUSE_ROOT: u64 = 1;

/// Converts a FUSE inode number to a core inode number.
pub fn to_core(fuse_ino: u64) -> u64 {
    if fuse_ino == FUSE_ROOT {
        ROOT_INODE
    } else {
        fuse_ino
    }
}

/// Converts a core inode number to a FUSE inode number.
pub fn to_fuse(core_ino: u64) -> u64 {
    if core_ino == ROOT_INODE {
        FUSE_ROOT
    } else {
        core_ino
    }
}

/// File kinds as FUSE reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link.
    Symlink,
    /// Character device.
    CharDevice,
    /// Block device.
    BlockDevice,
    /// FIFO (named pipe).
    Fifo,
    /// Socket.
    Socket,
}

impl Kind {
    /// Maps a core file type.
    pub fn of(file_type: FileType) -> Self {
        match file_type {
            FileType::Regular => Self::File,
            FileType::Directory => Self::Directory,
            FileType::Symlink => Self::Symlink,
            FileType::CharDevice => Self::CharDevice,
            FileType::BlockDevice => Self::BlockDevice,
            FileType::Fifo => Self::Fifo,
            FileType::Socket => Self::Socket,
        }
    }
}

/// Attributes of one inode, in FUSE's terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeAttr {
    /// FUSE inode number.
    pub ino: u64,
    /// Size in bytes.
    pub size: u64,
    /// Allocated size in 512-byte units, as `st_blocks` counts them.
    pub blocks: u64,
    /// Access time, nanoseconds since the Unix epoch.
    pub atime_ns: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    pub mtime_ns: u64,
    /// Change time, nanoseconds since the Unix epoch.
    pub ctime_ns: u64,
    /// File kind.
    pub kind: Kind,
    /// Permission bits (`mode & 0o7777`).
    pub perm: u16,
    /// Hard link count.
    pub nlink: u32,
    /// Owner user ID.
    pub uid: u32,
    /// Owner group ID.
    pub gid: u32,
    /// Device number for device nodes, zero otherwise.
    pub rdev: u64,
}

/// Builds the attributes FUSE reports for `node`.
///
/// `block_size` is the filesystem block size, used to convert the block count into
/// 512-byte units. `rdev` is the device number of a device node, if it is one.
pub fn node_attr(node: &Inode, block_size: u64, rdev: u64) -> Option<NodeAttr> {
    let file_type = FileType::from_mode(node.mode)?;
    Some(NodeAttr {
        ino: to_fuse(node.number),
        size: node.size,
        blocks: node.blocks * block_size / 512,
        atime_ns: node.atime,
        mtime_ns: node.mtime,
        ctime_ns: node.ctime,
        kind: Kind::of(file_type),
        perm: (node.mode & 0o7777) as u16,
        nlink: node.nlink,
        uid: node.uid,
        gid: node.gid,
        rdev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tpt_filesystem_core::inode::{S_IFDIR, S_IFREG};

    #[test]
    fn root_numbers_are_translated_both_ways() {
        assert_eq!(to_core(FUSE_ROOT), ROOT_INODE);
        assert_eq!(to_fuse(ROOT_INODE), FUSE_ROOT);
        assert_eq!(to_core(42), 42);
        assert_eq!(to_fuse(42), 42);
    }

    #[test]
    fn attributes_follow_the_inode() {
        let mut node = Inode::new(ROOT_INODE, S_IFDIR | 0o755, 7);
        node.blocks = 3;
        let attr = node_attr(&node, 1024, 0).unwrap();
        assert_eq!(attr.ino, FUSE_ROOT);
        assert_eq!(attr.kind, Kind::Directory);
        assert_eq!(attr.perm, 0o755);
        assert_eq!(attr.blocks, 6, "3 KiB blocks are 6 units of 512 bytes");
        assert_eq!(attr.mtime_ns, 7);

        let file = Inode::new(9, S_IFREG | 0o600, 0);
        assert_eq!(node_attr(&file, 1024, 0).unwrap().kind, Kind::File);
    }
}
