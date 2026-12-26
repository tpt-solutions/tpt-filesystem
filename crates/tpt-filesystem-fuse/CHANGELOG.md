# Changelog

All notable changes to `tpt-filesystem-fuse` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- `tpt-filesystem-fuse` binary. It mounts an image in the foreground, and syncs on unmount.
- A FUSE protocol implementation (ABI 7.31) with no FUSE library dependency.
- Operations: create, read, write, truncate, mkdir, rmdir, unlink, rename, hard and symbolic
  links, chmod, chown, `utimensat`, extended attributes, POSIX ACLs, and `statfs`.
- `--allow-other`, so users other than the mounting user can reach the mount. The filesystem
  enforces its own permissions.
- Unlinked files that are still open keep their data until they are closed. Held orphans are
  released at the next mount.
- Attribute-flag ioctls, so `lsattr` and `chattr` work on a mount.
- `LSEEK` with `SEEK_DATA` and `SEEK_HOLE`.
- Scripts in `scripts/` for smoke, orphan, git, SQLite, random I/O, POSIX checks, and
  pjdfstest, run against a mount.
- CI runs the smoke test and pjdfstest on the Linux kernel.
- The mount verifies every data checksum before serving, and prints each damaged block to
  stderr. The mount still proceeds. `--no-verify` skips the check.

### Changed

- Permissions are enforced in the kernel, and the driver follows Linux errno values.
- Held files are kept until release.

### Fixed

- FUSE replies are correct on a live Linux mount.
