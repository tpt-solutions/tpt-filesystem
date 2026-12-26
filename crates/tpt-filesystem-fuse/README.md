# tpt-filesystem-fuse

`tpt-filesystem-fuse` mounts a tpt-filesystem image through FUSE, so the image can be used
like any other filesystem on Linux. It is the primary Linux integration (SPEC.md, Section 13).

The driver speaks the kernel's FUSE protocol (ABI 7.31) directly, without a FUSE library. That
keeps the dependency tree MIT-only.

> **Status:** pre-release. The mount has run on one Linux kernel only (6.18, under WSL2). Run
> the smoke test on any other host before you rely on it. Do not store data you cannot lose.

## Usage

```bash
sudo tpt-filesystem-fuse disk.img /mnt/tpt
```

Use `--allow-other` to let users other than the one who mounted it use the mount:

```bash
sudo tpt-filesystem-fuse --allow-other disk.img /mnt/tpt
```

By default the mount verifies every data checksum before it serves anything, and lists each
damaged block on standard error. The mount still proceeds: reads of a damaged block return an
I/O error. Repair the image after unmounting with `tpt-filesystem-scrub --repair`. The check
reads the whole image, so `--no-verify` skips it for a faster mount:

```bash
sudo tpt-filesystem-fuse --no-verify disk.img /mnt/tpt
```

The mount runs in the foreground until it is unmounted. Unmounting syncs the volume before the
image is released:

```bash
fusermount -u /mnt/tpt     # as the mounting user
umount /mnt/tpt            # as root
```

## Requirements

- Linux with FUSE, and `/dev/fuse` present (`sudo modprobe fuse`).
- Root to mount. The mounting user needs root for `mount(2)`.
- Mounting is Linux-only. The crate builds on other platforms, but its `mount` module is Unix
  only and there is no mount on macOS or Windows.

## Access control

With `--allow-other`, every local user can reach the mount. The filesystem then enforces its own
permissions: each user's access follows the image's owners, permission bits, and ACLs, as the
driver checks them. Without `--allow-other`, the kernel refuses other users outright.

Anyone who can read the image file can read its data directly, without the mount. Protect the
image file itself.

## Supported operations

- create, read, write, truncate
- mkdir, rmdir, unlink, rename
- hard and symbolic links
- chmod, chown, and timestamps set with `utimensat`
- extended attributes and POSIX ACLs
- `statfs`
- an unlinked file that is still open keeps its data until the last descriptor is closed, as
  POSIX requires. If the mount stops first, the next mount releases it.
- `lsattr` and `chattr` through the attribute-flag ioctls, checked on Linux 6.18
- `lseek` with `SEEK_DATA` and `SEEK_HOLE`

Not supported: `..` in directory listings (it names the directory itself), and per-subvolume
mounts. The mount always shows the default subvolume.

## Crate layout

| Module | Role |
| --- | --- |
| `protocol` | The kernel's wire format (ABI 7.31) |
| `server` | Applies requests to a `Volume` and builds replies. Platform-neutral, and tested on Windows against an in-memory volume. |
| `attr` | Maps inode attributes to FUSE attributes |
| `errno` | Maps library errors to errno values |
| `mount` (Unix) | Attaches `/dev/fuse` with `mount(2)` and serves it. This is the only module with `unsafe` code: one FFI call. |

## Testing

The protocol server is tested without a kernel:

```bash
cargo test -p tpt-filesystem-fuse
```

The real mount is tested by scripts that need Linux, FUSE, and root:

```bash
sudo bash scripts/fuse-smoke.sh target/debug        # basic operations on a scratch image
sudo bash scripts/fuse-orphan.sh target/debug       # unlinked open files across a kill
sudo bash scripts/fuse-git.sh target/debug          # a git workload
sudo bash scripts/fuse-sqlite.sh target/debug       # SQLite durability across a daemon kill
sudo bash scripts/fuse-random.sh target/debug       # random I/O verification
sudo bash scripts/posix-checks.sh target/debug      # in-repo POSIX checks
sudo bash scripts/pjdfstest.sh target/debug         # pjdfstest suite (GPL-2.0, fetched, not included)
```

Run them on a scratch image, not one you need. CI runs `fuse-smoke.sh` and `pjdfstest.sh`.

## Limits

- Tested on one kernel only. See the status note above.
- Writes are serialized through the volume. Concurrent clients do not add throughput.
- Metadata damage is not repaired by the mount. Use `tpt-filesystem-fsck` on an unmounted image.

## Minimum supported Rust version

1.88, set by `rust-version` in the workspace `Cargo.toml`.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
