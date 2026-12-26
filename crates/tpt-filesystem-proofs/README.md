# tpt-filesystem-proofs

Verification conditions for tpt-filesystem, written for [tpt-proof](https://github.com/tpt-solutions/tpt-proof)
and checked by the Z3 solver. This crate is part of the formal verification layer (SPEC.md,
Section 14, Phase 1 Layer 2).

> **Status:** early. Four conditions exist. They are hand-written from the source, and nothing
> links them to the code automatically.

## What a condition is

Each function in `src/lib.rs` returns a verification condition (`Vc`): integer arithmetic that
states a property the filesystem relies on. The conditions are discharged through
`tpt_proof_contract::check`, which runs Z3.

| Function | Property |
| --- | --- |
| `alloc_split` | Taking `count` blocks from a run of `len` leaves `len - count` blocks. |
| `free_merge` | Freeing a run merges it with its neighbours without losing blocks. |
| `accepted_extent_in_data_area` | An accepted extent lies in the data area of the device. |
| `first_data_block_covers_superblock` | The first data block starts after the superblock copies. |

`all()` returns every condition, and the tests run each one.

## What the results mean

A solver answer of `unsat` means Z3 agrees the goal follows from the assumptions. The kernel
has not checked a certificate for it yet, so the result is reported as `SolverUnsat`, not as
verified.

The conformance tests in `tests/conformance.rs` check the real Rust code against the same
rules on concrete inputs. Nothing links a condition to the code automatically, because
tpt-proof does not translate MIR yet (its SPEC section 5). The two are kept in step by review.

## Running

The solver tests need `z3` on the path, or `TPT_Z3` set to its location. A missing solver
fails the test. It is never skipped.

```bash
# Ubuntu and Debian: sudo apt-get install z3
cargo test -p tpt-filesystem-proofs
```

Test files:

- `tests/z3.rs` runs Z3 on every condition, and checks that a false condition is refuted, so
  the solver is really checking.
- `tests/kernel.rs` runs a kernel-checked identity proof with no axioms.
- `tests/conformance.rs` checks the implementation against the same rules.

The CI job `proofs` installs z3 and runs this crate. The main build matrix excludes it.

## Dependencies

tpt-proof is a work-in-progress git dependency, pinned to one commit in `Cargo.toml`. Only the
`tpt-proof-kernel` and `tpt-proof-contract` crates are used. They have no dependencies, so the
MIT-only licence policy holds. The `tpt-proof` facade is not used, because it pulls in
proc macros that depend on `syn` and `unicode-ident` (AND Unicode-3.0), which `deny.toml`
rejects. Bump the pin deliberately, and re-run these proofs when you do.

## Limits

- Only four conditions exist. The B-tree balance, copy-on-write atomicity and checksum
  proofs are not started (see [TODO.md](../../TODO.md)).
- The conditions describe integer arithmetic about the allocator and layout. They do not prove
  the Rust code itself.

## Minimum supported Rust version

1.88, set by `rust-version` in the workspace `Cargo.toml`.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](../../LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](../../LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option. See the [changelog](CHANGELOG.md) for what has changed.
