// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-fs`: management commands for a tpt-filesystem image.
//!
//! ```text
//! tpt-fs IMAGE subvolume list [--json]
//! tpt-fs IMAGE subvolume snapshot NAME
//! tpt-fs IMAGE subvolume delete ID
//! tpt-fs IMAGE subvolume usage ID [--json]
//! tpt-fs IMAGE quota show [--json]
//! tpt-fs IMAGE quota set [--blocks N] [--inodes N]
//! tpt-fs IMAGE quota clear
//! tpt-fs IMAGE quota owner show|set|clear user|group ID [--blocks N] [--inodes N]
//! tpt-fs IMAGE quota enable
//! tpt-fs IMAGE quota report [--json]
//! tpt-fs IMAGE grow BYTES
//! tpt-fs IMAGE send NAME [--base BASE] > stream
//! tpt-fs IMAGE receive NAME < stream
//! tpt-fs IMAGE defrag
//! tpt-fs IMAGE repair-data
//! tpt-fs IMAGE attr show TARGET
//! tpt-fs IMAGE attr set TARGET immutable|append-only|nodump|none ...
//! tpt-fs IMAGE snapshot list [--json]
//! tpt-fs IMAGE fsck [--repair [--log FILE]]
//! tpt-fs IMAGE scrub [--repair [--log FILE]]
//! ```
//!
//! `attr` shows or sets the attribute flags of a file. TARGET is an inode number, or a path
//! from the root of the default subvolume (`/dir/file`). Setting the protected flags
//! (immutable, append-only) is allowed because the command runs as root.
//!
//! `snapshot list` lists the read-only subvolumes, which are the snapshots.
//!
//! `fsck` and `scrub` do what `tpt-filesystem-fsck` and `tpt-filesystem-scrub` do, with the
//! same flags, output and log format. `fsck` checks the whole image; `scrub` verifies every
//! checksum. Exit status 2 means that problems remain after the command.
//!
//! `repair-data` rewrites damaged data blocks of the default subvolume from the first
//! snapshot copy that verifies. It exits with status 1 if some damage has no good copy.
//!
//! Subvolume, snapshot and quota commands act on the default subvolume, which is where the
//! image mounts. `grow` extends the image file to `BYTES` (a K, M or G suffix is allowed) and
//! then the filesystem. Every change is checkpointed before the command exits.
//!
//! `send` writes a subvolume to stdout as a stream. With `--base`, it writes only the changes
//! since that snapshot. `receive` reads a stream from stdin into a new writable subvolume
//! named `NAME`. A failed receive removes its partial subvolume. Run these on an unmounted
//! image.
//!
//! Exit status: 0 on success, 2 when `fsck` or `scrub` finds problems that remain, and 1 on
//! any error (the message goes to stderr).

#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use tpt_filesystem_core::block::FileDevice;
use tpt_filesystem_core::inode::{FLAG_APPEND_ONLY, FLAG_IMMUTABLE, FLAG_NODUMP};
use tpt_filesystem_core::quota::{Owner, Quota, UNLIMITED};
use tpt_filesystem_core::send::{receive, send};
use tpt_filesystem_core::subvolume::SubvolumeInfo;
use tpt_filesystem_core::volume::{SubvolumeQuotas, SubvolumeUsage, Volume};

const USAGE: &str = "usage:
  tpt-fs IMAGE subvolume list [--json]
  tpt-fs IMAGE subvolume snapshot NAME
  tpt-fs IMAGE subvolume delete ID
  tpt-fs IMAGE subvolume usage ID [--json]
  tpt-fs IMAGE quota show [--json]
  tpt-fs IMAGE quota set [--blocks N] [--inodes N]
  tpt-fs IMAGE quota clear
  tpt-fs IMAGE quota owner show|set|clear user|group ID [--blocks N] [--inodes N]
  tpt-fs IMAGE quota enable
  tpt-fs IMAGE quota report [--json]
  tpt-fs IMAGE grow BYTES
  tpt-fs IMAGE send NAME [--base BASE] > stream
  tpt-fs IMAGE receive NAME < stream
  tpt-fs IMAGE defrag
  tpt-fs IMAGE repair-data
  tpt-fs IMAGE attr show TARGET
  tpt-fs IMAGE attr set TARGET immutable|append-only|nodump|none ...
  tpt-fs IMAGE snapshot list [--json]
  tpt-fs IMAGE fsck [--repair [--log FILE]]
  tpt-fs IMAGE scrub [--repair [--log FILE]]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(2),
        Err(message) if message == USAGE => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
        Err(message) => {
            eprintln!("tpt-fs: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Runs one command. `Ok(true)` is success; `Ok(false)` means `fsck` or `scrub` found
/// problems that remain. Every other command returns `Ok(true)` or an error.
fn run(args: &[String]) -> Result<bool, String> {
    let (image, rest) = match args {
        [image, rest @ ..] if !rest.is_empty() => (Path::new(image), rest),
        _ => return Err(USAGE.into()),
    };
    match rest {
        [cmd, sub, tail @ ..] if cmd == "subvolume" => subvolume(image, sub, tail).map(|()| true),
        [cmd, sub, tail @ ..] if cmd == "snapshot" => snapshot(image, sub, tail).map(|()| true),
        [cmd, sub, tail @ ..] if cmd == "quota" => quota(image, sub, tail).map(|()| true),
        [cmd, sub, tail @ ..] if cmd == "attr" => attr(image, sub, tail).map(|()| true),
        [cmd, size] if cmd == "grow" => grow(image, size).map(|()| true),
        [cmd, name, tail @ ..] if cmd == "send" => send_stream(image, name, tail).map(|()| true),
        [cmd, name] if cmd == "receive" => receive_stream(image, name).map(|()| true),
        [cmd] if cmd == "defrag" => defrag(image).map(|()| true),
        [cmd] if cmd == "repair-data" => repair_data(image).map(|()| true),
        [cmd, tail @ ..] if cmd == "fsck" => fsck_command(image, tail),
        [cmd, tail @ ..] if cmd == "scrub" => scrub_command(image, tail),
        _ => Err(USAGE.into()),
    }
}

/// Rewrites damaged data blocks of the default subvolume from snapshots that verify. Exits
/// with an error when some damage has no good copy.
fn repair_data(image: &Path) -> Result<(), String> {
    let mut vol = open(image)?;
    let report = vol
        .repair_from_snapshots()
        .map_err(|e| format!("cannot repair {}: {e}", image.display()))?;
    vol.commit().map_err(err)?;
    for (ino, index) in &report.unrepairable {
        println!("unrepairable: inode {ino}, block {index}: no snapshot has a good copy");
    }
    println!(
        "repaired {} blocks, {} unrepairable",
        report.repaired.len(),
        report.unrepairable.len()
    );
    if report.unrepairable.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} blocks cannot be repaired from snapshots",
            report.unrepairable.len()
        ))
    }
}

fn defrag(image: &Path) -> Result<(), String> {
    let mut vol = open(image)?;
    let report = vol
        .defragment()
        .map_err(|e| format!("cannot defragment {}: {e}", image.display()))?;
    println!(
        "defragmented {} of {} files: {} runs before, {} after",
        report.moved, report.files, report.runs_before, report.runs_after
    );
    Ok(())
}

/// Looks up a subvolume id by name.
fn subvolume_named(vol: &mut Volume<FileDevice>, name: &str) -> Result<u64, String> {
    vol.subvolumes()
        .map_err(err)?
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.id)
        .ok_or_else(|| format!("no subvolume named {name}"))
}

fn send_stream(image: &Path, name: &str, tail: &[String]) -> Result<(), String> {
    let base_name = match tail {
        [] => None,
        [flag, base] if flag == "--base" => Some(base.as_str()),
        _ => return Err(USAGE.into()),
    };
    let dev =
        FileDevice::open(image).map_err(|e| format!("cannot open {}: {e}", image.display()))?;
    let mut listing = Volume::open(dev).map_err(err)?;
    let id = subvolume_named(&mut listing, name)?;
    let base = match base_name {
        Some(base) => Some(subvolume_named(&mut listing, base)?),
        None => None,
    };
    let dev = listing.into_device();

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    send(dev, id, base, &mut out).map_err(|e| format!("cannot send {name}: {e}"))?;
    out.flush()
        .map_err(|e| format!("cannot write the stream: {e}"))
}

fn receive_stream(image: &Path, name: &str) -> Result<(), String> {
    let dev =
        FileDevice::open(image).map_err(|e| format!("cannot open {}: {e}", image.display()))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock is before 1970: {e}"))?
        .as_nanos() as u64;
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    receive(dev, name, &mut input, now)
        .map_err(|(error, _)| format!("cannot receive {name}: {error}"))?;
    println!("received subvolume {name}");
    Ok(())
}

fn open(image: &Path) -> Result<Volume<FileDevice>, String> {
    let dev =
        FileDevice::open(image).map_err(|e| format!("cannot open {}: {e}", image.display()))?;
    Volume::open(dev).map_err(|e| format!("cannot mount {}: {e}", image.display()))
}

fn subvolume(image: &Path, sub: &str, tail: &[String]) -> Result<(), String> {
    let json = tail.iter().any(|a| a == "--json");
    match (sub, tail) {
        ("list", _) => {
            let mut vol = open(image)?;
            let subvolumes = vol.subvolumes().map_err(err)?;
            print_subvolumes(&subvolumes, json);
            Ok(())
        }
        ("snapshot", [name]) => {
            let mut vol = open(image)?;
            let id = vol
                .snapshot(name)
                .map_err(|e| format!("cannot snapshot as {name}: {e}"))?;
            vol.commit().map_err(err)?;
            println!("snapshot {name} is subvolume {id}");
            Ok(())
        }
        ("delete", [id]) => {
            let id = parse_u64(id)?;
            let mut vol = open(image)?;
            vol.delete_subvolume(id).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("deleted subvolume {id}");
            Ok(())
        }
        ("usage", [id, ..]) => {
            let id = parse_u64(id)?;
            let mut vol = open(image)?;
            let usage = vol.subvolume_usage(id).map_err(err)?;
            if json {
                println!("{}", usage_json(id, usage));
            } else {
                println!(
                    "subvolume {id}: {} metadata blocks, {} data blocks",
                    usage.metadata_blocks, usage.data_blocks
                );
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// Prints subvolumes as tab-separated lines (id, name, kind), or as a JSON array.
fn print_subvolumes(subvolumes: &[SubvolumeInfo], json: bool) {
    if json {
        let items: Vec<String> = subvolumes.iter().map(subvolume_json).collect();
        println!("[{}]", items.join(","));
    } else {
        for s in subvolumes {
            let kind = if s.read_only { "read-only" } else { "writable" };
            println!("{}\t{}\t{kind}", s.id, s.name);
        }
    }
}

/// `snapshot list [--json]`: the read-only subvolumes of the image.
fn snapshot(image: &Path, sub: &str, tail: &[String]) -> Result<(), String> {
    match (sub, tail) {
        ("list", []) => list_snapshots(image, false),
        ("list", [flag]) if flag == "--json" => list_snapshots(image, true),
        _ => Err(USAGE.into()),
    }
}

fn list_snapshots(image: &Path, json: bool) -> Result<(), String> {
    let mut vol = open(image)?;
    let snapshots: Vec<SubvolumeInfo> = vol
        .subvolumes()
        .map_err(err)?
        .into_iter()
        .filter(|s| s.read_only)
        .collect();
    print_subvolumes(&snapshots, json);
    Ok(())
}

fn quota(image: &Path, sub: &str, tail: &[String]) -> Result<(), String> {
    match sub {
        "show" => {
            let mut vol = open(image)?;
            let quota = vol.quota().map_err(err)?;
            if tail.iter().any(|a| a == "--json") {
                println!("{}", quota_json(quota));
            } else {
                match quota {
                    None => println!("no quota"),
                    Some(q) => println!(
                        "blocks {} of {}, inodes {} of {}",
                        q.used_blocks,
                        limit_text(q.limit_blocks),
                        q.used_inodes,
                        limit_text(q.limit_inodes)
                    ),
                }
            }
            Ok(())
        }
        "set" => {
            let mut blocks = None;
            let mut inodes = None;
            let mut rest = tail.iter();
            while let Some(flag) = rest.next() {
                let value = rest.next().ok_or(USAGE)?;
                match flag.as_str() {
                    "--blocks" => blocks = Some(parse_u64(value)?),
                    "--inodes" => inodes = Some(parse_u64(value)?),
                    _ => return Err(USAGE.into()),
                }
            }
            if blocks.is_none() && inodes.is_none() {
                return Err(USAGE.into());
            }
            let mut vol = open(image)?;
            vol.set_quota(blocks, inodes).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("quota set");
            Ok(())
        }
        "clear" => {
            let mut vol = open(image)?;
            vol.clear_quota().map_err(err)?;
            vol.commit().map_err(err)?;
            println!("quota cleared");
            Ok(())
        }
        "owner" => owner_quota(image, tail),
        "enable" => {
            let mut vol = open(image)?;
            if vol.quota().map_err(err)?.is_some() {
                println!("quota already on");
                return Ok(());
            }
            vol.set_quota(None, None).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("quota enabled with no limits");
            Ok(())
        }
        "report" => {
            let mut vol = open(image)?;
            let rows = vol.quota_report().map_err(err)?;
            if tail.iter().any(|a| a == "--json") {
                println!("{}", report_json(&rows));
                return Ok(());
            }
            if rows.is_empty() {
                println!("no quotas");
            }
            for row in rows {
                println!("subvolume {} {}:", row.subvolume, row.name);
                if let Some(q) = row.quota {
                    println!("  subvolume: {}", quota_text(q));
                }
                for (owner, q) in row.owners {
                    println!("  {owner}: {}", quota_text(q));
                }
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// `attr show TARGET` and `attr set TARGET NAME...`, for the attribute flags of a file. TARGET
/// is an inode number or a path. Names are `immutable`, `append-only` and `nodump`, or `none`
/// to clear them all. Setting the protected flags needs root, which this command runs as.
fn attr(image: &Path, sub: &str, tail: &[String]) -> Result<(), String> {
    let [target, names @ ..] = tail else {
        return Err(USAGE.into());
    };
    match sub {
        "show" => {
            if !names.is_empty() {
                return Err(USAGE.into());
            }
            let mut vol = open(image)?;
            let ino = attr_target(&mut vol, target)?;
            let node = vol
                .getattr(ino)
                .map_err(err)?
                .ok_or_else(|| format!("no inode {ino}"))?;
            println!("inode {ino}: {}", flag_names(node.flags));
            Ok(())
        }
        "set" => {
            let mut flags = 0;
            for name in names {
                flags |= match name.as_str() {
                    "immutable" => FLAG_IMMUTABLE,
                    "append-only" => FLAG_APPEND_ONLY,
                    "nodump" => FLAG_NODUMP,
                    "none" => 0,
                    other => return Err(format!("unknown flag {other}")),
                };
            }
            let mut vol = open(image)?;
            let ino = attr_target(&mut vol, target)?;
            vol.set_flags(ino, flags, now_nanos()?).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("inode {ino}: {}", flag_names(flags));
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// The inode a `attr` target names: a number is an inode number; anything else is a path
/// from the root of the default subvolume.
fn attr_target(vol: &mut Volume<FileDevice>, target: &str) -> Result<u64, String> {
    if let Ok(ino) = target.parse::<u64>() {
        return Ok(ino);
    }
    vol.resolve_path(target)
        .map_err(err)?
        .map(|(ino, _)| ino)
        .ok_or_else(|| format!("no file at {target}"))
}

/// `fsck [--repair [--log FILE]]`: checks the default image like `tpt-filesystem-fsck`.
/// Returns whether the image is consistent afterwards.
fn fsck_command(image: &Path, tail: &[String]) -> Result<bool, String> {
    let (repair, log) = check_flags(tail)?;
    let mut vol = open(image)?;
    if repair {
        let now = now_nanos()?;
        let summary = vol
            .fsck_repair(now)
            .map_err(|e| format!("cannot repair {}: {e}", image.display()))?;
        for problem in &summary.fixed {
            println!("repaired: {problem}");
        }
        println!("{} problems repaired", summary.fixed.len());
        if let Some(log) = log {
            append_fsck_log(log, image, now, &summary.fixed, &summary.remaining)?;
        }
        let report = vol.fsck().map_err(err)?;
        return Ok(print_fsck(image, &report, &summary.remaining));
    }
    let report = vol.fsck().map_err(err)?;
    let problems = report.problems.clone();
    Ok(print_fsck(image, &report, &problems))
}

/// `scrub [--repair [--log FILE]]`: verifies every checksum like `tpt-filesystem-scrub`.
/// Returns whether every block verifies afterwards.
fn scrub_command(image: &Path, tail: &[String]) -> Result<bool, String> {
    let (repair, log) = check_flags(tail)?;
    let mut vol = open(image)?;
    if repair {
        let repaired = vol
            .repair_from_snapshots()
            .map_err(|e| format!("cannot repair {}: {e}", image.display()))?;
        vol.commit().map_err(err)?;
        for (ino, index) in &repaired.repaired {
            println!("inode {ino}, block {index}: repaired from a snapshot");
        }
        for (ino, index) in &repaired.unrepairable {
            println!("inode {ino}, block {index}: no good copy in any snapshot");
        }
        println!(
            "repaired {} blocks, {} unrepairable",
            repaired.repaired.len(),
            repaired.unrepairable.len()
        );
        if let Some(log) = log {
            append_scrub_log(log, image, now_nanos()?, &repaired)?;
        }
    }
    let report = vol.scrub();
    Ok(print_scrub(image, &report))
}

/// Parses `[--repair [--log FILE]]` for `fsck` and `scrub`.
fn check_flags(tail: &[String]) -> Result<(bool, Option<&str>), String> {
    let mut repair = false;
    let mut log = None;
    let mut rest = tail.iter();
    while let Some(flag) = rest.next() {
        match flag.as_str() {
            "--repair" => repair = true,
            "--log" => log = Some(rest.next().ok_or(USAGE)?.as_str()),
            _ => return Err(USAGE.into()),
        }
    }
    if log.is_some() && !repair {
        return Err("--log only applies with --repair".into());
    }
    Ok((repair, log))
}

/// Appends one line per repaired problem to `log`, then a line for the pass.
fn append_fsck_log(
    log: &str,
    image: &Path,
    now: u64,
    fixed: &[tpt_filesystem_core::fsck::Problem],
    remaining: &[tpt_filesystem_core::fsck::Problem],
) -> Result<(), String> {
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
    append_text(log, &text)
}

/// Appends one line per block repaired or left unrepairable, then a line for the pass.
fn append_scrub_log(
    log: &str,
    image: &Path,
    now: u64,
    repaired: &tpt_filesystem_core::volume::RepairReport,
) -> Result<(), String> {
    let mut text = String::new();
    for (ino, index) in &repaired.repaired {
        text.push_str(&format!(
            "{now} {} repaired: inode {ino}, block {index} from a snapshot\n",
            image.display()
        ));
    }
    for (ino, index) in &repaired.unrepairable {
        text.push_str(&format!(
            "{now} {} unrepairable: inode {ino}, block {index}, no good copy in any snapshot\n",
            image.display()
        ));
    }
    text.push_str(&format!(
        "{now} {} pass: {} repaired, {} unrepairable\n",
        image.display(),
        repaired.repaired.len(),
        repaired.unrepairable.len()
    ));
    append_text(log, &text)
}

fn append_text(log: &str, text: &str) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("cannot open log {log}: {e}"))?;
    file.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write log {log}: {e}"))
}

/// Prints what `fsck` left and returns whether the image is consistent.
fn print_fsck(
    image: &Path,
    report: &tpt_filesystem_core::fsck::FsckReport,
    problems: &[tpt_filesystem_core::fsck::Problem],
) -> bool {
    println!(
        "checked {}: {} subvolumes, {} inodes",
        image.display(),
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

/// Prints the scrub report and returns whether every block verifies.
fn print_scrub(image: &Path, report: &tpt_filesystem_core::scrub::ScrubReport) -> bool {
    println!(
        "scrubbed {}: {} metadata nodes, {} data blocks",
        image.display(),
        report.metadata_nodes,
        report.data_blocks
    );
    if report.is_clean() {
        println!("no errors");
        return true;
    }
    for error in &report.errors {
        println!("block {}: {} (unrepairable)", error.block, error.kind);
    }
    println!("{} errors found", report.errors.len());
    false
}

/// The current time in nanoseconds since the Unix epoch, for changes the command makes.
fn now_nanos() -> Result<u64, String> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock is before 1970: {e}"))?
        .as_nanos() as u64)
}

/// The names of the attribute flags set in `flags`, or `none`.
fn flag_names(flags: u32) -> String {
    let mut names = Vec::new();
    if flags & FLAG_IMMUTABLE != 0 {
        names.push("immutable");
    }
    if flags & FLAG_APPEND_ONLY != 0 {
        names.push("append-only");
    }
    if flags & FLAG_NODUMP != 0 {
        names.push("nodump");
    }
    if names.is_empty() {
        "none".into()
    } else {
        names.join(" ")
    }
}

/// One quota as text: usage and limits.
fn quota_text(q: Quota) -> String {
    format!(
        "blocks {} of {}, inodes {} of {}",
        q.used_blocks,
        limit_text(q.limit_blocks),
        q.used_inodes,
        limit_text(q.limit_inodes)
    )
}

/// `quota owner show|set|clear user|group ID`, for the default subvolume.
fn owner_quota(image: &Path, tail: &[String]) -> Result<(), String> {
    let [action, kind, id, flags @ ..] = tail else {
        return Err(USAGE.into());
    };
    let id = u32::try_from(parse_u64(id)?).map_err(|_| "owner id is too large".to_string())?;
    let owner = match kind.as_str() {
        "user" => Owner::User(id),
        "group" => Owner::Group(id),
        _ => return Err(USAGE.into()),
    };
    match action.as_str() {
        "show" => {
            let mut vol = open(image)?;
            let quota = vol.owner_quota(owner).map_err(err)?;
            if flags.iter().any(|a| a == "--json") {
                println!("{}", quota_json(quota));
                return Ok(());
            }
            match quota {
                None => println!("no quota"),
                Some(q) => println!(
                    "blocks {} of {}, inodes {} of {}",
                    q.used_blocks,
                    limit_text(q.limit_blocks),
                    q.used_inodes,
                    limit_text(q.limit_inodes)
                ),
            }
            Ok(())
        }
        "set" => {
            let mut blocks = None;
            let mut inodes = None;
            let mut rest = flags.iter();
            while let Some(flag) = rest.next() {
                let value = rest.next().ok_or(USAGE)?;
                match flag.as_str() {
                    "--blocks" => blocks = Some(parse_u64(value)?),
                    "--inodes" => inodes = Some(parse_u64(value)?),
                    _ => return Err(USAGE.into()),
                }
            }
            if blocks.is_none() && inodes.is_none() {
                return Err(USAGE.into());
            }
            let mut vol = open(image)?;
            vol.set_owner_quota(owner, blocks, inodes).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("owner quota set");
            Ok(())
        }
        "clear" => {
            let mut vol = open(image)?;
            vol.clear_owner_quota(owner).map_err(err)?;
            vol.commit().map_err(err)?;
            println!("owner quota cleared");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn grow(image: &Path, size: &str) -> Result<(), String> {
    let bytes = parse_size(size)?;
    let file = OpenOptions::new()
        .write(true)
        .open(image)
        .map_err(|e| format!("cannot open {}: {e}", image.display()))?;
    let current = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", image.display()))?
        .len();
    if bytes > current {
        file.set_len(bytes)
            .map_err(|e| format!("cannot extend {}: {e}", image.display()))?;
    }
    drop(file);

    let mut vol = open(image)?;
    let block = vol.block_size() as u64;
    vol.grow(bytes / block).map_err(err)?;
    vol.commit().map_err(err)?;
    println!(
        "{} is now {} blocks of {block} bytes",
        image.display(),
        vol.total_blocks()
    );
    Ok(())
}

fn err(error: tpt_filesystem_core::Error) -> String {
    error.to_string()
}

/// Parses a decimal number with an optional K, M or G suffix (powers of 1024).
fn parse_size(text: &str) -> Result<u64, String> {
    let (digits, factor) = match text.chars().last() {
        Some('K' | 'k') => (&text[..text.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&text[..text.len() - 1], 1u64 << 20),
        Some('G' | 'g') => (&text[..text.len() - 1], 1u64 << 30),
        _ => (text, 1),
    };
    let value = parse_u64(digits)?;
    value
        .checked_mul(factor)
        .ok_or_else(|| format!("size {text} is too large"))
}

fn parse_u64(text: &str) -> Result<u64, String> {
    text.parse().map_err(|_| format!("not a number: {text}"))
}

fn limit_text(limit: u64) -> String {
    if limit == UNLIMITED {
        "unlimited".into()
    } else {
        limit.to_string()
    }
}

/// Quotes a string for JSON, escaping quotes, backslashes and control characters.
fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn subvolume_json(s: &SubvolumeInfo) -> String {
    format!(
        "{{\"id\":{},\"name\":{},\"read_only\":{}}}",
        s.id,
        json_string(&s.name),
        s.read_only
    )
}

fn usage_json(id: u64, usage: SubvolumeUsage) -> String {
    format!(
        "{{\"id\":{id},\"metadata_blocks\":{},\"data_blocks\":{}}}",
        usage.metadata_blocks, usage.data_blocks
    )
}

/// The quota report as JSON: an array with one object per subvolume that has quotas.
fn report_json(rows: &[SubvolumeQuotas]) -> String {
    let items: Vec<String> = rows
        .iter()
        .map(|row| {
            let owners: Vec<String> = row
                .owners
                .iter()
                .map(|(owner, q)| {
                    let (kind, id) = match owner {
                        Owner::User(id) => ("user", id),
                        Owner::Group(id) => ("group", id),
                    };
                    format!(
                        "{{\"kind\":\"{kind}\",\"id\":{id},\"quota\":{}}}",
                        quota_json(Some(*q))
                    )
                })
                .collect();
            format!(
                "{{\"subvolume\":{},\"name\":{},\"quota\":{},\"owners\":[{}]}}",
                row.subvolume,
                json_string(&row.name),
                quota_json(row.quota),
                owners.join(",")
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn quota_json(quota: Option<Quota>) -> String {
    match quota {
        None => "null".into(),
        Some(q) => {
            let limit = |v: u64| {
                if v == UNLIMITED {
                    "null".to_string()
                } else {
                    v.to_string()
                }
            };
            format!(
                "{{\"limit_blocks\":{},\"limit_inodes\":{},\"used_blocks\":{},\"used_inodes\":{}}}",
                limit(q.limit_blocks),
                limit(q.limit_inodes),
                q.used_blocks,
                q.used_inodes
            )
        }
    }
}
