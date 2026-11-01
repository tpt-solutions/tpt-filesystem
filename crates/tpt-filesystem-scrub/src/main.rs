// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-scrub`: verifies every checksum on an image file.
//!
//! Usage: `tpt-filesystem-scrub IMAGE`
//!
//! Exit status: 0 if every block verifies, 2 if any block fails, 1 if the image cannot be
//! opened. Run it on an unmounted image. Opening the image may replay and reset its
//! intent log.

use std::path::Path;
use std::process::ExitCode;

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::scrub::scrub;
use tpt_filesystem_core::store::BlockStore;

const USAGE: &str = "usage: tpt-filesystem-scrub IMAGE";

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match run(Path::new(&path)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(message) => {
            eprintln!("tpt-filesystem-scrub: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Scrubs the image and prints the report. Returns `Ok(true)` if the image is clean.
fn run(path: &Path) -> Result<bool, String> {
    let dev = FileDevice::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut store =
        BlockStore::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;
    let report = scrub(&mut store);

    println!(
        "scrubbed {}: {} metadata nodes, {} data blocks",
        path.display(),
        report.metadata_nodes,
        report.data_blocks
    );
    if report.is_clean() {
        println!("no errors");
        return Ok(true);
    }
    for error in &report.errors {
        println!("block {}: {} (unrepairable)", error.block, error.kind);
    }
    println!("{} errors found", report.errors.len());
    Ok(false)
}
