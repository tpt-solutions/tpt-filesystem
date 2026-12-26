# Changelog

All notable changes to `tpt-filesystem-proofs` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/) once it is released.

No release has been tagged yet. The workspace version is 0.1.0.

## [Unreleased]

### Added

- Verification conditions `alloc_split`, `free_merge`, `accepted_extent_in_data_area`, and
  `first_data_block_covers_superblock`, and `all()` to list them.
- Z3 tests in `tests/z3.rs`. A deliberately false condition must be refuted, so the solver is
  known to be checking.
- A kernel-checked identity proof with no axioms in `tests/kernel.rs`.
- Conformance tests in `tests/conformance.rs` that check the implementation against the same
  rules on concrete inputs.
- Pinned git dependency on the `tpt-proof-kernel` and `tpt-proof-contract` crates (commit
  `7476fbf`). The `tpt-proof` facade is not used, because of its licence.
