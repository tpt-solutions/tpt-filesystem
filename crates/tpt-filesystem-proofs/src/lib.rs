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

fn rem(a: Expr, b: Expr) -> Expr {
    Expr::Rem(Box::new(a), Box::new(b))
}

/// `btree::max_value_len(bs)` is `(bs - header - footer) / 3` less the entry overhead, so
/// three entries of the largest size fit in one node. A leaf that overflows therefore always
/// splits into halves that each hold at least one whole entry.
///
/// The constants are the layout values of `btree.rs`: header `BT_KEYS_START`, footer 8, and
/// the leaf entry overhead of 16 key bytes plus a 4-byte length. The assumption `q >= overhead`
/// is the case where the saturating subtraction in `max_value_len` does not clamp to zero.
pub fn btree_three_max_entries_fit() -> Vc {
    let q = Expr::Div(
        Box::new(sub(sub(var("bs"), var("header")), var("footer"))),
        Box::new(int(3)),
    );
    let max_value = sub(q.clone(), var("overhead"));
    Vc {
        name: "B-tree: three maximum-size leaf entries fit in one node".into(),
        vars: ints(&["bs", "header", "footer", "overhead"]),
        assumptions: vec![
            le(add(var("header"), var("footer")), var("bs")),
            le(var("overhead"), q),
        ],
        goal: le(
            add(
                add(var("header"), var("footer")),
                mul(int(3), add(var("overhead"), max_value)),
            ),
            var("bs"),
        ),
    }
}

/// `write_superblock` writes sequence `next = last + 1` into copy `next % 2`. The copy holding
/// the last committed sequence `last` is copy `last % 2`. A commit therefore never writes the
/// copy that `read_newest` falls back to if the commit is torn.
pub fn commit_leaves_the_last_committed_copy_intact() -> Vc {
    Vc {
        name: "superblock: a commit writes the copy the last commit did not use".into(),
        vars: ints(&["last"]),
        assumptions: vec![le(int(0), var("last"))],
        goal: Expr::Not(Box::new(eq(
            rem(add(var("last"), int(1)), int(2)),
            rem(var("last"), int(2)),
        ))),
    }
}

/// `checksum::crc32c` handles `len / 8` chunks of eight bytes and then `len % 8` single bytes.
/// The two parts together cover the input exactly, and the remainder is in `0..8`.
pub fn crc_chunks_cover_input() -> Vc {
    Vc {
        name: "checksum: CRC-32C's eight-byte chunks and tail cover the input exactly".into(),
        vars: ints(&["len"]),
        assumptions: vec![le(int(0), var("len"))],
        goal: Expr::And(vec![
            eq(
                add(
                    mul(int(8), Expr::Div(Box::new(var("len")), Box::new(int(8)))),
                    rem(var("len"), int(8)),
                ),
                var("len"),
            ),
            le(int(0), rem(var("len"), int(8))),
            lt(rem(var("len"), int(8)), int(8)),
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
        btree_three_max_entries_fit(),
        commit_leaves_the_last_committed_copy_intact(),
        crc_chunks_cover_input(),
    ]
}
