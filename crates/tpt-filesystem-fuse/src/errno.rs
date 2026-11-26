// SPDX-License-Identifier: MIT OR Apache-2.0
//! Maps core errors to the errno values FUSE replies with.
//!
//! The numbers are Linux's. FUSE mounts are Linux and macOS only, and these values are
//! the same on Linux and most Unixes for the codes used here.

use tpt_filesystem_core::Error;

/// Operation not permitted.
pub const EPERM: i32 = 1;
/// No such file or directory.
pub const ENOENT: i32 = 2;
/// Input/output error.
pub const EIO: i32 = 5;
/// Argument list too long.
pub const E2BIG: i32 = 7;
/// Permission denied.
pub const EACCES: i32 = 13;
/// File exists.
pub const EEXIST: i32 = 17;
/// Not a directory.
pub const ENOTDIR: i32 = 20;
/// Is a directory.
pub const EISDIR: i32 = 21;
/// Invalid argument.
pub const EINVAL: i32 = 22;
/// No such device or address. `lseek` returns it when there is no data or hole to seek to.
pub const ENXIO: i32 = 6;
/// Inappropriate ioctl for device.
pub const ENOTTY: i32 = 25;
/// File too large.
pub const EFBIG: i32 = 27;
/// No space left on device.
pub const ENOSPC: i32 = 28;
/// Read-only file system.
pub const EROFS: i32 = 30;
/// Result too large for the buffer.
pub const ERANGE: i32 = 34;
/// File name too long.
pub const ENAMETOOLONG: i32 = 36;
/// Function not implemented.
pub const ENOSYS: i32 = 38;
/// Directory not empty.
pub const ENOTEMPTY: i32 = 39;
/// No data available (an extended attribute is not set).
pub const ENODATA: i32 = 61;
/// Quota exceeded.
pub const EDQUOT: i32 = 122;

/// Returns the errno for a core error.
pub fn of(error: Error) -> i32 {
    match error {
        Error::NotFound => ENOENT,
        Error::PermissionDenied => EACCES,
        Error::NotPermitted => EPERM,
        Error::AlreadyExists => EEXIST,
        Error::NotADirectory => ENOTDIR,
        Error::IsADirectory => EISDIR,
        Error::DirectoryNotEmpty => ENOTEMPTY,
        Error::InvalidArgument | Error::NotASymlink => EINVAL,
        Error::InvalidName => EINVAL,
        Error::NameTooLong => ENAMETOOLONG,
        Error::Unsupported => ENOSYS,
        Error::ReadOnly => EROFS,
        Error::NoSpace | Error::LogFull => ENOSPC,
        Error::QuotaExceeded => EDQUOT,
        Error::FileTooLarge => EFBIG,
        Error::ValueTooLarge => E2BIG,
        // Corruption and device failures are reported as I/O errors.
        _ => EIO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_errors_map_to_their_posix_codes() {
        assert_eq!(of(Error::NotFound), ENOENT);
        assert_eq!(of(Error::PermissionDenied), EACCES);
        assert_eq!(of(Error::NotPermitted), EPERM);
        assert_eq!(of(Error::DirectoryNotEmpty), ENOTEMPTY);
        assert_eq!(of(Error::NoSpace), ENOSPC);
    }

    #[test]
    fn corruption_is_an_io_error() {
        assert_eq!(of(Error::ChecksumMismatch), EIO);
        assert_eq!(of(Error::CorruptNode), EIO);
    }
}
