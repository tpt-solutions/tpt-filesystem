// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-fsck`: checks the consistency of an image file, and optionally repairs it.
//!
//! Usage: `tpt-filesystem-fsck [--repair] [--log FILE] IMAGE`
//!
//! Checks every subvolume's directories, inodes, link and block counts, extents, and
//! checksums, and the device's block accounting. Without `--repair` it changes nothing
//! (except that opening the image replays a pending intent log, as `tpt-filesystem-scrub`
//! does). With `--repair` it fixes what can be fixed without guessing: dangling entries are
//! removed, orphans are linked into `lost+found`, link and block counts are corrected, and
//! stale checksums are removed. It cannot fix corrupt inodes or extents, missing checksums,
//! or damaged data; those are reported. Data damage is repaired from snapshots by the library
//! (`Volume::repair_from_snapshots`), not by this command.
//!
//! With `--log FILE` (and `--repair`), each repair is appended to FILE: one line per fixed
//! problem, then a line for the pass. Lines start with the time in nanoseconds since the Unix
//! epoch and the image path.
//!
//! Exit status: 0 if the image is consistent (after any repair), 2 if problems remain, 1 if
//! the image cannot be opened. Run it on an unmounted image.

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::volume::Volume;

const USAGE: &str = "usage: tpt-filesystem-fsck [--repair] [--log FILE] IMAGE";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut repair = false;
    let mut log = None;
    let mut path = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--repair" => repair = true,
            "--log" => match rest.next() {
                Some(file) => log = Some(file.clone()),
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::FAILURE;
                }
            },
            flag if flag.starts_with("--") || path.is_some() => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
            image => path = Some(image.to_string()),
        }
    }
    let Some(path) = path else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    if log.is_some() && !repair {
        eprintln!("--log only applies with --repair");
        return ExitCode::FAILURE;
    }
    match run(Path::new(&path), repair, log.as_deref().map(Path::new)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(message) => {
            eprintln!("tpt-filesystem-fsck: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Checks the image, repairs it if asked, and prints the findings. Returns `Ok(true)` if the
/// image is consistent afterwards.
fn run(path: &Path, repair: bool, log: Option<&Path>) -> Result<bool, String> {
    let dev = FileDevice::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut vol = Volume::open(dev).map_err(|e| format!("cannot mount {}: {e}", path.display()))?;

    if repair {
        let now = now_nanos()?;
        let summary = vol
            .fsck_repair(now)
            .map_err(|e| format!("cannot repair {}: {e}", path.display()))?;
        for problem in &summary.fixed {
            println!("repaired: {problem}");
        }
        println!("{} problems repaired", summary.fixed.len());
        if let Some(log) = log {
            append_log(log, path, now, &summary.fixed, &summary.remaining)?;
        }
        let report = vol
            .fsck()
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        return Ok(report_findings(path, &report, &summary.remaining));
    }

    let report = vol
        .fsck()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let problems = report.problems.clone();
    Ok(report_findings(path, &report, &problems))
}

fn now_nanos() -> Result<u64, String> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock is before 1970: {e}"))?
        .as_nanos() as u64)
}

/// Appends one line per repaired problem to `log`, then a line for the pass. Lines begin
/// with the time in nanoseconds since the Unix epoch and the image path.
fn append_log(
    log: &Path,
    image: &Path,
    now: u64,
    fixed: &[tpt_filesystem_core::fsck::Problem],
    remaining: &[tpt_filesystem_core::fsck::Problem],
) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("cannot open log {}: {e}", log.display()))?;
    let mut text = String::new();
    for problem in fixed {
        text.push_str(&format!("{now} {} repaired: {problem}\n", image.display()));
    }
    text.push_str(&format!(
        "{now} {} pass: {} repaired, {} remaining\n",
        image.display(),
        fixed.len(),
        remaining.len()
    ));
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write log {}: {e}", log.display()))
}

/// Prints what is left and returns whether the image is consistent.
fn report_findings(
    path: &Path,
    report: &tpt_filesystem_core::fsck::FsckReport,
    problems: &[tpt_filesystem_core::fsck::Problem],
) -> bool {
    println!(
        "checked {}: {} subvolumes, {} inodes",
        path.display(),
        report.subvolumes,
        report.inodes
    );
    for error in &report.scrub.errors {
        println!("checksum: block {}: {}", error.block, error.kind);
    }
    for problem in problems {
        println!("{problem}");
    }
    if problems.is_empty() && report.scrub.is_clean() {
        println!("no problems found");
        return true;
    }
    println!(
        "{} problems, {} checksum errors",
        problems.len(),
        report.scrub.errors.len()
    );
    false
}
