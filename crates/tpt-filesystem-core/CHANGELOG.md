# Changelog

All notable changes to `tpt-filesystem-core` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0, and the on-disk format is
not frozen for users. Breaking changes to the format bump the superblock `version` (SPEC.md,
Appendix B10).

## [Unreleased]

### Added

- `btree::check_invariants`, a whole-tree walk (strict key order, uniform leaf depth, child keys
  inside their parent's range). Debug builds run it after every B-tree `insert` and `delete`.
  Only a structural violation panics. Read failures are returned as errors.
- `BlockStore::recovery`, which reports whether mount discarded the intent log and how many
  transactions it replayed. `fsck` reports a discarded log as `Problem::IntentLogDiscarded`.
- Verification conditions for the B-tree leaf fit, the superblock copy alternation and CRC-32C's
  chunking, with conformance tests against the real code (`tpt-filesystem-proofs`).
- `tests/stability.rs`, an ignored long-running churn test. It runs for `TPT_STABILITY_SECONDS`
  and checks contents after each remount and that no blocks are lost.

- Copy-on-write B-tree with byte-balanced splits, merges, and redistribution of underfull
  nodes against siblings.
- Root tree of trees keyed by `(tree id, subvolume)`, with deferred frees at commit.
- Superblock with two redundant copies. Mount selects the newest valid copy, falls back to
  the other when one is torn, and repairs a damaged copy.
- Intent log: node images and commit records logged by `sync`, replayed at mount, and
  checkpointed when full. A damaged log header discards the log.
- `Volume` POSIX-style API: create, lookup, readdir, unlink, rmdir, rename, mknod, symlink,
  link, read, write, truncate, and holes.
- Extent mapping with coalesced runs, a per-subvolume extent tree, and an LRU extent lookup
  cache.
- Sparse-file support: `seek_data` and `seek_hole`.
- Hashed directory tree (SipHash-2-4 with collision buckets), verified against reference
  vectors.
- CRC-32C data checksums by default, computed eight bytes at a time. Optional SHA-256
  checksums behind the `sha256` feature, with FIPS test vectors.
- Checksum tree that verifies each data block on every read. Data checksums are updated in
  batches on the write path.
- Extended attributes, POSIX ACLs (access and default), and file attribute flags (immutable,
  append-only, no-dump).
- Subvolumes with read-only snapshots (full copies, not yet shared), writable copies, and
  deletion.
- `send` and `receive` path-based streams, with a digest check on receive. A failed receive
  removes its partial subvolume.
- Quotas: per subvolume, per user and group within a subvolume, and a report across
  subvolumes.
- `scrub` verifies every metadata node and data checksum. `repair_from_snapshots` rewrites
  damaged data blocks from a snapshot copy that verifies.
- `fsck` checks directories, inodes, link and block counts, extents, checksums, and block
  accounting. `fsck_repair` fixes dangling entries, orphans (linked into `lost+found`),
  counts, and stale checksums.
- Orphan handling: unlinked files that are still open are held on disk, and released at the
  next mount.
- `defragment` moves split files into free runs.
- Timestamp policy: data changes set mtime and ctime, metadata changes set ctime, name
  changes stamp the parent, and reads never change atime.
- Block sizes from 512 bytes to 64 KiB, and growth of the device and filesystem with
  `grow`.
- Errors that map to Linux errno values, so frontends can report them as the kernel expects.
- `FileDevice` and `MemDevice` block devices, and `SharedVolume` (std).
- LRU block cache sized by bytes.
- Crash-recovery, torn-write, corruption, model, and POSIX test suites.

### Changed

- `intent_log::IntentLog::open` returns a third value: whether a damaged header made it discard
  the log. Callers that used the two-value form must add it.
- Permissions follow Linux errno values and rules where POSIX leaves room.
- Held files are kept until release, rather than removed when unlinked.
- The block cache is sized by bytes, not by block count.
- The B-tree redistributes underfull nodes instead of only merging them.

### Fixed

- Damaged superblock copies are checked and repaired at mount.
