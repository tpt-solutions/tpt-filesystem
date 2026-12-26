// SPDX-License-Identifier: MIT OR Apache-2.0
//! The FUSE kernel protocol, ABI 7.31: the subset this driver speaks (little-endian).
//!
//! Every request starts with an 40-byte header. Every reply starts with a 16-byte header
//! whose `error` is zero or a negated errno. The structs below are written field by field
//! at the offsets the kernel uses, so no Rust struct layout is relied on.

use alloc::vec::Vec;

use tpt_filesystem_core::inode::{S_IFBLK, S_IFCHR, S_IFDIR, S_IFIFO, S_IFLNK, S_IFREG, S_IFSOCK};
use tpt_filesystem_core::layout::{get_u32, get_u64, put_u32, put_u64};

use crate::attr::{Kind, NodeAttr};

/// Kernel ABI version this driver speaks.
pub const KERNEL_MAJOR: u32 = 7;
/// Kernel ABI minor version this driver speaks.
pub const KERNEL_MINOR: u32 = 31;
/// Largest write the driver accepts in one request.
pub const MAX_WRITE: u32 = 128 * 1024;
/// Seconds the kernel may cache entries and attributes.
pub const CACHE_SECS: u64 = 1;

/// Length of a request header.
pub const IN_HEADER_LEN: usize = 40;
/// Length of a reply header.
pub const OUT_HEADER_LEN: usize = 16;

/// Request opcodes (`enum fuse_opcode`).
pub mod op {
    /// Look up a name in a directory.
    pub const LOOKUP: u32 = 1;
    /// Drop kernel references to an inode. No reply.
    pub const FORGET: u32 = 2;
    /// Read attributes.
    pub const GETATTR: u32 = 3;
    /// Change attributes.
    pub const SETATTR: u32 = 4;
    /// Read a symbolic link's target.
    pub const READLINK: u32 = 5;
    /// Create a symbolic link.
    pub const SYMLINK: u32 = 6;
    /// Create a special file or regular file.
    pub const MKNOD: u32 = 8;
    /// Create a directory.
    pub const MKDIR: u32 = 9;
    /// Remove a non-directory name.
    pub const UNLINK: u32 = 10;
    /// Remove an empty directory.
    pub const RMDIR: u32 = 11;
    /// Rename a name.
    pub const RENAME: u32 = 12;
    /// Create a hard link.
    pub const LINK: u32 = 13;
    /// Open a file.
    pub const OPEN: u32 = 14;
    /// Read file data.
    pub const READ: u32 = 15;
    /// Write file data.
    pub const WRITE: u32 = 16;
    /// Filesystem statistics.
    pub const STATFS: u32 = 17;
    /// Close a file handle.
    pub const RELEASE: u32 = 18;
    /// Flush file data and metadata.
    pub const FSYNC: u32 = 20;
    /// Set an extended attribute.
    pub const SETXATTR: u32 = 21;
    /// Read an extended attribute.
    pub const GETXATTR: u32 = 22;
    /// List extended attribute names.
    pub const LISTXATTR: u32 = 23;
    /// Remove an extended attribute.
    pub const REMOVEXATTR: u32 = 24;
    /// Flush a file handle on each close.
    pub const FLUSH: u32 = 25;
    /// Negotiate the protocol version. The first request.
    pub const INIT: u32 = 26;
    /// Open a directory.
    pub const OPENDIR: u32 = 27;
    /// Read directory entries.
    pub const READDIR: u32 = 28;
    /// Close a directory handle.
    pub const RELEASEDIR: u32 = 29;
    /// Flush a directory.
    pub const FSYNCDIR: u32 = 30;
    /// Check access permissions.
    pub const ACCESS: u32 = 34;
    /// Create and open a regular file.
    pub const CREATE: u32 = 35;
    /// Unmount notice. No reply.
    pub const DESTROY: u32 = 38;
    /// Drop many inode references at once. No reply.
    pub const BATCH_FORGET: u32 = 42;
    /// An ioctl on a file. Used for the attribute flags (lsattr and chattr).
    pub const IOCTL: u32 = 39;
    /// Seek to the next data or hole (`SEEK_DATA`, `SEEK_HOLE`). The kernel sends these two
    /// whence values only.
    pub const LSEEK: u32 = 46;
}

/// `SETATTR` valid-mask bits.
pub mod setattr {
    /// The mode is set.
    pub const MODE: u32 = 1 << 0;
    /// The owner is set.
    pub const UID: u32 = 1 << 1;
    /// The group is set.
    pub const GID: u32 = 1 << 2;
    /// The size is set.
    pub const SIZE: u32 = 1 << 3;
    /// The request names an open file handle (ftruncate and fchmod-style calls).
    pub const FH: u32 = 1 << 6;
    /// The access time is set to the value in the request.
    pub const ATIME: u32 = 1 << 4;
    /// The modification time is set to the value in the request.
    pub const MTIME: u32 = 1 << 5;
    /// The access time is set to the current time.
    pub const ATIME_NOW: u32 = 1 << 7;
    /// The modification time is set to the current time.
    pub const MTIME_NOW: u32 = 1 << 8;
}

/// The fields of a request header the driver uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InHeader {
    /// Total request length, header included.
    pub len: u32,
    /// Operation, one of [`op`].
    pub opcode: u32,
    /// Request identifier, echoed in the reply.
    pub unique: u64,
    /// Inode the request is about.
    pub nodeid: u64,
    /// Caller's user ID.
    pub uid: u32,
    /// Caller's group ID.
    pub gid: u32,
}

/// Parses a request header, or `None` if the buffer is too short.
pub fn in_header(buf: &[u8]) -> Option<InHeader> {
    if buf.len() < IN_HEADER_LEN {
        return None;
    }
    Some(InHeader {
        len: get_u32(buf, 0),
        opcode: get_u32(buf, 4),
        unique: get_u64(buf, 8),
        nodeid: get_u64(buf, 16),
        uid: get_u32(buf, 24),
        gid: get_u32(buf, 28),
    })
}

/// Builds a successful reply carrying `body`.
pub fn reply(unique: u64, body: &[u8]) -> Vec<u8> {
    let mut out = alloc::vec![0u8; OUT_HEADER_LEN + body.len()];
    put_u32(&mut out, 0, (OUT_HEADER_LEN + body.len()) as u32);
    put_u32(&mut out, 4, 0);
    put_u64(&mut out, 8, unique);
    out[OUT_HEADER_LEN..].copy_from_slice(body);
    out
}

/// Builds an error reply. `errno` is a positive errno, and the reply carries it negated.
pub fn reply_error(unique: u64, errno: i32) -> Vec<u8> {
    let mut out = alloc::vec![0u8; OUT_HEADER_LEN];
    put_u32(&mut out, 0, OUT_HEADER_LEN as u32);
    put_u32(&mut out, 4, (-errno) as u32);
    put_u64(&mut out, 8, unique);
    out
}

/// Splits a NUL-terminated string from the front of `buf`. Returns the string and the bytes
/// after the NUL.
pub fn cstr(buf: &[u8]) -> Option<(&str, &[u8])> {
    let end = buf.iter().position(|&b| b == 0)?;
    let text = core::str::from_utf8(&buf[..end]).ok()?;
    Some((text, &buf[end + 1..]))
}

/// Kernel file-type bits for an attribute kind.
pub fn kind_bits(kind: Kind) -> u32 {
    match kind {
        Kind::File => S_IFREG,
        Kind::Directory => S_IFDIR,
        Kind::Symlink => S_IFLNK,
        Kind::CharDevice => S_IFCHR,
        Kind::BlockDevice => S_IFBLK,
        Kind::Fifo => S_IFIFO,
        Kind::Socket => S_IFSOCK,
    }
}

/// `d_type` value for a directory entry.
pub fn dirent_type(kind: Kind) -> u32 {
    match kind {
        Kind::File => 8,
        Kind::Directory => 4,
        Kind::Symlink => 10,
        Kind::CharDevice => 2,
        Kind::BlockDevice => 6,
        Kind::Fifo => 1,
        Kind::Socket => 12,
    }
}

/// Length of `struct fuse_attr`.
pub const ATTR_LEN: usize = 88;

/// Writes a `struct fuse_attr` (88 bytes).
pub fn attr_bytes(a: &NodeAttr, blksize: u32) -> [u8; ATTR_LEN] {
    let mut b = [0u8; ATTR_LEN];
    let (atime, atime_ns) = split_ns(a.atime_ns);
    let (mtime, mtime_ns) = split_ns(a.mtime_ns);
    let (ctime, ctime_ns) = split_ns(a.ctime_ns);
    put_u64(&mut b, 0, a.ino);
    put_u64(&mut b, 8, a.size);
    put_u64(&mut b, 16, a.blocks);
    put_u64(&mut b, 24, atime);
    put_u64(&mut b, 32, mtime);
    put_u64(&mut b, 40, ctime);
    put_u32(&mut b, 48, atime_ns);
    put_u32(&mut b, 52, mtime_ns);
    put_u32(&mut b, 56, ctime_ns);
    put_u32(&mut b, 60, kind_bits(a.kind) | u32::from(a.perm));
    put_u32(&mut b, 64, a.nlink);
    put_u32(&mut b, 68, a.uid);
    put_u32(&mut b, 72, a.gid);
    put_u32(&mut b, 76, a.rdev as u32);
    put_u32(&mut b, 80, blksize);
    b
}

fn split_ns(ns: u64) -> (u64, u32) {
    (ns / 1_000_000_000, (ns % 1_000_000_000) as u32)
}

/// Writes a `struct fuse_entry_out` (128 bytes) for a lookup or create.
pub fn entry_bytes(a: &NodeAttr, blksize: u32) -> [u8; 128] {
    let mut b = [0u8; 128];
    put_u64(&mut b, 0, a.ino);
    put_u64(&mut b, 8, 0); // generation
    put_u64(&mut b, 16, CACHE_SECS); // entry_valid
    put_u64(&mut b, 24, CACHE_SECS); // attr_valid
    b[40..128].copy_from_slice(&attr_bytes(a, blksize));
    b
}

/// Writes a `struct fuse_attr_out` (104 bytes) for getattr and setattr.
pub fn attr_out_bytes(a: &NodeAttr, blksize: u32) -> [u8; 104] {
    let mut b = [0u8; 104];
    put_u64(&mut b, 0, CACHE_SECS);
    b[16..104].copy_from_slice(&attr_bytes(a, blksize));
    b
}

/// Writes a `struct fuse_open_out` (16 bytes).
pub fn open_bytes(fh: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    put_u64(&mut b, 0, fh);
    b
}

/// Writes a `struct fuse_write_out` (8 bytes).
pub fn write_bytes(size: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    put_u32(&mut b, 0, size);
    b
}

/// Writes a `struct fuse_getxattr_out` (8 bytes: a size and padding), used when the caller
/// probes the size. The kernel rejects a reply of any other length with `EIO`, so this must
/// stay 8.
pub fn xattr_size_bytes(size: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    put_u32(&mut b, 0, size);
    b
}

/// Writes a `struct fuse_statfs_out` (80 bytes).
pub fn statfs_bytes(total: u64, free: u64, bsize: u32) -> [u8; 80] {
    let mut b = [0u8; 80];
    put_u64(&mut b, 0, total);
    put_u64(&mut b, 8, free);
    put_u64(&mut b, 16, free); // bavail
    put_u32(&mut b, 40, bsize);
    put_u32(&mut b, 44, 255); // namelen
    put_u32(&mut b, 48, bsize); // frsize
    b
}

/// Writes a `struct fuse_init_out` (64 bytes) for the negotiated ABI.
pub fn init_bytes() -> [u8; 64] {
    let mut b = [0u8; 64];
    put_u32(&mut b, 0, KERNEL_MAJOR);
    put_u32(&mut b, 4, KERNEL_MINOR);
    put_u32(&mut b, 8, 128 * 1024); // max_readahead
    put_u16(&mut b, 16, 16); // max_background
    put_u16(&mut b, 18, 12); // congestion_threshold
    put_u32(&mut b, 20, MAX_WRITE);
    put_u32(&mut b, 24, 1); // time_gran: nanoseconds
    b
}

fn put_u16(buf: &mut [u8], off: usize, value: u16) {
    buf[off..off + 2].copy_from_slice(&value.to_le_bytes());
}

/// Writes one `struct fuse_dirent`, padded to 8 bytes.
pub fn dirent_bytes(ino: u64, offset: u64, dtype: u32, name: &str) -> Vec<u8> {
    let len = 24 + name.len();
    let padded = len.next_multiple_of(8);
    let mut b = alloc::vec![0u8; padded];
    put_u64(&mut b, 0, ino);
    put_u64(&mut b, 8, offset);
    put_u32(&mut b, 16, name.len() as u32);
    put_u32(&mut b, 20, dtype);
    b[24..24 + name.len()].copy_from_slice(name.as_bytes());
    b
}

/// Reads a `u32` at `off`, or `None` if the body is too short.
pub fn u32_at(body: &[u8], off: usize) -> Option<u32> {
    body.get(off..off + 4).map(|b| get_u32(b, 0))
}

/// Reads a `u64` at `off`, or `None` if the body is too short.
pub fn u64_at(body: &[u8], off: usize) -> Option<u64> {
    body.get(off..off + 8).map(|b| get_u64(b, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attr::{FUSE_ROOT, Kind};

    fn sample_attr() -> NodeAttr {
        NodeAttr {
            ino: FUSE_ROOT,
            size: 4096,
            blocks: 8,
            atime_ns: 1_500_000_000,
            mtime_ns: 2_000_000_123,
            ctime_ns: 3_000_000_000,
            kind: Kind::Directory,
            perm: 0o755,
            nlink: 2,
            uid: 1000,
            gid: 100,
            rdev: 0,
        }
    }

    #[test]
    fn request_header_fields_are_at_the_kernel_offsets() {
        let mut buf = [0u8; 40];
        put_u32(&mut buf, 0, 40);
        put_u32(&mut buf, 4, op::LOOKUP);
        put_u64(&mut buf, 8, 77);
        put_u64(&mut buf, 16, 2);
        put_u32(&mut buf, 24, 1000);
        put_u32(&mut buf, 28, 100);
        let h = in_header(&buf).unwrap();
        assert_eq!(
            (h.len, h.opcode, h.unique, h.nodeid, h.uid, h.gid),
            (40, op::LOOKUP, 77, 2, 1000, 100)
        );
        assert_eq!(in_header(&buf[..39]), None);
    }

    #[test]
    fn replies_carry_length_error_and_unique() {
        let ok = reply(9, &[1, 2, 3]);
        assert_eq!(get_u32(&ok, 0), 19);
        assert_eq!(get_u32(&ok, 4), 0);
        assert_eq!(get_u64(&ok, 8), 9);
        assert_eq!(&ok[16..], &[1, 2, 3]);

        let err = reply_error(4, 2);
        assert_eq!(get_u32(&err, 0), 16);
        assert_eq!(get_u32(&err, 4) as i32, -2);
    }

    #[test]
    fn attribute_struct_matches_the_kernel_layout() {
        let b = attr_bytes(&sample_attr(), 4096);
        assert_eq!(b.len(), 88);
        assert_eq!(get_u64(&b, 0), FUSE_ROOT);
        assert_eq!(get_u64(&b, 8), 4096);
        // Times are split into seconds and nanoseconds.
        assert_eq!(get_u64(&b, 24), 1);
        assert_eq!(get_u32(&b, 48), 500_000_000);
        assert_eq!(get_u64(&b, 32), 2);
        assert_eq!(get_u32(&b, 52), 123);
        // Mode carries the directory type bits and the permissions.
        assert_eq!(get_u32(&b, 60), S_IFDIR | 0o755);
        assert_eq!(get_u32(&b, 64), 2);
        assert_eq!(get_u32(&b, 80), 4096);
    }

    #[test]
    fn entry_and_attr_replies_wrap_the_attribute() {
        let a = sample_attr();
        let entry = entry_bytes(&a, 4096);
        assert_eq!(entry.len(), 128);
        assert_eq!(get_u64(&entry, 16), CACHE_SECS);
        assert_eq!(&entry[40..], &attr_bytes(&a, 4096)[..]);

        let attr_out = attr_out_bytes(&a, 4096);
        assert_eq!(attr_out.len(), 104);
        assert_eq!(&attr_out[16..], &attr_bytes(&a, 4096)[..]);
    }

    #[test]
    fn dirents_are_padded_to_eight_bytes() {
        let d = dirent_bytes(5, 3, 8, "abc");
        assert_eq!(d.len(), 32); // 24 + 3 rounded up to 8 bytes past the header
        assert_eq!(get_u32(&d, 16), 3);
        assert_eq!(&d[24..27], b"abc");
        assert_eq!(dirent_bytes(5, 3, 8, "abcdefgh").len(), 32);
    }

    #[test]
    fn cstr_splits_at_the_nul() {
        let (text, rest) = cstr(b"name\0tail").unwrap();
        assert_eq!(text, "name");
        assert_eq!(rest, b"tail");
        assert_eq!(cstr(b"no terminator"), None);
    }

    #[test]
    fn statfs_and_write_replies_have_their_fields() {
        let s = statfs_bytes(100, 40, 4096);
        assert_eq!(get_u64(&s, 0), 100);
        assert_eq!(get_u64(&s, 8), 40);
        assert_eq!(get_u32(&s, 44), 255);
        assert_eq!(get_u32(&write_bytes(7), 0), 7);
    }
}
