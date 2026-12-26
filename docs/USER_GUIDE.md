# tpt-filesystem user guide

This guide covers the command-line tools in this repository and what they can and cannot do
today. The design is in [SPEC.md](../SPEC.md). Open items are in [TODO.md](../TODO.md).

Status: **pre-release.** The on-disk format is not yet frozen for users. The FUSE mount has run
on one Linux kernel only (6.18, under WSL2). Do not store data you cannot lose.

## Tools

| Command | Purpose | Writes to the image? |
| --- | --- | --- |
| `tpt-filesystem-mkfs` | Format an image file with an empty root directory | Yes (creates the image) |
| `tpt-filesystem-scrub` | Verify every metadata node and data checksum | Replays the intent log if one is pending |
| `tpt-filesystem-fsck` | Check directories, inodes, link and block counts, extents, checksums, and block accounting | Replays the intent log if one is pending |
| `tpt-filesystem-bench` | Time sequential and small-file workloads on a scratch image | Uses its own scratch image |
| `tpt-fs` | Subvolumes, snapshots, quotas and growth | Yes |
| `tpt-filesystem-fuse` | Mount an image through FUSE (Linux) | Yes |

Run `scrub` and `fsck` on images that are not mounted.

## Make an image

```bash
tpt-filesystem-mkfs --size 256M --block-size 4096 --checksum crc32c disk.img
```

Flags:

- `--size` accepts K, M and G suffixes.
- `--block-size` is 512 to 65536 bytes. Blocks are the unit of allocation, so small files
  use a whole block each.
- `--checksum` is `crc32c` (default) or `sha256`.
- `--force` overwrites an existing image. Without it, mkfs refuses.

## Manage an image (`tpt-fs`)

```bash
tpt-fs disk.img subvolume list --json
tpt-fs disk.img subvolume snapshot nightly
tpt-fs disk.img subvolume delete 2
tpt-fs disk.img quota set --blocks 10000 --inodes 5000
tpt-fs disk.img quota show
tpt-fs disk.img snapshot list
tpt-fs disk.img grow 1G
```

Subvolume, snapshot and quota commands act on the default subvolume. `grow` extends the image
file first, then the filesystem. Every change is checkpointed before the command exits. Run
these on an unmounted image.

## Check an image

```bash
tpt-filesystem-scrub disk.img
tpt-filesystem-fsck disk.img
```

Both exit 0 when clean, 2 when they find damage, and 1 when the image cannot be opened.
`tpt-fs IMAGE fsck` and `tpt-fs IMAGE scrub` do the same work with the same flags and output.

`fsck` reports problems by kind:

- an inode that is not reachable from the root (orphan);
- a directory entry that names a missing inode;
- a link count or block count that disagrees with what is reachable;
- a mapped block that is free, or mapped by two extents;
- a data block with no checksum, or a checksum for an unmapped block;
- a block referenced more than once, or a device whose blocks in use do not match.

With `--repair`, `fsck` fixes what it can without guessing: it removes dangling entries,
links orphans into `lost+found` as `inode-<n>`, corrects link and block counts and quota
counters, and removes stale checksums. It reports, and does not fix, corrupt inodes or
extents, missing checksums, and damaged data. Damaged data is repaired from a snapshot with
`tpt-fs IMAGE repair-data`, which uses `Volume::repair_from_snapshots`.

```bash
tpt-filesystem-fsck --repair disk.img
```

**Limits of `fsck`:**

- Repair does not rebuild trees or the free-space map.
- It checks only what is reachable from the root. Damage that reaches nothing and is not in
  the accounting is found only through the block counts.
- Opening an image replays a pending intent log, which writes to the image.

## Mount (Linux)

```bash
sudo tpt-filesystem-fuse disk.img /mnt/tpt
```

`--read-only` (or `-o ro`) mounts read-only: the kernel refuses every change. `-o` also takes
`allow_other`, `no_verify` and `rw`, comma-separated. `--allow-other` and `--no-verify` are the
same as their `-o` names.

By default only the user who mounted the image can use the mount. `--allow-other` (or
`-o allow_other`) lets other local users in. Then each user's access follows the image's
owners, permission bits and ACLs, as the driver checks them. Anyone who can read the
image file can read the data without the mount, so protect the file itself.

An open file keeps its data after it is unlinked, until the last descriptor is closed, as
POSIX requires.

The mount needs root and `/dev/fuse`. The driver speaks the kernel FUSE protocol (ABI 7.31)
directly. It is tested on Windows against an in-memory volume, and it has mounted on Linux
6.18 (WSL2). `scripts/fuse-smoke.sh` runs the checks against a scratch image: run it on any
other host before you rely on the mount. Expect rough edges.

Supported: create, read, write, truncate, mkdir, rmdir, unlink, rename, hard and symbolic
links, chmod, chown, timestamps set with `utimensat`, extended attributes, POSIX ACLs, and
`statfs`.

Not supported: `..` in directory listings (it names the directory itself), file attributes
such as immutable, inline data for small files, and per-subvolume mounts.

## Snapshots and subvolumes

The API (not yet a command) offers:

- `Volume::snapshot(name)`: a read-only copy of the subvolume. It copies the data, so it
  costs as much space as the source.
- `Volume::copy_subvolume(name, read_only)`: a copy that can be writable.
- `Volume::delete_subvolume(id)`: removes a subvolume and frees its blocks at the next
  commit. The default subvolume cannot be deleted, nor can the one a volume is mounted on.
- `Volume::subvolume_usage(id)`: blocks held by a subvolume.
- `Volume::repair_from_snapshots()`: rewrites damaged data blocks from a snapshot copy that
  verifies.

Snapshots are not shared copy-on-write yet, so they are not instant.

## Send and receive

`send` writes a subvolume to stdout as a stream. `receive` creates a new writable subvolume
from a stream on stdin.

```bash
tpt-fs disk.img subvolume snapshot nightly
tpt-fs disk.img send nightly > nightly.tpt
tpt-fs other.img receive nightly < nightly.tpt
```

With `--base`, `send` writes only the changes since that snapshot, and `receive` applies them
to a base of the same name and contents on the receiving image:

```bash
tpt-fs disk.img send tonight --base nightly > tonight.tpt
tpt-fs other.img receive tonight < tonight.tpt
```

A receive checks the digest of the tree it builds against the one in the stream, and refuses
a damaged, truncated or mismatched stream. A failed receive deletes its partial subvolume.
Streams hold regular files, directories and symbolic links. Devices, FIFOs and sockets are
refused, and hard links are sent as separate copies.

## Durability

Changes are durable after `sync` (logged) or `commit` (checkpointed). A crash loses changes
made after the last `sync` or `commit`, and never leaves a half-applied transaction. The
crash tests cover every write point of a sample workload, but not torn writes inside one
block.

## Known gaps

- No multi-device support, shrink, or reflinks.
- Defragmentation (`tpt-fs IMAGE defrag`) needs a free run as long as each split file, so
  files with no such run stay split.
- Compression is deferred (SPEC B38): one physical block per logical block means compressing a block saves no space. Only the block cache exists (4096 blocks by default).
- Metadata is not repaired. `fsck --repair` fixes only what has one right answer (SPEC B42).
- Subvolume quotas are per subvolume. User and group quotas (`tpt-fs quota owner`) are per
  subvolume too. Fsck checks their counters.
- File attribute flags (immutable, append-only, no-dump) work through the library, through
  the FUSE flags ioctls (`lsattr` and `chattr` on a mount, checked on Linux 6.18), and
  through `tpt-fs IMAGE attr show|set TARGET`, where TARGET is an inode number or a path.
- Writes are serialized (`SharedVolume`), not parallel.
