# Dependency License Audit

Every dependency, direct or transitive, must be MIT-electable. The project elects MIT for any dual-licensed crate. Enforced by `cargo deny check licenses` (see [deny.toml](deny.toml)) in CI.

## Current dependencies

| Crate | Version | SPDX (from crate metadata) | Elected | Used by | Feature |
|---|---|---|---|---|---|
| sha2 | 0.10.9 | MIT OR Apache-2.0 | MIT | tpt-filesystem-core | `sha256` (default on) |
| digest | 0.10.7 | MIT OR Apache-2.0 | MIT | sha2 | `sha256` |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | MIT | digest | `sha256` |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | MIT | digest | `sha256` |
| generic-array | 0.14.7 | MIT | MIT | crypto-common | `sha256` |
| typenum | 1.20.1 | MIT OR Apache-2.0 | MIT | crypto-common | `sha256` |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | MIT | sha2 (cpufeatures, block-buffer) | `sha256` |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | MIT | sha2 | `sha256` |
| libc | 0.2.191 | MIT OR Apache-2.0 | MIT | cpufeatures (Unix targets) | `sha256` |
| version_check | 0.9.5 | MIT/Apache-2.0 | MIT | build script of typenum/generic-array chain | build-time |
| tpt-proof-kernel | 0.0.1 (git, rev `7476fbf`) | MIT OR Apache-2.0 | MIT | tpt-filesystem-proofs | proofs crate only |
| tpt-proof-contract | 0.0.1 (git, rev `7476fbf`) | MIT OR Apache-2.0 | MIT | tpt-filesystem-proofs | proofs crate only |

Each crate ships its MIT license text (`LICENSE-MIT`, or `LICENSE` for `generic-array`, which is MIT). The `MIT/Apache-2.0` form of `version_check` is the same dual option.

## Planned dependencies (SPEC.md section 17)

These were checked against crate metadata (`cargo metadata`, scratch project, latest versions at the audit date 2026-11-26). The Verified column gives the version and SPDX found. Move a row to the table above before adding the crate to the workspace. `zstd` does not match the expected MIT.

| Crate | Expected SPDX | Use | Verified |
|---|---|---|---|
| bitflags | MIT OR Apache-2.0 | Bit flag types | [x] 2.13.2 `MIT OR Apache-2.0` |
| log | MIT OR Apache-2.0 | Logging facade | [x] 0.4.35 `MIT OR Apache-2.0` |
| spin | MIT | Synchronization (no_std) | [x] 0.12.3 `MIT` |
| fuser | MIT | FUSE library | [ ] |
| clap | MIT OR Apache-2.0 | CLI parsing | [x] 4.6.10 `MIT OR Apache-2.0` |
| serde | MIT OR Apache-2.0 | Serialization | [x] 1.0.229 `MIT OR Apache-2.0` |
| serde_json | MIT OR Apache-2.0 | JSON output | [x] 1.0.154 `MIT OR Apache-2.0` |
| uuid | Apache-2.0 OR MIT | UUIDs | [x] 1.29.3 `Apache-2.0 OR MIT` |
| chrono | MIT OR Apache-2.0 | Timestamps | [x] 0.4.45 `MIT OR Apache-2.0` |
| crc32c | Apache-2.0 OR MIT | CRC32C checksums (CRC-32C is implemented in-tree; not needed) | [x] 0.6.9 `MIT OR Apache-2.0` |
| lz4_flex | MIT | LZ4 compression | [x] 0.14.2 `MIT` |
| zstd | MIT (bundled libzstd: BSD) | Zstd compression | [ ] **Not MIT.** 0.14.5 is `BSD-3-Clause`; zstd-sys 2.2.0 is `BSD-3-Clause AND BSD-2-Clause`. **Decision (2026-12-27): not used.** It stays out of the workspace |
| rayon | MIT OR Apache-2.0 | Parallelism | [x] 1.12.0 `MIT OR Apache-2.0` |
| tempfile | MIT OR Apache-2.0 | Test fixtures | [x] 3.27.0 `MIT OR Apache-2.0` |

Removed from the plan: `zerocopy` and `bytemuck` (SPEC Appendix B8), and `sha2` (now current).

## FUSE driver: no third-party crates

`tpt-filesystem-fuse` speaks the kernel's FUSE protocol directly (ABI 7.31) and does not use a FUSE library. An earlier draft used `fuser`, which pulled in `unicode-ident` under `(MIT OR Apache-2.0) AND Unicode-3.0`. That license is not MIT-electable. The project decided to keep the MIT-only policy and drop `fuser`, so the crate now has no third-party dependencies, and the license gate passes.

## Dev-only fuzzing harness (outside the workspace)

`fuzz/` is a separate Cargo workspace. It is excluded from the root workspace, and it has its own lockfile. It depends on `libfuzzer-sys` 0.4.13, whose SPDX expression from crate metadata is `(MIT OR Apache-2.0) AND NCSA`. NCSA is not MIT-electable, so the MIT-only gate would reject it.

Decision (2026-12-27): the harness may use it, on these conditions:
- it stays a dev-only harness: no shipped crate depends on `fuzz/`, and it is not a workspace member;
- `cargo deny` does not scan `fuzz/`, so no `deny.toml` exception is needed, and none is added;
- the harness is run with nightly and clang (see `fuzz/Cargo.toml`).

## Excluded

- `blake3`: CC0-1.0 OR Apache-2.0. No MIT option, so it is not MIT-electable. Replaced by SHA-256 (see SPEC.md Appendix A, change 2).

## Audit log

| Date | Action | By |
|---|---|---|
| 2026-11-01 | Initial audit file created; no dependencies yet | TPT Solutions |
| 2026-11-01 | Added `sha2` 0.10.9 (optional, `sha256` feature) and its transitive tree. Verified SPDX from `cargo metadata`, checked each crate's license file, `cargo deny check licenses` passes | TPT Solutions |
| 2026-11-01 | Added tpt-proof as a git dependency, pinned to commit `7476fbf` at https://github.com/tpt-solutions/tpt-proof (work in progress). Only `tpt-proof-kernel` and `tpt-proof-contract` are used; both have no dependencies. The `tpt-proof` facade is not used because it pulls in `syn` and `unicode-ident` (AND Unicode-3.0), which the MIT-only policy rejects. `deny.toml` allows this one git source. Verified by `cargo deny check` | TPT Solutions |
| 2026-12-27 | zstd: decided not to use it (BSD-3-Clause is not MIT-electable). Compression, when designed, starts from `lz4_flex` | TPT Solutions |
| 2026-12-27 | Added the dev-only fuzzing harness in `fuzz/` (libfuzzer-sys 0.4.13, `(MIT OR Apache-2.0) AND NCSA`), as a separate workspace outside the MIT-only gate | TPT Solutions |
| 2026-11-26 | Verified the planned SPDX strings in SPEC.md section 17 against crate metadata. All match except `zstd`, which is `BSD-3-Clause` (not MIT) | TPT Solutions |
| 2026-11-01 | Considered `lz4_flex` 0.14.0 (MIT, no dependencies with default features off) for compression. Not added: compression is deferred (SPEC B38). Recorded so the choice is not lost | TPT Solutions |
