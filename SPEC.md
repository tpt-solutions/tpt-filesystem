# tpt-filesystem Design Specification (v1.1)

Copyright (c) TPT Solutions. Licensed under `MIT OR Apache-2.0`.

> v1.1 revises `spec.txt` (v1.0). Changes are listed in [Appendix A](#appendix-a-changes-from-v10). `spec.txt` is retained unmodified for reference.

## 1. Purpose and Vision

tpt-filesystem is a modern, general-purpose, Copy-on-Write (CoW) filesystem designed to achieve feature parity with ext4, Btrfs, and ZFS while providing:

- **Mathematical correctness:** core data structures formally verified using tpt-proof.
- **Legal freedom:** dual-licensed `MIT OR Apache-2.0` with no GPL/CDDL dependencies, usable in proprietary, commercial, and embedded systems.
- **Crash safety:** CoW architecture plus an intent log guarantees atomic updates and `fsync()` durability.
- **Data integrity:** end-to-end checksums detect and repair silent corruption.
- **Modern architecture:** optimized for flash (SSD, NVMe, eMMC) while supporting traditional block devices.
- **Simplicity:** cleaner mental model than Btrfs, more modern than ext4.

## 2. Licensing Architecture (MIT OR Apache-2.0)

### Core principle

All code in this repository is dual-licensed under **MIT OR Apache-2.0**, at the user's option (SPDX: `MIT OR Apache-2.0`). Copyright holder: **TPT Solutions**. There is no GPL, AGPL, or CDDL code anywhere in this repository or its dependency tree.

### License coverage

- **Repository license:** `MIT OR Apache-2.0` (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`).
- **All crates:** `license = "MIT OR Apache-2.0"` in `Cargo.toml`; SPDX header in every source file.
- **Contributions:** inbound = outbound; unless stated otherwise, any contribution is dual-licensed as above with no additional terms.
- **Dependencies:** every dependency (and transitive dependency) must be **MIT-electable**: either MIT-only, or a dual/multi-license expression containing MIT (e.g. `MIT OR Apache-2.0`). We elect MIT for these.
- **Forbidden:** Apache-2.0-only crates (no MIT option), GPL, AGPL, CDDL, and any license with patent-retaliation or copyleft terms we cannot satisfy.

### Linux kernel integration strategy

The Linux kernel is GPLv2. We isolate it by repository separation:

- **Main repository `tpt-filesystem`:** `MIT OR Apache-2.0`. Contains core filesystem, POSIX layer, FUSE driver, all tools. No GPLv2 code.
- **Separate repository `tpt-filesystem-linux`:** GPLv2. Thin kernel module wrapping the core through a stable FFI. Legally isolated from the main repository.

The core has zero knowledge of Linux kernel APIs. This mirrors the well-established ZFS-on-Linux pattern. Note: users who combine the core with the GPL-2.0-only kernel module may elect the MIT option of the core, which is GPLv2-compatible.

### Dependency audit process

1. Before adding a dependency, run `cargo deny check licenses` and review `cargo tree` for all transitive dependencies.
2. Manually verify each dependency's LICENSE file.
3. Maintain `DEPENDENCIES.md` listing every dependency, its SPDX expression, and the elected license.
4. CI fails on any forbidden or non-MIT-electable license.
5. Quarterly re-audit for upstream license changes.

## 3. Feature Parity Matrix

### Tier 1: Core features (non-negotiable)

| Feature | Implementation |
|---|---|
| Copy-on-Write | All metadata and data updates write to new blocks; old blocks freed after transaction commit |
| B-Tree metadata | Core trees: directory, inode, extent, free space; plus auxiliary trees (checksum, subvolume, quota) reachable from the root tree |
| Extent-based allocation | Contiguous block ranges tracked as extents; reduces metadata overhead 90%+ |
| Per-block checksums | CRC32C (default) or SHA-256 for all metadata and data blocks |
| Intent log (WAL) | Write-ahead log for synchronous writes; guarantees `fsync()` durability |
| Full POSIX compliance | UID/GID, modes, ACLs, xattrs, hardlinks, symlinks, special files |
| Snapshots | Read-only and read-write; instant creation via CoW root pointer copy |
| Subvolumes | Independent namespaces; mountable separately |
| Fine-grained locking | Per-B-Tree-node locking; no global filesystem lock |
| Multi-level caching | B-Tree node cache, extent cache, page cache integration |
| Scrubbing & self-healing | Background scrub detects corruption; automatic repair from redundant copies |
| Delayed allocation | Blocks allocated at writeback time for optimal layout |
| Write coalescing | Small writes merged into sequential I/O |
| FUSE driver | Primary Linux integration; full POSIX semantics via userspace filesystem |
| Complete tooling | mkfs, fsck, scrub, defrag, resize, snapshot management |

### Tier 2: Advanced features (expected)

| Feature | Implementation |
|---|---|
| Compression | Per-file or per-block; zstd, lz4, none |
| Send/Receive | Efficient incremental backup and replication |
| Quotas | Per-user, per-group, per-subvolume; enforced at allocation time |
| Reflinks | CoW file cloning; zero-copy duplicates |
| Online resize | Grow while mounted; shrink offline |
| Multi-device support | Pool devices; striping, mirroring, RAID-like redundancy |
| High-resolution timestamps | Nanosecond precision (64-bit Unix time) |
| File attributes | Immutable, append-only, no-dump, compressed flags |
| Directory indexing | Hash-based lookup; O(1) average for large directories |
| Sparse files | Efficient handling of zero-filled regions |

### Tier 3: Competitive advantages

| Feature | Why it matters |
|---|---|
| Formally verified core | Proofs of B-Tree balance, CoW atomicity, bounds safety via tpt-proof |
| Permissive dual licensing | Embeddable in proprietary products; no GPL/CDDL restrictions; Apache-2.0 patent grant available |
| Simpler architecture | Fewer moving parts than Btrfs |
| Stronger crash safety | Intent log + CoW stronger than ext4 journaling |
| Modern Rust codebase | Memory-safe, auditable, maintainable |
| Better flash optimization | Native erase-block alignment; reduces write amplification |

## 4. On-Disk Format

All multi-byte integers are **little-endian**. All offsets below are in bytes.

### Block size

- Default 4096. Configurable: 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536.
- Constraint: power of two, >= 512.
- Block pointers are block numbers (block 0 = start of device).

### Checksum field convention

Any "checksum" field of 32 bytes is interpreted by the active `checksum_algorithm`:

- `0` = CRC32C: 4-byte checksum in bytes 0..4, bytes 4..32 are zero.
- `1` = SHA-256: full 32-byte digest.

The checksum is computed over the whole structure with the checksum field zeroed.

### Superblock (fixed 4096-byte region, two redundant copies)

The superblock occupies exactly 4096 bytes regardless of block size (padded if block size > 4096; for block sizes < 4096 it spans multiple blocks). Copy A starts at byte 0, copy B at byte 4096. On mount, the valid copy (magic + checksum OK) with the highest `transaction_seq` wins. Updates alternate between copies, so a torn write of one copy never destroys the other.

```
Offset  Size    Field                 Description
0       8       magic                 0x5450544653000000 ("TPTFS\0\0\0")
8       4       version               Filesystem version (1)
12      4       block_size            Block size in bytes
16      8       total_blocks          Total blocks in filesystem
24      8       root_tree_ptr         Block pointer to the root tree (tree of trees)
32      8       reserved_ptr0         Reserved (formerly free_space_tree_ptr; now in root tree)
40      8       reserved_ptr1         Reserved (formerly checksum_tree_ptr; now in root tree)
48      8       intent_log_ptr        Block pointer to intent log
56      8       transaction_seq       Current transaction sequence number
64      32      uuid                  Filesystem UUID (16-byte UUID, zero-padded)
96      64      label                 Filesystem label (UTF-8, null-padded)
160     8       creation_time         Creation timestamp (ns)
168     8       last_mount_time       Last mount timestamp (ns)
176     4       mount_count           Number of mounts
180     4       max_mount_count       Max mounts before check (0 = unlimited)
184     8       bytes_written         Total bytes written (wear tracking)
192     4       compression_algorithm Default compression (0=none, 1=lz4, 2=zstd)
196     4       checksum_algorithm    0=CRC32C, 1=SHA-256
200     4       features_compat       Compatible feature flags
204     4       features_incompat     Incompatible feature flags
208     4       features_ro_compat    Read-only compatible feature flags
212     4       creator_os            0=Linux, 1=Other
216     8       reserved_ptr2         Reserved (formerly subvolume_tree_ptr; now in root tree)
224     8       reserved_ptr3         Reserved (formerly quota_tree_ptr; now in root tree)
232     16      dir_hash_key          Per-filesystem SipHash key for directory indexing (Appendix B2)
248     3816    reserved              Zero
4064    32      checksum              Checksum of bytes 0..4064 (see convention)
4096    -       (end)
```

232 + 16 + 3816 + 32 = 4096.

### Root tree (tree of trees)

`root_tree_ptr` points to a B-Tree whose items map a `(tree_id, subvolume_id)` key to the root block pointer of another tree. Tree IDs: directory, inode, extent, free-space, checksum, subvolume, quota, xattr. This lets a single atomic superblock update (one pointer) publish every tree's new root, which is required for CoW atomicity and cheap snapshots.

### B-Tree node

```
Offset  Size    Field            Description
0       8       magic            0x4254524545000000 ("BTREE\0\0\0")
8       4       level            0=leaf, >0=internal
12      4       num_keys         Number of keys in this node
16      8       transaction_seq  Transaction when last modified
24      8       tree_type        Tree identifier
32      32      checksum         Checksum of entire node (see convention)
64      ...     keys[]           Sorted array of keys
...     ...     values[]         Pointers (internal) or data (leaf)
end-8   8       footer_magic     0x464F4F5445520000 ("FOOTER\0\0")
```

There is **no parent pointer**. A parent pointer would force rewriting every child on any CoW update of the parent, and is incompatible with shared (snapshot) nodes. Parents are tracked by a path stack during traversal.

### Extent (extent tree item, 32 bytes)

```
Offset  Size    Field            Description
0       8       logical_block    Logical offset in file, in blocks
8       8       physical_block   Starting physical block
16      8       length           Length in blocks
24      4       flags            compressed, unwritten, shared (reflink), etc.
28      4       reserved         Zero
```

Data checksums are **not** stored in the extent. They live in the checksum tree, keyed by physical block, with per-block entry width 4 bytes (CRC32C) or 32 bytes (SHA-256). Checksums are computed over the bytes as stored on disk (i.e. compressed bytes when compressed).

### Intent log (circular buffer)

```
Offset  Size    Field                Description
0       8       magic                0x494E544C4F470000 ("INTLOG\0\0")
8       8       start_seq            First valid transaction sequence
16      8       end_seq              Last valid transaction sequence
24      8       write_ptr            Current write position
32      8       commit_ptr           Last committed position
40      4       checksum_algorithm   Checksum algorithm
44      4       reserved             Reserved
48      ...     log_entries[]        Log entries
```

### Log entry

```
Offset  Size    Field            Description
0       8       transaction_seq  Transaction sequence number
8       4       entry_type       metadata, data, commit
12      4       block_count      Number of blocks in this entry
16      8       target_block     Target block address
24      4       data_length      Length of data in bytes
28      4       reserved         Zero
32      32      checksum         Checksum of header+data (see convention)
64      ...     data[]           Raw data
```

### Directory entry (directory tree)

```
Offset  Size    Field         Description
0       8       inode_number  Inode number
8       2       name_length   Length of filename
10      1       file_type     regular, dir, symlink, ...
11      1       flags         Flags
12      ...     name[]        UTF-8, not null-terminated
```

### Inode (inode tree)

```
Offset  Size    Field            Description
0       8       inode_number     Inode number
8       4       mode             Permissions + type
12      4       nlink            Hard link count
16      4       uid              Owner user ID
20      4       gid              Owner group ID
24      8       size             File size in bytes
32      8       blocks           Blocks allocated
40      8       atime            ns
48      8       mtime            ns
56      8       ctime            ns
64      8       btime            ns
72      8       extent_tree_ptr  Extent tree root for this file (0 if inline-only)
80      8       xattr_tree_ptr   Xattr tree root (0 if none)
88      4       flags            immutable, append-only, ...
92      4       generation       Generation number (NFS)
96      32      checksum         Checksum of inode metadata (see convention)
128     ...     inline_data[]    Inline data (file < 1 block)
```

## 5. Transaction Model

### Copy-on-Write semantics

**Golden rule:** no existing block is overwritten until it is no longer referenced by any active transaction.

Write sequence:

1. Allocate new blocks for data/metadata.
2. Write data to new blocks.
3. Create new B-Tree nodes pointing to new blocks.
4. Update parent nodes (CoW propagates to the root tree).
5. Flush all writes, then write the new `root_tree_ptr` and `transaction_seq` into the *alternate* superblock copy and flush.
6. Free old blocks in the next transaction.

Crash safety:

- Crash before step 5 completes: old superblock copy still valid; old tree intact.
- Crash after step 5: new tree valid.
- A torn superblock write fails its checksum and the other copy is used. No intermediate state is visible.

### Intent log (write-ahead log)

Purpose: durable `fsync()` without forcing a full tree commit.

`fsync()` sequence:

1. Write data blocks to newly allocated (not yet referenced) locations; flush.
2. Append metadata-update records to the intent log.
3. Append a commit record (with checksum covering the records).
4. Flush the intent log.
5. Return success.

Recovery after crash:

1. Mount the newest valid superblock; this fixes the checkpoint sequence.
2. Scan the log from `start_seq`; discard entries with `transaction_seq` <= checkpoint.
3. Replay entries up to the last valid commit record; ignore any uncommitted or checksum-failing tail.
4. Commit a normal CoW transaction containing the replayed updates, then truncate the log.
5. Resume.

Log management: circular buffer, default 128 MiB; periodic checkpoint flushes CoW updates and advances `start_seq`; if the log is full, force a checkpoint before accepting new synchronous writes.

## 6. Concurrency Model

### Locking strategy

- Granularity: per-B-Tree-node locks; no global filesystem lock.
- Lock types: Read (shared), Write (exclusive), Intent (blocks new readers, waits for existing).
- Hierarchy (deadlock prevention): superblock → root tree node → child nodes (sorted order) → inode locks → extent locks.
- Always acquire in hierarchy order; never hold multiple write locks on the same tree path; lock escalation for bulk operations.

### Transaction isolation

Snapshot isolation (MVCC-like). Each transaction sees a consistent snapshot plus its own writes. No dirty reads, non-repeatable reads, or phantoms. Transaction ID assigned at start; reads check visibility; writes create new versions tagged with the transaction ID.

### Deadlock prevention

Lock ordering; lock timeouts; periodic deadlock detection; optimistic concurrency with retry.

## 7. Caching Model

| Layer | What | Size | Eviction | Invalidation |
|---|---|---|---|---|
| 1. B-Tree node cache | Recent nodes | 256 MiB default | LRU | On CoW update, old version invalid |
| 2. Extent cache | Logical→physical map | 64 entries/inode default | LRU | On file modification |
| 3. Page cache | File data via FUSE/kernel | OS-managed | OS reclaim | On CoW update, pages invalidated |

Coherency: on transaction commit, invalidate cached nodes from the old transaction, extents of modified inodes, and corresponding pages. Cache is protected by per-bucket locks.

Prefetching: sequential read detection with default 128 KiB read-ahead (off for random I/O); B-Tree sibling prefetch on leaf access.

## 8. Data Integrity

- **Checksum algorithms:** CRC32C (default), SHA-256 (optional, cryptographic).
- **Coverage:** all metadata blocks, all data blocks (over stored bytes), both superblock copies, intent log entries.
- **Storage:** metadata in the block header; data in the checksum tree (not alongside data); superblock in itself.

### Scrubbing

Read all blocks, verify checksums; on corruption repair from a redundant copy (mirror/RAID), else from a snapshot, else report unrepairable. Update scrub status. Manual (`tpt-fs scrub`) or automatic background scrub (default every 30 days) at low I/O priority.

### Self-healing

Enabled by default when redundancy exists (mirrors, RAID, snapshots). Happens during scrub or on demand when corruption is detected; repairs are logged. Unrepairable corruption is reported to the system log.

## 9. Snapshots and Subvolumes

### Snapshots

- Types: read-only and read-write (CoW divergence).
- Creation: add a root-tree entry referencing the same subvolume root; increment the refcount of that root block only; return immediately (Appendix B6).
- Deletion: decrement reference counts; blocks reaching zero are freed in the next transaction.
- Space accounting: shared blocks counted once; snapshot-only blocks counted toward the snapshot. `tpt-fs snapshot list` shows usage.

### Subvolumes

Independent namespaces with their own directory/inode/extent trees (entries in the root tree), separately mountable, with own snapshots and quotas, sharing one storage pool. Commands: `tpt-fs subvolume create|delete|snapshot|list`.

## 10. Compression

- Algorithms: none (default), LZ4, Zstd (configurable level).
- Granularity: per-file, per-subvolume default, per-block (independent blocks allow partial reads).
- Compress before write; flag in extent; decompress on read; checksum over compressed bytes.
- CPU overhead vs. I/O reduction depends on workload.

## 11. Multi-Device Support

- Pooling: multiple block devices form one pool.
- Strategies: linear, striped (RAID-0-like), mirrored (RAID-1-like), RAID-like redundancy (RAID-Z-like).
- Management: `tpt-fs device add|remove|replace|list`.
- Failure: I/O errors detected; with redundancy continue and mark device failed; without redundancy the filesystem goes read-only; recover by replacing the device and rebuilding.

## 12. Quotas

- Types: user, group, subvolume (space and inode limits).
- Enforced at allocation time; root exempt (configurable).
- Accounting: bytes allocated (including metadata), inode count; shared blocks counted once per quota group.
- Commands: `tpt-fs quota enable|set|query|report`.

## 13. Linux Integration

### Primary: FUSE driver (`MIT OR Apache-2.0`, main repository)

Speaks the kernel FUSE protocol directly, with no FUSE library (DEPENDENCIES.md). Translates FUSE operations into core API calls; works on any Linux with FUSE; no kernel module; some userspace overhead.

### Secondary: kernel module (separate repository, GPLv2)

`tpt-filesystem-linux` wraps the `no_std` core through a stable FFI. Required VFS operations: read_inode, write_inode, lookup, create, mkdir, unlink, rmdir, rename, read, write, fsync, statfs. Page cache: readpage(s), writepage(s). ioctls: `TPT_IOC_SNAPSHOT_CREATE`, `TPT_IOC_SNAPSHOT_DELETE`, `TPT_IOC_SUBVOLUME_CREATE`, `TPT_IOC_SCRUB_START`, `TPT_IOC_SCRUB_STATUS`, `TPT_IOC_DEFRAG`, `TPT_IOC_COMPRESS`.

Isolation rules: separate repository and Cargo.toml; the main repository contains no GPLv2 code; core has no knowledge of Linux kernel APIs and builds on any platform.

### Platform support

Mounting is Linux-only (FUSE) in v1. The core library and all tools must compile and test on Linux, macOS, and Windows using image files.

## 14. Verification Strategy (tpt-proof)

tpt-filesystem is the primary customer of tpt-proof (separate repository, consumed as a git dependency). Four layers:

1. **Type-level specifications:** refined types for block indices, sizes, state machines (`Unmounted`, `Mounted`, `ReadOnly`).
2. **Contract-based verification (SMT):** `requires`/`ensures`/`invariant` on B-Tree operations, extent allocation, checksum verification.
3. **Interactive proofs:** B-Tree rebalancing, CoW atomicity (`cow_atomicity`), transaction isolation, concurrent safety.
4. **Runtime verification:** debug-build assertions.

Properties proved: B-Tree balance, CoW atomicity, bounds safety, checksum correctness, transaction isolation, extent allocation (no overlap/double allocation).

Workflow: annotate → run tpt-proof CLI → Verified / Unverified / Failed (counterexample) / Timeout → fix or add proof hints → repeat.

## 15. Error Recovery

Detection: checksum mismatch, invalid magic, invalid block pointers, B-Tree structure violations.

- **Metadata corruption:** use redundant copy (superblock/node) → snapshot → `tpt-fs fsck` rebuild.
- **Data corruption:** mirror/RAID → snapshot → report unrepairable and zero the block.
- **Intent log corruption:** bad entry checksum → truncate at last valid entry; bad header → clear log and force full sync.

### fsck

Read-only by default; repair needs an explicit flag; all repairs logged; backup recommended. Checks: superblock copies, B-Tree structure, extent overlaps/gaps, inode modes and link counts, all checksums. Repairs: rebuild trees, reconnect orphans to `/lost+found`, clear invalid extents, fix link counts, rebuild free space tree.

## 16. Crate Structure

```
tpt-filesystem/
├── Cargo.toml              # Workspace root, license = "MIT OR Apache-2.0"
├── SPEC.md
├── README.md
├── LICENSE-MIT
├── LICENSE-APACHE
├── NOTICE
├── DEPENDENCIES.md
├── deny.toml
├── crates/
│   ├── tpt-filesystem-core/    # no_std core: block, superblock, btree, cow, allocator,
│   │                           # directory, inode, extent, checksum, intent_log, cache,
│   │                           # transaction, snapshot, subvolume, compression, layout, error
│   ├── tpt-filesystem-posix/   # permissions, acl, xattr, symlink, hardlink, special
│   ├── tpt-filesystem-fuse/    # FUSE driver
│   ├── tpt-filesystem-mkfs/
│   ├── tpt-filesystem-fsck/    # checker, repair
│   ├── tpt-filesystem-scrub/
│   ├── tpt-filesystem-manage/  # snapshot, subvolume, quota, device management
│   └── tpt-filesystem-bench/
├── proofs/                     # btree.rs, cow.rs, transaction.rs, checksum.rs
└── tests/                      # loopback.rs, corruption.rs, concurrent.rs, crash_recovery.rs
```

Each crate has `license = "MIT OR Apache-2.0"` and links to the root license files.

## 17. Dependency Audit

Every dependency must be MIT-electable; we elect MIT.

| Crate | SPDX | Use |
|---|---|---|
| bitflags | MIT OR Apache-2.0 | Bit flag types |
| log | MIT OR Apache-2.0 | Logging facade |
| spin | MIT | Synchronization primitives (no_std) |
| fuser | MIT | Dropped (2026-11-26): the FUSE driver speaks the kernel protocol directly, so no FUSE library is used (DEPENDENCIES.md) |
| clap | MIT OR Apache-2.0 | CLI parsing |
| serde / serde_json | MIT OR Apache-2.0 | Serialization / JSON output |
| uuid | Apache-2.0 OR MIT | UUID generation |
| chrono | MIT OR Apache-2.0 | Timestamps |
| crc32c | Apache-2.0 OR MIT | CRC32C checksums |
| sha2 | MIT OR Apache-2.0 | SHA-256 checksums (optional) |
| lz4_flex | MIT | LZ4 compression |
| zstd | BSD-3-Clause (checked 2026-11-26; not MIT) | Not used. Decision (2026-12-27): excluded, because it is not MIT-electable (DEPENDENCIES.md) |
| rayon | MIT OR Apache-2.0 | Parallel processing |
| tempfile | MIT OR Apache-2.0 | Test fixtures |

Licenses on this table were checked against crate metadata on 2026-11-26. All match except `zstd`: its crate is `BSD-3-Clause` alone, not MIT, so the MIT-only policy in `deny.toml` rejects it. Decision (2026-12-27): zstd is not used. If compression is designed later, it starts from `lz4_flex` (SPEC B38). See DEPENDENCIES.md and TODO.md.

Forbidden: Apache-2.0-only, GPL, AGPL, CDDL, and patent-retaliation terms we cannot satisfy. `blake3` is excluded (CC0 OR Apache-2.0, no MIT option).

## 18. CI Enforcement

```yaml
# .github/workflows/license-check.yml
name: License Audit
on: [push, pull_request]
jobs:
  license-check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install cargo-deny
        run: cargo install cargo-deny --locked
      - name: Check licenses
        run: cargo deny check licenses
```

```toml
# deny.toml
[licenses]
# cargo-deny evaluates SPDX OR-expressions: a crate passes if any alternative is allowed,
# so allowing only MIT enforces "MIT-electable".
allow = ["MIT"]
confidence-threshold = 0.9

[bans]
multiple-versions = "warn"
```

Additional CI: build + test on Linux/macOS/Windows, `cargo fmt --check`, `cargo clippy -D warnings`, tpt-proof verification job, SPDX header check.

## 19. Development Roadmap

1. **Phase 1 – Core foundation:** core B-Tree, CoW, allocator; intent log; basic checksums; mkfs; verification setup.
2. **Phase 2 – POSIX & FUSE:** posix layer; FUSE driver; full POSIX compliance; real-workload testing.
3. **Phase 3 – Data integrity:** data checksums; scrub; self-healing; snapshots; subvolumes.
4. **Phase 4 – Performance:** compression; multi-level caching; delayed allocation and write coalescing; bench suite; NVMe/flash tuning.
5. **Phase 5 – Advanced features:** multi-device; quotas; send/receive; online resize; reflinks.
6. **Phase 6 – Linux kernel module (separate GPLv2 repo).**
7. **Phase 7 – Production hardening:** fuzzing and fault injection; long-running stability; docs and man pages; bug bounty; community beta.

## 20. Success Criteria

1. Feature parity with ext4, Btrfs, and ZFS for common workloads.
2. Crash-safe with mathematical guarantees via tpt-proof.
3. Dual `MIT OR Apache-2.0`, no GPL/CDDL dependencies.
4. Performance matching or beating ext4 on common workloads.
5. Reliable under extensive fuzzing and long-running stress tests.
6. Usable: good documentation, clear errors, helpful tools.
7. Adopted in real-world deployments.

Each criterion needs a measurable definition, with the check that decides it, the evidence and
the gap. These are in [docs/SUCCESS_CRITERIA.md](docs/SUCCESS_CRITERIA.md). Its thresholds are
proposals for owner review.

## Appendix A: Changes from v1.0

| # | Change | Reason |
|---|---|---|
| 1 | License: "Pure MIT" → `MIT OR Apache-2.0`, owner TPT Solutions; dependencies must be MIT-electable | Owner decision |
| 2 | Blake3 → SHA-256 (`sha2`); `checksum_algorithm` 1 = SHA-256 | `blake3` is CC0/Apache-only, not MIT-electable |
| 3 | Removed `parent_ptr` from B-Tree node | Incompatible with CoW and snapshot-shared nodes |
| 4 | Superblock now exactly 4096 bytes (reserved 3832 + 32-byte checksum); explicit A/B copy selection rule | v1.0 was 232 + 4072 = 4304 bytes and had no checksum field |
| 5 | Defined 32-byte checksum field convention for CRC32C and SHA-256 | v1.0 gave a 32-byte field for a 4-byte CRC |
| 6 | Extent `logical_block` in blocks; data checksums moved to checksum tree | v1.0 mixed bytes and blocks; 4-byte field cannot hold SHA-256 |
| 7 | Introduced root tree (tree of trees); superblock pointers for free-space/checksum/subvolume/quota trees reserved | Reconciles "four core trees" with auxiliary trees; single-pointer atomic commit and cheap snapshots |
| 8 | Intent log: explicit fsync ordering and recovery against the checkpoint sequence; log entry checksum widened | Ambiguous replay semantics in v1.0 |
| 9 | Inode header grown to 128 bytes (checksum widened to 32 bytes) | Follows from change 5 |

## Appendix B: Format decisions (v1)

These resolve the open format questions in TODO.md Phase 0.5. They are binding for format version 1.

| # | Topic | Decision | Rationale |
|---|---|---|---|
| B1 | Inode numbering | Per-subvolume inode space. Inode 0 is invalid, inode 1 is reserved, inode 2 is the subvolume root directory. A file's global identity is `(subvolume_id, inode)`. Snapshots keep their source's inode numbers. | Each subvolume is an independent namespace (section 9); a global counter would need cross-subvolume coordination. |
| B2 | Directory index | No separate htree. The directory tree is a B-tree keyed by `(dir_inode u64, name_hash u64)`. `name_hash` is SipHash-2-4 of the name bytes, keyed with the superblock's `dir_hash_key`. Names with equal hashes share one item holding a list of entries. | A keyed hash resists hash-flooding attacks. One tree avoids a second index that must stay consistent under CoW. |
| B3 | SipHash implementation | Implemented in-tree (about 60 lines), verified against the SipHash reference test vectors. No crate dependency. | Keeps one more crate out of the license audit. |
| B4 | Free space | Free-space tree: B-tree keyed by start block, value = length in blocks. Only free runs are stored. A by-length index is built in memory at mount. Allocation is first-fit. | Extent-based, as section 3 requires. No bitmap to scan. |
| B5 | Reference counts | Refcount tree keyed by physical start block, value = `(count u32, length u32)`. Entries exist only for blocks with count > 1; a missing entry means count 1. | Sparse storage keeps the common case free. |
| B6 | Snapshot creation | Increments the refcount of the subvolume root block only, which is O(1). When a node with count > 1 is copied on write, its children's counts are incremented before the copy is written. | Makes snapshots truly instant. This replaces the v1.0 wording "increment reference counts on all blocks in tree". |
| B7 | Byte order and layout | All integers are little-endian. Structures are never transmuted. `layout.rs` reads and writes fields at the offsets in section 4 through explicit accessors. No alignment is assumed. Parsing needs no `unsafe`. | Portable across endianness and strict-alignment targets; avoids padding and aliasing hazards. |
| B8 | Serialization dependencies | `zerocopy` and `bytemuck` are removed from the plan. | B7 makes them unnecessary; fewer crates to audit. |
| B9 | Key encoding | Tree keys are fixed-width tuples of little-endian integers, ordered lexicographically by tuple. Root tree key = `(tree_id u32, subvolume_id u64)`. | One comparison rule for all trees. |
| B10 | Format status | Spec v1.1 is frozen as the format version 1 specification. Any on-disk layout change needs a new Appendix entry. A breaking change bumps the superblock `version` field. | Gives Phase 1 a stable target. |
| B11 | Appendix A sign-off | Changes 1–9 in Appendix A are accepted. Revisit if the owner disagrees. | Recorded sign-off for Phase 0.5. |
| B12 | Superblock layout | Bytes 232–247 hold `dir_hash_key`; `reserved` is 3816 bytes; `checksum` stays at 4064. | Follows from B2. |
| B13 | Intent log | The log starts at block `intent_log_ptr`, and its capacity in bytes is stored in `reserved_ptr0` (offset 32). Header (48 bytes): magic `INTLOG`, `start_seq`, `end_seq`, a checksum algorithm id at 40. `write_ptr` and `commit_ptr` are not stored; a scan recomputes the tail. Records: 64-byte header plus data padded to 8 bytes. Type 1 is a node image (target block, full block data). Type 2 is a commit (root tree block, and the superblock sequence it was built on as an 8-byte value). Each record carries a checksum. Replay applies committed transactions whose base sequence equals the mounted superblock's. A damaged header discards the log. The log is linear: when full, the store checkpoints rather than wrapping. | Deviation from section 5's circular buffer. The checkpoint rule keeps replay bounded without wrap bookkeeping. Discarding on a bad header follows section 15. |
| B14 | Inodes and directories | Inode items are keyed by inode number. The value is the 128-byte header (fields at the offsets in section 4) followed by inline data. The checksum covers the whole value. Key 0 of the inode tree holds the next free inode number (starts at 3). Directory items are keyed `(dir_inode, name_hash)`, where `name_hash` is SipHash-2-4 keyed by `dir_hash_key`, and hold a list of entries (inode, name length, file type, flags, name). `.` and `..` are not stored. A directory's link count starts at 2 and gains 1 per subdirectory. File types: 1 regular, 2 directory, 3 symlink. Names are non-empty, at most 255 bytes, not `.` or `..`, and contain no `/` or NUL. Timestamps are supplied by the caller in nanoseconds. | Keeps the core clock-free. The in-tree SipHash is checked against the reference vectors. |
| B15 | Minimum block size for inodes | Under the one-third leaf rule, a 128-byte inode fits in a leaf only when `block_size >= 1024`. Use 1024 or larger for filesystems that hold inodes. The 512-byte default still works for tree-only tests. | Follows from the leaf capacity rule in `btree.rs`. |
| B16 | Extent items | Keyed `(inode, logical block)`. The value is 24 bytes: `physical u64`, `length u64` (in blocks), `flags u32`, reserved u32. In this version every extent covers one block. Data blocks are not logged. Writes go to fresh blocks, so they are copy-on-write. `Volume::sync` flushes the device before the log commits the mapping. | Keeps extent keys inside the tree-key rule of B9. The log records metadata only, so data is flushed first to keep mappings from pointing at unwritten blocks. |
| B17 | Extent tree placement | One extent tree per subvolume, in the root tree under `(EXTENT, subvolume)`. `inode.extent_tree_ptr` stays zero. Mount marks every extent's data blocks as used when it rebuilds the free-space map, so a crash cannot allocate over live data. | Puts every tree behind the root tree, so the mount-time reachability walk covers file data too. |
| B18 | Test and tool layout | Integration tests live in `crates/tpt-filesystem-core/tests/` and `crates/tpt-filesystem-mkfs/tests/`, not a root `tests/` directory. The `tpt-filesystem-mkfs` binary is its own crate. | Cargo runs `tests/` only for packages, and the workspace root is not a package. |
| B19 | Data checksums | One checksum tree for the whole device, in the root tree under `(CHECKSUM, 0)`. Keys are physical blocks. Values are the checksum truncated to its width: 4 bytes for CRC32C, 32 bytes for SHA-256 (not implemented yet). `write_data_block` records the checksum in the same copy-on-write path. `read_data_block` verifies it, and a missing entry counts as a mismatch. `free_data_block` deletes the entry along with the block. Entries are removed on free, so the tree holds no stale entries. | Keeps checksums out of the extent items, as section 8 requires. Freeing in the checksum tree is safe because the committed root keeps its own version of the tree until the next checkpoint. |
| B20 | Scrub | A whole-device pass. It walks every tree node reachable from the root tree and reads every mapped data block through its checksum. It collects every failure and keeps going. Failures are reported with their block number and are not repaired, because there is no redundancy yet. The `tpt-filesystem-scrub` command exits 0 when clean, 2 on damage, and 1 when the image cannot be opened. Opening replays and resets the intent log, so the command runs on unmounted images. Scrub status is not yet written to the superblock. | Section 8's background scrub, and self-healing, need redundancy. Reporting without repair is the first step. |
| B21 | SHA-256 checksums | Algorithm id 1 uses the `sha2` crate (0.10, `default-features = false`) behind the `sha256` feature, which is on by default. The 32-byte checksum field holds the full digest. Data checksums store 32 bytes for SHA-256 and 4 for CRC-32C. The superblock records the algorithm, and `mkfs --checksum sha256` (or `format_with_checksum`) chooses it. A build without the feature refuses SHA-256 volumes with `UnsupportedChecksum`. Dependency audit: the MIT option of every crate in the tree was confirmed from metadata, and the license files were checked (see DEPENDENCIES.md). | Section 8 lists SHA-256 as the optional stronger checksum. Optional feature keeps the default build small. |
| B22 | Credentials, symlinks, hard links | `Volume` carries a `Credentials` (uid, primary gid), default root. Root bypasses permission bits. Other callers are checked against the owner, group, and other bits. Supplementary groups and ACLs are not checked yet. Lookup and create need search (`x`) on the directory, and create, unlink, rmdir, symlink, and link need `wx`. Read needs `r` on the file or directory, and write needs `w`. Only the owner or root may chmod, and only root may chown. New inodes take the caller's uid and gid. A symlink is an inode with `S_IFLNK` whose target is stored inline, so the target is limited to the inline size (about 190 bytes at 1 KiB blocks). A hard link is a second directory entry to a non-directory inode, and its `nlink` counts the names. Data is freed when the last name goes. | Ordinary POSIX semantics, minus supplementary groups and ACLs. Inline targets avoid a second tree for short links. |
| B23 | Rename | `Volume::rename(src_dir, src_name, dst_dir, dst_name, now)`. Follows POSIX. A same-name rename, or a rename onto another hard link of the same inode, does nothing. An existing target is replaced: a file cannot replace a directory, a directory cannot replace a file, and a directory replaces only an empty one. The replaced target's link count drops, and its data is freed if it was the last name. A directory cannot move into its own subtree (`InvalidArgument`). Directories store no `..`, so the check walks the moved subtree, at a cost proportional to its size. A directory that moves between parents moves one link between their `nlink` counts. Every check runs before any change. Both directories need write and search permission. | POSIX semantics, with the subtree walk chosen because it needs no parent pointers. |
| B24 | Extended attributes | One xattr tree per subvolume, under the root-tree key `(XATTR, subvolume)`. Items are keyed `(inode, name_hash)`, where `name_hash` is SipHash-2-4 keyed by `dir_hash_key`. Names that share a hash share one item, which holds a list of `(name_len u8, value_len u16, name, value)` entries. Names are non-empty, at most 255 bytes, and contain no NUL. Any namespace is accepted, including `user.` and `trusted.`. Setting or removing needs ownership (or root). Reading needs the read bit. Every attribute item must fit in one leaf, so a value is limited to about 300 bytes at 1 KiB blocks (`ValueTooLarge` beyond that). Freeing an inode removes all its attributes. Inode `xattr_tree_ptr` stays zero. | Per-subvolume tree, like extents (B17), so the mount walk covers it. The leaf-size limit is the price of not having overflow pages yet. |
| B25 | Supplementary groups | `Credentials` carries the primary gid and up to 16 supplementary groups (`MAX_GROUPS`), set with `with_groups`. The group permission class applies when the file's gid is any of them. More than 16 returns `InvalidArgument`. ACLs are still not checked. | Completes the owner, group, other model without making `Credentials` heap-allocated (it stays `Copy`). |
| B26 | POSIX access ACLs | The access ACL is stored as the extended attribute `system.posix_acl_access`, so it is freed with its inode and covered by the xattr checksums. Each entry is 8 bytes: `tag u16, perm u16, id u32`. Tags are user-obj, user, group-obj, group, mask, and other. `set_acl` checks ownership first, then validates (one owner, owning-group, and other entry; a mask whenever a named entry exists; no repeated named ids; permissions at most 7). It then sets the mode to match, with the mask as the group class. Permission checks follow POSIX.1e: the owner entry applies to the owner; named users and the owning group are limited by the mask; a matching group decides the outcome without falling through to other; uid 0 bypasses. `chmod` on a file with an ACL updates the owner, mask and other entries. The attribute name is reserved, so `setxattr` and `removexattr` refuse it. | Linux's storage model, reusing the xattr tree so there is no separate ACL store. |
| B27 | Default ACLs and inheritance | A directory's default ACL is the extended attribute `system.posix_acl_default`, validated like an access ACL. When a child is created in a directory that has a default ACL, the child's access ACL is a copy of it, and its mode bits are set from that ACL. A subdirectory also receives the default ACL as its own default, so inheritance propagates down the tree. `set_default_acl` needs a directory and the owner (or root). The attribute name is reserved, like the access ACL. The default ACL does not change the directory's own access checks. umask is not applied: a child takes its mode from the ACL when one is inherited, and otherwise from the requested mode. | POSIX inheritance without umask, which the library does not yet take from the caller. |
| B28 | Special files | File types 4 to 7 are character devices, block devices, FIFOs and sockets. Their mode bits are the usual `S_IFCHR`, `S_IFBLK`, `S_IFIFO` and `S_IFSOCK`. `mknod` creates them. Device nodes keep their device number (`rdev`) as 8 bytes of inline data, and creating one needs root, as on POSIX. FIFOs and sockets ignore `rdev`. Special files have no data: reading or writing returns `InvalidArgument`. `create` refuses these kinds, so each kind goes through one path. `device_number` returns the number of a device node. Unlink, rename, hard links, xattrs, ACLs and default-ACL inheritance apply to them as to any inode. | Keeps the library free of device I/O. The FUSE layer and a kernel module would route real device access. |
| B30 | Subvolume records and snapshots | Subvolumes beyond the default (id 1) have a record in the subvolume tree under root key `(SUBVOLUME, 0)`, keyed by id, holding a flags byte (bit 0: read-only) and the name. `Volume::snapshot(name)` creates a read-only copy: the inode, directory, and xattr trees are copied item for item (their keys are unchanged), and every data block is copied into a new block. Read-only is enforced in the store: `write_new_block`, `write_data_block`, and `commit` fail with `ReadOnly` when the flag is set, and `Volume::open_subvolume` sets it for snapshots. A snapshot can only be taken from a writable subvolume. | Copying gives correct snapshots now. The cost is proportional to the subvolume's size, which the spec's instant snapshots avoid. |
| B31 | Shared snapshots (not built) | The spec's instant, copy-on-write snapshots need reference counts (B5, B6): a refcount tree, sharing below the root, and count updates when a shared node is copied. Until then, snapshots copy (B30). | Deferred: sharing touches every tree-modifying path, so it needs its own change and verification. |
| B32 | Self-healing from snapshots | `Volume::repair_from_snapshots` reads every mapped data block of the subvolume through its checksum. For each block that fails, it looks for the same file block (same inode and logical block) in each read-only snapshot, in id order. The first copy that verifies replaces the damaged block: the good bytes go to a fresh block, the mapping is updated, and the damaged block is freed with its checksum. Blocks with no verifying copy are reported as unrepairable. Only data is repaired, not metadata. Needs a writable subvolume. | Uses the copies B30 already keeps. Copies share no blocks with the source, so one damaged block cannot damage both. |
| B33 | Reference counts (verification first) | A block's count is the number of references to it from reachable structure: the superblock's reference to the root tree, child pointers in internal nodes, tree roots in the root tree, and data blocks in extent leaves. `refcount::count_references` computes the counts by a read-only walk. They are not stored. Today every live block has exactly one reference, and the reachable blocks plus the superblock and log area account for every block in use. Tests check that invariant after a workload with a snapshot. **Live maintenance is not built.** For instant, shared snapshots it must increment on node creation for each pointer the node holds, and decrement on release, with release cascading from a node whose count reaches zero. Replaced nodes must not be freed directly as well, or their children are decremented twice. Commit must count the new root's superblock reference before releasing the old root. The walk above is the check that the maintenance must pass. A second hazard: a node created and then replaced within one transaction is not reachable from the committed root, so a cascade from the old root never releases it, and its children leak. Either track the transaction's own nodes, or derive the releases at commit by diffing the reachable sets of the old and new roots. The diff is correct but costs a walk per commit (B34 takes this route). | A design note with the invariant in code. Live counts change how every commit frees blocks, so they need their own change, checked by this invariant. |
| B34 | Release at commit by reachable-set diff | Live reference counts are not kept. A checkpoint releases the blocks in `(reachable(old root) ∪ blocks allocated since the last checkpoint) ∖ reachable(new root)`. The old root is the superblock's root before the checkpoint. Reachability covers tree nodes and data blocks (through extent leaves). Released blocks return to the allocator, and the superblock then names the new root. Replaced nodes are not freed one by one, so no node is released twice, and nodes replaced within one transaction are released too. `BlockStore::free_data_block` only removes the block's checksum entry. Mount sets the superblock root to the replayed root before its checkpoint, so the allocator's rebuilt state is not released twice. A checkpoint that changed nothing does no walk. | Correct without per-block counts, so it avoids both B33 hazards. Cost: two walks of the metadata per changed checkpoint, which is linear in tree size. Shared snapshots (B31) would need counts again, because a node reachable from two roots is not released until both drop it. |
| B35 | Merge on delete, subvolume delete, cache, checker | On delete, a child at most half full merges with an adjacent sibling when both fit in one node; the merged node keeps the left entry's key, so depth stays uniform and no redistribution is done. Deleting a subvolume removes its checksums and its trees from the root tree, and B34 releases its blocks at the next checkpoint. The default subvolume and the mounted one are refused. A writable copy is a copy with the read-only flag clear. The block cache is keyed by block number and is invalidated by every store write to that block, so no stale bytes are read. The read-only checker (`fsck`) reads the whole filesystem and checks the invariants listed in `fsck.rs`; it does not repair. Setattr times are stored in nanoseconds. | Each piece is a local decision that needs no format change. Redistribution and repair need their own designs. |
| B36 | Extent runs and metadata placement | An extent item is keyed by its first logical block and covers a run of consecutive logical blocks mapped to consecutive physical blocks. A write asks the allocator for the block after the previous one (`alloc_data_block_near`), so a sequential write is one item. Replacing a block splits its run, and the pieces merge with neighbours when both logical and physical blocks stay consecutive. Lookups find the run that contains a block with a floor search in the B-tree (`btree::floor`). Metadata nodes take the highest free block (`alloc_high`), so node writes do not take the blocks that data runs need. Zero-length items are corrupt. | Lets callers keep working per block while the tree stores runs. The format changes only in meaning: a stored item now may cover several blocks, which older code read as one. The format is not yet frozen for users. |
| B37 | Subvolume quotas | A quota record per subvolume (quota tree, keyed by subvolume id) holds limits and usage for data blocks and inodes. A subvolume without a record has no quota. Blocks and inodes are checked before they are added and recorded when they are added or removed. A write charges each new block, not an overwrite. Tree nodes do not count. Turning a quota on counts current usage by a walk. Only root sets quotas. `fsck` compares the counters with the walk, and repair sets them to the walk's result. | Limits what users store, not metadata overhead. Enforcement is per subvolume; user and group quotas are later work. |
| B38 | Compression deferred | LZ4 was considered as per-block compression. Each logical block maps to its own physical block, so a compressed block still takes a whole block and saves no space. Real savings need sub-block packing (several compressed blocks per physical block) or run compression, which change allocation and the copy-on-write path. The feature is deferred. `lz4_flex` 0.14 (MIT) is the chosen crate. | Shipping a feature that cannot save space would mislead users. The design needs its own step. |
| B39 | Checkpoints inside writes; grow | A write that runs short of free blocks checkpoints once, which releases the copy-on-write blocks it superseded, and retries. Retry covers a whole unit: a fresh allocation, the data write, and the extent mapping. A retry must allocate again, because a checkpoint releases allocated but unmapped blocks. The write keeps a reserve of 16 blocks for its inode update. A write that fails after some bytes were written returns the bytes written (a short write). `BlockStore::grow` raises the block count to a size the device holds; new blocks are free after a commit. Shrink is refused. | A single large write cannot exhaust the device through its own superseded blocks. Short writes match POSIX. |
| B40 | Shared volume | `SharedVolume` holds a volume behind a mutex, and each operation takes the lock for its whole duration. A panic while the lock is held poisons it, and later use panics rather than risks a half-changed volume. | Serialized access, the form that a single-writer store can offer now. Per-node locks and snapshot isolation need their own design. |
| B41 | tpt-proof integration | `tpt-filesystem-proofs` depends on the pinned kernel and contract crates of tpt-proof (commit `7476fbf`). The facade crate is not used, because it pulls in proc macros that depend on `syn` and then `unicode-ident` (AND Unicode-3.0), which the MIT-only policy rejects. Verification conditions are checked by Z3 and reported as `unsat`, which is not the same as kernel-checked. Conditions cover allocator split and free merge, the extent acceptance rule, and the first data block size. Conformance tests run the real code on the same rules. The kernel proves an identity with no axioms. The CI `proofs` job installs z3. `deny.toml` allows only this git source. | Keeps the trusted base dependency-free and the policy intact. The layers that need MIR translation are not built. |
| B42 | Repair rules | `fsck::repair` fixes only what has one right answer: dangling entries are removed; an orphan is linked into `lost+found` (created if absent, and only if that name is free or a directory) as `inode-<n>`; link, block and quota counts are set to the walk's result; a stale checksum is removed. It leaves corrupt inodes and extents, missing checksums, a missing root, and damaged data. It checkpoints before its final check, because block accounting is only meaningful on a checkpointed state. | A repair that guesses can make damage worse. Anything left is reported, and data damage is repaired from snapshots (B32). |
| B29 | FUSE driver | `tpt-filesystem-fuse` speaks the kernel FUSE protocol, ABI 7.31, directly, with no FUSE library and no third-party crates. That keeps the dependency tree MIT-only. A `fuser` draft was dropped because its tree pulls in `unicode-ident`, which is `(MIT OR Apache-2.0) AND Unicode-3.0`. Layers: `protocol` (wire format, field-level offsets); `server` (applies requests to a `Volume`, generic over the device, with an injected clock, so the whole path is tested in memory); `attr` and `errno` (mapping); `mount` (Unix only, the sole `unsafe` in the crate: `/dev/fuse` and one `mount(2)` call, which needs root). Writes are capped at 128 KiB. Size changes through setattr truncate the file (`Volume::truncate`). `..` in listings is the directory itself. Access checks happen per operation as the caller. Timestamps from setattr are not stored. | Keeps the license policy intact. A protocol codec and dispatcher are testable without a kernel. Only the mount call needs a real Linux host. |
