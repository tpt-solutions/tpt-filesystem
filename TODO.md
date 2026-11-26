# tpt-filesystem TODO

TPT Solutions · License: `MIT OR Apache-2.0` · Spec: [SPEC.md](SPEC.md) (v1.1)

Tick items as you go (`- [x]`). Decisions already made: dual license; deps must be MIT-electable; SHA-256 instead of Blake3; tpt-proof via git dependency; Linux FUSE mounting first (core builds on Linux/macOS/Windows); GitHub + Actions.

Status key: `[x]` done · `[ ]` open · *(publishing)* excluded from this pass · *(blocked: …)* waiting on a named input

## Open questions / blockers
- [x] tpt-proof git URL, branch/tag, and minimum version — `https://github.com/tpt-solutions/tpt-proof`, pinned to commit `7476fbf` (work in progress; the pin is bumped deliberately). Only the kernel and contract crates are used, because the facade pulls in `syn` and `unicode-ident` (AND Unicode-3.0), which the MIT-only policy rejects (see `deny.toml`)
- [ ] GitHub org/repo name and visibility *(publishing)*
- [x] Minimum supported Rust version: `rust-version = "1.88"` in the workspace, inherited by every crate. Verified with `cargo +1.88` (workspace tests and the proofs crate build). 1.85 is not enough: let-chains and newer std APIs are used
- [ ] Confirm `zstd` crate / bundled libzstd licensing is acceptable *(blocked: owner decision)* — checked against crate metadata: `zstd` 0.14.5 is `BSD-3-Clause` alone (`zstd-sys` 2.2.0 is `BSD-3-Clause AND BSD-2-Clause`). Neither is MIT, so `deny.toml` (allow MIT only) would reject it. SPEC.md section 17 says `MIT`, which is wrong. Accepting BSD would mean changing the policy; until then zstd stays out
- [x] Verify every SPDX string in SPEC.md section 17 against crate metadata — checked in a scratch project with `cargo metadata`. All match except `zstd` (see above). Results are in `DEPENDENCIES.md`

## Phase 0 – Project setup & legal
- [x] `git init` (local repository, no commits yet)
- [ ] Create GitHub repository under TPT Solutions *(publishing)*
- [x] `LICENSE-MIT` (copyright TPT Solutions, 2026)
- [x] `LICENSE-APACHE` (Apache-2.0 text, fetched from apache.org)
- [x] `NOTICE` file (TPT Solutions)
- [x] SPDX header `MIT OR Apache-2.0` convention + CI check (`.github/workflows/ci.yml`, `spdx-headers` job)
- [x] Root `Cargo.toml` workspace; `license = "MIT OR Apache-2.0"`, `authors`/`repository`
- [x] `rust-toolchain.toml`, `rustfmt.toml`, clippy config (lints in workspace `Cargo.toml`)
- [x] `README.md` (overview, build, license section with standard dual-license wording)
- [x] `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md` — added, then removed on the owner's instruction (policy files are not kept in this repo)
- [x] `DEPENDENCIES.md` (crate, SPDX, elected license)
- [x] `deny.toml` (allow MIT only; GPL/AGPL/CDDL implicitly denied; bans warn)
- [x] CI: build + test matrix (Linux, macOS, Windows) — written; not yet run on GitHub
- [x] CI: `cargo fmt --check`, `cargo clippy -D warnings` — written; passes locally
- [x] CI: `cargo deny check licenses` (`.github/workflows/license-check.yml`) — passes locally
- [x] CI: tpt-proof verification job — the `proofs` job in `.github/workflows/ci.yml` installs z3 and runs `tpt-filesystem-proofs`; the build matrix excludes that crate
- [x] Add tpt-proof as git dependency; smoke-test a trivial proof — `crates/tpt-filesystem-proofs` depends on the pinned kernel and contract crates; a kernel-checked identity proof with no axioms (`tests/kernel.rs`)
- [x] Issue/PR templates (`.github/ISSUE_TEMPLATE/`, `.github/PULL_REQUEST_TEMPLATE.md`)
- [ ] Branch protection *(publishing)*
- [x] Quarterly dependency re-audit (cron schedule in `license-check.yml`)

## Phase 0.5 – Spec review sign-off (SPEC.md v1.1)
Decided in SPEC.md Appendix B (decision notes below). Decisions were made on the owner's instruction to decide formats first; revisit any that do not match intent.
- [x] Review each change in SPEC.md Appendix A
- [x] Remove B-Tree `parent_ptr` (path stack instead) – accepted (Appendix A #3)
- [x] Superblock exactly 4096 bytes + A/B selection rule – accepted (Appendix A #4, B12)
- [x] 32-byte checksum convention (CRC32C / SHA-256) – accepted (Appendix A #5)
- [x] Extent in blocks + checksum tree for data checksums – accepted (Appendix A #6)
- [x] Root tree (tree of trees) design – accepted (Appendix A #7, B9)
- [x] Intent log ordering and recovery – accepted (Appendix A #8)
- [x] Decide per-subvolume vs global inode numbering – per-subvolume (B1)
- [x] Decide directory hash function and htree layout – SipHash-2-4 keyed; hashed B-tree, no htree (B2, B3)
- [x] Decide free-space tree representation and refcount (snapshot) tracking – extent B-tree; sparse refcount tree; O(1) snapshots (B4–B6)
- [x] Decide endianness helpers and alignment rules for `layout.rs` – explicit LE accessors, no transmute (B7, B8)
- [x] Tag spec v1.1 as frozen for format version 1 – frozen; breaking changes bump `version` (B10)

## Phase 1 – Core foundation (`tpt-filesystem-core`, `tpt-filesystem-mkfs`)
- [x] Crate skeleton: `tpt-filesystem-core`, `#![cfg_attr(not(feature = "std"), no_std)]`, `std` feature
- [~] Remaining feature flags (`sha256`, `lz4`, `zstd`) — `sha256` is done. `lz4` and `zstd` are deferred with the compression decision (SPEC B38)
- [x] `error.rs` error types
- [x] `layout.rs` on-disk field accessors (explicit little-endian, no transmute, SPEC Appendix B7), size/offset unit tests — done for superblock, B-tree node header, intent-log magic, and the inode, extent, directory entry and log record layouts (offset tests in `inode.rs`, `extent.rs`, `directory.rs`, `intent_log.rs`)
- [x] `block.rs` `BlockDevice` trait; file-backed (`FileDevice`) and in-memory (`MemDevice`) implementations
- [x] `checksum.rs` CRC-32C (default) and SHA-256 (optional, `sha256` feature, on by default) — check values and the FIPS "abc" and empty vectors tested; `mkfs --checksum sha256`; `sha2` audited (DEPENDENCIES.md, SPEC Appendix B21)
- [x] `superblock.rs` parse/validate, redundant A/B copies, newest-valid selection (torn-copy fallback tested)
- [~] `btree.rs` generic B-Tree (search, insert, delete, split) — done: get, insert with byte-balanced split, delete with root collapse, range, block walk, and merge: on delete, an underfull node (at most half full) merges with an adjacent sibling when the two fit in one node (test: 400 keys, 90% deleted, node count falls to a third). Redistribution: when an underfull node and its sibling do not fit together, their entries are split again at the byte midpoint, so both stay about half full or more and depth stays uniform (`redistribute`; directed test `underfull_leaf_beside_a_full_sibling_is_rebalanced` and a model test with mixed value sizes). **Not done:** a rebalance that moves entries across different parents
- [~] `cow.rs` CoW node updates propagating to root; no in-place overwrite — implemented inside `btree.rs` (path copy) and `store.rs` (deferred frees); no separate `cow.rs` module
- [~] `allocator.rs` extent-based free space manager and free-space tree — in-memory extent allocator with first fit and merge, double-free detection; free-space **tree is not persisted**, it is rebuilt at mount by walking reachable blocks
- [x] Root tree (tree of trees) implementation — `store.rs` `get_tree` / `put_tree` over keys `(tree_id, subvolume)`
- [~] `transaction.rs` begin/commit/abort, sequence numbers, atomic superblock switch — commit is in `store.rs` (flush, superblock write, deferred frees); no explicit `begin`/`abort` API yet
- [~] `intent_log.rs` WAL, commit records, replay, checkpointing — done: `BlockStore::sync` logs node images and a commit record and flushes; mount replays committed transactions built on the current superblock; a full log forces a checkpoint; a damaged header discards the log. Covered by crash tests (synced data survives, torn commit discarded, no double replay). **Deviation (SPEC Appendix B13):** the log is linear, not circular, and does not store `write_ptr`/`commit_ptr`. The log is logged at node-image granularity, so it is not yet a per-operation log
- [x] `inode.rs` inode record codec (128-byte header + inline data, whole-value checksum), inode table, per-subvolume inode-number counter (key 0)
- [x] `directory.rs` in-tree SipHash-2-4 (checked against reference vectors), name rules, hashed directory tree with collision buckets, lookup/add/remove/list
- [x] `volume.rs` subvolume API: `create_root`, `create`, `lookup`, `readdir`, `getattr`, `unlink`, `rmdir`, `sync`, `commit`. Covers duplicate, type, and name errors; empty-directory rule; inode numbers persisting across remount; large directories (200 entries) across splits
- [x] `extent.rs` file-to-block mapping: per-subvolume extent tree keyed `(inode, block)`; `Volume::write` (copy-on-write, read-modify-write for partial blocks) and `Volume::read` (holes read as zeros, stops at EOF); unlink frees data blocks. Tests cover block-boundary I/O, partial overwrite, sparse reads, data surviving sync and remount without being overwritten, and no leaks across rewrite cycles
- [x] Truncate (`Volume::truncate`): shrinking frees the blocks past the new end and zeroes the tail of the partial block; growing makes a hole. Used by FUSE setattr. 6 tests in `tests/truncate.rs`
- [x] Extent coalescing — an extent item covers a run of consecutive blocks. Writes ask the allocator for the block after the previous one, and metadata is placed at the top of free space so the low space stays consecutive (SPEC B36). Tests in `tests/coalesce.rs`: a 20-block write is one item; a rewrite splits and remerges; truncation keeps the head; snapshots and repair handle runs
- [x] Timestamp policy beyond caller-supplied `now` — written down in `docs/ARCHITECTURE.md` (Timestamps), and pinned by `tests/timestamps.rs`: data changes set mtime and ctime, metadata changes set ctime, name changes stamp the parent, and reads never change atime (noatime)
- [~] `mkfs`: format device/image, create empty trees, root directory — `mkfs.rs` `format()` creates the superblock and empty intent log; the root directory is created by `Volume::create_root` (not by `format`); `tpt-filesystem-mkfs` binary (`crates/tpt-filesystem-mkfs`) formats an image with a root directory; refuses to overwrite without `--force`; sizes take K/M/G suffixes. Its randomness is the process hash seed, not an OS CSPRNG (see the `random_array` doc comment)
- [x] Block-size configurability (512 B – 64 KiB) tested — 512 in store tests, 1 KiB to 64 KiB remount in `tests/loopback.rs`
- [x] Tests: `tests/loopback.rs` (file-backed images) — remount at block sizes 1 KiB, 4 KiB and 64 KiB; mixed sync and commit; stable reopen; a full device reports `NoSpace`
- [x] Tests: `tests/crash_recovery.rs` — a device that drops every write after a chosen count is swept across every write point of a six-step workload. Each crash point must mount and match a durable state (the last completed point, or the one in progress). **Limit:** whole-write loss only here; torn writes are covered by `tests/torn_writes.rs`
- [x] Tests: `tests/corruption.rs` — one damaged superblock copy is tolerated; both copies damaged is `NoValidSuperblock`; a damaged root-tree node fails mount; truncated devices fail; every sampled single-byte flip mounts or errors without panicking.
- [ ] Proofs: `proofs/btree.rs` (balance), `proofs/cow.rs` (atomicity), `proofs/checksum.rs` *(not started; tpt-proof is already a dependency, so this is not blocked)*
- [ ] Layer 1 refined types for block indices/sizes/state machine *(not started)*
- [~] Layer 2 contracts — four verification conditions are discharged by z3 and reported as `unsat` (not kernel-checked): allocator split and free merge, the extent acceptance rule, and the first data block (`crates/tpt-filesystem-proofs`). Conformance tests check the real allocator and extent decoder. **Not done:** conditions on the B-tree and checksum code, and an automatic link from a condition to the code (tpt-proof does not translate MIR yet)
- [~] Layer 4 runtime assertions in debug builds — the allocator checks its run invariant (`is_well_formed`, asserted after every mutator in debug builds, with a fixed-seed randomized test). **Not done:** the same for the B-tree and the store
- [~] Bounds-safety review; `#![forbid(unsafe_code)]` where possible, audit remaining `unsafe` — every crate except `tpt-filesystem-fuse` now has `#![forbid(unsafe_code)]`. The FUSE crate keeps the `unsafe` in `mount.rs` (one `mount(2)` FFI call), so it stays at `deny`. **Not done:** the bounds-safety review itself

## Phase 2 – POSIX & FUSE (`tpt-filesystem-posix`, `tpt-filesystem-fuse`)
- [x] `permissions.rs` UID/GID/mode checks — owner, group and other bits on every operation; chmod by owner; chown by root; uid 0 bypass (SPEC B22); supplementary groups, up to 16 (SPEC B25)
- [x] `acl.rs` POSIX access ACLs — stored as `system.posix_acl_access`; named users and groups limited by the mask; chmod keeps the mask in step; validation; freed with the file (SPEC B26). 8 tests in `tests/acl.rs`. Default ACLs are done too (SPEC B27): `set_default_acl`, `get_default_acl`, `clear_default_acl`; new children inherit it, and subdirectories inherit it as their default. 5 tests in `tests/default_acl.rs`. umask is applied by the FUSE layer on create, mkdir and mknod (as the kernel passes it). **Not done:** a umask policy inside the core, and a mode-bit-only inheritance policy beyond copying the default
- [x] `xattr.rs` extended attributes — per-subvolume xattr tree keyed `(inode, name hash)`; `Volume::setxattr`, `getxattr`, `listxattr`, `removexattr`; owner-or-root to write, read bit to read; freed with the inode on unlink, rename replacement, and rmdir (SPEC B24). 7 tests in `tests/xattr.rs`, including a no-leak check and remount. **Limit:** a value must fit in one leaf (about 300 bytes at 1 KiB blocks); no overflow pages yet
- [x] `symlink.rs` and `hardlink.rs` — `Volume::symlink`, `readlink`, `link`; hard-link data freed only with the last name; directories refused for hard links; symlink targets up to 4095 bytes (PATH_MAX - 1); a target too long for the inode is stored as the link's data (`symlink`, `readlink`; `posix.rs`, `posix_permissions.rs`)
- [x] `special.rs` (devices, FIFOs, sockets) — `Volume::mknod` for character and block devices, FIFOs and sockets; device numbers kept inline; device nodes need root; reading or writing a special file is refused (SPEC B28). 6 tests in `tests/special.rs`, plus the `FileType` mapping unit test. **Not done:** device I/O itself (it belongs to the FUSE layer or a kernel module)
- [x] Rename — `Volume::rename` follows POSIX: same-name and same-inode no-ops, replacement with type rules and link/data release, a directory cannot move into its own subtree, nlink moves between parents, permission checks on both directories, and every check runs before any change (SPEC B23). 11 tests in `tests/rename.rs`, including replacement with no leaked blocks and remount
- [x] Nanosecond timestamps (atime/mtime/ctime/btime) — stored and reported in nanoseconds (`inode.rs`, FUSE `attr.rs`, `set_times`); FUSE tests cover explicit nanosecond values
- [~] File attributes (immutable, append-only, no-dump) — `Volume::set_flags` sets them (Linux values, `inode.rs`). Immutable refuses every change, including directory entries, and append-only allows writes only at or past the end. Setting or clearing the protected flags needs root, and the owner may set no-dump. Tests in `tests/attributes.rs`. The FUSE driver answers `FS_IOC_GETFLAGS` and `FS_IOC_SETFLAGS` (`lsattr` and `chattr`, 4- and 8-byte forms), so the flags work from a mount. The kernel path is verified: `scripts/fuse-smoke.sh` runs `chattr +i` and a refused write on a real mount (see the FUSE driver item). A refusal caused by a flag is `Error::NotPermitted`, which the driver sends as `EPERM`, as Linux does. `tpt-fs IMAGE attr show|set INODE` sets them on an image, by inode number. **Not done:** naming files by path in that command
- [~] Sparse files; inline data for small files — sparse files are done: holes take no blocks, and `Volume::seek_data` / `seek_hole` find data and holes (`tests/seek.rs`). The FUSE driver answers `FUSE_LSEEK` for `SEEK_DATA` and `SEEK_HOLE`, checked on a real mount by `scripts/fuse-smoke.sh`. **Not done:** inline data for small files (a format change)
- [x] Hash-based directory indexing — directories are a SipHash-keyed B-tree with collision buckets (SPEC B2, B3); no htree
- [~] FUSE driver (`crates/tpt-filesystem-fuse`) — speaks the kernel FUSE protocol (ABI 7.31) directly, with no third-party crates (SPEC B29). Done: the protocol codec (`protocol`), a dispatcher over `Volume` (`server`) covering lookup, getattr, setattr (chmod, chown), readlink, symlink, mknod, mkdir, create, unlink, rmdir, rename, link, open, read, write, flush, release, fsync, opendir, readdir, releasedir, statfs, xattrs, access, init, destroy. Verified: 22 tests on Windows (protocol offsets, round trips through an in-memory volume, errors, permissions); type-checks and clippy-clean for `aarch64-unknown-linux-gnu`. **Verified on Linux:** `scripts/fuse-smoke.sh` mounts a fresh image on a real kernel (WSL2 Ubuntu, kernel 6.18, run as root) and passes 16 checks through the shell and python: files, links, chmod, xattrs, `chattr +i`, `SEEK_DATA`/`SEEK_HOLE`, a 1 MiB file, readdir, fsync, statfs, rm -r. It then unmounts and scrubs and checks the image. The same script runs in the `fuse-linux` CI job (`.github/workflows/ci.yml`), which has not run on GitHub yet. Permissions: the mount always uses `default_permissions`, so the kernel checks mode bits on path walks and opens, and `--allow-other` (opt-in) lets other users in. The driver checks again on each operation, with ACLs. Bugs found by the smoke test and pjdfstest, all fixed: the errno for a refused chmod, chown and utimes is now EPERM, as on Linux; names over 255 bytes give ENAMETOOLONG; the sticky bit is enforced; a non-root owner may chgrp to its own groups; setuid and setgid are cleared as Linux does; UTIME_NOW works for the owner or a writer; `ftruncate` on an open handle skips the mode check. Earlier, the smoke test found: Bugs the first runs found and that are fixed: the getxattr size reply was 16 bytes instead of 8 (the kernel answers `EIO`); the flag ioctls must honour the kernel's 4-byte buffer under an 8-byte command; `lsattr` and `chattr` need `FS_IOC_FSGETXATTR` and `FS_IOC_FSSETXATTR` (28-byte `fsxattr`). **Gaps:** `..` lists the directory itself (directories store no parent pointer, a format decision); writes capped at 128 KiB; no `fusermount` helper, so mounting needs root; a file unlinked while open is kept only in memory, so a crash before its last close leaves an orphan that fsck reports (and `--repair` links into `lost+found`); rename over an open file still frees it at once.
- [x] setattr stores access and modification times (`utimensat`, `Volume::set_times`, owner or root only; FUSE tests cover explicit times and nanoseconds)
- [~] Mount options, unmount handling, `fsync` → intent log — `fsync` and release call `Volume::sync`, which logs the dirty nodes and a commit record to the intent log (`store.rs` `sync`). Unmount syncs (`DESTROY`), and the smoke test unmounts and checks the image afterwards. **Not done:** mount options (none are parsed yet)
- [x] POSIX conformance suite (pjdfstest) on Linux — `scripts/pjdfstest.sh` fetches pjdfstest at a pinned commit (`85a8aea`, GPL-2.0, not shipped), builds it, runs all 238 files (8798 tests) against a FUSE mount started with `--allow-other`, then unmounts and checks the image. It passes on WSL2 Ubuntu (kernel 6.18, run as root). The `pjdfstest` CI job runs the same script on `ubuntu-latest`, which has not run on GitHub yet. **Not done:** fstest and xfstests
- [ ] Real-workload testing (build a kernel, git, database, VM images)
- [~] Tests: `tests/concurrent.rs` — `SharedVolume` (in `shared.rs`) serializes operations from several threads; a threaded test creates, writes, reads and removes files and checks the result. **Not done:** actual parallelism (the store has one writer)
- [ ] Fine-grained per-node locking + lock hierarchy
- [ ] Deadlock prevention (ordering, timeouts, detection)
- [ ] Snapshot-isolation transactions
- [ ] Proofs: `proofs/transaction.rs` (isolation) *(blocked: needs tpt-proof)*

## Phase 3 – Data integrity (`tpt-filesystem-scrub`, `tpt-filesystem-fsck`)
- [x] Per-block data checksums via checksum tree — CRC32C per physical block, recorded on every data write, verified on every read, removed when the block is freed (SPEC Appendix B19). Crash sweep and corruption tests cover it: a flipped data byte now fails the read with `ChecksumMismatch`. SHA-256 values are also supported (SPEC Appendix B21). `Volume::open_verified` mounts the default subvolume and scrubs every checksum before returning, with the report (tests in `tests/subvolume_admin.rs`). **Not done:** the mount command does not yet call it; `Volume::read` surfaces the error but does not repair
- [~] Read-only snapshots — done as copies (SPEC B30): `Volume::snapshot(name)` copies the subvolume's inode, directory, xattr, and extent trees and every data block; `Volume::open_subvolume` mounts one read-only, and the store refuses writes (`ReadOnly`). `Volume::subvolumes` lists them. 6 tests in `tests/snapshot.rs`. **Not done:** instant, shared snapshots, which need reference counts (SPEC B31)
- [x] Read-write snapshots — `Volume::copy_subvolume(name, false)` makes a writable copy (a copy, not shared, like B30); `open_subvolume` mounts it writable. Tests in `tests/subvolume_admin.rs`
- [~] Block reference counting and snapshot deletion — the counts exist as a verified walk (`refcount::count_references`, `Volume::reference_counts`, SPEC B33). The invariant holds today (every live block referenced once) and is tested. Blocks are released at each checkpoint by diffing reachable sets (SPEC B34), so replaced nodes and same-transaction churn no longer leak; tested in `store.rs` and `tests/refcount.rs`. **Not done:** live maintenance of counts, which shared snapshots need (SPEC B31); snapshot deletion (copies can be unlinked, but there is no delete-subvolume yet)
- [~] Snapshot space accounting + `snapshot list` — `Volume::subvolume_usage(id)` counts a subvolume's tree nodes and data blocks (blocks are not shared, so they add up). **Not done:** a `snapshot list` command and shared-space accounting, which needs B31
- [~] `subvolume.rs` — records, list, open by id, create-by-snapshot, writable copies, and delete are done (SPEC B30). Delete removes the record and trees, frees their checksums, and lets the next commit release the blocks (`Volume::delete_subvolume`, tests in `tests/subvolume_admin.rs`). **Not done:** a separate mount per subvolume in the FUSE driver, and the `tpt-fs` management CLI
- [~] `tpt-filesystem-scrub` tool — done: `scrub::scrub` walks every reachable tree node and reads every mapped data block through its checksum, collecting all failures; `Volume::scrub` exposes it; the `crates/tpt-filesystem-scrub` command exits 0/2/1 and prints each damaged block. Tests: clean image, damaged data reported with the scrub continuing, CLI exit codes. **Not done:** the background daemon and I/O priority; scrub status is not yet written to the superblock; metadata corruption that appears after mount is not tested (the test device cannot change under a mounted volume)
- [~] Self-healing from snapshots — done for data (SPEC B32): `Volume::repair_from_snapshots` rewrites a damaged block from the first snapshot copy that verifies, and reports blocks with no good copy. 4 tests in `tests/repair.rs`, including damage in both copies. `tpt-fs IMAGE repair-data` runs it from the command line (`tests/cli.rs`). `tpt-filesystem-scrub --repair` does the same from the scrub command (`crates/tpt-filesystem-scrub/tests/cli.rs`). **Not done:** mirror redundancy (no multi-device support yet), metadata repair, a record of data repairs in the image or a log file
- [~] `tpt-filesystem-fsck`: checker done as `fsck.rs` in core (`Volume::fsck`) and the `crates/tpt-filesystem-fsck` command (exit 0/2/1). Checks: root present, inodes decode, every entry names an inode, orphans, link counts (directories 2 + subdirectories), block counts, extent blocks in use and mapped once, checksums present and not stale, every block referenced once, and block accounting. 7 library tests in `tests/fsck.rs` (damage made through the store) and 3 CLI tests. Superblock A/B copies are checked and `--repair` rewrites a damaged copy (`tests/fsck.rs`). **Not done:** the intent log in the checker
- [~] fsck repair — `fsck::repair` (`Volume::fsck_repair`, `tpt-filesystem-fsck --repair`) removes dangling entries, links orphans into `lost+found` as `inode-<n>`, corrects link and block counts, removes stale checksums, and fixes quota counters. It checkpoints and checks again (SPEC B42). Tests in `tests/fsck_repair.rs` and the CLI. **Not done:** rebuilding trees, rebuilding the free-space map, and repairing corrupt inodes or extents (reported, not fixed)
- [x] fsck read-only default — without `--repair` the command changes nothing, except that `open` replays a pending intent log, which does write (same as scrub)
- [x] Repair log — `tpt-filesystem-fsck --repair --log FILE` appends a dated line per repaired problem and a summary line per pass (`tests/cli.rs`). **Not done:** a record inside the image itself, and a log for the library's `Volume::repair_from_snapshots`
- [x] Intent log corruption handling — a damaged log header is discarded at mount, a damaged commit record discards its transaction, and no damaged log fails the mount (tests in `store.rs` and `tests/corruption.rs`)

## Phase 4 – Performance (`tpt-filesystem-bench`)
- [ ] `compression.rs` LZ4 and Zstd; per-file / per-subvolume / per-block — **deferred** (SPEC B38). Compressing one block inside its own physical block saves no space here, because each logical block takes one physical block. A useful version needs sub-block packing or run compression, which is a design step of its own. `lz4_flex` 0.14 (MIT, no dependencies with default features off) is the chosen crate; zstd is deferred until its C library is reviewed
- [~] `cache.rs` block cache with LRU eviction — done: caches node and data blocks by number, 4096 blocks by default (`BlockStore::set_cache_capacity`, `cache_stats`); every store write drops the cached copy first (test: repeated reads hit, a rewrite is seen). The default is now 256 MiB, sized by block size (`cache::default_capacity`). **Not done:** the cache is not yet tuned or measured against a workload
- [~] Extent cache — `extent::lookup` results are cached by (subvolume, inode, block), misses included, in `extent::LookupCache`. A subvolume's entries are dropped whenever its extent tree is written (`BlockStore::put_tree`), so no cached answer outlives its tree. When the cache holds 4096 entries, the least recently used one is evicted (LRU, `extent::LookupCache`, unit test). Tests in `tests/extent_cache.rs` check hits on a repeated read, and no stale data after a rewrite, a truncate, or a remount. `tpt-filesystem-bench` reports both caches' hit rates. On its sequential workload the extent cache has no hits, because each block is looked up once per pass, and writes clear it. It only helps repeated lookups. **Not done:** the 64-entries-per-inode layout in the spec, and a workload where it pays off
- [ ] Page cache coherency and invalidation on commit
- [ ] Read-ahead and B-Tree sibling prefetch
- [ ] Delayed allocation
- [ ] Write coalescing
- [ ] Flash/NVMe tuning: erase-block alignment, TRIM, write-amplification measurement
- [~] `tpt-filesystem-bench` suite — `crates/tpt-filesystem-bench` times sequential write and read, small-file create and read on a scratch image (smoke test in quick mode). **Not done:** baselines against ext4, Btrfs and ZFS (they need those systems on the same host)
- [ ] Performance regression tracking in CI

## Phase 5 – Advanced features (`tpt-filesystem-manage`)
- [ ] Multi-device pooling: linear, striped, mirrored, RAID-like
- [ ] Device add/remove/replace/list; failure handling
- [~] Quota tree; subvolume quotas — done: a quota record per subvolume in the quota tree, limiting data blocks and inodes, enforced when blocks and inodes are added and released when they are removed. Turning a quota on counts current usage. Only root sets quotas. `fsck` checks the counters, and repair fixes them (SPEC B37). Tests in `tests/quota.rs`. **Not done:** quota for tree nodes. User and group quotas are in the next item
- [~] User and group quotas — done: `Volume::set_owner_quota`, `owner_quota`, `clear_owner_quota` (`quota::Owner`). A limit applies to the blocks and inodes that files owned by one user or group hold within one subvolume. Charges follow the owner recorded in each inode: block writes, truncation, removal, creation (the creator is the owner), and chown, which moves usage to the new owners and is refused if they have no room. Setting a quota counts existing usage. Deleting a subvolume removes its owner quotas. `tpt-fs quota owner show/set/clear user|group ID`. Tests in `tests/owner_quota.rs`. `fsck` checks the owner-quota counters, and `--repair` fixes them (`tests/fsck_owner_quota.rs`). **Not done:** owner quotas are per subvolume, not per image
- [~] `tpt-fs quota show/set/clear/enable/report` — done in `crates/tpt-fs`. `enable` turns counting on with no limits, `report` lists every subvolume and owner quota (`Volume::quota_report`), and `show` answers "query". `show`, `report` and `owner show` take `--json` (`tests/cli.rs`).
- [x] Send/receive (full + incremental) — `send.rs`, `tpt-fs send` and `receive`. Path-based stream: a full stream rebuilds a subvolume, and an incremental stream applies changes to a base snapshot with the same manifest digest. Receive checks the digest of the rebuilt tree and deletes a partial subvolume on failure. Tests in `tests/send_receive.rs`. **Not done:** streams that keep hard links and inode numbers (a block-level format)
- [~] Online grow; offline shrink — grow is done (`Volume::grow`, `tpt-fs IMAGE grow SIZE`): the device must be large enough, the new blocks are free after a commit, and the new space takes data (tests in `tests/grow.rs`). **Not done:** shrink
- [ ] Reflinks (shared extents)
- [x] Defrag tool — `Volume::defragment` moves each regular file split into several runs into one consecutive run of free blocks, when a free run that long exists, then checkpoints. Contents, sizes, holes and inodes are unchanged; a file with no room is left alone. `tpt-fs IMAGE defrag` prints the counts. Tests in `tests/defrag.rs`. **Not done:** scheduled or online defragmentation (the CLI needs an unmounted image), and moving a split file that has no free run as long as itself
- [~] `tpt-fs` management CLI unification (snapshot/subvolume/device/quota) — `crates/tpt-fs` covers subvolume list, snapshot, delete and usage, quota show, set and clear, and grow. **Not done:** device commands (no multi-device yet), and `fsck` and `scrub` are still separate commands
- [x] JSON output for tooling — `tpt-fs` writes JSON with `--json` for subvolume list and usage, quota show and report, and quota owner show (`tests/cli.rs`)

## Phase 6 – Linux kernel module (separate repo `tpt-filesystem-linux`, GPLv2)
- [ ] Create repository; GPLv2 license; clear notice that the core is MIT OR Apache-2.0 *(publishing)*
- [ ] Stable C-compatible FFI boundary in core (no kernel knowledge)
- [ ] VFS operations (read_inode, write_inode, lookup, create, mkdir, unlink, rmdir, rename, read, write, fsync, statfs)
- [ ] Page cache: readpage(s), writepage(s)
- [ ] ioctls (snapshot, subvolume, scrub, defrag, compress)
- [ ] Performance optimization
- [ ] Stress testing (xfstests)

## Phase 7 – Production hardening
- [~] Fuzzing (on-disk parsers, B-Tree, intent log) — a seeded randomized model test (`tests/model.rs`) runs 12 seeds of 800 operations against a model, checking contents, the consistency checker, and remounts after every checkpoint. `tests/robustness.rs` feeds random streams to receive, and randomly damaged images to mount, scrub and fsck, and requires errors rather than panics. **Not done:** coverage-guided fuzzing (cargo-fuzz) of the parsers, which needs a host where libFuzzer runs
- [~] Fault injection — done: power loss at every write point (`crash_recovery.rs`); I/O errors, with one failed write at every point and one failed read at every point during mount (`tests/io_faults.rs`). Torn writes: `tests/torn_writes.rs` tears every write point, and the image must mount, scrub clean and pass fsck. A device that dies at any write, and fails every later write, is covered too (`io_faults.rs`). **Not done:** failures under concurrent access, since the store has one writer
- [ ] Long-running stability tests
- [~] Documentation: user guide (`docs/USER_GUIDE.md`), admin guide (`docs/ADMIN_GUIDE.md`: checks, recovery after crashes and I/O errors, quotas, backup) and architecture (`docs/ARCHITECTURE.md`: layers, on-disk structure, commit model, failure behaviour) are done. Man pages for the five commands are in `docs/man/`. They have not been rendered or installed, since this machine has no `man` tool. **Not done:** installing them, and generating them from the usage text
- [~] Clear error messages and helpful CLI output — `tpt-fs` snapshot, send, receive and defrag name the subvolume or image in their errors (`tests/cli.rs`). The library's messages for an existing name, no space and quota are now full sentences. **Not done:** the other commands, and the rest of the library's short messages

## Success criteria (SPEC.md section 20)
- [ ] Feature parity with ext4/Btrfs/ZFS for common workloads
- [ ] Crash safety proven via tpt-proof
- [ ] Dual-licensed with no GPL/CDDL dependencies (CI-enforced)
- [ ] Matches or beats ext4 on common workloads
- [ ] Passes extensive fuzzing and stress tests
- [ ] Usable docs and tools
- [ ] Real-world deployments
