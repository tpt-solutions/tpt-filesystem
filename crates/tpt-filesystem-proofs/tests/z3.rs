// SPDX-License-Identifier: MIT OR Apache-2.0
//! Runs Z3 on every verification condition. Needs `z3` on the path, or `TPT_Z3` set to its
//! location. A missing solver fails the test: it is never skipped.

use tpt_filesystem_proofs::{all, alloc_split};
use tpt_proof_contract::smt::SolverConfig;
use tpt_proof_contract::{Expr, Outcome, Sort, check};

fn solver() -> SolverConfig {
    SolverConfig {
        z3: std::env::var_os("TPT_Z3")
            .map(Into::into)
            .unwrap_or_else(|| "z3".into()),
        timeout_ms: 60_000,
    }
}

#[test]
fn every_condition_is_unsat_for_the_solver() {
    for vc in all() {
        let outcome = check(&vc, &solver());
        assert_eq!(outcome, Outcome::SolverUnsat, "{}", vc.name);
    }
}

#[test]
fn a_false_condition_is_refuted_so_the_solver_is_really_checking() {
    // A run of `len` blocks does not have `len + 1` blocks left after taking `count`.
    let mut vc = alloc_split();
    vc.name = "deliberately false".into();
    vc.goal = Expr::Eq(
        Box::new(Expr::Var("count".into())),
        Box::new(Expr::Add(
            Box::new(Expr::Var("len".into())),
            Box::new(Expr::Int(1)),
        )),
    );
    assert!(matches!(check(&vc, &solver()), Outcome::Failed { .. }));
}

#[test]
fn every_condition_declares_integer_variables() {
    for vc in all() {
        assert!(
            vc.vars.iter().all(|(_, sort)| *sort == Sort::Int),
            "{}",
            vc.name
        );
    }
}
