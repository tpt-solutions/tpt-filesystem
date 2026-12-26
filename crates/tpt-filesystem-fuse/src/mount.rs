// SPDX-License-Identifier: MIT OR Apache-2.0
//! Mounts a [`Server`] through `/dev/fuse` and serves requests until unmounted (Linux).
//!
//! This is the only code in the crate that touches the kernel. It calls `mount(2)` to attach
//! a FUSE connection to a directory. That needs root (or a user namespace), since no setuid
//! `fusermount` helper is implemented yet. Nothing here has been run against a real kernel
//! in this repository's development environment.

use std::ffi::{CString, c_char, c_int, c_ulong, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use tpt_filesystem_core::block::BlockDevice;

use crate::protocol::MAX_WRITE;
use crate::server::Server;

const MS_NOSUID: c_ulong = 2;
const MS_NODEV: c_ulong = 4;
/// `ENODEV`: reading the connection after the filesystem is unmounted.
const ENODEV: i32 = 19;
/// `ENOENT`: a reply for a request the kernel has already abandoned.
const ENOENT: i32 = 2;
/// Mode bits of a directory, written as the octal `rootmode` option.
const ROOT_MODE: &str = "40000";

unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        filesystemtype: *const c_char,
        mountflags: c_ulong,
        data: *const c_void,
    ) -> c_int;
}

/// Mounts the filesystem at `mountpoint` and serves it until it is unmounted.
///
/// Without `allow_other`, the kernel refuses every caller except the one that mounted, with
/// `EACCES`, before the driver sees the request. With it, other users reach the driver.
///
/// The mount always uses `default_permissions`. The kernel then checks the mode bits on every
/// path walk and open, as it does for a local filesystem. Without it, the kernel skips the
/// driver for names it has cached, so a directory without search permission could still be
/// reached. The driver checks the same rules again on each operation, and also honours ACL
/// entries, which the kernel's mode-bit check does not see.
pub fn mount_and_serve<D: BlockDevice>(
    server: &mut Server<D>,
    mountpoint: &Path,
    allow_other: bool,
) -> io::Result<()> {
    let mut connection = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")?;
    let owner = fs::metadata(mountpoint)?;
    // Only root may pass allow_other, so the opt-in flag needs root, as mounting does.
    let mut options = format!(
        "fd={},rootmode={},user_id={},group_id={},default_permissions",
        connection.as_raw_fd(),
        ROOT_MODE,
        owner.uid(),
        owner.gid()
    );
    if allow_other {
        options.push_str(",allow_other");
    }
    mount_fuse(mountpoint, &options)?;
    serve(server, &mut connection)
}

fn mount_fuse(mountpoint: &Path, options: &str) -> io::Result<()> {
    let to_c = |bytes: &[u8]| CString::new(bytes).map_err(|e| io::Error::other(e.to_string()));
    let source = to_c(b"tpt-filesystem")?;
    let target = to_c(mountpoint.as_os_str().as_bytes())?;
    let fstype = to_c(b"fuse")?;
    let data = to_c(options.as_bytes())?;
    // SAFETY: every pointer refers to a live, NUL-terminated CString that outlives the call.
    // The kernel reads them and does not keep them.
    let rc = unsafe {
        mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            MS_NOSUID | MS_NODEV,
            data.as_ptr().cast(),
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Reads requests from the connection, handles them, and writes the replies, until the
/// filesystem is unmounted.
fn serve<D: BlockDevice>(server: &mut Server<D>, connection: &mut File) -> io::Result<()> {
    // A request is at most the largest write plus its header and the write's own fields.
    let mut buf = vec![0u8; MAX_WRITE as usize + 4096];
    loop {
        let n = match connection.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.raw_os_error() == Some(ENODEV) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if let Some(reply) = server.handle(&buf[..n]) {
            match connection.write_all(&reply) {
                Ok(()) => {}
                // The kernel gave up on this request; nothing waits for the reply.
                Err(e) if e.raw_os_error() == Some(ENOENT) => {}
                Err(e) => return Err(e),
            }
        }
    }
}
