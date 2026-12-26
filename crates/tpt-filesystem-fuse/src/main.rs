// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-fuse`: mounts a tpt-filesystem image.
//!
//! Usage: `tpt-filesystem-fuse [--allow-other] [--no-verify] IMAGE MOUNTPOINT`
//!
//! The mount runs in the foreground until it is unmounted (`fusermount -u MOUNTPOINT`, or
//! `umount MOUNTPOINT` as root). Unmounting syncs the volume before the image is released.
//! Mounting needs Linux with FUSE and root privileges.
//!
//! `--allow-other` lets users other than the mounting one use the mount. The filesystem then
//! enforces its own permissions, as usual. Without it the kernel refuses other users outright.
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
    use tpt_filesystem_fuse::mount::mount_and_serve;
    use tpt_filesystem_fuse::server::Server;

    fn clock() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }

    const USAGE: &str = "usage: tpt-filesystem-fuse [--allow-other] [--no-verify] IMAGE MOUNTPOINT";
    /// How many damaged blocks to list on stderr at mount; the rest are counted.
    const LISTED_ERRORS: usize = 10;

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut allow_other = false;
    let mut verify = true;
    while let Some(flag) = args.first().filter(|a| a.starts_with("--")).cloned() {
        match flag.as_str() {
            "--allow-other" => allow_other = true,
            "--no-verify" => verify = false,
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::FAILURE;
            }
        }
        args.remove(0);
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
    // Files unlinked while open before the last shutdown have no holder now: free them.
    if let Err(e) = vol.recover_orphans() {
        eprintln!("cannot release orphaned files in {image}: {e}");
        return ExitCode::FAILURE;
    }

    let mut server = Server::new(vol, clock);
    match mount_and_serve(&mut server, Path::new(mountpoint), allow_other) {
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
