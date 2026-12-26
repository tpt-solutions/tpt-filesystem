// SPDX-License-Identifier: MIT OR Apache-2.0
//! `tpt-filesystem-fuse`: mounts a tpt-filesystem image.
//!
//! Usage: `tpt-filesystem-fuse [--allow-other] IMAGE MOUNTPOINT`
//!
//! The mount runs in the foreground until it is unmounted (`fusermount -u MOUNTPOINT`, or
//! `umount MOUNTPOINT` as root). Unmounting syncs the volume before the image is released.
//! Mounting needs Linux with FUSE and root privileges.
//!
//! `--allow-other` lets users other than the mounting one use the mount. The filesystem then
//! enforces its own permissions, as usual. Without it the kernel refuses other users outright.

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

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let allow_other = args.first().is_some_and(|a| a == "--allow-other");
    if allow_other {
        args.remove(0);
    }
    let [image, mountpoint] = args.as_slice() else {
        eprintln!("usage: tpt-filesystem-fuse [--allow-other] IMAGE MOUNTPOINT");
        return ExitCode::FAILURE;
    };

    let dev = match FileDevice::open(Path::new(image)) {
        Ok(dev) => dev,
        Err(e) => {
            eprintln!("cannot open {image}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut vol = match Volume::open(dev) {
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
