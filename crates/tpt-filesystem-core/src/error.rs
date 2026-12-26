// SPDX-License-Identifier: MIT OR Apache-2.0
//! Error types for the core library.

use core::fmt;

/// Errors returned by the core library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The underlying block device reported an I/O failure.
    Io,
    /// A read or write fell outside the device, or an offset overflowed.
    OutOfBounds,
    /// A structure did not start with its expected magic number.
    BadMagic,
    /// The on-disk format version is not supported by this build.
    UnsupportedVersion(u32),
    /// The block size is not a power of two between 512 and 65536 bytes.
    InvalidBlockSize(u32),
    /// A stored checksum does not match the data.
    ChecksumMismatch,
    /// The checksum algorithm id is unknown or not implemented yet.
    UnsupportedChecksum(u32),
    /// Neither superblock copy is valid.
    NoValidSuperblock,
    /// The transaction sequence number would overflow.
    SequenceOverflow,
    /// A B-tree node does not fit in one block.
    NodeTooLarge,
    /// A value is too large to store in a B-tree leaf.
    ValueTooLarge,
    /// A tree node is structurally invalid (for example, a truncated body).
    CorruptNode,
    /// A block pointer lies outside the data area.
    InvalidPointer,
    /// No free run is large enough for the request.
    NoSpace,
    /// A block range was freed that is not currently allocated.
    InvalidFree,
    /// The device is too small to hold a filesystem.
    DeviceTooSmall,
    /// The intent log is smaller than the minimum size.
    LogTooSmall,
    /// The intent log has no room for the records; a checkpoint is needed.
    LogFull,
    /// A file name is empty, `.`/`..`, or contains `/` or NUL.
    InvalidName,
    /// A file name is longer than [`crate::directory::MAX_NAME_LEN`] bytes. Linux reports
    /// this as `ENAMETOOLONG`, not `EINVAL`.
    NameTooLong,
    /// An entry with this name already exists.
    AlreadyExists,
    /// No such file or directory.
    NotFound,
    /// A directory was required, but the inode is not one.
    NotADirectory,
    /// A non-directory was required, but the inode is a directory.
    IsADirectory,
    /// The directory still has entries.
    DirectoryNotEmpty,
    /// The file offset or length would overflow the file size.
    FileTooLarge,
    /// The caller lacks the permission for this operation.
    PermissionDenied,
    /// The inode's attribute flags forbid this change, such as writing an immutable file, or
    /// setting flags without the right to. Linux reports these as `EPERM`, not `EACCES`.
    NotPermitted,
    /// The inode is not a symbolic link.
    NotASymlink,
    /// The request is not allowed, such as moving a directory into its own subtree.
    InvalidArgument,
    /// The operation is not implemented yet, such as truncating a file.
    Unsupported,
    /// A send stream is malformed, does not match its base, or does not produce the
    /// digest it names.
    InvalidStream,
    /// The subvolume is read-only, such as a snapshot.
    ReadOnly,
    /// The subvolume's quota has no room for the blocks or inodes asked for.
    QuotaExceeded,
}

/// Convenience alias for results in this crate.
pub type Result<T> = core::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io => write!(f, "I/O error on block device"),
            Error::OutOfBounds => write!(f, "access outside device bounds"),
            Error::BadMagic => write!(f, "bad magic number"),
            Error::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            Error::InvalidBlockSize(s) => write!(f, "invalid block size {s}"),
            Error::ChecksumMismatch => write!(f, "checksum mismatch"),
            Error::UnsupportedChecksum(id) => write!(f, "unsupported checksum algorithm {id}"),
            Error::NoValidSuperblock => write!(f, "no valid superblock copy found"),
            Error::SequenceOverflow => write!(f, "transaction sequence overflow"),
            Error::NodeTooLarge => write!(f, "B-tree node does not fit in one block"),
            Error::ValueTooLarge => write!(f, "value too large for a B-tree leaf"),
            Error::CorruptNode => write!(f, "corrupt tree node"),
            Error::InvalidPointer => write!(f, "block pointer outside the data area"),
            Error::NoSpace => write!(f, "no free space left on the device"),
            Error::InvalidFree => write!(f, "invalid free of unallocated blocks"),
            Error::DeviceTooSmall => write!(f, "device too small for a filesystem"),
            Error::LogTooSmall => write!(f, "intent log is smaller than the minimum"),
            Error::LogFull => write!(f, "intent log is full"),
            Error::InvalidName => write!(f, "invalid file name"),
            Error::NameTooLong => write!(f, "file name too long"),
            Error::AlreadyExists => write!(f, "an entry with that name already exists"),
            Error::NotFound => write!(f, "no such file or directory"),
            Error::NotADirectory => write!(f, "not a directory"),
            Error::IsADirectory => write!(f, "is a directory"),
            Error::DirectoryNotEmpty => write!(f, "directory not empty"),
            Error::FileTooLarge => write!(f, "file offset or length too large"),
            Error::PermissionDenied => write!(f, "permission denied"),
            Error::NotPermitted => write!(f, "operation not permitted"),
            Error::NotASymlink => write!(f, "not a symbolic link"),
            Error::InvalidArgument => write!(f, "invalid argument"),
            Error::Unsupported => write!(f, "operation not supported yet"),
            Error::InvalidStream => write!(f, "invalid or mismatched send stream"),
            Error::ReadOnly => write!(f, "read-only subvolume"),
            Error::QuotaExceeded => write!(f, "quota exceeded: no room for these blocks or inodes"),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}
