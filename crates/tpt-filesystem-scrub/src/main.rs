// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-scrub`: verifies every checksum on an image file.
//!
//! Usage: `tpt-filesystem-scrub [--repair [--log FILE]] IMAGE`
//!
//! Exit status: 0 if every block verifies, 2 if any block fails, 1 if the image cannot be
//! opened. Run it on an unmounted image. Opening the image may replay and reset its
//! intent log.
//!
//! With `--repair`, each damaged data block of the default subvolume is first rewritten from
//! the first snapshot copy that verifies (the same work as `tpt-fs IMAGE repair-data`). The
//! image is then scrubbed again, and the exit status describes what is left. Metadata damage
//! is not repaired.
//!
//! With `--log FILE` (and `--repair`), each block repaired and each block left unrepairable
//! is appended to FILE, with a line for the pass. Lines begin with the time in nanoseconds
//! since the Unix epoch and the image path, as `tpt-filesystem-fsck --log` writes them.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::scrub::scrub;
use tpt_filesystem_core::store::BlockStore;
use tpt_filesystem_core::volume::{RepairReport, Volume};

const USAGE: &str = "usage: tpt-filesystem-scrub [--repair [--log FILE]] IMAGE";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (repair, log, path) = match args.as_slice() {
        [path] => (false, None, path),
        [flag, path] if flag == "--repair" => (true, None, path),
        [flag, rest @ ..] if flag == "--repair" => match rest {
            [log_flag, file, path] if log_flag == "--log" => (true, Some(file.as_str()), path),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(Path::new(path), repair, log.map(Path::new)) {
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
fn run(path: &Path, repair: bool, log: Option<&Path>) -> Result<bool, String> {
    let dev = FileDevice::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if repair {
        return repair_then_scrub(dev, path, log);
    }
    let mut store =
        BlockStore::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;
    let report = scrub(&mut store);
    print_report(path, &report)
}

/// Repairs data blocks of the default subvolume, commits, then scrubs and reports.
fn repair_then_scrub(dev: FileDevice, path: &Path, log: Option<&Path>) -> Result<bool, String> {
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
    if let Some(log) = log {
        append_log(log, path, now_nanos()?, &repair)?;
    }
    let report = vol.scrub();
    print_report(path, &report)
}

fn now_nanos() -> Result<u64, String> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock is before 1970: {e}"))?
        .as_nanos() as u64)
}

/// Appends one line per block repaired or left unrepairable, then a line for the pass.
fn append_log(log: &Path, image: &Path, now: u64, repair: &RepairReport) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("cannot open log {}: {e}", log.display()))?;
    let mut text = String::new();
    for (inode, index) in &repair.repaired {
        text.push_str(&format!(
            "{now} {} repaired: inode {inode}, block {index} from a snapshot\n",
            image.display()
        ));
    }
    for (inode, index) in &repair.unrepairable {
        text.push_str(&format!(
            "{now} {} unrepairable: inode {inode}, block {index}, no good copy in any snapshot\n",
            image.display()
        ));
    }
    text.push_str(&format!(
        "{now} {} pass: {} repaired, {} unrepairable\n",
        image.display(),
        repair.repaired.len(),
        repair.unrepairable.len()
    ));
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write log {}: {e}", log.display()))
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
