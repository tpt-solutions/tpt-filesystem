// SPDX-License-Identifier: MIT OR Apache-2.0
//! Verification conditions for tpt-filesystem, built on tpt-proof (SPEC.md Phase 1, Layer 2).
//!
//! Each function here returns a verification condition: integer arithmetic that states a
//! property the filesystem relies on. The conditions are discharged by Z3 through
//! `tpt_proof_contract::check`. The tests run the solver on them.
//!
//! What a solver `unsat` answer means here: the solver agrees that the goal follows from the
//! assumptions. The kernel has not yet checked a certificate for it, so it is reported as
//! `SolverUnsat`, not as verified. The conformance tests in `tests/conformance.rs` check
//! the real Rust code against the same rules on concrete inputs.
//!
//! The conditions are written by hand from the source. Nothing links a condition to the
//! code automatically. tpt-proof does not translate MIR yet (its SPEC section 5), so the
//! two are reconciled by review.

#![forbid(unsafe_code)]

use tpt_proof_contract::{Expr, Sort, Vc};

fn var(name: &str) -> Expr {
    Expr::Var(name.into())
}

fn int(value: i64) -> Expr {
    Expr::Int(value)
}

fn add(a: Expr, b: Expr) -> Expr {
    Expr::Add(Box::new(a), Box::new(b))
}

fn sub(a: Expr, b: Expr) -> Expr {
    Expr::Sub(Box::new(a), Box::new(b))
}

fn mul(a: Expr, b: Expr) -> Expr {
    Expr::Mul(Box::new(a), Box::new(b))
}

fn div(a: Expr, b: Expr) -> Expr {
    Expr::Div(Box::new(a), Box::new(b))
}

fn eq(a: Expr, b: Expr) -> Expr {
    Expr::Eq(Box::new(a), Box::new(b))
}

fn le(a: Expr, b: Expr) -> Expr {
    Expr::Le(Box::new(a), Box::new(b))
}

fn lt(a: Expr, b: Expr) -> Expr {
    Expr::Lt(Box::new(a), Box::new(b))
}

fn ints(names: &[&str]) -> Vec<(String, Sort)> {
    names
        .iter()
        .map(|n| ((*n).to_string(), Sort::Int))
        .collect()
}

/// `Allocator::alloc` takes `count` blocks from the front of a run `(start, len)` with
/// `len >= count`. The rest of the run is `(start + count, len - count)`, and it covers the
/// same blocks as before, minus the ones taken.
pub fn alloc_split() -> Vc {
    Vc {
        name: "allocator: splitting a run keeps the blocks that remain".into(),
        vars: ints(&["start", "len", "count"]),
        assumptions: vec![le(int(1), var("count")), le(var("count"), var("len"))],
        goal: Expr::And(vec![
            eq(
                add(
                    add(var("start"), var("count")),
                    sub(var("len"), var("count")),
                ),
                add(var("start"), var("len")),
            ),
            le(int(0), sub(var("len"), var("count"))),
        ]),
    }
}

/// `Allocator::free` merges a freed range with a free run that ends where it starts, and with
/// one that starts where it ends. The merged run starts at the previous run's start and ends at
/// the next run's end.
pub fn free_merge() -> Vc {
    Vc {
        name: "allocator: freeing between two runs merges them into one".into(),
        vars: ints(&["prev_start", "prev_len", "start", "count", "next_len"]),
        assumptions: vec![
            le(int(1), var("prev_len")),
            le(int(1), var("count")),
            le(int(1), var("next_len")),
            eq(add(var("prev_start"), var("prev_len")), var("start")),
        ],
        goal: eq(
            add(
                var("prev_start"),
                add(add(var("prev_len"), var("count")), var("next_len")),
            ),
            add(add(var("start"), var("count")), var("next_len")),
        ),
    }
}

/// `collect_extent_data` rejects an extent unless it lies in the data area and is non-empty.
/// Once an extent is accepted, it lies inside `[data_start, total)` and maps a block.
pub fn accepted_extent_in_data_area() -> Vc {
    let rejected = Expr::Or(vec![
        lt(var("physical"), var("data_start")),
        lt(var("total"), add(var("physical"), var("length"))),
    ]);
    Vc {
        name: "extents: an accepted extent lies in the data area and is non-empty".into(),
        vars: ints(&["physical", "length", "data_start", "total"]),
        assumptions: vec![le(int(1), var("length")), Expr::Not(Box::new(rejected))],
        goal: Expr::And(vec![
            le(var("data_start"), var("physical")),
            le(add(var("physical"), var("length")), var("total")),
            le(int(1), var("length")),
        ]),
    }
}

/// `first_data_block(bs)` is `ceil(8192 / bs)`: the first block after both superblock copies.
/// Its first block ends at or after byte 8192, and the block before it ends before 8192.
/// Checked for each power-of-two block size the format allows.
pub fn first_data_block_covers_superblock() -> Vc {
    let sizes = [512i64, 1024, 2048, 4096, 8192, 16384, 32768, 65536];
    let is_size = Expr::Or(sizes.iter().map(|&bs| eq(var("bs"), int(bs))).collect());
    Vc {
        name: "layout: the first data block starts after both superblock copies".into(),
        vars: ints(&["bs", "first"]),
        assumptions: vec![
            is_size,
            eq(
                var("first"),
                div(add(int(8192), sub(var("bs"), int(1))), var("bs")),
            ),
        ],
        goal: Expr::And(vec![
            le(int(8192), mul(var("first"), var("bs"))),
            lt(mul(sub(var("first"), int(1)), var("bs")), int(8192)),
        ]),
    }
}

/// Every condition in this crate, in a stable order.
pub fn all() -> Vec<Vc> {
    vec![
        alloc_split(),
        free_merge(),
        accepted_extent_in_data_area(),
        first_data_block_covers_superblock(),
    ]
}
