# Success criteria: measurable definitions

Status: **draft for owner review.** The thresholds below are proposals. They are not decided, and
none of the performance numbers has been measured against ext4 yet. This file replaces the open-ended
targets in SPEC.md section 20. Each criterion names the check that decides it, the current evidence,
and the gap.

Evidence cited below is from `master` at commit 1276471, and from CI run 52002259380 (commit
1684a21), where all nine jobs passed.

## 1. Feature parity for common workloads

**Check:** the POSIX conformance suite, run through the kernel FUSE mount on Linux, and the named
feature list below.

**Evidence:** pjdfstest passes all 238 files (8,798 tests) on WSL2 kernel 6.18, and the `pjdfstest`
CI job. In-repo checks (`scripts/posix-checks.sh`, 27 checks) pass on the same kernel.

**Proposed threshold:** every pjdfstest file passes on every CI run. Every feature in the table is
either supported or listed as a named gap.

| Feature | Status |
|---|---|
| files, directories, symlinks, hard links, rename, truncate, sparse files | supported |
| permissions, POSIX ACLs, xattrs | supported (xattr values are limited to one leaf, about 300 bytes at 1 KiB blocks) |
| timestamps (nanoseconds), file attribute flags | supported |
| `..` in directory listings | gap: directories store no parent pointer (format v2) |
| inline data for small files | gap (format v2) |
| reflinks, shrink, multi-device | gap, out of scope (see TODO.md decisions) |
| snapshots, subvolumes, quotas, send/receive | supported (snapshots are copies, not shared) |

## 2. Crash safety

**Check:** crash and fault tests in CI: power loss at every write point, torn writes, and I/O
errors at every point (`tests/crash_recovery.rs`, `tests/torn_writes.rs`, `tests/io_faults.rs`),
plus the z3 verification conditions (`tpt-filesystem-proofs`).

**Evidence:** all of these pass in CI. The proofs cover three conditions: B-tree node fit, the
superblock copy rule, and CRC chunking. z3 reports them `unsat`. They are not kernel-checked.

**Proposed threshold:** the crash tests pass on every run. The claim is limited to what the tests
and the listed conditions show. The original wording, "mathematical guarantees via tpt-proof", is
not claimed until tpt-proof checks the conditions in its kernel, and that needs the transaction
proof, which is blocked on tpt-proof.

## 3. Licence

**Check:** `cargo deny check licenses advisories bans sources` in CI, with the exception recorded
in DEPENDENCIES.md for the dev-only fuzz harness.

**Evidence:** passes on `master`. Every crate in the main workspace is MIT-electable.

**Proposed threshold:** met. It stays met on every run.

## 4. Performance on common workloads

**Check:** a named workload list, each run on the same host against ext4 mounted on the same
machine:

| Workload | Tool in this repo |
|---|---|
| sequential write and read | `tpt-filesystem-bench` |
| small-file create and read | `tpt-filesystem-bench` |
| git clone, history read, gc | `scripts/fuse-git.sh` |
| 2000 SQLite transactions, with a crash and remount | `scripts/fuse-sqlite.sh` |
| a kernel source tree copy | not yet scripted |

**Evidence:** the bench runs on CI and is compared with `docs/perf-baseline.txt` at 50% tolerance.
That file does not exist yet, so nothing is compared. There is no ext4 comparison.

**Proposed threshold:** each workload within 2× of ext4 on the same host, to start. Parity, which
the original wording asked for, is the later target. Once the baseline is recorded, each CI run
must stay within the tolerance.

## 5. Fuzzing and long-running stress

**Check:** the fuzz harness in `fuzz/`, run weekly (`.github/workflows/fuzz.yml`), and the churn
test in `tests/stability.rs`, run weekly for 30 minutes.

**Evidence:** the three fuzz targets ran 150 seconds each with no crash. The first run found a
receive hang, fixed in b5acca3. The churn test passed for 300 seconds locally, and its first
scheduled run has not happened yet.

**Proposed threshold:** before a release, each fuzz target runs for one CPU-hour with no crash,
timeout or sanitizer report, and the churn test runs for two hours with no failure.

## 6. Usability

**Check:** the documents and tools exist, and each command's usage and man page match its
behaviour.

**Evidence:** the user guide, admin guide and architecture document exist. Man pages exist for the
five commands in `docs/man/`. They have not been rendered or installed. Tests check the CLI exit
codes and the error messages for snapshot, send, receive and defrag.

**Proposed threshold:** every command's man page is checked against its usage text in CI, and the
man pages are installed by the packaging step. Clear messages cover every command, not only the
four named ones.

## 7. Real-world deployments

**Check:** none in this repository. Deployments are outside the code, so this criterion is not
measured here.

**Proposed change:** remove it from the code's success criteria and track it as a project goal.

---

Thresholds marked "proposed" need owner confirmation before CI enforces them.
