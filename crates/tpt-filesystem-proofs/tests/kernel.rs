// SPDX-License-Identifier: MIT OR Apache-2.0
//! Smoke test of the trusted kernel. The identity `P -> P` is a lambda term the kernel checks,
//! with no axioms. A term that does not match its claim is rejected.

use tpt_proof_kernel::{Kernel, ProofTerm, Prop};

#[test]
fn identity_is_checked_by_the_kernel_without_axioms() {
    let kernel = Kernel::new();
    let p = Prop::atom("P");
    let claimed = Prop::imp(p.clone(), p.clone());
    let term = ProofTerm::Lam("h".into(), p, Box::new(ProofTerm::Var("h".into())));
    let theorem = kernel.check_proof(&term, &claimed).unwrap();
    assert!(theorem.axioms().is_empty());
}

#[test]
fn a_term_that_does_not_prove_its_claim_is_rejected() {
    let kernel = Kernel::new();
    let p = Prop::atom("P");
    let q = Prop::atom("Q");
    // Claims P -> Q but the body returns the hypothesis of type P.
    let claimed = Prop::imp(p.clone(), q);
    let term = ProofTerm::Lam("h".into(), p, Box::new(ProofTerm::Var("h".into())));
    assert!(kernel.check_proof(&term, &claimed).is_err());
}
