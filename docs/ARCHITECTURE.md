# tpt-filesystem architecture

This describes how the code is organised and how a change reaches the disk. The format
itself is in [SPEC.md](../SPEC.md), and the decisions behind it are in SPEC Appendix B.
Open work is in [TODO.md](../TODO.md).

## Layers

```
 frontends   tpt-filesystem-fuse   tpt-fs   tpt-filesystem-mkfs / fsck / scrub / bench
                    |                 |                |
 volume      Volume (POSIX-style operations, subvolumes, quotas, checksums, repair)
                    |
 file trees  inode.rs  directory.rs  extent.rs  xattr.rs  acl.rs  symlink/hardlink/special
                    |
 store       BlockStore (store.rs): copy-on-write nodes, root tree of trees,
             allocator, checksums, read cache, checkpoints
                    |
 btree       btree.rs: generic B-tree over (tree id, key) -> value, path copy on write
                    |
 log         intent_log.rs: node images and commit records, replayed at mount
                    |
 device      block.rs (BlockDevice; FileDevice, MemDevice) and superblock.rs (A/B copies)
```

The core crate, `tpt-filesystem-core`, is `no_std` with `alloc`. The `std` feature adds
file devices and `SharedVolume`. It has no kernel knowledge, so the future Linux module can
sit on the same API.

Supporting modules: `checksum.rs` (CRC-32C, SHA-256), `layout.rs` (on-disk field accessors,
explicit little-endian), `permissions.rs`, `quota.rs`, `subvolume.rs`, `refcount.rs`
(reachability walks), `scrub.rs` and `fsck.rs` (checkers), `mkfs.rs` (formatting),
`cache.rs` (LRU block cache), `send.rs` (path-based send and receive streams; the digest covers
non-zero 4 KiB chunks and the size, and a receive checks it), `error.rs`.

## On-disk structure

- **Superblock**: 4096 bytes, two copies. Each write goes to the slot that is not current,
  and the copy with the highest valid sequence number wins at mount.
- **Root tree**: a tree of trees. Its keys are `(tree id, subvolume)`, and its values point
  at the root of each tree below. Tree ids: directory (1), inode (2), extent (3), free space
  (4, reserved), checksum (5), subvolume (6), quota (7), extended attributes (8).
- **Per-subvolume trees**: inodes are keyed by inode number. Directories are a hashed B-tree
  keyed by SipHash-2-4 with collision buckets. Extents are keyed `(inode, block)` and
  coalesce runs of consecutive blocks into one item. Extended attributes are keyed
  `(inode, name hash)`.
- **Checksum tree**: a CRC-32C (or SHA-256) per physical data block, written with the data
  and checked on every read.
- **Intent log**: a linear region after the superblock. It is not circular and it is not
  yet a per-operation log (SPEC B13).

Inode numbers are per subvolume (SPEC B1). Timestamps are nanoseconds, supplied by the
caller, so the core never reads a clock.

## How a change becomes durable

Copy-on-write means no block is overwritten in place. A change writes new nodes and new
data blocks, then updates the parents up to the root tree.

- `sync` (durable, cheap): node images for the changed blocks and a commit record are
  appended to the intent log and flushed. Mount replays committed log entries onto the
  current superblock.
- `commit` (checkpoint): flushes, writes the superblock to the other slot, flushes again,
  frees blocks the new root no longer reaches (SPEC B34), and resets the log.
- A full log forces a checkpoint from inside `sync`.
- `Volume::abort` discards everything since the last `sync` by reopening the device. Nothing
  unsynced reaches the superblock or the log, so the reopened state is the last synced one.
  It is refused while a file is held open, because held references are not stored on disk.

A block is released only when it is reachable from the checkpointed root or was allocated
since the last checkpoint, and is not reachable from the new root. This also frees nodes
that were replaced within one transaction.

## Failure behaviour

- Every device call returns `Result`, and store and volume code propagates it with `?`.
- The one exception is `Volume::write`. If a failure comes after some bytes were written, it
  returns the short count, as POSIX `write(2)` does. Callers must check the count.
- Mount tolerates one damaged superblock copy and a damaged or partial intent log. A damaged
  root-tree node fails the mount.
- Data blocks are verified on read and surface `ChecksumMismatch`. `Volume::open_verified`
  scrubs every checksum at mount. The mount command does not call it yet.

## Testing

Tests live with each crate and in `tests/`:

- `crash_recovery.rs` drops every write after a chosen count and checks that each crash point
  recovers to a durable state.
- `io_faults.rs` fails one write or one read at every point and checks that the error
  reaches the caller as `Io`, and that the image still mounts.
- `torn_writes.rs` keeps half of one write and drops the rest, at every write point. The
  image must mount, scrub clean, and pass fsck.
- `robustness.rs` feeds random streams and randomly damaged images to the parsers, and
  requires errors rather than panics.
- `send_receive.rs` and `attributes.rs` cover streams and the attribute flags.
- `model.rs` runs seeded random operations against a model and checks contents, `fsck`, and
  remounts.
- `corruption.rs` and `loopback.rs` cover damaged superblocks and file-backed images.
- `tpt-filesystem-proofs` discharges four verification conditions with z3. These are not
  kernel-checked, and they are not linked to the code by translation (see TODO.md, Phase 1).

## Shared access

`SharedVolume` serialises operations from several threads with a lock. The store has one
writer, so there is no parallel write path. Fine-grained locking and snapshot-isolation
transactions are not built.

## Timestamps

The caller supplies `now` (nanoseconds) to every operation that changes a file, so the core
never reads a clock. Each operation changes these timestamps, which the tests in
`tests/timestamps.rs` pin:

- Data changes (write, truncate) set the file's mtime and ctime.
- Metadata changes (mode, owner, flags, link count, rename, xattr and ACL changes) set the
  file's ctime.
- A change to a name (create, unlink, rmdir, link, symlink, rename) sets the parent
  directory's mtime and ctime.
- Reads never change atime, which changes only when set explicitly (`set_times`). This is the
  `noatime` policy, chosen so that reads do not have to write.

## Where to change things

| To change | Start in |
| --- | --- |
| On-disk field layout | `layout.rs`, then the codec in the module that owns the record |
| Tree shape or key format | `btree.rs` and the owning module (`directory.rs`, `extent.rs`, ...) |
| Commit or replay behaviour | `store.rs` (`sync`, `commit`, replay), `intent_log.rs` |
| POSIX semantics | `volume.rs` and `permissions.rs` |
| FUSE protocol | `crates/tpt-filesystem-fuse/src/protocol.rs`, dispatch in `server.rs` |
| Checks and repair | `fsck.rs`, `scrub.rs`, `Volume::repair_from_snapshots` |
