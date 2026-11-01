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

Each crate ships its MIT license text (`LICENSE-MIT`, or `LICENSE` for `generic-array`, which is MIT). The `MIT/Apache-2.0` form of `version_check` is the same dual option.

## Planned dependencies (SPEC.md section 17)

These are **expected** SPDX values and have **not yet been verified** against crate metadata. Verify each one before adding it, then move it to the table above.

| Crate | Expected SPDX | Use | Verified |
|---|---|---|---|
| bitflags | MIT OR Apache-2.0 | Bit flag types | [ ] |
| log | MIT OR Apache-2.0 | Logging facade | [ ] |
| spin | MIT | Synchronization (no_std) | [ ] |
| fuser | MIT | FUSE library | [ ] |
| clap | MIT OR Apache-2.0 | CLI parsing | [ ] |
| serde | MIT OR Apache-2.0 | Serialization | [ ] |
| serde_json | MIT OR Apache-2.0 | JSON output | [ ] |
| uuid | Apache-2.0 OR MIT | UUIDs | [ ] |
| chrono | MIT OR Apache-2.0 | Timestamps | [ ] |
| crc32c | Apache-2.0 OR MIT | CRC32C checksums (CRC-32C is implemented in-tree; not needed) | [ ] |
| lz4_flex | MIT | LZ4 compression | [ ] |
| zstd | MIT (bundled libzstd: BSD) | Zstd compression | [ ] |
| rayon | MIT OR Apache-2.0 | Parallelism | [ ] |
| tempfile | MIT OR Apache-2.0 | Test fixtures | [ ] |

Removed from the plan: `zerocopy` and `bytemuck` (SPEC Appendix B8), and `sha2` (now current).

## FUSE driver: no third-party crates

`tpt-filesystem-fuse` speaks the kernel's FUSE protocol directly (ABI 7.31) and does not use a FUSE library. An earlier draft used `fuser`, which pulled in `unicode-ident` under `(MIT OR Apache-2.0) AND Unicode-3.0`. That license is not MIT-electable. The project decided to keep the MIT-only policy and drop `fuser`, so the crate now has no third-party dependencies, and the license gate passes.

## Excluded

- `blake3`: CC0-1.0 OR Apache-2.0. No MIT option, so it is not MIT-electable. Replaced by SHA-256 (see SPEC.md Appendix A, change 2).

## Audit log

| Date | Action | By |
|---|---|---|
| 2026-11-01 | Initial audit file created; no dependencies yet | TPT Solutions |
| 2026-11-01 | Added `sha2` 0.10.9 (optional, `sha256` feature) and its transitive tree. Verified SPDX from `cargo metadata`, checked each crate's license file, `cargo deny check licenses` passes | TPT Solutions |
| 2026-11-01 | Added tpt-proof as a git dependency, pinned to commit `7476fbf` at https://github.com/tpt-solutions/tpt-proof (work in progress). Only `tpt-proof-kernel` and `tpt-proof-contract` are used; both have no dependencies. The `tpt-proof` facade is not used because it pulls in `syn` and `unicode-ident` (AND Unicode-3.0), which the MIT-only policy rejects. `deny.toml` allows this one git source. Verified by `cargo deny check` | TPT Solutions |
| 2026-11-01 | Considered `lz4_flex` 0.14.0 (MIT, no dependencies with default features off) for compression. Not added: compression is deferred (SPEC B38). Recorded so the choice is not lost | TPT Solutions |
