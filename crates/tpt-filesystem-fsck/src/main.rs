// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-fsck`: checks the consistency of an image file.
//!
//! Usage: `tpt-filesystem-fsck IMAGE`
//!
//! Checks every subvolume's directories, inodes, link and block counts, extents, and
//! checksums, and the device's block accounting. It does not repair. Repair is not built.
//!
//! Exit status: 0 if the image is consistent, 2 if any problem is found, 1 if the image
//! cannot be opened. Run it on an unmounted image. Opening the image replays and resets
//! its intent log, which writes to the image, as `tpt-filesystem-scrub` does.

use std::path::Path;
use std::process::ExitCode;

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::volume::Volume;

const USAGE: &str = "usage: tpt-filesystem-fsck IMAGE";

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
            eprintln!("tpt-filesystem-fsck: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Checks the image and prints the findings. Returns `Ok(true)` if it is consistent.
fn run(path: &Path) -> Result<bool, String> {
    let dev = FileDevice::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut vol = Volume::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;
    let report = vol
        .fsck()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;

    println!(
        "checked {}: {} subvolumes, {} inodes",
        path.display(),
        report.subvolumes,
        report.inodes
    );
    for error in &report.scrub.errors {
        println!("checksum: block {}: {}", error.block, error.kind);
    }
    for problem in &report.problems {
        println!("{problem}");
    }
    if report.is_clean() {
        println!("no problems found");
        return Ok(true);
    }
    println!(
        "{} problems, {} checksum errors",
        report.problems.len(),
        report.scrub.errors.len()
    );
    Ok(false)
}
