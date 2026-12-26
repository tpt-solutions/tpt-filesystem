// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-scrub`: verifies every checksum on an image file.
//!
//! Usage: `tpt-filesystem-scrub [--repair] IMAGE`
//!
//! Exit status: 0 if every block verifies, 2 if any block fails, 1 if the image cannot be
//! opened. Run it on an unmounted image. Opening the image may replay and reset its
//! intent log.
//!
//! With `--repair`, each damaged data block of the default subvolume is first rewritten from
//! the first snapshot copy that verifies (the same work as `tpt-fs IMAGE repair-data`). The
//! image is then scrubbed again, and the exit status describes what is left. Metadata damage
//! is not repaired.

#![forbid(unsafe_code)]

use std::path::Path;
use std::process::ExitCode;

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::scrub::scrub;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::Volume;

const USAGE: &str = "usage: tpt-filesystem-scrub [--repair] IMAGE";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (repair, path) = match args.as_slice() {
        [path] => (false, path),
        [flag, path] if flag == "--repair" => (true, path),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(Path::new(path), repair) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(message) => {
            eprintln!("tpt-filesystem-scrub: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Scrubs the image and prints the report. With `repair`, first rewrites damaged data blocks
/// from snapshots. Returns `Ok(true)` if the image is clean afterwards.
fn run(path: &Path, repair: bool) -> Result<bool, String> {
    let dev = FileDevice::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if repair {
        return repair_then_scrub(dev, path);
    }
    let mut store =
        BlockStore::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;
    let report = scrub(&mut store);
    print_report(path, &report)
}

/// Repairs data blocks of the default subvolume, commits, then scrubs and reports.
fn repair_then_scrub(dev: FileDevice, path: &Path) -> Result<bool, String> {
    let mut vol = Volume::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;
    let repair = vol
        .repair_from_snapshots()
        .map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
    vol.commit()
        .map_err(|e| format!("cannot commit repairs to {}: {e}", path.display()))?;
    for (inode, index) in &repair.repaired {
        println!("inode {inode}, block {index}: repaired from a snapshot");
    }
    for (inode, index) in &repair.unrepairable {
        println!("inode {inode}, block {index}: no good copy in any snapshot");
    }
    println!(
        "repaired {} blocks, {} unrepairable",
        repair.repaired.len(),
        repair.unrepairable.len()
    );
    let report = vol.scrub();
    print_report(path, &report)
}

fn print_report(
    path: &Path,
    report: &tpt_filesystem_core::scrub::ScrubReport,
) -> Result<bool, String> {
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
