// SPDX-License-Identifier: MIT OR Apache-2.0
//! Smoke test: the bench suite runs to completion in quick mode.

use std::process::Command;

#[test]
fn quick_mode_runs_every_workload() {
    let out = Command::new(env!("CARGO_BIN_EXE_tpt-filesystem-bench"))
        .arg("--quick")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for label in [
        "sequential write",
        "sequential read",
        "small-file create",
        "small-file read",
    ] {
        assert!(text.contains(label), "{text}");
    }
}
