# Contributing to tpt-filesystem

Thanks for your interest in contributing.

## Licensing of contributions

This project is dual-licensed under `MIT OR Apache-2.0`. By submitting a contribution you agree that it is licensed under the same terms (inbound = outbound), with no additional terms.

## Developer Certificate of Origin

Each commit must be signed off, certifying the [Developer Certificate of Origin](https://developercertificate.org/):

```bash
git commit -s -m "Describe the change"
```

## Dependencies

Every new dependency must be MIT-electable (MIT, or a dual license that includes MIT). Before adding one:

1. Check the crate's SPDX license expression.
2. Run `cargo deny check licenses`.
3. Add it to [DEPENDENCIES.md](DEPENDENCIES.md) with its SPDX expression and the elected license.

Apache-2.0-only, GPL, AGPL, and CDDL dependencies are not accepted.

## Source file headers

Every source file starts with:

```rust
// SPDX-License-Identifier: MIT OR Apache-2.0
```

## Before submitting

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check licenses
```

Changes to on-disk format or invariants must update [SPEC.md](SPEC.md) and its Appendix A in the same change.
