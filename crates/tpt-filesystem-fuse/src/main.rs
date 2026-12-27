// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-fuse`: mounts a tpt-filesystem image.
//!
//! Usage: `tpt-filesystem-fuse [-o OPTIONS] [--allow-other] [--no-verify] [--read-only] IMAGE MOUNTPOINT`
//!
//! The mount runs in the foreground until it is unmounted (`fusermount -u MOUNTPOINT`, or
//! `umount MOUNTPOINT` as root). Unmounting syncs the volume before the image is released.
//! Mounting needs Linux with FUSE and root privileges.
//!
//! `--allow-other` lets users other than the mounting one use the mount. The filesystem then
//! enforces its own permissions, as usual. Without it the kernel refuses other users outright.
//!
//! `--read-only` (or `-o ro`) mounts the filesystem read-only: the kernel refuses every change
//! with `EROFS`. Orphaned files are then left for a read-write mount to release. `-o` takes a
//! comma-separated list of `allow_other`, `no_verify`, `ro` and `rw`, which are the same as the
//! flags above. Later options override earlier ones, so `-o ro,rw` is read-write.
//!
//! By default the mount verifies every data checksum before it serves anything, and prints
//! each damaged block to stderr. The mount still proceeds, so the damage can be read around
//! and repaired with `tpt-filesystem-scrub --repair`. The check reads the whole image, so
//! `--no-verify` skips it for a faster mount.

use std::process::ExitCode;

#[cfg(unix)]
fn main() -> ExitCode {
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    use tpt_filesystem_core::block::FileDevice;
    use tpt_filesystem_core::volume::Volume;
    use tpt_filesystem_fuse::mount::{MountOptions, mount_and_serve};
    use tpt_filesystem_fuse::server::Server;

    fn clock() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }

    const USAGE: &str = "usage: tpt-filesystem-fuse [-o OPTIONS] [--allow-other] [--no-verify] [--read-only] IMAGE MOUNTPOINT
  OPTIONS: comma-separated allow_other, no_verify, ro, rw";
    /// How many damaged blocks to list on stderr at mount; the rest are counted.
    const LISTED_ERRORS: usize = 10;

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut options = MountOptions::default();
    let mut verify = true;
    while let Some(flag) = args
        .first()
        .filter(|a| a.starts_with("--") || a.as_str() == "-o")
        .cloned()
    {
        args.remove(0);
        match flag.as_str() {
            "--allow-other" => options.allow_other = true,
            "--no-verify" => verify = false,
            "--read-only" => options.read_only = true,
            "-o" => {
                let Some(list) = args.first().cloned() else {
                    eprintln!("{USAGE}");
                    return ExitCode::FAILURE;
                };
                args.remove(0);
                for option in list.split(',').filter(|o| !o.is_empty()) {
                    match option {
                        "allow_other" => options.allow_other = true,
                        "no_verify" => verify = false,
                        "ro" => options.read_only = true,
                        "rw" => options.read_only = false,
                        other => {
                            eprintln!("unknown mount option {other}\n{USAGE}");
                            return ExitCode::FAILURE;
                        }
                    }
                }
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        }
    }
    let [image, mountpoint] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };

    let dev = match FileDevice::open(Path::new(image)) {
        Ok(dev) => dev,
        Err(e) => {
            eprintln!("cannot open {image}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let opened = if verify {
        Volume::open_verified(dev).map(|(vol, report)| {
            if !report.is_clean() {
                eprintln!(
                    "warning: {image}: {} damaged blocks found at mount; the mount continues. Repair with tpt-filesystem-scrub --repair",
                    report.errors.len()
                );
                for error in report.errors.iter().take(LISTED_ERRORS) {
                    eprintln!("warning: block {}: {}", error.block, error.kind);
                }
            }
            vol
        })
    } else {
        Volume::open(dev)
    };
    let mut vol = match opened {
        Ok(vol) => vol,
        Err(e) => {
            eprintln!("cannot mount {image}: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Files unlinked while open before the last shutdown have no holder now: free them. That
    // writes, so a read-only mount leaves them for a read-write one.
    if !options.read_only
        && let Err(e) = vol.recover_orphans()
    {
        eprintln!("cannot release orphaned files in {image}: {e}");
        return ExitCode::FAILURE;
    }

    // A read-only mount must not write the image, not even to repair a damaged block on read.
    vol.set_read_only(options.read_only);

    let mut server = Server::new(vol, clock);
    match mount_and_serve(&mut server, Path::new(mountpoint), options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mount failed: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() -> ExitCode {
    eprintln!("tpt-filesystem-fuse: mounting needs FUSE, which is available on Linux only");
    ExitCode::FAILURE
}
